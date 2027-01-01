//! The task list and one task.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;
use maud::{Html, html};
use nunchi_core::model::{
    EventKind, HistoryQuery, MAX_PASSED_TO, TaskQuery, TaskRef, TaskState, TaskSummary,
};
use serde::Deserialize;

use super::approvals::{card, partial_approvals};
use super::layout::{Section, shell};
use super::{
    IdQuery, bind, empty, failure, fragment, maybe_handled_warning, pass, query_value, state_badge,
    time, unavailable,
};
use crate::data::{self, Unavailable};
use crate::send::lock;
use crate::{App, Lang};
use axum::Extension;

mod now;

const PAGE: u32 = 50;
const OPEN: &[TaskState] = &[TaskState::Submitted, TaskState::Working];
const WAITING: &[TaskState] = &[TaskState::InputRequired, TaskState::AwaitingApproval];
const FILTERS: [(&str, &str, &str, &[TaskState]); 6] = [
    ("now", "지금", "Now", &[]),
    ("all", "전체", "All", &[]),
    ("open", "진행 중", "Open", OPEN),
    ("waiting", "내 확인 필요", "Needs attention", WAITING),
    ("completed", "완료", "Completed", &[TaskState::Completed]),
    ("failed", "실패", "Failed", &[TaskState::Failed]),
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
            .map_or(("all", &[]), |(key, _, _, states)| (key, states))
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

async fn list(lang: Lang, app: &App, query: &ListQuery) -> Result<Html, Unavailable> {
    let (filter, states) = query.filter();
    if filter == "now" {
        return now::overview(lang, app).await;
    }
    let page = data::tasks(
        &app.client,
        TaskQuery {
            states: states.to_vec(),
            limit: PAGE,
            before: query.before.clone(),
            ..Default::default()
        },
    )
    .await?;
    let base = &app.secrets.base;
    Ok(html! {
        @if page.tasks.is_empty() {
            @if filter == "all" {
                (no_tasks(lang, base))
            } @else {
                (empty(lang.bound("여기에 해당하는 작업이 없어.", "No tasks match this filter."), Some((format!("{base}/tasks"), lang.t("전체 작업 보기", "View all tasks")))))
            }
        }
        (rows(lang, base, &page.tasks))
        @if let Some(next) = &page.next {
            a class="more" id="older" href={ (base) "/tasks?filter=" (filter) "&before=" (query_value(next)) } {
                (lang.t("이전 작업 더 보기", "View older tasks"))
            }
        }
    })
}

fn no_tasks(lang: Lang, base: &str) -> Html {
    empty(
        lang.bound("아직 맡긴 작업이 없어.", "No tasks yet."),
        Some((
            format!("{base}/chat"),
            lang.t("채팅에서 일 맡기기", "Send a task in chat"),
        )),
    )
}

fn rows(lang: Lang, base: &str, tasks: &[TaskSummary]) -> Html {
    html! {
        ul class="rows" {
            @for task in tasks {
                li {
                    a id={ "task-" (task.id) } href={ (base) "/task?id=" (query_value(&task.id)) } {
                        (state_badge(lang, task.state))
                        span class="name" { (task.agent) }
                        span class="preview" { (task.preview.shown()) }
                        @if task.maybe_handled { span class="hint warn" { (lang.t("처리 여부 확인", "Check what was done")) } }
                        (time(task.updated_ms))
                    }
                }
            }
        }
    }
}

pub(crate) async fn page(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<ListQuery>,
) -> Html {
    let base = &app.secrets.base;
    let selected = query.filter().0;
    let list = list(lang, &app, &query).await;
    // Outside the polled list, so an open confirmation is not swapped away.
    let unseen = lock(&app).unseen();
    let body = html! {
        @if let Some(forgot) = query.forgot {
            p class="notice" role="status" data-forgot {
                @match lang {
                    Lang::Ko => { (forgot) (bind("개의 기억을 지웠어. 새로 보낸 것은 없어.")) },
                    Lang::En => { "Forgot " (forgot) @if forgot == 1 { " send." } @else { " sends." } " Nothing new was sent." },
                }
            }
        }
        @if unseen.0 > 0 { (unseen_sends(lang, &app, unseen)) }
        ul class="filters" aria-label=(lang.t("상태", "Status")) {
            @for (key, ko, en, _) in FILTERS {
                li {
                    a href={ (base) "/tasks?filter=" (key) } aria-current=[(key == selected).then_some("page")] {
                        (lang.t(ko, en))
                    }
                }
            }
        }
        div id="live" data-poll data-overview[selected == "now"] data-read[list.is_ok()] hx-get={ (base) "/part/tasks" (query.url_query()) }
            hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
            (list.unwrap_or_else(|why| unavailable(lang, &why)))
        }
    };
    shell(lang, &app, Section::Tasks, lang.t("작업", "Tasks"), body).await
}

