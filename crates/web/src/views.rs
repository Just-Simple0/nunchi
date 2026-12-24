//! Every page and polled fragment.
//!
//! All markup is built with `maud`, which escapes each value it is given. This is the one
//! place agent and user text becomes HTML: never build markup with `format!` and never call
//! `Html::from_already_escaped`.

mod approvals;
mod chat;
mod composer;
mod layout;
mod search;
mod tasks;

use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware;
use axum::routing::{get, post};
use maud::{Html, html};
use nunchi_core::model::{ApprovalKind, TaskState};

use crate::data::Unavailable;
use crate::send::{MAX_FORM_BYTES, send};
use crate::{App, guard};

pub(crate) use composer::{send_failed, sent};

pub(crate) fn routes(app: &Arc<App>) -> Router<Arc<App>> {
    let private = Router::new()
        .route("/chat", get(chat::page))
        .route("/tasks", get(tasks::page))
        .route("/task", get(tasks::detail_page))
        .route("/approvals", get(approvals::page))
        .route("/search", get(search::page))
        .route("/part/nav", get(layout::nav_part))
        .route("/part/agents", get(composer::agents_part))
        .route("/part/chat", get(chat::part))
        .route("/part/tasks", get(tasks::part))
        .route("/part/task", get(tasks::detail_part))
        .route("/part/approvals", get(approvals::part))
        .route("/app.js", get(layout::app_js))
        .route("/htmx.js", get(layout::htmx_js))
        .route(
            "/send",
            post(send).layer(DefaultBodyLimit::max(MAX_FORM_BYTES)),
        )
        .route_layer(middleware::from_fn_with_state(app.clone(), guard::session));
    Router::new()
        .route("/", get(layout::login_page))
        .route(
            "/login",
            post(layout::login).layer(DefaultBodyLimit::max(128)),
        )
        .route("/login.js", get(layout::login_js))
        .route("/app.css", get(layout::app_css))
        .route("/favicon.svg", get(layout::favicon))
        .nest(&app.secrets.base, private)
}

/// Encodes one query value.
pub(crate) fn query_value(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn state_label(state: TaskState) -> &'static str {
    match state {
        TaskState::Submitted => "대기",
        TaskState::Working => "진행 중",
        TaskState::InputRequired => "선택 필요",
        TaskState::AwaitingApproval => "승인 필요",
        TaskState::Completed => "완료",
        TaskState::Failed => "실패",
    }
}

fn state_badge(state: TaskState) -> Html {
    html! { span class={ "badge " (state.as_str()) } { (state_label(state)) } }
}

fn kind_label(kind: ApprovalKind) -> &'static str {
    match kind {
        ApprovalKind::Choice => "선택",
        ApprovalKind::Card => "확인",
        ApprovalKind::Otp => "인증번호",
    }
}

/// A timestamp the page script writes out in the browser's time zone.
fn time(ms: i64) -> Html {
    html! { time data-ms=(ms) {} }
}

fn maybe_handled_warning() -> Html {
    html! {
        p class="notice warn" {
            "비서가 가져간 뒤에 실패해서 일부는 이미 했을 수 있어. 다시 맡기기 전에 전화·메시지·예약·결제를 확인해."
        }
    }
}

fn empty(text: &str) -> Html {
    html! { p class="empty" { (text) } }
}

fn unavailable(why: &Unavailable) -> Html {
    html! {
        @match why {
            Unavailable::NotRunning => p class="notice error" role="alert" {
                "데몬이 꺼져 있어. 터미널에서 " code { "nunchi daemon" } "을 켜면 이어서 보여 줄게."
            },
            Unavailable::Outdated => p class="notice error" role="alert" {
                "데몬이 이전 버전이라 이 화면을 못 보여 줘. 새로 빌드한 " code { "nunchi daemon" } "으로 다시 켜."
            },
            Unavailable::Other(message) => p class="notice error" role="alert" {
                "데몬에서 읽지 못했어: " (message)
            },
        }
    }
}
