//! The combined chat, the chat with one agent and the chat of one room, built from ledger
//! events. Approval events are never read here: they can hold one-time codes.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use nunchi_core::model::{
    AgentInfo, Delivery, Event, EventKind, HistoryQuery, Route, TaskQuery, TaskSummary,
};
use nunchi_core::room::{Room, RoomRef};
use nunchi_core::text::reveal;
use serde::Deserialize;

use super::composer::{self, To};
use super::layout::{Agents, Section, frame, navigation};
use super::rooms;
use super::{
    IdQuery, bind, empty, failure, fragment, maybe_handled_warning, pass, query_value, recorded,
    state_badge, time, transport_label, unavailable,
};
use crate::data::{self, Unavailable};
use crate::send::{Press, issue_shown};
use crate::{App, Lang};
use axum::Extension;

/// Newest events shown; older ones are reached through search and the task list.
const EVENTS: u32 = 100;

#[derive(Deserialize)]
pub(crate) struct ChatQuery {
    agent: Option<String>,
}

/// Whose messages a chat shows.
#[derive(Clone, Copy)]
enum Scope<'a> {
    All,
    Agent(&'a str),
    Room(&'a Room),
}

struct Chat {
    agents: Agents,
    events: Vec<Event>,
    tasks: Vec<TaskSummary>,
}

async fn read(app: &App, scope: Scope<'_>) -> Result<Chat, Unavailable> {
    let (agent, room_id) = match scope {
        Scope::All => (None, None),
        Scope::Agent(id) => (Some(id.to_owned()), None),
        Scope::Room(room) => (None, Some(room.id.clone())),
    };
    let agents = Agents::read(app).await?;
    let events = data::history(
        &app.client,
        HistoryQuery {
            agent: agent.clone(),
            limit: EVENTS,
            exclude_kinds: vec![EventKind::Approval, EventKind::ApprovalResolved],
            room_id: room_id.clone(),
            ..Default::default()
        },
    )
    .await?;
    let tasks = data::tasks(
        &app.client,
        TaskQuery {
            agent,
            room_id,
            limit: 200,
            ..Default::default()
        },
    )
    .await?
    .tasks;
    Ok(Chat {
        agents,
        events,
        tasks,
    })
}

pub(crate) async fn page(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<ChatQuery>,
) -> Response {
    let agent = query.agent.as_deref();
    let filter = agent.map_or_else(String::new, |id| format!("?agent={}", query_value(id)));
    let agents = app.client.agents().await.ok();
    let log = log(lang, &app, agent.map_or(Scope::All, Scope::Agent)).await;
    let conversation = Conversation {
        section: agent.map_or(Section::Chat, Section::Agent),
        title: agent.unwrap_or(lang.t("전체 채팅", "All chats")),
        part: format!("/part/chat{filter}"),
        to: agent.map_or(To::Any, To::Agent),
        agents,
    };
    conversation.show(lang, &app, log).await
}

pub(crate) async fn room_page(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
) -> Response {
    let found = data::room(&app.client, &query.id).await;
    let part = format!("/part/room?id={}", query_value(&query.id));
    let (room, log) = match found {
        Ok(Some(room)) => {
            let log = log(lang, &app, Scope::Room(&room)).await;
            if room.archived_ms.is_some() {
                return rooms::forms::archived_page(
                    lang,
                    &app,
                    &room,
                    live(lang, &app, &part, log),
                )
                .await;
            }
            (Some(room), log)
        }
        Ok(None) => return rooms::missing_page(lang, &app).await,
        Err(why) => (None, Err(why)),
    };
    // An unread room has no known agents: the form opens once the daemon answers.
    let agents = match &room {
        Some(room) => app
            .client
            .agents()
            .await
            .ok()
            .map(|list| rooms::members(list, room)),
        None => None,
    };
    let conversation = Conversation {
        section: Section::Room(&query.id),
        title: room
            .as_ref()
            .map_or(lang.t("방", "Room"), |room| &room.name),
        part,
        to: match &room {
            Some(room) if room.relay.automatic => To::Relay(room),
            _ => To::Room(&query.id),
        },
        agents,
    };
    conversation.show(lang, &app, log).await
}

/// The polled part of a chat.
fn live(lang: Lang, app: &App, part: &str, log: Result<Html, Unavailable>) -> Html {
    html! {
        div id="live" class="log" data-poll data-stick data-read[log.is_ok()]
            hx-get={ (app.secrets.base) (part) } hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
            (log.unwrap_or_else(|why| unavailable(lang, &why)))
        }
    }
}

