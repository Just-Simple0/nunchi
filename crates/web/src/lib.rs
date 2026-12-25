//! The local web dashboard: a loopback-only HTTP server over the daemon's socket.
//!
//! It trusts neither other websites in the browser nor other users of this computer, and
//! everything an agent wrote is data that is only ever escaped (see `views`).

mod auth;
mod data;
mod guard;
mod send;
mod serve;
mod views;

#[cfg(test)]
mod tests;

use std::io::IsTerminal;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use nunchi_core::ipc::Client;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};

/// How long the daemon has to answer before a page says it did not. Shorter than the
/// connection deadline, so the answer still reaches the browser.
const ANSWER_WITHIN: Duration = Duration::from_secs(20);

pub(crate) struct App {
    client: Client,
    secrets: auth::Secrets,
    login: Mutex<auth::Login>,
    forms: Mutex<send::Forms>,
    answer_within: Duration,
}

impl App {
    /// The app and the one-time login code that opens it.
    fn new(
        client: Client,
        port: u16,
        answer_within: Duration,
    ) -> std::io::Result<(Arc<Self>, String)> {
        let code = auth::random()?;
        let app = Self {
            client,
            secrets: auth::Secrets::new(port)?,
            login: Mutex::new(auth::Login::new(code.clone(), tokio::time::Instant::now())),
            forms: Mutex::default(),
            answer_within,
        };
        Ok((Arc::new(app), code))
    }
}

fn router(app: Arc<App>) -> Router {
    guard::protect(views::routes(&app), app)
}

/// Serves the dashboard on `127.0.0.1:port` (0 for a free one) until SIGINT or SIGTERM. The
/// login address is only ever printed to an interactive terminal, so it cannot end up in a
/// log file.
pub async fn run(client: Client, port: u16) -> std::io::Result<()> {
    if !std::io::stdout().is_terminal() {
        return Err(std::io::Error::other(
            "run `nunchi web` in an interactive terminal; it prints a one-time login address",
        ));
    }
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let listener = bind(port).await?;
    let port = listener.local_addr()?.port();
    let (app, code) = App::new(client, port, ANSWER_WITHIN)?;
    println!(
        "nunchi web: 이 주소를 이 컴퓨터의 브라우저로 열어. 한 번만 쓸 수 있고 10분 뒤 만료돼."
    );
    println!("{}", login_url(port, &code));
    println!("끄려면 Ctrl-C.");
    serve::serve(listener, router(app), async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
    .await;
    Ok(())
}

/// The code rides in the fragment, which a browser never sends to any server.
fn login_url(port: u16, code: &str) -> String {
    format!("http://127.0.0.1:{port}/#{code}")
}

async fn bind(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
        .await
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::AddrInUse => std::io::Error::new(
                err.kind(),
                format!(
                    "port {port} is already in use; pick another with `--port`, or leave it out"
                ),
            ),
            _ => err,
        })
}
