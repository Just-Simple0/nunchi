use super::*;
use nunchi_providers::keychain::{MemoryStore, SecretStore, StoreError};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::Barrier;
use tokio::task::JoinSet;

mod bootstrap;
mod unavailable;

struct ReadGate {
    entered: tokio::sync::oneshot::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

#[derive(Default)]
struct CountingStore {
    inner: MemoryStore,
    reads: AtomicUsize,
    bootstrap_reads: AtomicUsize,
    next_error: std::sync::Mutex<Option<StoreError>>,
    next_panics: AtomicBool,
    gate: std::sync::Mutex<Option<ReadGate>>,
}

impl SecretStore for CountingStore {
    fn get(&self, account: &str) -> Result<Option<String>, StoreError> {
        if account.starts_with("bootstrap-") {
            self.bootstrap_reads.fetch_add(1, Ordering::SeqCst);
            return self.inner.get(account);
        }
        self.reads.fetch_add(1, Ordering::SeqCst);
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.entered.send(()).unwrap();
            gate.release.recv().unwrap();
        }
        assert!(
            !self.next_panics.swap(false, Ordering::SeqCst),
            "injected read panic"
        );
        if let Some(error) = self.next_error.lock().unwrap().take() {
            return Err(error);
        }
        self.inner.get(account)
    }

    fn create(&self, account: &str, value: &str) -> Result<(), StoreError> {
        self.inner.create(account, value)
    }

    fn set(&self, account: &str, value: &str) -> Result<(), StoreError> {
        self.inner.set(account, value)
    }

    fn delete(&self, account: &str) -> Result<bool, StoreError> {
        self.inner.delete(account)
    }
}

#[tokio::test(start_paused = true)]
async fn slow_refresh_times_out_callers_but_keeps_the_lock_until_release() {
    let store = Arc::new(CountingStore::default());
    let token = Token::new("alpha".into(), store.clone()).unwrap();
    let value = token.issue(false, false).unwrap();
    let auth = Arc::new(Auth::new(token).await.unwrap());
    let baseline = store.reads.load(Ordering::SeqCst);
    let (entered, waiting) = tokio::sync::oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    *store.gate.lock().unwrap() = Some(ReadGate {
        entered,
        release: blocked,
    });
    tokio::time::advance(Duration::from_secs(30)).await;
    let request = || {
        let auth = auth.clone();
        let value = value.clone();
        tokio::spawn(async move { auth.bearer(Some(&value)).await })
    };
    let first = request();
    waiting.await.unwrap();
    let second = request();
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(4)).await;
    assert!(!first.is_finished() && !second.is_finished());
    tokio::time::advance(Duration::from_secs(1)).await;
    for caller in [first, second] {
        assert_eq!(caller.await.unwrap(), Err(StatusCode::SERVICE_UNAVAILABLE));
    }
    let third = request();
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(5)).await;
    assert_eq!(third.await.unwrap(), Err(StatusCode::SERVICE_UNAVAILABLE));
    release.send(()).unwrap();
    assert_eq!(auth.bearer(Some(&value)).await, Ok(()));
    assert_eq!(store.reads.load(Ordering::SeqCst), baseline + 1);
}