/// A page with a chat and the form that adds to it.
struct Conversation<'a> {
    section: Section<'a>,
    title: &'a str,
    /// Where the polled part is read from.
    part: String,
    to: To<'a>,
    agents: Option<Vec<AgentInfo>>,
}

impl Conversation<'_> {
    async fn show(self, lang: Lang, app: &App, log: Result<Html, Unavailable>) -> Response {
        let navigation = navigation(lang, app, self.section).await;
        // Only now that the daemon has answered everything: a page that keeps asking a silent
        // daemon must not push out the forms this server still has to recognise.
        let press = match self.to {
            To::Relay(room) => Press::automatic(room, lang),
            To::Any | To::Agent(_) | To::Room(_) => Press::default(),
        };
        let form = issue_shown(app, &press);
        let Ok(form) = form else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let body = html! {
            (live(lang, app, &self.part, log))
            (composer::form(lang, &app.secrets, self.to, &form, self.agents.as_deref()))
        };
        frame(lang, app, self.section, self.title, navigation, body).into_response()
    }
}

pub(crate) async fn part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<ChatQuery>,
) -> Response {
    let scope = query.agent.as_deref().map_or(Scope::All, Scope::Agent);
    fragment(lang, log(lang, &app, scope).await)
}

pub(crate) async fn room_part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
) -> Response {
    let log = match data::room(&app.client, &query.id).await {
        Ok(Some(room)) => log(lang, &app, Scope::Room(&room)).await,
        Ok(None) => Ok(rooms::missing(lang, &app.secrets.base)),
        Err(why) => Err(why),
    };
    fragment(lang, log)
}

async fn log(lang: Lang, app: &App, scope: Scope<'_>) -> Result<Html, Unavailable> {
    let chat = read(app, scope).await?;
    let base = &app.secrets.base;
    let tasks: HashMap<&str, &TaskSummary> = chat
        .tasks
        .iter()
        .map(|task| (task.id.as_str(), task))
        .collect();
    // Newest first from the daemon; a conversation reads oldest first.
    let open: Vec<&TaskSummary> = chat
        .tasks
        .iter()
        .rev()
        .filter(|task| !task.state.is_terminal())
        .collect();
    Ok(html! {
        @match scope {
            Scope::Agent(id) => (status(lang, &chat.agents, id)),
            Scope::All => @for route in chat.agents.routes.iter().filter(|route| route.disabled.is_some()) {
                (disabled(lang, route))
            },
            Scope::Room(room) => (room_status(lang, base, &chat.agents, room)),
        }
        @if chat.events.is_empty() {
            @let closed = match scope {
                Scope::All => false,
                Scope::Agent(id) => chat.agents.is_off(id),
                Scope::Room(room) => room.archived_ms.is_some() || room.agents.iter().all(|id| chat.agents.is_off(id)),
            };
            @if closed {
                (empty(lang.bound("아직 대화가 없어.", "No messages yet."), None))
            } @else {
                (empty(lang.bound("아직 대화가 없어. 아래에 맡길 일을 적어 봐.", "No messages yet. Enter a task below."), None))
            }
        }
        ol class="messages" {
            @for event in &chat.events {
                (message(lang, base, scope, event, tasks.get(event.task_id.as_str()).copied()))
            }
        }
        @if !open.is_empty() {
            @let title = lang.t("끝나지 않은 작업", "Unfinished tasks");
            section class="open-tasks" aria-label=(title) {
                h2 { (title) }
                ul {
                    @for task in open {
                        li {
                            (state_badge(lang, task.state))
                            a id={ "open-" (task.id) } href={ (base) "/task?id=" (query_value(&task.id)) } {
                                (task.agent) ": " (reveal(&task.preview))
                            }
                            @if chat.agents.list.iter().any(|a| a.id == task.agent && slow(a)) {
                                span class="hint" { (lang.bound("답이 늦을 수 있어", "Replies may take a while")) }
                            }
                        }
                    }
                }
            }
        }
        // Last, where the reader is: beside the newest messages and the composer.
        @if let Scope::Room(room) = scope { (rooms::run::status(lang, app, room)) }
    })
}

