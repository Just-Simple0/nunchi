use super::*;
use nunchi_providers::keychain::{MemoryStore, SecretStore, StoreError};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Barrier;
use tokio::task::JoinSet;

#[derive(Default)]
struct CountingStore {
    inner: MemoryStore,
    reads: AtomicUsize,
    next_error: std::sync::Mutex<Option<StoreError>>,
}

impl SecretStore for CountingStore {
    fn get(&self, account: &str) -> Result<Option<String>, StoreError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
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

#[tokio::test(start_paused = true)]
async fn failed_refresh_returns_503_and_next_request_reloads_the_rotated_token() {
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
    assert_eq!(
        auth.bearer(Some(&old)).await,
        Err(StatusCode::SERVICE_UNAVAILABLE)
    );
    assert_eq!(auth.bearer(Some(&new)).await, Ok(()));
    assert_eq!(auth.bearer(Some(&old)).await, Err(StatusCode::UNAUTHORIZED));
}
