//! Connection limits, on a paused clock and in-memory sockets.

use std::time::Duration;

use axum::Router;
use axum::routing::get;
use axum::serve::Listener;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::serve::{HEADER_TIMEOUT, MAX_CONNECTIONS, serve};

struct Pipes(mpsc::UnboundedReceiver<DuplexStream>);

impl Listener for Pipes {
    type Io = DuplexStream;
    type Addr = ();

    async fn accept(&mut self) -> (DuplexStream, ()) {
        match self.0.recv().await {
            Some(pipe) => (pipe, ()),
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<()> {
        Ok(())
    }
}

fn server() -> mpsc::UnboundedSender<DuplexStream> {
    let (connect, pipes) = mpsc::unbounded_channel();
    let app = Router::new().route("/", get(|| async { "ok" }));
    tokio::spawn(serve(Pipes(pipes), app, std::future::pending()));
    connect
}

async fn open(connect: &mpsc::UnboundedSender<DuplexStream>, head: &str) -> DuplexStream {
    let (mut near, far) = duplex(1024);
    connect.send(far).unwrap();
    near.write_all(head.as_bytes()).await.unwrap();
    near
}

#[tokio::test(start_paused = true)]
async fn an_unfinished_request_head_is_cut_off() {
    let connect = server();
    let start = Instant::now();
    let mut slow = open(&connect, "GET / HTTP/1.1\r\n").await;
    let mut answer = Vec::new();
    slow.read_to_end(&mut answer).await.unwrap();
    assert!(start.elapsed() >= HEADER_TIMEOUT);
    assert!(start.elapsed() < HEADER_TIMEOUT + Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn connections_past_the_cap_wait_for_a_free_slot() {
    let connect = server();
    let start = Instant::now();
    let mut held = Vec::new();
    for _ in 0..MAX_CONNECTIONS {
        held.push(open(&connect, "GET / HTTP/1.1\r\n").await);
    }
    let mut next = open(&connect, "GET / HTTP/1.1\r\nhost: x\r\n\r\n").await;
    let mut answer = String::new();
    next.read_to_string(&mut answer).await.unwrap();
    assert!(answer.ends_with("ok"), "{answer}");
    // It was served only once the header timeout freed a slot.
    assert!(start.elapsed() >= HEADER_TIMEOUT);
}
