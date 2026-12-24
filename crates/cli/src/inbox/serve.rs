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

pub(super) const MAX_CONNECTIONS: usize = 64;
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(30);

/// Serves `app` until `shutdown` resolves and every accepted connection has ended.
///
/// These limits cover what the router cannot: a connection before its request is authenticated,
/// and the time spent writing the response.
pub(super) async fn serve(
    mut listener: impl Listener,
    app: Router,
    shutdown: impl Future<Output = ()>,
) {
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        // tailscaled reuses idle connections and cannot retry a POST, so closing an idle one
        // could race with a claim or reply and turn it into a 502.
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
                Ok(Err(error)) => tracing::debug!(%error, "inbox connection failed"),
                Err(_) => tracing::debug!("inbox connection timed out"),
            }
        });
    }
    drop(listener);
    connections.shutdown().await;
}
