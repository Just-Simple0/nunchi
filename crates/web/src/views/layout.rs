//! The page shell, navigation, login and static files.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use maud::{DOCTYPE, Html, html};
use nunchi_core::model::{AgentInfo, Route};
use serde::Deserialize;

use super::{UNREAD, bind, command, query_value};
use crate::App;
use crate::data::{self, Unavailable};

/// htmx without eval, inline styles, scripts in fragments or a history cache.
const HTMX_CONFIG: &str = r#"{"allowEval":false,"allowScriptTags":false,"includeIndicatorStyles":false,"selfRequestsOnly":true,"historyCacheSize":0}"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Section<'a> {
    Chat,
    Agent(&'a str),
    Tasks,
    Approvals,
    Search,
}

pub(super) struct Agents {
    pub list: Vec<AgentInfo>,
    pub routes: Vec<Route>,
}

impl Agents {
    pub async fn read(app: &App) -> Result<Self, Unavailable> {
        Ok(Self {
            list: app.client.agents().await?,
            routes: app.client.routes().await?,
        })
    }
}

pub(super) fn head(title: &str) -> Html {
    html! {
        head {
            meta charset="utf-8";
            meta name="viewport" content="width=device-width, initial-scale=1";
            meta name="color-scheme" content="light dark";
            title { (title) " · nunchi" }
            link rel="icon" href="/favicon.svg" type="image/svg+xml";
            link rel="stylesheet" href="/app.css";
        }
    }
}

/// A full page: navigation, the title and `body`.
pub(super) async fn shell(app: &App, section: Section<'_>, title: &str, body: Html) -> Html {
    let navigation = navigation(app, section).await;
    frame(app, section, title, navigation, body)
}

/// What the frame of a page reads from the daemon.
pub(super) async fn navigation(app: &App, section: Section<'_>) -> Html {
    nav(app, section).await.0
}

pub(super) fn frame(
    app: &App,
    section: Section<'_>,
    title: &str,
    navigation: Html,
    body: Html,
) -> Html {
    let base = &app.secrets.base;
    let (selected, nav_url) = match section {
        Section::Chat => ("chat", format!("{base}/part/nav?at=chat")),
        Section::Agent(id) => (
            "agent",
            format!("{base}/part/nav?at=agent&agent={}", query_value(id)),
        ),
        Section::Tasks => ("tasks", format!("{base}/part/nav?at=tasks")),
        Section::Approvals => ("approvals", format!("{base}/part/nav?at=approvals")),
        Section::Search => ("search", format!("{base}/part/nav?at=search")),
    };
    html! {
        (DOCTYPE)
        html lang="ko" {
            (head(title))
            body data-section=(selected) {
                a class="skip" href="#main" { "본문으로 건너뛰기" }
                nav aria-label="메뉴" data-poll hx-get=(nav_url) hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
                    (navigation)
                }
                main id="main" tabindex="-1" {
                    h1 { (title) }
                    div id="connection" class="notice error" role="alert" hidden {}
                    (body)
                }
                meta name="htmx-config" content=(HTMX_CONFIG);
                script src={ (base) "/htmx.js" } defer {}
                script src={ (base) "/app.js" } defer {}
            }
        }
    }
}

