//! The task list and one task.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use nunchi_core::model::{EventKind, HistoryQuery, Task, TaskQuery, TaskState};
use serde::Deserialize;

use super::approvals::card;
use super::layout::{Section, shell};
use super::{empty, maybe_handled_warning, query_value, state_badge, time, unavailable};
use crate::App;
use crate::data::{self, Unavailable};

const PAGE: u32 = 50;
const FILTERS: [(&str, &str, &[TaskState]); 5] = [
    ("all", "전체", &[]),
    (
        "open",
        "진행 중",
        &[TaskState::Submitted, TaskState::Working],
    ),
    (
        "waiting",
        "내 확인 필요",
        &[TaskState::InputRequired, TaskState::AwaitingApproval],
    ),
    ("completed", "완료", &[TaskState::Completed]),
    ("failed", "실패", &[TaskState::Failed]),
];

#[derive(Default, Deserialize)]
pub(crate) struct ListQuery {
    filter: Option<String>,
    before: Option<String>,
}

impl ListQuery {
    fn filter(&self) -> (&'static str, &'static [TaskState]) {
        FILTERS
            .iter()
            .find(|(key, ..)| Some(*key) == self.filter.as_deref())
            .map_or(("all", &[]), |(key, _, states)| (key, states))
    }

    fn url_query(&self) -> String {
        let mut query = format!("?filter={}", self.filter().0);
        if let Some(before) = &self.before {
            query.push_str("&before=");
            query.push_str(&query_value(before));
        }
        query
    }
}

async fn list(app: &App, query: &ListQuery) -> Result<Html, Unavailable> {
    let (filter, states) = query.filter();
    let page = data::tasks(
        &app.client,
        TaskQuery {
            agent: None,
            states: states.to_vec(),
            limit: PAGE,
            before: query.before.clone(),
        },
    )
    .await?;
    let base = &app.secrets.base;
    Ok(html! {
        @if page.tasks.is_empty() {
            (empty("여기에 해당하는 작업이 없어."))
        }
        ul class="rows" {
            @for task in &page.tasks {
                li {
                    a id={ "task-" (task.id) } href={ (base) "/task?id=" (query_value(&task.id)) } {
                        (state_badge(task.state))
                        span class="name" { (task.agent) }
                        span class="preview" { (task.preview) }
                        @if task.maybe_handled { span class="hint warn" { "처리 여부 확인" } }
                        (time(task.updated_ms))
                    }
                }
            }
        }
        @if let Some(next) = &page.next {
            a class="more" id="older" href={ (base) "/tasks?filter=" (filter) "&before=" (query_value(next)) } {
                "이전 작업 더 보기"
            }
        }
    })
}

pub(crate) async fn page(State(app): State<Arc<App>>, Query(query): Query<ListQuery>) -> Html {
    let base = &app.secrets.base;
    let selected = query.filter().0;
    let body = html! {
        ul class="filters" aria-label="상태" {
            @for (key, label, _) in FILTERS {
                li {
                    a href={ (base) "/tasks?filter=" (key) } aria-current=[(key == selected).then_some("page")] {
                        (label)
                    }
                }
            }
        }
        div id="live" data-poll hx-get={ (base) "/part/tasks" (query.url_query()) }
            hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
            (list(&app, &query).await.unwrap_or_else(|why| unavailable(&why)))
        }
    };
    shell(&app, Section::Tasks, "작업", body).await
}

fn fragment(result: Result<Html, Unavailable>) -> Response {
    match result {
        Ok(markup) => markup.into_response(),
        Err(Unavailable::NotRunning) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(why) => unavailable(&why).into_response(),
    }
}

pub(crate) async fn part(State(app): State<Arc<App>>, Query(query): Query<ListQuery>) -> Response {
    fragment(list(&app, &query).await)
}

#[derive(Deserialize)]
pub(crate) struct DetailQuery {
    id: String,
}

async fn detail(app: &App, id: &str) -> Result<Html, Unavailable> {
    let task: Task = app.client.status(id).await?;
    let approvals: Vec<_> = app
        .client
        .approvals(true)
        .await?
        .into_iter()
        .filter(|approval| approval.task_id == task.id)
        .collect();
    // History is read per agent, so a task much older than these events shows none.
    let events = data::history(
        &app.client,
        HistoryQuery {
            agent: Some(task.agent.clone()),
            limit: 500,
            ..Default::default()
        },
    )
    .await?;
    Ok(html! {
        dl class="facts" {
            dt { "상태" } dd { (state_badge(task.state)) }
            dt { "비서" } dd { (task.agent) }
            dt { "맡긴 시각" } dd { (time(task.created_ms)) }
            dt { "마지막 변화" } dd { (time(task.updated_ms)) }
        }
        @if task.maybe_handled { (maybe_handled_warning()) }
        h2 { "맡긴 일" }
        div class="text block" { (task.prompt) }
        @if let Some(result) = &task.result {
            h2 { "답" }
            div class="text block" { (result) }
        }
        @if let Some(error) = &task.error {
            h2 { "실패 이유" }
            div class="text block failure" { (error) }
        }
        @if !approvals.is_empty() {
            h2 { "승인 요청" }
            @for approval in &approvals { (card(&app.secrets.base, approval)) }
        }
        h2 { "기록" }
        ol class="timeline" {
            @for event in events.iter().filter(|event| event.task_id == task.id) {
                li {
                    div class="meta" {
                        span class="who" { (event_label(event.kind)) }
                        (time(event.ts_ms))
                    }
                    @if matches!(event.kind, EventKind::Progress | EventKind::Approval | EventKind::ApprovalResolved) {
                        div class="text" { (event.text) }
                    }
                }
            }
        }
    })
}

fn event_label(kind: EventKind) -> &'static str {
    match kind {
        EventKind::Submitted => "맡김",
        EventKind::LeaseExpired => "다시 대기",
        EventKind::Delivered => "전달",
        EventKind::Progress => "진행",
        EventKind::Reply => "답 도착",
        EventKind::Failed => "실패",
        EventKind::Approval => "승인 요청",
        EventKind::ApprovalResolved => "승인 요청 종료",
    }
}

pub(crate) async fn detail_page(
    State(app): State<Arc<App>>,
    Query(query): Query<DetailQuery>,
) -> Html {
    let base = &app.secrets.base;
    let body = html! {
        div id="live" data-poll hx-get={ (base) "/part/task?id=" (query_value(&query.id)) }
            hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
            (detail(&app, &query.id).await.unwrap_or_else(|why| unavailable(&why)))
        }
    };
    shell(&app, Section::Tasks, "작업 상세", body).await
}

pub(crate) async fn detail_part(
    State(app): State<Arc<App>>,
    Query(query): Query<DetailQuery>,
) -> Response {
    fragment(detail(&app, &query.id).await)
}
