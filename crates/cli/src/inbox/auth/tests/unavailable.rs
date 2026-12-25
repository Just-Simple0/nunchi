use super::*;
use crate::inbox::tests::logs::Logs;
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

fn issue_code(store: &Arc<CountingStore>) -> String {
    let issuer = Token::new("alpha".into(), store.clone()).unwrap();
    let path = issuer.issue(false, true).unwrap();
    path.strip_prefix("/v1/bootstrap/").unwrap().to_owned()
}

#[tokio::test(start_paused = true)]
async fn a_code_refused_for_too_many_waiters_can_still_be_exchanged() {
    let (store, auth, value) = fixture().await;
    let code = issue_code(&store);
    let (waiting, release) = hold_next_read(&store);
    tokio::time::advance(Duration::from_secs(30)).await;
    let first = call(&auth, &value).await;
    waiting.await.unwrap();
    let waiters = queue(&auth, &value, 32).await;
    assert_eq!(auth.bootstrap(Some(&code)).await, Err(UNAVAILABLE));
    release.send(()).unwrap();
    for caller in waiters.into_iter().chain([first]) {
        assert_eq!(caller.await.unwrap(), Ok(()));
    }
    assert!(auth.bootstrap(Some(&code)).await == Ok(value));
}

#[tokio::test(start_paused = true)]
async fn exchanges_the_store_fails_or_delays_do_not_spend_the_failure_budget() {
    let (store, auth, value) = fixture().await;
    let code = issue_code(&store);
    tokio::time::advance(Duration::from_secs(30)).await;
    assert_eq!(auth.bearer(Some(&value)).await, Ok(()));
    *store.next_error.lock().unwrap() = Some(store.create("inbox-alpha", "").unwrap_err());
    assert_eq!(auth.bootstrap(Some(&code)).await, Err(UNAVAILABLE));

    // The failed exchange left the code in the store, so the next refresh offers it again.
    tokio::time::advance(Duration::from_secs(30)).await;
    assert_eq!(auth.bearer(Some(&value)).await, Ok(()));
    let (waiting, release) = hold_next_read(&store);
    let exchange = tokio::spawn({
        let auth = auth.clone();
        async move { auth.bootstrap(Some(&code)).await }
    });
    waiting.await.unwrap();
    tokio::time::advance(AUTH_WAIT).await;
    assert_eq!(exchange.await.unwrap(), Err(UNAVAILABLE));
    release.send(()).unwrap();

    // Both 503s are less than 60 seconds old, so a counted one would still take a place here.
    for _ in 0..30 {
        let rejected = auth.bootstrap(None).await;
        assert_eq!(rejected, Err(StatusCode::NOT_FOUND));
    }
    let rejected = auth.bootstrap(None).await;
    assert_eq!(rejected, Err(StatusCode::TOO_MANY_REQUESTS));
}

#[tokio::test(start_paused = true)]
async fn the_reason_a_token_cannot_be_read_is_logged_once_without_values() {
    let logs = Logs::capture();
    let (store, auth, value) = fixture().await;
    let code = issue_code(&store);
    let failed = "WARN inbox token store failed error=secret store: item exists";
    let late = "WARN inbox token store did not answer in time";
    let fail_next = || {
        *store.next_error.lock().unwrap() = Some(store.create("inbox-alpha", "").unwrap_err());
    };

    tokio::time::advance(Duration::from_secs(30)).await;
    fail_next();
    for _ in 0..3 {
        assert_eq!(auth.bearer(Some(&value)).await, Err(UNAVAILABLE));
    }
    assert_eq!(logs.take(), [failed]);

    tokio::time::advance(Duration::from_secs(30)).await;
    store.next_panics.store(true, Ordering::SeqCst);
    assert_eq!(auth.bearer(Some(&value)).await, Err(UNAVAILABLE));
    assert_eq!(logs.take(), ["WARN inbox token store panicked"]);

    // The client that started the read leaves before it is late.
    let (waiting, release) = hold_next_read(&store);
    tokio::time::advance(Duration::from_secs(30)).await;
    let first = call(&auth, &value).await;
    waiting.await.unwrap();
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    let waiter = call(&auth, &value).await;
    tokio::time::advance(AUTH_WAIT).await;
    assert_eq!(waiter.await.unwrap(), Err(UNAVAILABLE));
    yield_now().await;
    assert_eq!(logs.take(), [late]);
    release.send(()).unwrap();

    assert_eq!(auth.bearer(Some(&value)).await, Ok(()));
    fail_next();
    assert_eq!(auth.bootstrap(Some(&code)).await, Err(UNAVAILABLE));
    assert_eq!(logs.take(), [failed]);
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
