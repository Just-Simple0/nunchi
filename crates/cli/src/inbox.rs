mod api;
mod auth;
mod mcp;
mod refusals;
mod requests;
mod serve;
pub(crate) mod token;

#[cfg(test)]
mod tests;

use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use auth::Auth;
use axum::extract::{DefaultBodyLimit, MatchedPath, Request, State};
use axum::http::header::{AUTHORIZATION, HOST, HeaderName};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::{
    Json, Router,
    routing::{get, post, post_service},
};
use nunchi_core::config::Config;
use nunchi_core::inbox::{Action, Outcome};
use nunchi_core::ipc::Client;
use nunchi_core::model::TaskState;
use nunchi_providers::inbox::{FrontEnd, Settings};
use nunchi_providers::keychain::SecretStore;
use refusals::Refusals;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;

use crate::launchd::{Instance, Job};
use token::Token;

const PING: &str = "/v1/ping";
const COUNT: &str = "/v1/inbox/count";
const BOOTSTRAP: &str = "/v1/bootstrap/{code}";
const LEASE: &str = "x-nunchi-lease";
const MAX_IN_FLIGHT: usize = 8;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const DAEMON_TIMEOUT: Duration = Duration::from_secs(5);
const CLAIM_BODY_LIMIT: usize = 1024;
const ROUTE_OFF: &str = "the route is off; no task was claimed";
const PROGRESS_LIMIT: &str = "no more progress replies accepted for this task; the lease was not extended. Send the final answer with final=true before the lease expires";
const KEY_REUSED: &str = "the reply was not recorded: this idempotency_key was already used for the other kind of reply (progress or final); send it again with a new idempotency_key and the same lease. If the lease is refused as not current, claim the task again and send the answer you already have without repeating the work; stop if the claim is refused too";

#[derive(clap::Subcommand)]
pub(super) enum Command {
    /// Store a new bearer token in Keychain and print it once
    Token {
        /// The inbox agent's name in config.toml
        agent: String,
        /// Replace the existing token
        #[arg(long)]
        rotate: bool,
        /// Print only a single-use ten-minute retrieval path
        #[arg(long)]
        bootstrap: bool,
    },
    /// Serve one agent's inbox on 127.0.0.1
    Serve {
        /// The inbox agent's name in config.toml
        agent: String,
        /// Run as a launchd job: adopt its socket and log to a file
        #[arg(long, hide = true)]
        launchd: bool,
    },
}

fn settings(agent: &str, config: &Config) -> anyhow::Result<Settings> {
    let section = config
        .agents
        .get(agent)
        .with_context(|| format!("missing inbox agent `{agent}` in config.toml"))?;
    Ok(Settings::parse(agent, section)?)
}

/// The port `serve` would listen on, once the agent has everything `serve` needs to start.
pub(super) fn ready_port(
    agent: &str,
    config: &Config,
    home: &Path,
    store: Arc<dyn SecretStore>,
) -> anyhow::Result<u16> {
    let port = settings(agent, config)?.listen_port;
    Token::in_home(agent.to_owned(), home, store)?.load()?;
    Ok(port)
}

pub(super) async fn run(command: Command, client: Client) -> anyhow::Result<()> {
    let home = nunchi_core::home_dir()?;
    match command {
        Command::Token {
            agent,
            rotate,
            bootstrap,
        } => {
            let token = Token::for_home(agent, &home)?;
            let value = spawn_blocking(move || token.issue(rotate, bootstrap)).await??;
            println!("{value}");
        }
        Command::Serve { agent, launchd } => {
            let settings = settings(&agent, &Config::load(&home)?)?;
            let port = settings.listen_port;
            // Before the router: reading the token spawns `security`, which must not inherit it.
            let listener = listener(launchd, port).await?;
            let token = Token::for_home(agent.clone(), &home)?;
            let app = router(token, settings, client).await?;
            let shutdown = super::shutdown_signal()?;
            if launchd {
                Instance::record(&Job::Inbox(agent), &home)?;
            }
            tracing::info!(addr = %listener.local_addr()?, "nunchi inbox listening");
            serve::serve(listener, app, shutdown).await;
        }
    }
    Ok(())
}

/// The socket to serve on. A launchd job never binds the port itself: when the handover fails,
/// another process may hold the port, and binding would hide that.
async fn listener(launchd: bool, port: u16) -> anyhow::Result<TcpListener> {
    if launchd {
        return Ok(TcpListener::from_std(crate::launchd::listener(port)?)?);
    }
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?)
}

struct Inbox {
    agent: String,
    auth: Auth,
    slots: Semaphore,
    refusals: Refusals,
    settings: Settings,
    client: Client,
}