/// The sends nobody saw the answer to, and the deliberate way to clear them.
fn unseen_sends(lang: Lang, app: &App, (count, upto): (usize, u64)) -> Html {
    html! {
        div class="notice warn" data-unseen {
            p {
                @match lang {
                    Lang::Ko => { (bind("결과를 화면에서 확인하지 못한 전송이 ")) (count)
                        (bind("개 있어. 같은 글을 다시 맡기면 먼저 물어봐.")) },
                    Lang::En => {
                        "The dashboard couldn't confirm you saw the result of "
                        (count) @if count == 1 { " send." } @else { " sends." }
                        " You'll be asked before sending the same text again."
                    },
                }
            }
            details {
                summary { (lang.bound("확인했으면 기억 지우기", "Forget after checking")) }
                p {
                    (lang.bound("아래 목록에서 먼저 확인해. 지워도 새로 보내지는 않지만, 같은 글을 다시 맡길 때 더는 묻지 않아.",
                        "Check the list below first. This won't send anything new, but you won't be asked again if you resend the same text."))
                }
                form method="post" action={ (app.secrets.base) "/forget" } {
                    input type="hidden" name="csrf" value=(app.secrets.csrf);
                    input type="hidden" name="upto" value=(upto);
                    button type="submit" {
                        @match lang {
                            Lang::Ko => { (count) (bind("개 기억 지우기")) },
                            Lang::En => { "Forget " (count) @if count == 1 { " send" } @else { " sends" } },
                        }
                    }
                }
            }
        }
    }
}

pub(crate) async fn part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<ListQuery>,
) -> Response {
    fragment(lang, list(lang, &app, &query).await)
}

