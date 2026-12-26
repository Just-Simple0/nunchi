//! The combined chat and the chat with one agent, built from ledger events. Approval events
//! are never read here: they can hold one-time codes.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use nunchi_core::model::{
    AgentInfo, Delivery, Event, EventKind, HistoryQuery, Route, TaskQuery, TaskSummary,
};
use serde::Deserialize;

use super::composer;
use super::layout::{Agents, Section, frame, navigation};
use super::{
    bind, empty, failure, fragment, maybe_handled_warning, query_value, recorded, state_badge,
    time, transport_label, unavailable,
};
use crate::data::{self, Unavailable};
use crate::{App, Lang};
use axum::Extension;

/// Newest events shown; older ones are reached through search and the task list.
const EVENTS: u32 = 100;

#[derive(Deserialize)]
pub(crate) struct ChatQuery {
    agent: Option<String>,
}

struct Chat {
    agents: Agents,
    events: Vec<Event>,
    tasks: Vec<TaskSummary>,
}

async fn read(app: &App, agent: Option<&str>) -> Result<Chat, Unavailable> {
    let agents = Agents::read(app).await?;
    let events = data::history(
        &app.client,
        HistoryQuery {
            agent: agent.map(str::to_owned),
            search: None,
            limit: EVENTS,
            exclude_kinds: vec![EventKind::Approval, EventKind::ApprovalResolved],
            task_id: None,
        },
    )
    .await?;
    let tasks = data::tasks(
        &app.client,
        TaskQuery {
            agent: agent.map(str::to_owned),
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
    let base = &app.secrets.base;
    let filter = agent.map_or_else(String::new, |id| format!("?agent={}", query_value(id)));
    let agents = app.client.agents().await.ok();
    let log = log(lang, &app, agent).await;
    let section = agent.map_or(Section::Chat, Section::Agent);
    let navigation = navigation(lang, &app, section).await;
    // Only now that the daemon has answered everything: a page that keeps asking a silent
    // daemon must not push out the forms this server still has to recognise.
    let form = app
        .forms
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .issue();
    let Ok(form) = form else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let body = html! {
        div id="live" class="log" data-poll data-stick data-read[log.is_ok()]
            hx-get={ (base) "/part/chat" (filter) } hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
            (log.unwrap_or_else(|why| unavailable(lang, &why)))
        }
        (composer::form(lang, &app.secrets, agent, &form, agents.as_deref()))
    };
    let title = agent.unwrap_or(lang.t("전체 채팅", "All chats"));
    frame(lang, &app, section, title, navigation, body).into_response()
}

pub(crate) async fn part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<ChatQuery>,
) -> Response {
    fragment(lang, log(lang, &app, query.agent.as_deref()).await)
}

async fn log(lang: Lang, app: &App, agent: Option<&str>) -> Result<Html, Unavailable> {
    let chat = read(app, agent).await?;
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
        @match agent {
            Some(id) => (status(lang, &chat.agents, id)),
            None => @for route in chat.agents.routes.iter().filter(|route| route.disabled.is_some()) {
                (disabled(lang, route))
            },
        }
        @if chat.events.is_empty() {
            @if chat.agents.routes.iter().any(|r| Some(r.agent.as_str()) == agent && r.disabled.is_some()) {
                (empty(lang.bound("아직 대화가 없어.", "No messages yet."), None))
            } @else {
                (empty(lang.bound("아직 대화가 없어. 아래에 맡길 일을 적어 봐.", "No messages yet. Enter a task below."), None))
            }
        }
        ol class="messages" {
            @for event in &chat.events {
                (message(lang, base, event, tasks.get(event.task_id.as_str()).copied()))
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
                                (task.agent) ": " (task.preview)
                            }
                            @if chat.agents.list.iter().any(|a| a.id == task.agent && slow(a)) {
                                span class="hint" { (lang.bound("답이 늦을 수 있어", "Replies may take a while")) }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn message(lang: Lang, base: &str, event: &Event, task: Option<&TaskSummary>) -> Html {
    let (class, who, text) = match event.kind {
        EventKind::Submitted => (
            "mine",
            format!("{} → {}", lang.t("나", "Me"), event.agent),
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
    html! {
        li id={ "event-" (event.seq) } class=(class) {
            @if event.kind == EventKind::Failed {
                div class="card" {
                    (meta(lang, base, event, &who, true))
                    (failure(lang, &event.text))
                }
                @if task.is_some_and(|task| task.maybe_handled) {
                    (maybe_handled_warning(lang))
                }
            } @else {
                (meta(lang, base, event, &who, text.is_some()))
                @if let Some(text) = text {
                    div class="text" { (text) }
                }
            }
        }
    }
}

fn meta(lang: Lang, base: &str, event: &Event, who: &str, link: bool) -> Html {
    html! {
        div class="meta" {
            span class="who" { (who) }
            (time(event.ts_ms))
            @if link {
                a id={ "event-task-" (event.seq) } href={ (base) "/task?id=" (query_value(&event.task_id)) } {
                    (lang.t("작업 보기", "View task"))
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
        @if slow(agent) {
            p class="notice" {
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
    }
}