fn message(
    lang: Lang,
    base: &str,
    scope: Scope<'_>,
    event: &Event,
    task: Option<&TaskSummary>,
) -> Html {
    // A room does not link to itself.
    let room = event
        .room
        .as_ref()
        .filter(|_| !matches!(scope, Scope::Room(_)));
    let (class, who, text) = match event.kind {
        EventKind::Submitted => (
            "mine",
            match event.automatic {
                true => format!(
                    "{} → {}",
                    lang.t("자동으로 넘김", "Passed on automatically"),
                    event.agent
                ),
                false => format!("{} → {}", lang.t("나", "Me"), event.agent),
            },
            Some(&event.text),
        ),
        EventKind::Reply => ("theirs", event.agent.clone(), Some(&event.text)),
        EventKind::Progress => (
            "theirs progress",
            format!("{} · {}", event.agent, lang.t("진행", "Progress")),
            Some(&event.text),
        ),
        EventKind::Failed => (
            "failure",
            format!("{} · {}", event.agent, lang.t("실패", "Failed")),
            Some(&event.text),
        ),
        EventKind::Delivered => (
            "system",
            match lang {
                Lang::Ko => format!("{}에게 전달했어", event.agent),
                Lang::En => format!("Delivered to {}", event.agent),
            },
            None,
        ),
        EventKind::LeaseExpired => (
            "system",
            match lang {
                Lang::Ko => format!("{}의 답이 없어서 다시 대기해", event.agent),
                Lang::En => format!("No response from {}. Task queued again.", event.agent),
            },
            None,
        ),
        // Excluded from the query; listed so a new kind cannot slip in unnoticed.
        EventKind::Approval | EventKind::ApprovalResolved => return html! {},
    };
    // An archived room takes no new task, so its replies cannot be passed on.
    let archived = event.room.as_ref().is_some_and(|room| room.archived)
        || matches!(scope, Scope::Room(room) if room.archived_ms.is_some());
    html! {
        li id={ "event-" (event.seq) } class=(class) {
            @if event.kind == EventKind::Failed {
                div class="card" {
                    (meta(lang, base, event, &who, room, true))
                    (failure(lang, &event.text))
                }
                @if task.is_some_and(|task| task.maybe_handled) {
                    (maybe_handled_warning(lang))
                }
            } @else {
                (meta(lang, base, event, &who, room, text.is_some()))
                @if let Some(text) = text {
                    div class="text" { (reveal(text)) }
                }
                @if event.is_result && !archived {
                    div class="meta" { (pass::link(lang, base, &format!("event-pass-{}", event.seq), &event.task_id)) }
                }
            }
        }
    }
}

fn meta(
    lang: Lang,
    base: &str,
    event: &Event,
    who: &str,
    room: Option<&RoomRef>,
    link: bool,
) -> Html {
    html! {
        div class="meta" {
            span class="who" { (who) }
            (time(event.ts_ms))
            @if link {
                a id={ "event-task-" (event.seq) } href={ (base) "/task?id=" (query_value(&event.task_id)) } {
                    (lang.t("작업 보기", "View task"))
                }
                @if let Some(source) = event.source.as_ref().filter(|_| event.kind == EventKind::Submitted) {
                    a id={ "event-source-" (event.seq) } href={ (base) "/task?id=" (query_value(&source.id)) } {
                        (lang.t("출처: ", "From ")) (pass::reply_of(lang, &source.agent))
                    }
                }
                @if let Some(room) = room {
                    a class="room-link" id={ "event-room-" (event.seq) } href={ (base) "/room?id=" (query_value(&room.id)) } {
                        (lang.t("방: ", "Room: ")) (room.name)
                    }
                }
            }
        }
    }
}

fn slow(agent: &AgentInfo) -> bool {
    !agent.capabilities.wakeable || agent.capabilities.delivery == Delivery::Inbound
}

