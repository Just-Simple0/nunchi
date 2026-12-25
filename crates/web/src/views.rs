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
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use maud::{DOCTYPE, Html, html};
use nunchi_core::model::{ApprovalKind, TaskState, Transport};

use crate::data::Unavailable;
use crate::send::{MAX_FORM_BYTES, acknowledge, forget, send};
use crate::{App, guard};

pub(crate) use composer::{
    check_the_list, full, question, said, seen, send_failed, send_refused, send_unconnected,
    send_while_off, sent,
};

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
        .route("/part/search", get(search::part))
        .route("/app.js", get(layout::app_js))
        .route("/htmx.js", get(layout::htmx_js))
        .route(
            "/send",
            post(send).layer(DefaultBodyLimit::max(MAX_FORM_BYTES)),
        )
        .route("/ack", post(acknowledge).layer(DefaultBodyLimit::max(256)))
        .route("/forget", post(forget).layer(DefaultBodyLimit::max(256)))
        .route_layer(middleware::from_fn_with_state(app.clone(), guard::deadline))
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

/// Set on a fragment that says why it could not be read, so the page script does not take
/// it for a successful read.
const UNREAD: &str = "nunchi-unread";

/// A polled fragment. While the daemon is off the page keeps what it already shows, unless
/// all it shows is a notice: then the notice in this answer replaces it.
fn fragment(result: Result<Html, Unavailable>) -> Response {
    match result {
        Ok(markup) => markup.into_response(),
        Err(why @ Unavailable::NotRunning) => {
            (StatusCode::SERVICE_UNAVAILABLE, unavailable(&why)).into_response()
        }
        Err(why) => ([(UNREAD, "true")], unavailable(&why)).into_response(),
    }
}

/// Keeps the words of a short Korean phrase on one line, so a line never ends on a half
/// that reads as its opposite ("안" without its verb). For the dashboard's own sentences
/// only; agent text is never touched.
fn bind(sentence: &str) -> String {
    [
        (" 수 ", "\u{a0}수\u{a0}"),
        ("답이 ", "답이\u{a0}"),
        (" 뒤", "\u{a0}뒤"),
        ("지금 글은", "지금\u{a0}글은"),
        ("작업 목록", "작업\u{a0}목록"),
        ("시 이후", "시\u{a0}이후"),
        ("다 쓰면", "다\u{a0}쓰면"),
        ("새로 ", "새로\u{a0}"),
        (" 맡겨.", "\u{a0}맡겨."),
        (" 줄게", "\u{a0}줄게"),
        (" 줘", "\u{a0}줘"),
        (" 준 ", "\u{a0}준 "),
        (" 봐", "\u{a0}봐"),
        ("안 ", "안\u{a0}"),
        ("못 ", "못\u{a0}"),
        ("두 번 ", "두\u{a0}번\u{a0}"),
        ("다시 ", "다시\u{a0}"),
        (" 거야", "\u{a0}거야"),
        (" 않아", "\u{a0}않아"),
        (" 않았어", "\u{a0}않았어"),
        (" 확인해", "\u{a0}확인해"),
    ]
    .iter()
    .fold(sentence.to_owned(), |text, (from, to)| {
        text.replace(from, to)
    })
}

/// A command to type in a terminal. It never breaks across lines.
fn command(line: &str) -> Html {
    html! { code class="cmd" { (line) } }
}

/// Restarting is not safe advice by itself: a daemon that is only slow may be doing work.
const RESTART_CUTS_WORK: &str = "다시 켜면 진행 중인 일이 끊길 수 있어.";

/// Belongs under every notice that advises restarting the daemon.
fn restart_risk() -> Html {
    html! { p class="restart-risk" { (bind(RESTART_CUTS_WORK)) } }
}

/// What a polled region shows when the daemon takes its request and never answers.
pub(crate) fn silent_notice() -> Html {
    html! {
        div class="notice error" role="alert" {
            p { (bind("데몬이 답하지 않아. 답하면 이어서 보여 줄게.")) }
            (restart_risk())
        }
    }
}

/// The same for a whole page. It asks again by itself, so it does not outlast the silence.
pub(crate) fn silent_page() -> Html {
    html! {
        (DOCTYPE)
        html lang="ko" {
            (layout::head("답 없음"))
            meta http-equiv="refresh" content="5";
            body class="login" {
                main {
                    h1 { "답이 없어" }
                    p { (bind("데몬이 답하지 않아. 몇 초마다 다시 시도해.")) }
                    (restart_risk())
                }
            }
        }
    }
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

fn transport_label(transport: Transport) -> &'static str {
    match transport {
        Transport::Local => "로컬",
        Transport::Private => "비공개",
        Transport::Slack => "Slack",
        Transport::Official => "공식",
    }
}

/// Text the daemon or an agent wrote, under a label that says so. It is shown as it is:
/// an agent can write it, so nothing is read from it or translated.
fn recorded(label: &str, text: &str) -> Html {
    html! {
        div class="recorded" {
            span class="label" { (label) }
            div class="text" { (text) }
        }
    }
}

/// Why a task failed: what the dashboard knows, then what was recorded.
/// A warning about it goes after this, not inside it.
fn failure(reason: &str) -> Html {
    html! {
        p { (bind("이 일은 끝내지 못했어.")) }
        (recorded("기록된 사유 (원문)", reason))
    }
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
            (bind("비서가 가져간 뒤에 실패해서 일부는 이미 했을 수 있어. 다시 맡기기 전에 전화, 메시지, 예약, 결제부터 확인해."))
        }
    }
}

/// What an empty list says, with a link to the next step where the page has no other.
fn empty(text: &str, next: Option<(String, &str)>) -> Html {
    html! {
        div class="empty" {
            p { (bind(text)) }
            @if let Some((href, label)) = next {
                a id="empty-next" href=(href) { (label) }
            }
        }
    }
}

fn unavailable(why: &Unavailable) -> Html {
    html! {
        @match why {
            Unavailable::NotRunning => p class="notice error" role="alert" data-daemon-off {
                "데몬이 꺼져 있어. 터미널에서 " (command("nunchi daemon")) (bind("을 켜면 이어서 보여 줄게."))
            },
            Unavailable::Outdated => div class="notice error" role="alert" {
                p {
                    (bind("데몬이 이전 버전이라 이 화면을 못 보여 줘. 새로 빌드한 "))
                    (command("nunchi daemon")) "으로 다시\u{a0}켜."
                }
                (restart_risk())
            },
            Unavailable::Mismatch(message) => div class="notice error" role="alert" {
                p { (bind("데몬에서 읽지 못했어.")) }
                p { (command("nunchi web")) "과 " (command("nunchi daemon")) (bind("을 같은 빌드로 맞춰 줘.")) }
                (restart_risk())
                (recorded("오류 내용 (원문)", message))
            },
            Unavailable::Other(message) => div class="notice error" role="alert" {
                p { (bind("데몬에서 읽지 못했어.")) }
                p { (bind("잠시 뒤에도 같으면 터미널에서 데몬 로그를 확인해.")) }
                (recorded("오류 내용 (원문)", message))
            },
        }
    }
}
