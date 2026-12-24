//! What agents are waiting on. There is deliberately no control that answers.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use nunchi_core::model::{Approval, ApprovalState};
use serde::Deserialize;

use super::layout::{Section, shell};
use super::{empty, kind_label, query_value, time, unavailable};
use crate::App;
use crate::data::Unavailable;

#[derive(Deserialize)]
pub(crate) struct ApprovalsQuery {
    #[serde(default)]
    all: bool,
}

pub(super) fn card(base: &str, approval: &Approval) -> Html {
    let state = match approval.state {
        ApprovalState::Pending => "대기",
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
                a id={ "approval-task-" (approval.id) } href={ (base) "/task?id=" (query_value(&approval.task_id)) } {
                    "작업 보기"
                }
            }
            div class="text" { (approval.question) }
            @if !approval.options.is_empty() {
                ul class="options" {
                    @for option in &approval.options { li class="text" { (option) } }
                }
            }
            @if approval.state == ApprovalState::Pending {
                p class="hint" { "답은 " (approval.agent) " 앱에서 직접 해. 여기서는 답할 수 없어." }
            }
        }
    }
}

async fn list(app: &App, all: bool) -> Result<Html, Unavailable> {
    let approvals = app.client.approvals(all).await?;
    Ok(html! {
        @if approvals.is_empty() {
            (empty(if all { "승인 요청이 없었어." } else { "기다리는 승인 요청이 없어." }))
        }
        @for approval in approvals.iter().rev() { (card(&app.secrets.base, approval)) }
    })
}

pub(crate) async fn page(State(app): State<Arc<App>>, Query(query): Query<ApprovalsQuery>) -> Html {
    let base = &app.secrets.base;
    let current = |here: bool| here.then_some("page");
    let body = html! {
        ul class="filters" aria-label="범위" {
            li { a href={ (base) "/approvals" } aria-current=[current(!query.all)] { "대기" } }
            li { a href={ (base) "/approvals?all=true" } aria-current=[current(query.all)] { "지난 것까지" } }
        }
        div id="live" data-poll hx-get={ (base) "/part/approvals?all=" (query.all) }
            hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
            (list(&app, query.all).await.unwrap_or_else(|why| unavailable(&why)))
        }
    };
    shell(&app, Section::Approvals, "승인함", body).await
}

pub(crate) async fn part(
    State(app): State<Arc<App>>,
    Query(query): Query<ApprovalsQuery>,
) -> Response {
    match list(&app, query.all).await {
        Ok(markup) => markup.into_response(),
        Err(Unavailable::NotRunning) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(why) => unavailable(&why).into_response(),
    }
}
