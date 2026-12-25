//! What agents are waiting on. There is deliberately no control that answers.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;
use maud::{Html, html};
use nunchi_core::ipc::ApprovalPage;
use nunchi_core::model::{Approval, ApprovalState};
use serde::Deserialize;

use super::layout::{Section, shell};
use super::{bind, empty, fragment, kind_label, query_value, time, unavailable};
use crate::App;
use crate::data::{self, Unavailable};

#[derive(Deserialize)]
pub(crate) struct ApprovalsQuery {
    #[serde(default)]
    all: bool,
}

/// One request. `base` links it to its task; the task's own page passes none.
pub(super) fn card(base: Option<&str>, approval: &Approval) -> Html {
    let state = match approval.state {
        ApprovalState::Pending => "답 필요",
        ApprovalState::Answered => "답함",
        ApprovalState::Expired => "만료",
        ApprovalState::Superseded => "새 요청으로 바뀜",
        ApprovalState::Closed => "작업이 끝나서 닫힘",
    };
    html! {
        article class="approval" {
            div class="meta" {
                span class={ "badge " (approval.state.as_str()) } { (state) }
                span class="who" { (approval.agent) " · " (kind_label(approval.kind)) }
                (time(approval.created_ms))
                @if let Some(base) = base {
                    a id={ "approval-task-" (approval.id) } href={ (base) "/task?id=" (query_value(&approval.task_id)) } {
                        "작업 보기"
                    }
                }
            }
            div class="text" { (approval.question) }
            @if !approval.options.is_empty() {
                ul class="options" {
                    @for option in &approval.options { li class="text" { (option) } }
                }
            }
            @if approval.state == ApprovalState::Pending {
                p class="hint" {
                    "답은 " (approval.agent) (bind(" 앱에서 직접 해. 여기서는 답할 수 없어."))
                }
            }
        }
    }
}

pub(super) fn partial_approvals() -> Html {
    html! {
        p class="hint" data-partial {
            (bind("요청이 많거나 길어서 일부만 보여 줘. 답을 기다리는 것부터, 그다음 최근 것이야."))
        }
    }
}

async fn list(app: &App, all: bool) -> Result<Html, Unavailable> {
    let ApprovalPage {
        list: approvals,
        partial,
    } = data::approvals(&app.client, all, None).await?;
    Ok(html! {
        @if approvals.is_empty() {
            @if all {
                (empty(
                    "아직 승인 요청이 없었어. 비서가 확인을 요청하면 여기에 보여.",
                    Some((format!("{}/chat", app.secrets.base), "채팅에서 일 맡기기")),
                ))
            } @else {
                (empty(
                    "기다리는 승인 요청이 없어.",
                    Some((format!("{}/approvals?all=true", app.secrets.base), "지난 승인 요청 보기")),
                ))
            }
        }
        @if partial {
            (partial_approvals())
            // Every waiting request is on its task's page, so none is out of reach.
            p class="hint" {
                (bind("여기 없는 대기 요청은 "))
                a id="approvals-waiting" href={ (app.secrets.base) "/tasks?filter=waiting" } {
                    (bind("내 확인이 필요한 작업"))
                }
                (bind("을 열면 보여."))
            }
        }
        @for approval in &approvals { (card(Some(&app.secrets.base), approval)) }
    })
}

pub(crate) async fn page(State(app): State<Arc<App>>, Query(query): Query<ApprovalsQuery>) -> Html {
    let base = &app.secrets.base;
    let current = |here: bool| here.then_some("page");
    let list = list(&app, query.all).await;
    let body = html! {
        ul class="filters" aria-label="범위" {
            li { a href={ (base) "/approvals" } aria-current=[current(!query.all)] { "대기" } }
            li { a href={ (base) "/approvals?all=true" } aria-current=[current(query.all)] { "지난 것까지" } }
        }
        div id="live" data-poll data-read[list.is_ok()] hx-get={ (base) "/part/approvals?all=" (query.all) }
            hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
            (list.unwrap_or_else(|why| unavailable(&why)))
        }
    };
    shell(&app, Section::Approvals, "승인함", body).await
}

pub(crate) async fn part(
    State(app): State<Arc<App>>,
    Query(query): Query<ApprovalsQuery>,
) -> Response {
    fragment(list(&app, query.all).await)
}
