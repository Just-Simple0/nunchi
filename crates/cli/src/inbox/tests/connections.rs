use super::limits::{Requests, exercise_app, status};
use super::*;
use crate::inbox::serve::MAX_CONNECTIONS;
use tokio::io::AsyncReadExt;
use tokio::sync::Barrier;
use tokio::time::{Instant, timeout};

/// Larger than every buffer between the handler and a client that stops reading.
const LARGE: usize = 1024 * 1024;

async fn exercise_connections(scenario: impl AsyncFnOnce(Requests)) {
    let app = Router::new()
        .route("/", get(async || "done"))
        .route("/large", get(async || vec![0; LARGE]));
    exercise_app(app, String::new(), async |p, stop, server| {
        scenario(p).await;
        stop.send(()).unwrap();
        server.await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn missing_or_incomplete_header_closes_after_five_seconds() {
    exercise_connections(async |p| {
        for sent in ["", "GET / HTTP/1.1\r\nHost: localhost\r\n"] {
            let start = Instant::now();
            let mut io = p.send(sent).await;
            io.read_to_end(&mut Vec::new()).await.unwrap();
            assert_eq!(start.elapsed(), Duration::from_secs(5), "{sent:?}");
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn unread_responses_are_dropped_after_thirty_seconds() {
    exercise_connections(async |p| {
        let start = Instant::now();
        let mut stalled = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            let mut io = p.get("/large").await;
            assert_eq!(status(&mut io).await, 200);
            stalled.push(io);
        }
        // Every permit is held, so this is served only once a stalled connection gives one back.
        assert_eq!(status(&mut p.get("/").await).await, 200);
        assert_eq!(start.elapsed(), Duration::from_secs(30));
        for mut io in stalled {
            let mut body = Vec::new();
            io.read_to_end(&mut body).await.unwrap();
            assert!(body.len() < LARGE);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn connection_over_the_limit_waits_until_another_closes() {
    exercise_connections(async |p| {
        let start = Instant::now();
        let mut open = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            open.push(p.send("").await);
        }
        let mut waiting = p.get("/").await;
        // Paused time advances only once the server has nothing left to do.
        let wait = Duration::from_secs(1);
        assert!(timeout(wait, status(&mut waiting)).await.is_err());
        open.pop();
        assert_eq!(status(&mut waiting).await, 200);
        assert_eq!(start.elapsed(), wait);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn connection_closes_after_one_response() {
    exercise_connections(async |p| {
        let start = Instant::now();
        let mut io = p.get("/").await;
        assert_eq!(status(&mut io).await, 200);
        let mut body = String::new();
        io.read_to_string(&mut body).await.unwrap();
        assert_eq!(body, "done");
        assert_eq!(start.elapsed(), Duration::ZERO);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_stops_accepting_and_finishes_open_requests() {
    // At the limit the server is waiting for a permit instead of a connection.
    for open in [1, MAX_CONNECTIONS] {
        // Handlers meet the test here twice: once when all are running, once to be released.
        let gate = Arc::new(Barrier::new(open + 1));
        let handler = gate.clone();
        let app = Router::new().route(
            "/",
            get(async move || {
                handler.wait().await;
                handler.wait().await;
            }),
        );
        exercise_app(app, String::new(), async |p, stop, server| {
            let start = Instant::now();
            let mut requests = Vec::new();
            for _ in 0..open {
                requests.push(p.get("/").await);
            }
            gate.wait().await;
            stop.send(()).unwrap();
            // Resolves when the server drops its listener.
            p.connections.closed().await;
            assert!(!server.is_finished());
            gate.wait().await;
            for mut io in requests {
                assert_eq!(status(&mut io).await, 200);
            }
            server.await.unwrap();
            assert_eq!(start.elapsed(), Duration::ZERO);
        })
        .await;
    }
}
