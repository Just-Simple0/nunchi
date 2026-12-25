use super::*;
use axum::body::Body;
use hyper::service::Service;
use hyper_util::service::TowerToHyperService;
use std::sync::Mutex;
use tracing::Dispatch;
use tracing::subscriber::{DefaultGuard, NoSubscriber};

/// What this thread logs through the filter `nunchi inbox` uses, until dropped.
pub(in crate::inbox) struct Logs {
    written: Arc<Mutex<Vec<u8>>>,
    _guard: DefaultGuard,
    // While only one subscriber exists, tracing lets a thread without one disable a log line
    // for every thread. Tests on other threads would then hide lines from this one.
    _second: Dispatch,
}

struct Writer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Writer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logs {
    pub(in crate::inbox) fn capture() -> Self {
        let second = Dispatch::new(NoSubscriber::default());
        let written = Arc::<Mutex<Vec<u8>>>::default();
        let writer = written.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .with_env_filter("nunchi::inbox=info")
            .with_writer(move || Writer(writer.clone()))
            .finish();
        Self {
            written,
            _guard: tracing::subscriber::set_default(subscriber),
            _second: second,
        }
    }

    /// The lines logged since the last call.
    pub(in crate::inbox) fn take(&self) -> Vec<String> {
        let written = std::mem::take(&mut *self.written.lock().unwrap());
        let text = String::from_utf8(written).unwrap();
        text.lines().map(|line| line.trim().to_owned()).collect()
    }
}

#[tokio::test(start_paused = true)]
async fn refused_requests_are_logged_as_counts_once_a_minute() {
    let logs = Logs::capture();
    let client = Client::new("/missing".into());
    let (app, _, value) = test_router(client, rest(POLICY)).await;
    let app = TowerToHyperService::new(app);
    let send = async |method: Method, host: &str, path: &str, bearer: &str| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, host)
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .body(Body::empty())
            .unwrap();
        app.call(request).await.unwrap().status().as_u16()
    };
    let get = async |path: &str, bearer: &str| send(Method::GET, "localhost", path, bearer).await;

    for expected in [[401; 30], [429; 30]].concat() {
        assert_eq!(get(PING, "wrong").await, expected);
    }
    assert_eq!(get("/private-path", "wrong").await, 429);
    assert_eq!(get("/v1/bootstrap/private-code", "wrong").await, 429);
    assert_eq!(send(Method::GET, "evil.example", PING, &value).await, 421);
    let head = send(Method::HEAD, "localhost", "/v1/bootstrap/x", "wrong");
    assert_eq!(head.await, 405);
    assert_eq!(get(PING, &value).await, 200);
    let accepted = r#"INFO inbox request method="GET" path="/v1/ping" status=200"#;
    assert_eq!(logs.take(), [accepted]);

    tokio::time::sleep(Duration::from_secs(59)).await;
    assert_eq!(logs.take(), [""; 0]);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        logs.take(),
        [
            r#"INFO inbox requests refused path="/v1/bootstrap/{code}" status=405 count=1"#,
            r#"INFO inbox requests refused path="/v1/bootstrap/{code}" status=429 count=1"#,
            r#"INFO inbox requests refused path="/v1/ping" status=401 count=30"#,
            r#"INFO inbox requests refused path="/v1/ping" status=421 count=1"#,
            r#"INFO inbox requests refused path="/v1/ping" status=429 count=30"#,
            r#"INFO inbox requests refused path="<unknown>" status=429 count=1"#,
        ]
    );

    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(logs.take(), [""; 0]);
    assert_eq!(get(PING, "wrong").await, 401);
    // A server that stops does not lose the counts of its last minute.
    drop(app);
    assert_eq!(
        logs.take(),
        [r#"INFO inbox requests refused path="/v1/ping" status=401 count=1"#]
    );
}
