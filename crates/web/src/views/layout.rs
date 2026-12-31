//! The page shell, navigation, login and static files.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use maud::{DOCTYPE, Html, html};
use nunchi_core::model::{AgentInfo, Route};
use nunchi_core::request::{RequestQuery, RequestState};
use nunchi_core::room::RoomQuery;
use serde::Deserialize;

use super::{UNREAD, bind, command, query_value};
use crate::data::{self, Unavailable};
use crate::{App, Lang};
use axum::Extension;

/// htmx without eval, inline styles, scripts in fragments or a history cache.
const HTMX_CONFIG: &str = r#"{"allowEval":false,"allowScriptTags":false,"includeIndicatorStyles":false,"selfRequestsOnly":true,"historyCacheSize":0}"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Section<'a> {
    Chat,
    Agent(&'a str),
    /// The room with this id.
    Room(&'a str),
    Rooms,
    NewRoom,
    Tasks,
    Approvals,
    Requests,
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

    pub fn is_off(&self, id: &str) -> bool {
        self.routes
            .iter()
            .any(|route| route.agent == id && route.disabled.is_some())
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
pub(super) async fn shell(
    lang: Lang,
    app: &App,
    section: Section<'_>,
    title: &str,
    body: Html,
) -> Html {
    let navigation = navigation(lang, app, section).await;
    frame(lang, app, section, title, navigation, body)
}

/// What the frame of a page reads from the daemon.
pub(super) async fn navigation(lang: Lang, app: &App, section: Section<'_>) -> Html {
    nav(lang, app, section).await.markup
}

pub(super) fn frame(
    lang: Lang,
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
        Section::Room(id) => (
            "room",
            format!("{base}/part/nav?at=room&room={}", query_value(id)),
        ),
        Section::Rooms => ("rooms", format!("{base}/part/nav?at=rooms")),
        Section::NewRoom => ("new-room", format!("{base}/part/nav?at=new-room")),
        Section::Tasks => ("tasks", format!("{base}/part/nav?at=tasks")),
        Section::Approvals => ("approvals", format!("{base}/part/nav?at=approvals")),
        Section::Requests => ("requests", format!("{base}/part/nav?at=requests")),
        Section::Search => ("search", format!("{base}/part/nav?at=search")),
    };
    html! {
        (DOCTYPE)
        html lang=(lang.code()) {
            (head(title))
            body data-section=(selected) {
                a class="skip" href="#main" { (lang.t("본문으로 건너뛰기", "Skip to content")) }
                nav aria-label=(lang.t("메뉴", "Menu")) data-poll hx-get=(nav_url) hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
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

fn count(lang: Lang, result: Result<(usize, bool), &Unavailable>) -> Html {
    html! {
        @match result {
            Ok((n, more)) => @if n > 0 {
                span class="count" {
                    (n) @if more { "+" }
                    span class="sr" { (lang.t("건 대기", " pending")) }
                }
            },
            Err(Unavailable::NotRunning) => {},
            Err(_) => span class="count" { "?" span class="sr" { (lang.t(" 대기 건수를 못 읽었어", " Pending count unavailable")) } },
        }
    }
}

#[derive(Default)]
pub(super) struct Menu {
    pub markup: Html,
    pub agents: Vec<AgentInfo>,
    unread: Option<&'static str>,
}

/// Keep the same directory for notices on the page as for the menu.
pub(super) async fn nav(lang: Lang, app: &App, section: Section<'_>) -> Menu {
    let base = &app.secrets.base;
    let agents = Agents::read(app).await;
    let waiting = data::approvals(&app.client, false, None).await;
    let rooms = data::rooms(&app.client, RoomQuery::default()).await;
    // An older daemon can still refresh the rest of the menu.
    let requests = app
        .client
        .agent_requests(RequestQuery {
            id: None,
            state: Some(RequestState::Pending),
        })
        .await
        .map_err(Unavailable::from);
    let current = |here: bool| here.then_some("page");
    let failed = agents
        .as_ref()
        .err()
        .or(waiting.as_ref().err())
        .or(rooms.as_ref().err());
    let unread = failed.map(|why| match why {
        Unavailable::NotRunning => "off",
        _ => "true",
    });
    let markup = html! {
        a class="brand" id="nav-home" href={ (base) "/chat" } { "nunchi" }
        ul {
            li { a id="nav-chat" href={ (base) "/chat" } aria-current=[current(section == Section::Chat)] { (lang.t("전체 채팅", "Chat")) } }
            li { a id="nav-tasks" href={ (base) "/tasks?filter=now" } aria-current=[current(section == Section::Tasks)] { (lang.t("작업", "Tasks")) } }
            li { a id="nav-approvals" href={ (base) "/approvals" } aria-current=[current(section == Section::Approvals)] {
                (lang.t("승인함", "Approvals"))
                (count(lang, waiting.as_ref().map(|p| (p.list.len(), p.partial))))
            } }
            li { a id="nav-requests" href={ (base) "/requests" } aria-current=[current(section == Section::Requests)] {
                (lang.t("부탁", "Requests"))
                (count(lang, requests.as_ref().map(|r| (r.page.requests.len(), r.page.more))))
            } }
            li { a id="nav-search" href={ (base) "/search" } aria-current=[current(section == Section::Search)] { (lang.t("검색", "Search")) } }
        }
        p class="nav-label" { (lang.t("방", "Rooms")) }
        div class="nav-rooms" {
            ul {
                li { a id="nav-new-room" href={ (base) "/room/new" } aria-current=[current(section == Section::NewRoom)] { (lang.t("새 방", "New room")) } }
                li { a id="nav-rooms" href={ (base) "/rooms" } aria-current=[current(section == Section::Rooms)] { (lang.t("모든 방", "All rooms")) } }
            }
            @match &rooms {
                // Many rooms scroll here instead of pushing the rest of the menu away.
                Ok(rooms) => @if !rooms.rooms.is_empty() {
                    ul class="scroll" data-keep-scroll {
                        @for room in &rooms.rooms {
                            li { a id={ "nav-room-" (room.id) } href={ (base) "/room?id=" (query_value(&room.id)) }
                                aria-current=[current(section == Section::Room(&room.id))] {
                                span class="name" { (room.name) }
                                @if room.relay.automatic { span class="badge" { (lang.t("자동", "Auto")) } }
                            } }
                        }
                    }
                },
                Err(_) => p class="nav-note" { (lang.bound("방 목록을 못 읽었어", "Room list unavailable")) },
            }
        }
        p class="nav-label" { (lang.t("비서", "Assistants")) }
        @match &agents {
            Ok(agents) => ul {
                @for agent in &agents.list {
                    li { a id={ "nav-agent-" (query_value(&agent.id)) } href={ (base) "/chat?agent=" (query_value(&agent.id)) }
                        aria-current=[current(section == Section::Agent(&agent.id))] {
                        span class="name" { (agent.id) }
                        @if agents.is_off(&agent.id) {
                            span class="badge failed" { (lang.t("꺼짐", "Off")) }
                        }
                    } }
                }
            },
            // The page body says why and what to do.
            Err(_) => p class="nav-note" { (lang.bound("비서 목록을 못 읽었어", "Assistant list unavailable")) },
        }
    };
    Menu {
        markup,
        unread,
        agents: agents.map(|a| a.list).unwrap_or_default(),
    }
}

#[derive(Deserialize)]
pub(crate) struct NavQuery {
    at: String,
    agent: Option<String>,
    room: Option<String>,
}

pub(crate) async fn nav_part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<NavQuery>,
) -> Response {
    let section = match query.at.as_str() {
        "agent" => query.agent.as_deref().map_or(Section::Chat, Section::Agent),
        "room" => query.room.as_deref().map_or(Section::Rooms, Section::Room),
        "rooms" => Section::Rooms,
        "new-room" => Section::NewRoom,
        "tasks" => Section::Tasks,
        "approvals" => Section::Approvals,
        "requests" => Section::Requests,
        "search" => Section::Search,
        _ => Section::Chat,
    };
    let menu = nav(lang, &app, section).await;
    match menu.unread {
        Some(how) => ([(UNREAD, how)], menu.markup).into_response(),
        None => menu.markup.into_response(),
    }
}

pub(crate) async fn login_page(Extension(lang): Extension<Lang>) -> Html {
    let title = lang.t("로그인", "Sign in");
    html! {
        (DOCTYPE)
        html lang=(lang.code()) {
            (head(title))
            body class="login" {
                main {
                    h1 { (title) }
                    // The script shows the one that applies.
                    div role="status" {
                        p data-login="start" {
                            @match lang {
                                Lang::Ko => { "터미널에서 " (command("nunchi web")) "이 알려 준 주소를 열어." },
                                Lang::En => { "Open the address that " (command("nunchi web")) " printed in your terminal." },
                            }
                        }
                        p data-login="spent" hidden {
                            @match lang {
                                Lang::Ko => { "이 주소는 이미 썼거나 만료됐어. 터미널에서 " (command("Ctrl-C")) "로 끄고 "
                                    (command("nunchi web --no-open")) (bind("을 실행한 뒤 새 주소를 여기서 열어.")) },
                                Lang::En => { "This address has already been used or has expired. Press " (command("Ctrl-C")) " in the terminal, run "
                                    (command("nunchi web --no-open")) ", then open the new address here." },
                            }
                        }
                        p data-login="unreachable" hidden { (lang.bound("대시보드 서버에 연결할 수 없어.", "Cannot connect to the dashboard server.")) }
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
