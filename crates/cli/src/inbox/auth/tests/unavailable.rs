use super::*;
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, yield_now};

type Caller = JoinHandle<Result<(), StatusCode>>;

async fn fixture() -> (Arc<CountingStore>, Arc<Auth>, String) {
    let store = Arc::new(CountingStore::default());
    let token = Token::new("alpha".into(), store.clone()).unwrap();
    let value = token.issue(false, false).unwrap();
    (store, Arc::new(Auth::new(token).await.unwrap()), value)
}

fn hold_next_read(store: &CountingStore) -> (oneshot::Receiver<()>, std::sync::mpsc::Sender<()>) {
    let (entered, waiting) = oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    *store.gate.lock().unwrap() = Some(ReadGate {
        entered,
        release: blocked,
    });
    (waiting, release)
}

/// Spawns a request and lets it run until it finishes or has to wait.
async fn call(auth: &Arc<Auth>, value: &str) -> Caller {
    let (auth, value) = (auth.clone(), value.to_owned());
    let caller = tokio::spawn(async move { auth.bearer(Some(&value)).await });
    yield_now().await;
    caller
}

async fn queue(auth: &Arc<Auth>, value: &str, count: usize) -> Vec<Caller> {
    let mut callers = Vec::new();
    for _ in 0..count {
        let caller = call(auth, value).await;
        assert!(!caller.is_finished());
        callers.push(caller);
    }
    callers
}

/// The clock stands still, so a caller that finishes here never waited.
async fn assert_refused_at_once(auth: &Arc<Auth>, value: &str) {
    let bearer = call(auth, value).await;
    assert!(bearer.is_finished());
    assert_eq!(bearer.await.unwrap(), Err(UNAVAILABLE));
    let auth = auth.clone();
    let bootstrap = tokio::spawn(async move { auth.bootstrap(None).await.map(drop) });
    yield_now().await;
    assert!(bootstrap.is_finished());
    assert_eq!(bootstrap.await.unwrap(), Err(UNAVAILABLE));
}

#[tokio::test(start_paused = true)]
async fn panicking_refresh_leaves_no_old_credentials_until_the_next_window() {
    let (store, auth, value) = fixture().await;
    let baseline = store.reads.load(Ordering::SeqCst);
    tokio::time::advance(Duration::from_secs(30)).await;
    store.next_panics.store(true, Ordering::SeqCst);
    assert_eq!(auth.bearer(Some(&value)).await, Err(UNAVAILABLE));
    assert_eq!(auth.bearer(Some(&value)).await, Err(UNAVAILABLE));
    tokio::time::advance(Duration::from_secs(29)).await;
    assert_eq!(auth.bearer(Some(&value)).await, Err(UNAVAILABLE));
    assert_eq!(store.reads.load(Ordering::SeqCst), baseline + 1);
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(auth.bearer(Some(&value)).await, Ok(()));
}

#[tokio::test(start_paused = true)]
async fn callers_beyond_32_waiters_are_refused_at_once() {
    let (store, auth, value) = fixture().await;
    // The second round fails if the first one kept a slot.
    for _ in 0..2 {
        let (waiting, release) = hold_next_read(&store);
        tokio::time::advance(Duration::from_secs(30)).await;
        let first = call(&auth, &value).await;
        waiting.await.unwrap();
        let waiters = queue(&auth, &value, 32).await;
        assert_refused_at_once(&auth, &value).await;
        release.send(()).unwrap();
        for caller in waiters.into_iter().chain([first]) {
            assert_eq!(caller.await.unwrap(), Ok(()));
        }
        assert_eq!(auth.bearer(Some(&value)).await, Ok(()));
    }
}

#[tokio::test(start_paused = true)]
async fn dropped_and_timed_out_waiters_free_their_slots() {
    let (store, auth, value) = fixture().await;
    let (waiting, release) = hold_next_read(&store);
    tokio::time::advance(Duration::from_secs(30)).await;
    let first = call(&auth, &value).await;
    waiting.await.unwrap();
    let mut waiters = queue(&auth, &value, 32).await;
    let dropped = waiters.pop().unwrap();
    dropped.abort();
    assert!(dropped.await.unwrap_err().is_cancelled());
    waiters.extend(queue(&auth, &value, 1).await);
    assert_refused_at_once(&auth, &value).await;

    tokio::time::advance(AUTH_WAIT).await;
    for caller in waiters.into_iter().chain([first]) {
        assert_eq!(caller.await.unwrap(), Err(UNAVAILABLE));
    }
    let waiters = queue(&auth, &value, 32).await;
    assert_refused_at_once(&auth, &value).await;
    release.send(()).unwrap();
    for caller in waiters {
        assert_eq!(caller.await.unwrap(), Ok(()));
    }
}

#[tokio::test(start_paused = true)]
async fn waiter_that_starts_the_next_refresh_frees_its_slot() {
    let (store, auth, value) = fixture().await;
    let (waiting, release) = hold_next_read(&store);
    tokio::time::advance(Duration::from_secs(30)).await;
    let first = call(&auth, &value).await;
    waiting.await.unwrap();
    tokio::time::advance(Duration::from_secs(26)).await;
    assert_eq!(first.await.unwrap(), Err(UNAVAILABLE));
    let mut waiters = queue(&auth, &value, 32).await;

    // The held read is now a whole TTL old, so the first waiter to get the lock reads again.
    tokio::time::advance(Duration::from_secs(4)).await;
    let (waiting, release_next) = hold_next_read(&store);
    release.send(()).unwrap();
    waiting.await.unwrap();
    waiters.extend(queue(&auth, &value, 1).await);
    assert_refused_at_once(&auth, &value).await;
    release_next.send(()).unwrap();
    for caller in waiters {
        assert_eq!(caller.await.unwrap(), Ok(()));
    }
}

#[tokio::test(start_paused = true)]
async fn unavailable_responses_do_not_spend_the_failure_budget() {
    let (store, auth, value) = fixture().await;
    let wrong = "x".repeat(43);
    let (waiting, release) = hold_next_read(&store);
    *store.next_error.lock().unwrap() = Some(store.create("inbox-alpha", "").unwrap_err());
    tokio::time::advance(Duration::from_secs(30)).await;
    let first = call(&auth, &wrong).await;
    waiting.await.unwrap();
    let waiters = queue(&auth, &wrong, 32).await;
    for _ in 0..20 {
        assert_refused_at_once(&auth, &wrong).await;
    }
    release.send(()).unwrap();
    for caller in waiters.into_iter().chain([first]) {
        assert_eq!(caller.await.unwrap(), Err(UNAVAILABLE));
    }
    for _ in 0..40 {
        let bootstrap = auth.bootstrap(None).await.map(drop);
        assert_eq!(bootstrap, Err(UNAVAILABLE));
    }

    // Failures stay counted for 60 seconds, so any counted 503 would still be here.
    tokio::time::advance(Duration::from_secs(30)).await;
    for _ in 0..30 {
        let rejected = auth.bearer(Some(&wrong)).await;
        assert_eq!(rejected, Err(StatusCode::UNAUTHORIZED));
    }
    assert_eq!(
        auth.bearer(Some(&wrong)).await,
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
    assert_eq!(auth.bearer(Some(&value)).await, Ok(()));
}
