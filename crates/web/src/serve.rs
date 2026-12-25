//! The accept loop. It bounds what a router cannot: how many connections are open, how long
//! a request head may take and how long a connection may live.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::serve::Listener;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use tokio::sync::Semaphore;

pub(crate) const MAX_CONNECTIONS: usize = 64;
pub(crate) const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a stop waits for responses that are still being written.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) async fn serve(
    mut listener: impl Listener,
    app: Router,
    shutdown: impl Future<Output = ()>,
) {
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        // One request per connection, so an idle one never holds a slot.
        .keep_alive(false);
    let service = TowerToHyperService::new(app);
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let connections = GracefulShutdown::new();
    let mut shutdown = pin!(shutdown);
    loop {
        let next = async {
            let permit = slots.clone().acquire_owned().await;
            (permit, listener.accept().await.0)
        };
        let (permit, io) = tokio::select! {
            biased;
            () = &mut shutdown => break,
            next = next => next,
        };
        let connection =
            connections.watch(http.serve_connection(TokioIo::new(io), service.clone()));
        tokio::spawn(async move {
            let _permit = permit;
            match tokio::time::timeout(CONNECTION_TIMEOUT, connection).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::debug!(%error, "web connection failed"),
                Err(_) => tracing::debug!("web connection timed out"),
            }
        });
    }
    drop(listener);
    if tokio::time::timeout(DRAIN_TIMEOUT, connections.shutdown())
        .await
        .is_err()
    {
        tracing::debug!("stopped with connections still open");
    }
}
