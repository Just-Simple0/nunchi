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

impl Requests {
    async fn post(&self, action: &str, bearer: &str) -> BufReader<DuplexStream> {
        let (mut client, server) = duplex(4096);
        self.connections.send(server).await.unwrap();
        let headers = format!(
            "POST /v1/tasks/id/{action} HTTP/1.1\r\nHost: localhost\r\n\
             Authorization: Bearer {bearer}\r\nContent-Type: application/json\r\n\
             Content-Length: 2\r\nExpect: 100-continue\r\n\r\n"
        );
        client.write_all(headers.as_bytes()).await.unwrap();
        BufReader::new(client)
    }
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

async fn exercise_limits(scenario: impl AsyncFnOnce(Requests)) {
    let (app, _, bearer) = test_router(Client::new("/missing".into()), rest(POLICY)).await;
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
async fn stalled_reply_times_out_after_ten_seconds() {
    exercise_limits(async |p| {
        let start = Instant::now();
        let mut io = p.post("reply", &p.bearer).await;
        assert_eq!(status(&mut io).await, 100);
        io.write_all(b"{").await.unwrap();
        assert_eq!(status(&mut io).await, 408);
        assert_eq!(start.elapsed(), Duration::from_secs(10));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn invalid_bearer_is_rejected_before_reading_the_body() {
    exercise_limits(async |p| {
        let start = Instant::now();
        let mut io = p.post("claim", "invalid").await;
        assert_eq!(status(&mut io).await, 401);
        assert_eq!(start.elapsed(), Duration::ZERO);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn eight_pending_replies_block_claim_until_one_finishes() {
    exercise_limits(async |p| {
        let start = Instant::now();
        let mut pending = Vec::new();
        for _ in 0..8 {
            let mut io = p.post("reply", &p.bearer).await;
            assert_eq!(status(&mut io).await, 100);
            pending.push(io);
        }
        assert_eq!(status(&mut p.post("claim", &p.bearer).await).await, 503);
        let mut first = pending.pop().unwrap();
        first.write_all(b"{}").await.unwrap();
        assert_eq!(status(&mut first).await, 422);
        assert_eq!(status(&mut p.post("claim", &p.bearer).await).await, 100);
        assert_eq!(start.elapsed(), Duration::ZERO);
    })
    .await;
}
