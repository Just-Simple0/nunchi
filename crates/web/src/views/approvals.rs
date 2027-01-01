//! What agents are waiting on. There is deliberately no control that answers.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;
use maud::{Html, html};
use nunchi_core::ipc::ApprovalPage;
use nunchi_core::model::{Approval, ApprovalState};
use nunchi_core::text::reveal;
use serde::Deserialize;

use super::layout::{Section, shell};
use super::{bind, empty, fragment, kind_label, query_value, time, unavailable};
use crate::data::{self, Unavailable};
use crate::{App, Lang};
use axum::Extension;

#[derive(Deserialize)]
pub(crate) struct ApprovalsQuery {
    #[serde(default)]
    all: bool,
}

/// One request. `base` links it to its task; the task's own page passes none.
pub(super) fn card(lang: Lang, base: Option<&str>, approval: &Approval) -> Html {
    let state = match approval.state {
        ApprovalState::Pending => lang.t("답 필요", "Pending"),
        ApprovalState::Answered => lang.t("답함", "Answered"),
        ApprovalState::Expired => lang.t("만료", "Expired"),
        ApprovalState::Superseded => lang.t("새 요청으로 바뀜", "Replaced by a new request"),
        ApprovalState::Closed => lang.t("작업이 끝나서 닫힘", "Closed when the task ended"),
    };
    html! {
        article class="approval" {
            div class="meta" {
                span class={ "badge " (approval.state.as_str()) } { (state) }
                span class="who" { (approval.agent) " · " (kind_label(lang, approval.kind)) }
                (time(approval.created_ms))
                @if let Some(base) = base {
                    a id={ "approval-task-" (approval.id) } href={ (base) "/task?id=" (query_value(&approval.task_id)) } {
                        (lang.t("작업 보기", "View task"))
                    }
                }
            }
            div class="text" { (reveal(&approval.question)) }
            @if !approval.options.is_empty() {
                ul class="options" {
                    @for option in &approval.options { li class="text" { (reveal(option)) } }
                }
            }
            @if approval.state == ApprovalState::Pending {
                p class="hint" {
                    @match lang {
                        Lang::Ko => { "답은 " (approval.agent) (bind(" 앱에서 직접 해. 여기서는 답할 수 없어.")) },
                        Lang::En => { "Respond in the " (approval.agent) " app. You can't respond here." },
                    }
                }
            }
        }
    }
}

pub(super) fn partial_approvals(lang: Lang) -> Html {
    html! {
        p class="hint" data-partial {
            (lang.bound("요청이 많거나 길어서 일부만 보여 줘. 답을 기다리는 것부터, 그다음 최근 것이야.",
                "There are too many requests or they're too long to show in full. Pending requests come first, then the most recent ones."))
        }
    }
}

async fn list(lang: Lang, app: &App, all: bool) -> Result<Html, Unavailable> {
    let ApprovalPage {
        list: approvals,
        partial,
    } = data::approvals(&app.client, all, None).await?;
    Ok(html! {
        @if approvals.is_empty() {
            @if all {
                (empty(
                    lang.bound("아직 승인 요청이 없었어. 비서가 확인을 요청하면 여기에 보여.", "No approval requests yet. Requests from assistants will appear here."),
                    Some((format!("{}/chat", app.secrets.base), lang.t("채팅에서 일 맡기기", "Send a task in chat"))),
                ))
            } @else {
                (empty(
                    lang.bound("기다리는 승인 요청이 없어.", "No pending approvals."),
                    Some((format!("{}/approvals?all=true", app.secrets.base), lang.t("지난 승인 요청 보기", "View past approvals"))),
                ))
            }
        }
        @if partial {
            (partial_approvals(lang))
            // Every waiting request is on its task's page, so none is out of reach.
            p class="hint" {
                @match lang {
                    Lang::Ko => {
                        (bind("여기 없는 대기 요청은 "))
                        a id="approvals-waiting" href={ (app.secrets.base) "/tasks?filter=waiting" } {
                            (bind("내 확인이 필요한 작업"))
                        }
                        (bind("을 열면 보여."))
                    },
                    Lang::En => {
                        "For pending requests not shown here, see "
                        a id="approvals-waiting" href={ (app.secrets.base) "/tasks?filter=waiting" } { "tasks that need your attention" }
                        "."
                    },
                }
            }
        }
        @for approval in &approvals { (card(lang, Some(&app.secrets.base), approval)) }
    })
}

pub(crate) async fn page(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<ApprovalsQuery>,
) -> Html {
    let base = &app.secrets.base;
    let current = |here: bool| here.then_some("page");
    let list = list(lang, &app, query.all).await;
    let body = html! {
        ul class="filters" aria-label=(lang.t("범위", "Scope")) {
            li { a href={ (base) "/approvals" } aria-current=[current(!query.all)] { (lang.t("대기", "Pending")) } }
            li { a href={ (base) "/approvals?all=true" } aria-current=[current(query.all)] { (lang.t("지난 것까지", "All")) } }
        }
        div id="live" data-poll data-read[list.is_ok()] hx-get={ (base) "/part/approvals?all=" (query.all) }
            hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
            (list.unwrap_or_else(|why| unavailable(lang, &why)))
        }
    };
    shell(
        lang,
        &app,
        Section::Approvals,
        lang.t("승인함", "Approvals"),
        body,
    )
    .await
}

pub(crate) async fn part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<ApprovalsQuery>,
) -> Response {
    fragment(lang, list(lang, &app, query.all).await)
}
