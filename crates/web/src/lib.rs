//! The local web dashboard: a loopback-only HTTP server over the daemon's socket.
//!
//! It trusts neither other websites in the browser nor other users of this computer, and
//! everything an agent wrote is data that is only ever escaped (see `views`).

mod auth;
mod data;
mod guard;
mod lang;
pub use lang::Lang;
mod open;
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
    lang: Option<Lang>,
    client: Client,
    secrets: auth::Secrets,
    login: Mutex<auth::Login>,
    forms: Mutex<send::Forms>,
}

impl App {
    /// The app and the one-time login code that opens it.
    fn new(client: Client, port: u16, lang: Option<Lang>) -> std::io::Result<(Arc<Self>, String)> {
        let code = auth::random()?;
        let app = Self {
            lang,
            client,
            secrets: auth::Secrets::new(port)?,
            login: Mutex::new(auth::Login::new(code.clone(), tokio::time::Instant::now())),
            forms: Mutex::default(),
        };
        Ok((Arc::new(app), code))
    }
}

fn router(app: Arc<App>) -> Router {
    guard::protect(views::routes(&app), app)
}

pub struct Options {
    pub port: u16,
    pub lang: Option<Lang>,
    pub no_open: bool,
}

/// Serves the dashboard on `127.0.0.1:port` (0 for a free one) until SIGINT or SIGTERM. The
/// login address is only ever printed to an interactive terminal, so it cannot end up in a
/// log file.
pub async fn run(client: Client, options: Options) -> std::io::Result<()> {
    let Options {
        port,
        lang,
        no_open,
    } = options;
    let terminal = lang.unwrap_or_else(Lang::terminal);
    if !std::io::stdout().is_terminal() {
        return Err(std::io::Error::other(terminal.t(
            "일회용 로그인 주소가 나오니 터미널에서 `nunchi web`을 실행해.",
            "run `nunchi web` in an interactive terminal; it prints a one-time login address",
        )));
    }
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let listener = bind(port, terminal).await?;
    let port = listener.local_addr()?.port();
    let (app, code) = App::new(client, port, lang)?;
    let address = login_url(port, &code);
    println!(
        "{}",
        terminal.t(
            "nunchi web: 한 번만 쓸 수 있는 로그인 주소야. 10분 뒤 만료돼.",
            "nunchi web: This one-time login address expires in 10 minutes."
        )
    );
    println!("{address}");
    open::dashboard(no_open, terminal, address);
    println!("{}", terminal.t("끄려면 Ctrl-C.", "Press Ctrl-C to stop."));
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

async fn bind(port: u16, lang: Lang) -> std::io::Result<TcpListener> {
    TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
        .await
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::AddrInUse => std::io::Error::new(
                err.kind(),
                match lang {
                    Lang::Ko => format!(
                        "포트 {port}은 이미 사용 중이야. `--port`로 다른 포트를 고르거나 옵션을 빼."
                    ),
                    Lang::En => format!(
                        "port {port} is already in use; pick another with `--port`, or leave it out"
                    ),
                },
            ),
            _ => err,
        })
}
