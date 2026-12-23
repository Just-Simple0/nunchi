use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};

#[tokio::test]
async fn claim_rejects_bodies_over_one_kib_before_dispatch() {
    exercise(Client::new("/missing".into()), POLICY, async |p| {
        for (size, expected) in [(1024, 400), (1025, 413)] {
            let response = p
                .http
                .post(format!("{}/v1/tasks/id/claim", p.base))
                .bearer_auth(&p.value)
                .header("content-type", "application/json")
                .body(format!("{:size$}", "[]"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
        }
    })
    .await;
}

// In-memory HTTP keeps paused time from advancing while waiting for OS socket readiness.
struct Connections(mpsc::Receiver<DuplexStream>);

impl axum::serve::Listener for Connections {
    type Io = DuplexStream;
    type Addr = ();

    async fn accept(&mut self) -> (Self::Io, ()) {
        match self.0.recv().await {
            Some(io) => (io, ()),
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Requests {
    connections: mpsc::Sender<DuplexStream>,
    bearer: String,
}

const CLAIM: &str = "/v1/tasks/id/claim";
const REPLY: &str = "/v1/tasks/id/reply";

impl Requests {
    async fn post(&self, path: &str, bearer: &str) -> BufReader<DuplexStream> {
        self.open(path, bearer, "Content-Length: 2").await
    }

    async fn open(&self, path: &str, bearer: &str, framing: &str) -> BufReader<DuplexStream> {
        let (mut client, server) = duplex(4096);
        self.connections.send(server).await.unwrap();
        let headers = format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\n\
             Authorization: Bearer {bearer}\r\nContent-Type: application/json\r\n\
             Accept: application/json, text/event-stream\r\n\
             {framing}\r\nExpect: 100-continue\r\n\r\n"
        );
        client.write_all(headers.as_bytes()).await.unwrap();
        BufReader::new(client)
    }
}

/// One body-reading route of a front end.
struct Route {
    settings: Settings,
    path: &'static str,
    body_limit: usize,
    /// What a complete but meaningless `{}` body gets.
    invalid: u16,
}

fn routes() -> [Route; 2] {
    [
        Route {
            settings: rest(POLICY),
            path: REPLY,
            body_limit: POLICY.reply_body_limit(),
            invalid: 422,
        },
        Route {
            settings: mcp::settings(),
            path: mcp::PATH,
            body_limit: POLICY.reply_body_limit() + 8192,
            invalid: 400,
        },
    ]
}

async fn status(io: &mut BufReader<DuplexStream>) -> u16 {
    let mut line = String::new();
    io.read_line(&mut line).await.unwrap();
    let code = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    loop {
        line.clear();
        assert_ne!(io.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            return code;
        }
    }
}

async fn exercise_limits(settings: Settings, scenario: impl AsyncFnOnce(Requests)) {
    let (app, _, bearer) = test_router(Client::new("/missing".into()), settings).await;
    let (connections, incoming) = mpsc::channel(1);
    let (stop, shutdown) = oneshot::channel();
    let server = axum::serve(Connections(incoming), app)
        .with_graceful_shutdown(async { shutdown.await.unwrap() });
    let requests = Requests {
        connections,
        bearer,
    };
    let (result, ()) = tokio::join!(async { server.await }, async {
        timeout(Duration::from_secs(11), scenario(requests))
            .await
            .unwrap();
        stop.send(()).unwrap();
    });
    result.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stalled_body_times_out_after_ten_seconds() {
    for route in routes() {
        exercise_limits(route.settings, async |p| {
            let start = Instant::now();
            let mut io = p.post(route.path, &p.bearer).await;
            assert_eq!(status(&mut io).await, 100);
            io.write_all(b"{").await.unwrap();
            assert_eq!(status(&mut io).await, 408);
            assert_eq!(start.elapsed(), Duration::from_secs(10));
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn chunked_body_is_refused_once_it_passes_the_limit() {
    for route in routes() {
        exercise_limits(route.settings, async |p| {
            // The last chunk is left open, so only the size can end the oversized request.
            for (size, end, expected) in [
                (route.body_limit, "\r\n0\r\n\r\n", route.invalid),
                (route.body_limit + 1, "", 413),
            ] {
                let framing = "Transfer-Encoding: chunked";
                let mut io = p.open(route.path, &p.bearer, framing).await;
                assert_eq!(status(&mut io).await, 100);
                let chunk = format!("{size:x}\r\n{:size$}{end}", "{}");
                io.write_all(chunk.as_bytes()).await.unwrap();
                assert_eq!(status(&mut io).await, expected, "{}", route.path);
            }
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn mcp_requests_stop_at_the_authenticated_rate_limit() {
    let [_, route] = routes();
    exercise_limits(route.settings, async |p| {
        for _ in 0..120 {
            let mut io = p.post(route.path, &p.bearer).await;
            assert_eq!(status(&mut io).await, 100);
            io.write_all(b"{}").await.unwrap();
            assert_eq!(status(&mut io).await, route.invalid);
        }
        let mut io = p.post(route.path, &p.bearer).await;
        assert_eq!(status(&mut io).await, 429);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn invalid_bearer_is_rejected_before_reading_the_body() {
    exercise_limits(rest(POLICY), async |p| {
        let start = Instant::now();
        let mut io = p.post(CLAIM, "invalid").await;
        assert_eq!(status(&mut io).await, 401);
        assert_eq!(start.elapsed(), Duration::ZERO);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn eight_pending_bodies_block_the_next_request_until_one_finishes() {
    for (route, next) in routes().into_iter().zip([CLAIM, mcp::PATH]) {
        exercise_limits(route.settings, async |p| {
            let start = Instant::now();
            let mut pending = Vec::new();
            for _ in 0..8 {
                let mut io = p.post(route.path, &p.bearer).await;
                assert_eq!(status(&mut io).await, 100);
                pending.push(io);
            }
            assert_eq!(status(&mut p.post(next, &p.bearer).await).await, 503);
            let mut first = pending.pop().unwrap();
            first.write_all(b"{}").await.unwrap();
            assert_eq!(status(&mut first).await, route.invalid);
            assert_eq!(status(&mut p.post(next, &p.bearer).await).await, 100);
            assert_eq!(start.elapsed(), Duration::ZERO);
        })
        .await;
    }
}