fn disabled(lang: Lang, route: &Route) -> Html {
    html! {
        @if let Some(block) = &route.disabled {
            div class="notice error" {
                strong { (route.agent) (lang.t(" 경로가 꺼졌어", " route is off")) }
                " (" (transport_label(lang, route.transport)) (lang.t(" 경로, ", " route, ")) (time(block.changed_ms)) ")"
                p { (lang.bound("이 경로로는 새 일을 보내지 않아.", "No new tasks will be sent on this route.")) }
                (recorded(lang.t("기록된 사유 (원문)", "Recorded reason (original)"), &block.reason))
                p { (lang.bound("여기서는 다시 켤 수 없어. 확인한 뒤 터미널에서 아래 명령을 실행해.", "You can't turn it back on here. Review the reason first, then run this command in a terminal.")) }
                p { code { "nunchi route enable " (route.agent) } }
            }
        }
    }
}

fn status(lang: Lang, agents: &Agents, id: &str) -> Html {
    let Some(agent) = agents.list.iter().find(|agent| agent.id == id) else {
        return html! { p class="notice error" { (lang.t("모르는 비서야.", "Unknown assistant.")) } };
    };
    let route = agents.routes.iter().find(|route| route.agent == id);
    html! {
        @if let Some(route) = route {
            @if route.disabled.is_some() {
                (disabled(lang, route))
            } @else {
                p class="route" {
                    span class="badge completed" { (lang.t("켜짐", "On")) }
                    (lang.t("연결 경로: ", "Route: ")) (transport_label(lang, route.transport))
                }
            }
        }
        @if slow(agent) { p class="notice" { (slow_reply(lang, agent)) } }
    }
}

/// Why this agent's replies may take a while.
fn slow_reply(lang: Lang, agent: &AgentInfo) -> Html {
    html! {
                (lang.bound("이 비서는 자기 일정에 맞춰 확인해서 답이 늦을 수 있어.", "This assistant checks for tasks on its own schedule, so replies may take a while."))
                @if let Some(check_in) = agent.check_in {
                    @match lang {
                        Lang::Ko => {
                            " 확인 간격은 최소 " (check_in.minimum_minutes) (bind("분이야. 하루 한도를 다 쓰면 "))
                            (check_in.quota_reset_hour) (bind("시 이후에 다시 확인해."))
                        },
                        Lang::En => {
                            " It checks no more often than once every " (check_in.minimum_minutes)
                            @if check_in.minimum_minutes == 1 { " minute." } @else { " minutes." }
                            " If it reaches its daily limit, checks resume after " (format!("{:02}:00", check_in.quota_reset_hour)) "."
                        },
                    }
                }
    }
}

/// Who is in the room, and what keeps any of them from answering soon or at all.
fn room_status(lang: Lang, base: &str, agents: &Agents, room: &Room) -> Html {
    let listed = |id: &String| agents.list.iter().find(|agent| agent.id == *id);
    let slow_ones: Vec<&AgentInfo> = room
        .agents
        .iter()
        .filter_map(listed)
        .filter(|a| slow(a))
        .collect();
    html! {
        p class="route" {
            @if room.relay.automatic { span class="badge" { (lang.t("자동으로 넘기기", "Automatic")) } }
            span { (lang.t("비서: ", "Assistants: ")) (room.agents.join(", ")) }
            @if room.archived_ms.is_none() {
                a id="room-edit" href={ (base) "/room/edit?id=" (query_value(&room.id)) } { (lang.t("방 고치기", "Edit room")) }
            }
        }
        @for id in room.agents.iter().filter(|id| listed(id).is_none()) {
            p class="notice error" {
                strong { (id) } " · " (lang.bound("지금 데몬에 없는 비서야. 새 일을 맡길 수 없어.", "This assistant is not set up in the daemon now. You can't send it new tasks."))
            }
        }
        @for route in agents.routes.iter().filter(|route| route.disabled.is_some() && room.agents.contains(&route.agent)) {
            (disabled(lang, route))
        }
        // An archived room waits for no new reply.
        @if room.archived_ms.is_none() && !slow_ones.is_empty() {
            div class="notice" {
                @for agent in slow_ones {
                    p { strong { (agent.id) } " · " (slow_reply(lang, agent)) }
                }
            }
        }
    }
}