#[tokio::test(start_paused = true)]
async fn sustained_failures_never_extend_a_rotated_bearer() {
    let inner = Arc::new(CountingStore::default());
    let issuer = Token::new("alpha".into(), inner.clone()).unwrap();
    let old = issuer.issue(false, false).unwrap();
    let auth = Auth::new(Token::new("alpha".into(), inner.clone()).unwrap())
        .await
        .unwrap();
    let new = issuer.issue(true, false).unwrap();
    let baseline = inner.reads.load(Ordering::SeqCst);
    let wrong = "x".repeat(43);
    for second in 0..=150 {
        for _ in 0..30 {
            assert!(matches!(
                auth.bearer(Some(&wrong)).await,
                Err(StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS)
            ));
        }
        assert_eq!(
            auth.bearer(Some(&wrong)).await,
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
        if second >= 30 {
            assert_eq!(
                auth.bearer(Some(&old)).await,
                Err(StatusCode::TOO_MANY_REQUESTS)
            );
            assert_eq!(auth.bearer(Some(&new)).await, Ok(()));
        }
        assert_eq!(inner.reads.load(Ordering::SeqCst) - baseline, second / 30);
        tokio::time::advance(Duration::from_secs(1)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn valid_bootstrap_wins_even_when_failures_are_full() {
    let store = Arc::new(MemoryStore::default());
    let issuer = Token::new("alpha".into(), store.clone()).unwrap();
    let value = issuer.issue(false, false).unwrap();
    let path = issuer.issue(false, true).unwrap();
    let code = path.strip_prefix("/v1/bootstrap/").unwrap();
    let auth = Auth::new(Token::new("alpha".into(), store).unwrap())
        .await
        .unwrap();
    for _ in 0..30 {
        assert!(matches!(
            auth.bootstrap(None).await,
            Err(StatusCode::NOT_FOUND)
        ));
    }
    assert!(matches!(
        auth.bootstrap(Some(&value)).await,
        Err(StatusCode::TOO_MANY_REQUESTS)
    ));
    assert!(auth.bootstrap(Some(code)).await.unwrap() == value);
    assert!(matches!(
        auth.bootstrap(Some(code)).await,
        Err(StatusCode::TOO_MANY_REQUESTS)
    ));
}

#[tokio::test(start_paused = true)]
async fn concurrent_bearers_share_one_stale_cache_refresh() {
    let store = Arc::new(CountingStore::default());
    let token = Token::new("alpha".into(), store.clone()).unwrap();
    let value = token.issue(false, false).unwrap();
    let auth = Arc::new(Auth::new(token).await.unwrap());
    let baseline = store.reads.load(Ordering::SeqCst);
    tokio::time::advance(Duration::from_secs(30)).await;

    const REQUESTS: usize = 16;
    let start = Arc::new(Barrier::new(REQUESTS));
    let mut requests = JoinSet::new();
    for _ in 0..REQUESTS {
        let start = start.clone();
        let auth = auth.clone();
        let value = value.clone();
        requests.spawn(async move {
            start.wait().await;
            auth.bearer(Some(&value)).await
        });
    }
    while let Some(result) = requests.join_next().await {
        assert_eq!(result.unwrap(), Ok(()));
    }
    assert_eq!(store.reads.load(Ordering::SeqCst) - baseline, 1);
}

async fn exhausted_at_failed_refresh() -> (Auth, Token, String) {
    let store = Arc::new(CountingStore::default());
    let issuer = Token::new("alpha".into(), store.clone()).unwrap();
    let old = issuer.issue(false, false).unwrap();
    let auth = Auth::new(Token::new("alpha".into(), store.clone()).unwrap())
        .await
        .unwrap();
    tokio::time::advance(Duration::from_secs(29)).await;
    for _ in 0..120 {
        auth.bearer(Some(&old)).await.unwrap();
    }
    assert_eq!(
        auth.bearer(Some(&old)).await,
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    *store.next_error.lock().unwrap() = Some(store.create("inbox-alpha", "").unwrap_err());
    assert_eq!(
        auth.bearer(Some(&old)).await,
        Err(StatusCode::SERVICE_UNAVAILABLE)
    );
    (auth, issuer, old)
}

#[tokio::test(start_paused = true)]
async fn same_bearer_recovery_keeps_the_original_window() {
    let (auth, _, old) = exhausted_at_failed_refresh().await;
    for seconds in [30, 28] {
        tokio::time::advance(Duration::from_secs(seconds)).await;
        assert_eq!(
            auth.bearer(Some(&old)).await,
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
    }
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(auth.bearer(Some(&old)).await, Ok(()));
}

#[tokio::test(start_paused = true)]
async fn rotated_bearer_has_its_full_budget_after_a_failed_refresh() {
    let (auth, issuer, _) = exhausted_at_failed_refresh().await;
    let new = issuer.issue(true, false).unwrap();
    assert_eq!(
        auth.bearer(Some(&new)).await,
        Err(StatusCode::SERVICE_UNAVAILABLE)
    );
    tokio::time::advance(Duration::from_secs(30)).await;
    for _ in 0..120 {
        assert_eq!(auth.bearer(Some(&new)).await, Ok(()));
    }
    assert_eq!(
        auth.bearer(Some(&new)).await,
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
}

#[tokio::test(start_paused = true)]
async fn failed_refresh_returns_503_until_the_next_refresh_window() {
    let store = Arc::new(CountingStore::default());
    let issuer = Token::new("alpha".into(), store.clone()).unwrap();
    let old = issuer.issue(false, false).unwrap();
    let auth = Auth::new(Token::new("alpha".into(), store.clone()).unwrap())
        .await
        .unwrap();
    let new = issuer.issue(true, false).unwrap();
    tokio::time::advance(Duration::from_secs(30)).await;
    let error = store.create("inbox-alpha", "").unwrap_err();
    *store.next_error.lock().unwrap() = Some(error);
    let baseline = store.reads.load(Ordering::SeqCst);
    assert_eq!(
        auth.bearer(Some(&old)).await,
        Err(StatusCode::SERVICE_UNAVAILABLE)
    );
    assert_eq!(
        auth.bearer(Some(&new)).await,
        Err(StatusCode::SERVICE_UNAVAILABLE)
    );
    assert_eq!(store.reads.load(Ordering::SeqCst), baseline + 1);
    tokio::time::advance(Duration::from_secs(30)).await;
    assert_eq!(auth.bearer(Some(&new)).await, Ok(()));
    assert_eq!(auth.bearer(Some(&old)).await, Err(StatusCode::UNAUTHORIZED));
}
