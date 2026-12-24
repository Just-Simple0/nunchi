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
use super::layout::{Agents, Section, shell};
use super::{empty, maybe_handled_warning, query_value, state_badge, time, unavailable};
use crate::App;
use crate::data::{self, Unavailable};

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

pub(crate) async fn page(State(app): State<Arc<App>>, Query(query): Query<ChatQuery>) -> Response {
    let agent = query.agent.as_deref();
    let form = app
        .forms
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .issue();
    let Ok(form) = form else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let base = &app.secrets.base;
    let filter = agent.map_or_else(String::new, |id| format!("?agent={}", query_value(id)));
    let agents = app.client.agents().await.unwrap_or_default();
    let body = html! {
        div id="live" class="log" data-poll data-stick hx-get={ (base) "/part/chat" (filter) }
            hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
            (log(&app, agent).await.unwrap_or_else(|why| unavailable(&why)))
        }
        (composer::form(&app.secrets, agent, &form, &agents))
    };
    let section = agent.map_or(Section::Chat, Section::Agent);
    let title = agent.unwrap_or("전체 채팅");
    shell(&app, section, title, body).await.into_response()
}

pub(crate) async fn part(State(app): State<Arc<App>>, Query(query): Query<ChatQuery>) -> Response {
    match log(&app, query.agent.as_deref()).await {
        Ok(markup) => markup.into_response(),
        Err(Unavailable::NotRunning) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(why) => unavailable(&why).into_response(),
    }
}

async fn log(app: &App, agent: Option<&str>) -> Result<Html, Unavailable> {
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
            Some(id) => (status(&chat.agents, id)),
            None => @for route in chat.agents.routes.iter().filter(|route| route.disabled.is_some()) {
                (disabled(route))
            },
        }
        @if chat.events.is_empty() {
            (empty("아직 대화가 없어. 아래에 맡길 일을 적어 봐."))
        }
        ol class="messages" {
            @for event in &chat.events {
                (message(base, event, tasks.get(event.task_id.as_str()).copied()))
            }
        }
        @if !open.is_empty() {
            section class="open-tasks" aria-label="끝나지 않은 작업" {
                h2 { "끝나지 않은 작업" }
                ul {
                    @for task in open {
                        li {
                            (state_badge(task.state))
                            a id={ "open-" (task.id) } href={ (base) "/task?id=" (query_value(&task.id)) } {
                                (task.agent) ": " (task.preview)
                            }
                            @if chat.agents.list.iter().any(|a| a.id == task.agent && slow(a)) {
                                span class="hint" { "답이 늦을 수 있어" }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn message(base: &str, event: &Event, task: Option<&TaskSummary>) -> Html {
    let (class, who, text) = match event.kind {
        EventKind::Submitted => ("mine", format!("나 → {}", event.agent), Some(&event.text)),
        EventKind::Reply => ("theirs", event.agent.clone(), Some(&event.text)),
        EventKind::Progress => (
            "theirs progress",
            format!("{} · 진행", event.agent),
            Some(&event.text),
        ),
        EventKind::Failed => (
            "failure",
            format!("{} · 실패", event.agent),
            Some(&event.text),
        ),
        EventKind::Delivered => ("system", format!("{}에게 전달했어", event.agent), None),
        EventKind::LeaseExpired => (
            "system",
            format!("{}의 답이 없어서 다시 대기해", event.agent),
            None,
        ),
        // Excluded from the query; listed so a new kind cannot slip in unnoticed.
        EventKind::Approval | EventKind::ApprovalResolved => return html! {},
    };
    html! {
        li id={ "event-" (event.seq) } class=(class) {
            div class="meta" {
                span class="who" { (who) }
                (time(event.ts_ms))
                @if text.is_some() {
                    a id={ "event-task-" (event.seq) } href={ (base) "/task?id=" (query_value(&event.task_id)) } {
                        "작업 보기"
                    }
                }
            }
            @if let Some(text) = text {
                div class="text" { (text) }
            }
            @if event.kind == EventKind::Failed && task.is_some_and(|task| task.maybe_handled) {
                (maybe_handled_warning())
            }
        }
    }
}

fn slow(agent: &AgentInfo) -> bool {
    !agent.capabilities.wakeable || agent.capabilities.delivery == Delivery::Inbound
}

fn disabled(route: &Route) -> Html {
    html! {
        @if let Some(block) = &route.disabled {
            div class="notice error" {
                strong { (route.agent) " 경로가 꺼졌어" }
                " (" (route.transport.as_str()) ", " (time(block.changed_ms)) ")"
                p class="text" { (block.reason) }
                p { "여기서는 다시 켤 수 없어. 확인한 뒤 터미널에서 " code { "nunchi route enable" } "을 실행해." }
            }
        }
    }
}

fn status(agents: &Agents, id: &str) -> Html {
    let Some(agent) = agents.list.iter().find(|agent| agent.id == id) else {
        return html! { p class="notice error" { "모르는 비서야." } };
    };
    let route = agents.routes.iter().find(|route| route.agent == id);
    html! {
        @if let Some(route) = route {
            @if route.disabled.is_some() {
                (disabled(route))
            } @else {
                p class="route" {
                    span class="badge completed" { "켜짐" }
                    "연결 경로 " (route.transport.as_str())
                }
            }
        }
        @if slow(agent) {
            p class="notice" {
                "이 비서는 자기 일정에 맞춰 확인해서 답이 늦을 수 있어."
                @if let Some(check_in) = agent.check_in {
                    " 확인 간격은 최소 " (check_in.minimum_minutes) "분이야. 하루 한도를 다 쓰면 "
                    (check_in.quota_reset_hour) "시 이후에 다시 확인해."
                }
            }
        }
    }
}
