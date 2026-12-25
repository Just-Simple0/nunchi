//! The task list and one task.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;
use maud::{Html, html};
use nunchi_core::Error;
use nunchi_core::model::{EventKind, HistoryQuery, Task, TaskQuery, TaskState};
use serde::Deserialize;

use super::approvals::{card, partial_approvals};
use super::layout::{Section, shell};
use super::{
    bind, empty, failure, fragment, maybe_handled_warning, query_value, state_badge, time,
    unavailable,
};
use crate::App;
use crate::data::{self, Unavailable};
use crate::send::lock;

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
    /// How many unseen sends were just forgotten.
    forgot: Option<usize>,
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
    // Outside the polled list, so an open confirmation is not swapped away.
    let unseen = lock(&app).unseen();
    let body = html! {
        @if let Some(forgot) = query.forgot {
            p class="notice" role="status" data-forgot {
                (forgot) (bind("개의 기억을 지웠어. 새로 보낸 것은 없어."))
            }
        }
        @if unseen.0 > 0 { (unseen_sends(&app, unseen)) }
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

/// The sends nobody saw the answer to, and the deliberate way to clear them.
fn unseen_sends(app: &App, (count, upto): (usize, u64)) -> Html {
    html! {
        div class="notice warn" data-unseen {
            p {
                (bind("결과를 화면에서 확인하지 못한 전송이 ")) (count)
                (bind("개 있어. 같은 글을 다시 맡기면 먼저 물어봐."))
            }
            details {
                summary { (bind("확인했으면 기억 지우기")) }
                p {
                    (bind("아래 목록에서 먼저 확인해. 지워도 새로 보내지는 않지만, 같은 글을 다시 맡길 때 더는 묻지 않아."))
                }
                form method="post" action={ (app.secrets.base) "/forget" } {
                    input type="hidden" name="csrf" value=(app.secrets.csrf);
                    input type="hidden" name="upto" value=(upto);
                    button type="submit" { (count) (bind("개 기억 지우기")) }
                }
            }
        }
    }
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
    let approvals = data::approvals(&app.client, true, Some(&task.id)).await?;
    let events = data::history(
        &app.client,
        HistoryQuery {
            task_id: Some(task.id.clone()),
            limit: 500,
            ..Default::default()
        },
    )
    .await?;
    // A task's record starts with its submission, so without it the oldest were left out.
    let cut = events
        .first()
        .is_some_and(|event| event.kind != EventKind::Submitted);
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
        @if !approvals.list.is_empty() {
            h2 { "승인 요청" }
            @if approvals.partial { (partial_approvals()) }
            @for approval in &approvals.list { (card(None, approval)) }
        }
        h2 { "기록" }
        @if cut {
            p class="hint" data-partial { (bind("기록이 많거나 길어서 앞부분은 뺐어.")) }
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