impl Inbox {
    /// Returns `None` when the daemon gave no usable answer in time. Both front ends come
    /// through here, so a malformed task id is missing without asking the daemon.
    async fn call(&self, action: Action) -> Option<Outcome> {
        if !action.has_valid_id() {
            return Some(Outcome::Missing);
        }
        let query = self.client.inbox(&self.agent, action);
        tokio::time::timeout(DAEMON_TIMEOUT, query).await.ok()?.ok()
    }
}

/// What nunchi itself tells the agent about a task: where it came from and what needs approval.
/// `requester` is the agent whose request the owner confirmed, if the task came from one.
fn notice(approval: &str, requester: Option<&str>, state: TaskState, claims: u32) -> String {
    let asked = requester.map_or_else(String::new, |id| {
        format!(
            "\n다른 비서(nunchi 설정에 적힌 ID: {id})가 부탁한 일입니다. 사용자는 이 부탁을 전달하는 것만 확인했습니다. 결제, 메시지 발송, 통화, 예약, 삭제는 실행 전에 반드시 사용자에게 직접 확인받으세요."
        )
    });
    // While a task waits in the queue, every claim it has is an earlier delivery.
    let warning = if claims >= 2 || (claims == 1 && state == TaskState::Submitted) {
        "\n이전에 수령한 작업입니다. 통화·메시지 발송·예약·결제 내역을 먼저 확인하고 이미 처리한 일은 반복하지 마세요."
    } else {
        ""
    };
    format!("다른 에이전트가 nunchi를 통해 위임한 작업입니다. {approval}{asked}{warning}")
}

async fn router(token: Token, settings: Settings, client: Client) -> anyhow::Result<Router> {
    let inbox = Arc::new(Inbox {
        agent: token.agent.clone(),
        auth: Auth::new(token).await?,
        slots: Semaphore::new(MAX_IN_FLIGHT),
        refusals: Refusals::default(),
        settings,
        client,
    });
    let routes = match inbox.settings.front_end {
        FrontEnd::Rest => rest_routes(inbox.settings.policy.reply_body_limit()),
        FrontEnd::Mcp { path } => {
            Router::new().route(path, post_service(mcp::service(inbox.clone())))
        }
    };
    Ok(routes
        .fallback(async || StatusCode::NOT_FOUND)
        .layer(from_fn_with_state(inbox.clone(), guard))
        .with_state(inbox))
}

fn rest_routes(reply_limit: usize) -> Router<Arc<Inbox>> {
    Router::new()
        .route(PING, get(async || Json(json!({"ok": true}))))
        .route(COUNT, get(api::count))
        .route("/v1/inbox", get(api::list))
        .route("/v1/tasks/{id}", get(api::task))
        .route(
            "/v1/tasks/{id}/claim",
            post(api::claim).layer(DefaultBodyLimit::max(CLAIM_BODY_LIMIT)),
        )
        .route(
            "/v1/tasks/{id}/reply",
            post(api::reply).layer(DefaultBodyLimit::max(reply_limit)),
        )
        .route(
            "/v1/requests",
            get(api::requests)
                .post(api::file_request)
                .layer(DefaultBodyLimit::max(requests::BODY_LIMIT)),
        )
        .route("/v1/requests/{id}", get(api::request))
        .route(BOOTSTRAP, get(api::bootstrap))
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

async fn guard(State(inbox): State<Arc<Inbox>>, request: Request, next: Next) -> Response {
    let route = request.extensions().get::<MatchedPath>().cloned();
    let path = route.as_ref().map_or("<unknown>", MatchedPath::as_str);
    let method = request.method().clone();
    let headers = request.headers();
    let auth = if !single(headers, HOST)
        .is_some_and(|host| allowed(&host.to_ascii_lowercase(), &inbox.settings.public_host))
    {
        Err(StatusCode::MISDIRECTED_REQUEST)
    } else if path == BOOTSTRAP {
        Ok(())
    } else {
        inbox
            .auth
            .bearer(single(headers, AUTHORIZATION).and_then(|v| v.strip_prefix("Bearer ")))
            .await
    };
    let response = match auth {
        Err(status) => status.into_response(),
        Ok(()) if method == Method::HEAD && route.is_some() => {
            StatusCode::METHOD_NOT_ALLOWED.into_response()
        }
        Ok(()) if path == BOOTSTRAP => next.run(request).await,
        Ok(()) => match inbox.slots.try_acquire() {
            Ok(_permit) => tokio::time::timeout(REQUEST_TIMEOUT, next.run(request))
                .await
                .unwrap_or_else(|_| StatusCode::REQUEST_TIMEOUT.into_response()),
            Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        },
    };
    let status = response.status();
    if auth.is_err() || (path == BOOTSTRAP && !status.is_success()) {
        inbox.refusals.count(path, status);
        return response;
    }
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
    tracing::info!(method, path, status = status.as_u16(), "inbox request");
    response
}