/// The navigation, and how reading it went if that failed: "off" when the daemon is off.
async fn nav(app: &App, section: Section<'_>) -> (Html, Option<&'static str>) {
    let base = &app.secrets.base;
    let agents = Agents::read(app).await;
    let waiting = data::approvals(&app.client, false, None).await;
    let current = |here: bool| here.then_some("page");
    let failed = agents.as_ref().err().or(waiting.as_ref().err());
    let unread = failed.map(|why| match why {
        Unavailable::NotRunning => "off",
        _ => "true",
    });
    let markup = html! {
        a class="brand" id="nav-home" href={ (base) "/chat" } { "nunchi" }
        ul {
            li { a id="nav-chat" href={ (base) "/chat" } aria-current=[current(section == Section::Chat)] { "전체 채팅" } }
            li { a id="nav-tasks" href={ (base) "/tasks" } aria-current=[current(section == Section::Tasks)] { "작업" } }
            li { a id="nav-approvals" href={ (base) "/approvals" } aria-current=[current(section == Section::Approvals)] {
                "승인함"
                @match &waiting {
                    Ok(waiting) => @if !waiting.list.is_empty() {
                        span class="count" {
                            (waiting.list.len()) @if waiting.partial { "+" }
                            span class="sr" { "건 대기" }
                        }
                    },
                    // The page body says that the daemon is off.
                    Err(Unavailable::NotRunning) => {},
                    Err(_) => span class="count" { "?" span class="sr" { " 대기 건수를 못 읽었어" } },
                }
            } }
            li { a id="nav-search" href={ (base) "/search" } aria-current=[current(section == Section::Search)] { "검색" } }
        }
        p class="nav-label" { "비서" }
        @match &agents {
            Ok(agents) => ul {
                @for agent in &agents.list {
                    li { a id={ "nav-agent-" (query_value(&agent.id)) } href={ (base) "/chat?agent=" (query_value(&agent.id)) }
                        aria-current=[current(section == Section::Agent(&agent.id))] {
                        span class="name" { (agent.id) }
                        @if agents.routes.iter().any(|r| r.agent == agent.id && r.disabled.is_some()) {
                            span class="badge failed" { "꺼짐" }
                        }
                    } }
                }
            },
            // The page body says why and what to do.
            Err(_) => p class="nav-note" { (bind("비서 목록을 못 읽었어")) },
        }
    };
    (markup, unread)
}

#[derive(Deserialize)]
pub(crate) struct NavQuery {
    at: String,
    agent: Option<String>,
}

pub(crate) async fn nav_part(
    State(app): State<Arc<App>>,
    Query(query): Query<NavQuery>,
) -> Response {
    let section = match (query.at.as_str(), query.agent.as_deref()) {
        ("agent", Some(agent)) => Section::Agent(agent),
        ("tasks", _) => Section::Tasks,
        ("approvals", _) => Section::Approvals,
        ("search", _) => Section::Search,
        _ => Section::Chat,
    };
    match nav(&app, section).await {
        (markup, Some(how)) => ([(UNREAD, how)], markup).into_response(),
        (markup, None) => markup.into_response(),
    }
}

pub(crate) async fn login_page() -> Html {
    html! {
        (DOCTYPE)
        html lang="ko" {
            (head("로그인"))
            body class="login" {
                main {
                    h1 { "로그인" }
                    // The script shows the one that applies.
                    div role="status" {
                        p data-login="start" { "터미널에서 " (command("nunchi web")) "이 알려 준 주소를 열어." }
                        p data-login="spent" hidden {
                            (bind("이 주소는 이미 썼거나 만료됐어. ")) (command("nunchi web"))
                            (bind("을 다시 켜면 새 주소가 나와."))
                        }
                        p data-login="unreachable" hidden { (bind("대시보드 서버에 연결할 수 없어.")) }
                    }
                    script src="/login.js" defer {}
                }
            }
        }
    }
}

/// Exchanges the one-time code for the session cookie and says where the dashboard is.
pub(crate) async fn login(State(app): State<Arc<App>>, code: String) -> Response {
    let redeemed = app
        .login
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .redeem(&code, tokio::time::Instant::now());
    let secrets = &app.secrets;
    if !redeemed {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    (
        [(
            header::SET_COOKIE,
            format!(
                "{}={}; HttpOnly; SameSite=Strict; Path={}",
                secrets.cookie, secrets.session, secrets.base
            ),
        )],
        secrets.base.clone(),
    )
        .into_response()
}

fn file(kind: &'static str, body: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, kind)], body)
}

const JAVASCRIPT: &str = "text/javascript; charset=utf-8";

pub(crate) async fn app_js() -> impl IntoResponse {
    file(JAVASCRIPT, include_str!("../assets/app.js"))
}

pub(crate) async fn htmx_js() -> impl IntoResponse {
    file(JAVASCRIPT, include_str!("../assets/htmx.min.js"))
}

pub(crate) async fn login_js() -> impl IntoResponse {
    file(JAVASCRIPT, include_str!("../assets/login.js"))
}

pub(crate) async fn app_css() -> impl IntoResponse {
    file("text/css; charset=utf-8", include_str!("../assets/app.css"))
}

pub(crate) async fn favicon() -> impl IntoResponse {
    file("image/svg+xml", include_str!("../assets/favicon.svg"))
}
