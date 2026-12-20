mod token;

#[cfg(test)]
mod tests;

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::ensure;
use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, HOST, HeaderName};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::get};
use nunchi_core::ipc::Client;
use nunchi_providers::keychain::Keychain;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use token::Token;

const PING: &str = "/v1/ping";
const COUNT: &str = "/v1/inbox/count";

#[derive(clap::Subcommand)]
pub(super) enum Command {
    /// Store a new bearer token in Keychain and print it once
    Token {
        agent: String,
        /// Replace the existing token
        #[arg(long)]
        rotate: bool,
    },
    /// Serve one agent's inbox on 127.0.0.1
    Serve {
        agent: String,
        #[arg(long)]
        port: u16,
        /// Public hostname without scheme, port or path
        #[arg(long)]
        public_host: String,
    },
}

pub(super) async fn run(command: Command, client: Client) -> anyhow::Result<()> {
    match command {
        Command::Token { agent, rotate } => {
            let token = Token::new(agent, Arc::new(Keychain))?;
            let value = spawn_blocking(move || token.issue(rotate)).await??;
            println!("{value}");
        }
        Command::Serve {
            agent,
            port,
            public_host,
        } => {
            ensure!(
                !public_host.is_empty()
                    && public_host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')),
                "expected --public-host without scheme, port or path"
            );
            let token = Token::new(agent, Arc::new(Keychain))?;
            let app = router(token, public_host, client).await?;
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
            let shutdown = super::shutdown_signal()?;
            tracing::info!(addr = %listener.local_addr()?, "nunchi inbox listening");
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown)
                .await?;
        }
    }
    Ok(())
}

struct Inbox {
    token: Token,
    public_host: String,
    client: Client,
    lookups: Arc<Semaphore>,
}

async fn router(token: Token, public_host: String, client: Client) -> anyhow::Result<Router> {
    let token = spawn_blocking(move || {
        token.load()?;
        Ok::<_, anyhow::Error>(token)
    })
    .await??;
    let inbox = Arc::new(Inbox {
        token,
        public_host,
        client,
        lookups: Arc::new(Semaphore::new(4)),
    });
    Ok(Router::new()
        .route(PING, get(async || Json(json!({"ok": true}))))
        .route(COUNT, get(count))
        .fallback(async || StatusCode::NOT_FOUND)
        .layer(from_fn_with_state(inbox.clone(), guard))
        .with_state(inbox))
}

async fn count(State(inbox): State<Arc<Inbox>>) -> Response {
    let query = inbox.client.submitted_count(&inbox.token.agent);
    match timeout(Duration::from_secs(5), query).await {
        Ok(Ok(n)) => Json(json!({"count": n})).into_response(),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "daemon unavailable"})),
        )
            .into_response(),
    }
}

fn single(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn allowed(host: &str, public: &str) -> bool {
    if host == public || host.strip_suffix(":443") == Some(public) {
        return true;
    }
    ["127.0.0.1", "localhost", "[::1]"].iter().any(|local| {
        host == *local
            || host
                .strip_prefix(local)
                .and_then(|rest| rest.strip_prefix(':'))
                .is_some_and(|port| {
                    port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
                })
    })
}

impl Inbox {
    async fn authenticate(self: Arc<Self>, headers: &HeaderMap) -> Result<(), StatusCode> {
        let candidate = single(headers, AUTHORIZATION)
            .and_then(|v| v.strip_prefix("Bearer "))
            .filter(|v| v.len() == 43)
            .ok_or(StatusCode::UNAUTHORIZED)?
            .to_owned();
        // Re-read on each call so rotation takes effect without restarting. Bound
        // the number of security processes even if a client disconnects mid-read.
        let permit = self
            .lookups
            .clone()
            .try_acquire_owned()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        match spawn_blocking(move || {
            let _permit = permit;
            self.token.matches(&candidate)
        })
        .await
        {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => Err(StatusCode::UNAUTHORIZED),
            _ => Err(StatusCode::SERVICE_UNAVAILABLE),
        }
    }
}

async fn guard(State(inbox): State<Arc<Inbox>>, request: Request, next: Next) -> Response {
    let path = match request.uri().path() {
        PING => PING,
        COUNT => COUNT,
        _ => "<unknown>",
    };
    let method = request.method().clone();
    let headers = request.headers();
    let auth = if !single(headers, HOST).is_some_and(|host| allowed(host, &inbox.public_host)) {
        Err(StatusCode::MISDIRECTED_REQUEST)
    } else {
        inbox.authenticate(headers).await
    };
    let response = match auth {
        Err(status) => status.into_response(),
        Ok(()) if method != Method::GET && path != "<unknown>" => {
            StatusCode::METHOD_NOT_ALLOWED.into_response()
        }
        Ok(()) => next.run(request).await,
    };
    let method = match method {
        Method::GET
        | Method::HEAD
        | Method::POST
        | Method::PUT
        | Method::PATCH
        | Method::DELETE
        | Method::OPTIONS
        | Method::CONNECT
        | Method::TRACE => method.as_str(),
        _ => "<unknown>",
    };
    tracing::info!(
        method,
        path,
        status = response.status().as_u16(),
        auth = auth.is_ok(),
        "inbox request"
    );
    response
}