/// One task, or `None` when there is no task with this id.
async fn detail(lang: Lang, app: &App, id: &str) -> Result<Option<Html>, Unavailable> {
    let Some(task) = data::task(&app.client, id).await? else {
        return Ok(None);
    };
    let base = &app.secrets.base;
    let link = |id: String, to: &TaskRef, text: &str| html! { a id=(id) href={ (base) "/task?id=" (query_value(&to.id)) } { (text) } };
    let approvals = data::approvals(&app.client, true, Some(&task.id)).await?;
    let events = data::history(
        &app.client,
        HistoryQuery {
            task_id: Some(task.id.clone()),
            include_details: true,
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
            dt { (lang.t("상태", "Status")) } dd { (state_badge(lang, task.state)) }
            dt { (lang.t("비서", "Assistant")) } dd { (task.agent) }
            @if let Some(room) = &task.room {
                dt { (lang.t("방", "Room")) }
                dd { a id="task-room" href={ (base) "/room?id=" (query_value(&room.id)) } { (room.name) } }
            }
            @if let Some(source) = &task.source {
                dt { (lang.t("출처", "From")) }
                dd {
                    (link("task-source".to_owned(), source, &pass::reply_of(lang, &source.agent)))
                    @if events.iter().any(|event| event.automatic) { (lang.t(" (자동으로 넘김)", " (passed on automatically)")) }
                }
            }
            @if !task.passed_to.is_empty() {
                dt { (lang.t("답을 넘긴 곳", "Passed on to")) }
                dd {
                    @let older = task.passed_to.len().saturating_sub(MAX_PASSED_TO);
                    @for (index, to) in task.passed_to[older..].iter().enumerate() {
                        @if index > 0 { ", " }
                        (link(format!("passed-to-{}", to.id), to, &to.agent))
                    }
                    @if older > 0 {
                        " " span class="hint" data-more { (lang.bound("최근 20개만 보여 줘. 더 있어.", "The latest 20 are shown. There are more.")) }
                    }
                }
            }
            dt { (lang.t("맡긴 시각", "Sent")) } dd { (time(task.created_ms)) }
            dt { (lang.t("마지막 변화", "Updated")) } dd { (time(task.updated_ms)) }
        }
        @if task.maybe_handled { (maybe_handled_warning(lang)) }
        h2 { (lang.t("맡긴 일", "Task")) }
        div class="text block" { (task.prompt.shown()) }
        @if let Some(result) = &task.result {
            h2 { (lang.t("답", "Reply")) }
            div class="text block" { (result.shown()) }
            @if task.state == TaskState::Completed && !task.room.as_ref().is_some_and(|room| room.archived) {
                (pass::link(lang, base, "pass-on", &task.id))
            }
        }
        @if let Some(error) = &task.error {
            h2 { (lang.t("실패 이유", "Reason for failure")) }
            div class="block failure" { (failure(lang, error)) }
        }
        @if !approvals.list.is_empty() {
            h2 { (lang.t("승인 요청", "Approval requests")) }
            @if approvals.partial { (partial_approvals(lang)) }
            @for approval in &approvals.list { (card(lang, None, approval)) }
        }
        h2 { (lang.t("기록", "History")) }
        @if cut {
            p class="hint" data-partial { (lang.bound("기록이 많거나 길어서 앞부분은 뺐어.", "Earlier entries were omitted because the history is too long.")) }
        }
        ol class="timeline" {
            @for event in &events {
                li {
                    div class="meta" {
                        span class="who" { (event_label(lang, event.kind)) }
                        (time(event.ts_ms))
                    }
                    @if let (EventKind::Progress | EventKind::Approval, Some(text)) = (event.kind, &event.text) {
                        div class="text" { (text.shown()) }
                    }
                }
            }
        }
    }))
}

fn missing(lang: Lang, base: &str) -> Html {
    empty(
        lang.bound("그런 작업이 없어.", "Task not found."),
        Some((
            format!("{base}/tasks"),
            lang.t("작업 목록 보기", "View tasks"),
        )),
    )
}

fn event_label(lang: Lang, kind: EventKind) -> &'static str {
    match kind {
        EventKind::Submitted => lang.t("맡김", "Sent"),
        EventKind::LeaseExpired => lang.t("다시 대기", "Queued again"),
        EventKind::Delivered => lang.t("전달", "Delivered"),
        EventKind::Progress => lang.t("진행", "Progress"),
        EventKind::Reply => lang.t("답 도착", "Reply received"),
        EventKind::Failed => lang.t("실패", "Failed"),
        EventKind::Approval => lang.t("승인 요청", "Approval requested"),
        EventKind::ApprovalResolved => lang.t("승인 요청 종료", "Approval request closed"),
    }
}

pub(crate) async fn detail_page(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
) -> Html {
    let base = &app.secrets.base;
    let body = match detail(lang, &app, &query.id).await {
        // Nothing will ever appear here, so nothing is polled.
        Ok(None) => missing(lang, base),
        found => html! {
            div id="live" data-poll data-read[found.is_ok()]
                hx-get={ (base) "/part/task?id=" (query_value(&query.id)) }
                hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
                @match found {
                    Ok(Some(markup)) => (markup),
                    Ok(None) => (missing(lang, base)),
                    Err(why) => (unavailable(lang, &why)),
                }
            }
        },
    };
    shell(
        lang,
        &app,
        Section::Tasks,
        lang.t("작업 상세", "Task details"),
        body,
    )
    .await
}

pub(crate) async fn detail_part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
) -> Response {
    let found = detail(lang, &app, &query.id).await;
    fragment(
        lang,
        found.map(|markup| markup.unwrap_or_else(|| missing(lang, &app.secrets.base))),
    )
}
