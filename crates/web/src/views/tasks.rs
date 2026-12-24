//! The task list and one task.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;
use maud::{Html, html};
use nunchi_core::Error;
use nunchi_core::model::{EventKind, HistoryQuery, Task, TaskQuery, TaskState};
use serde::Deserialize;

use super::approvals::card;
use super::layout::{Section, shell};
use super::{
    bind, empty, failure, fragment, maybe_handled_warning, query_value, state_badge, time,
    unavailable,
};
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
            @if filter == "all" {
                (empty("아직 맡긴 작업이 없어.", Some((format!("{base}/chat"), "채팅에서 일 맡기기"))))
            } @else {
                (empty("여기에 해당하는 작업이 없어.", Some((format!("{base}/tasks"), "전체 작업 보기"))))
            }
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
    let list = list(&app, &query).await;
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
        div id="live" data-poll data-read[list.is_ok()] hx-get={ (base) "/part/tasks" (query.url_query()) }
            hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
            (list.unwrap_or_else(|why| unavailable(&why)))
        }
    };
    shell(&app, Section::Tasks, "작업", body).await
}

pub(crate) async fn part(State(app): State<Arc<App>>, Query(query): Query<ListQuery>) -> Response {
    fragment(list(&app, &query).await)
}

#[derive(Deserialize)]
pub(crate) struct DetailQuery {
    id: String,
}

/// One task, or `None` when there is no task with this id.
async fn detail(app: &App, id: &str) -> Result<Option<Html>, Unavailable> {
    // The daemon reports errors as text, so its own wording of this one is compared whole.
    let not_found = Error::TaskNotFound(id.to_owned()).to_string();
    let task: Task = match app.client.status(id).await {
        Ok(task) => task,
        Err(Error::Remote(message)) if message == not_found => return Ok(None),
        Err(err) => return Err(err.into()),
    };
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
    let events: Vec<_> = events
        .into_iter()
        .filter(|event| event.task_id == task.id)
        .collect();
    Ok(Some(html! {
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
            div class="block failure" { (failure(error)) }
        }
        @if !approvals.is_empty() {
            h2 { "승인 요청" }
            @for approval in &approvals { (card(None, approval)) }
        }
        h2 { "기록" }
        @if events.is_empty() {
            p class="hint" { (bind("이 오래된 작업의 기록은 여기서 보여 줄 수 없어.")) }
        }
        ol class="timeline" {
            @for event in &events {
                li {
                    div class="meta" {
                        span class="who" { (event_label(event.kind)) }
                        (time(event.ts_ms))
                    }
                    @if matches!(event.kind, EventKind::Progress | EventKind::Approval) {
                        div class="text" { (event.text) }
                    }
                }
            }
        }
    }))
}

fn missing(base: &str) -> Html {
    empty(
        "그런 작업이 없어.",
        Some((format!("{base}/tasks"), "작업 목록 보기")),
    )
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
    let body = match detail(&app, &query.id).await {
        // Nothing will ever appear here, so nothing is polled.
        Ok(None) => missing(base),
        found => html! {
            div id="live" data-poll data-read[found.is_ok()]
                hx-get={ (base) "/part/task?id=" (query_value(&query.id)) }
                hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
                @match found {
                    Ok(Some(markup)) => (markup),
                    Ok(None) => (missing(base)),
                    Err(why) => (unavailable(&why)),
                }
            }
        },
    };
    shell(&app, Section::Tasks, "작업 상세", body).await
}

pub(crate) async fn detail_part(
    State(app): State<Arc<App>>,
    Query(query): Query<DetailQuery>,
) -> Response {
    let found = detail(&app, &query.id).await;
    fragment(found.map(|markup| markup.unwrap_or_else(|| missing(&app.secrets.base))))
}
