//! Every page and polled fragment.
//!
//! All markup is built with `maud`, which escapes each value it is given. This is the one
//! place agent and user text becomes HTML: never build markup with `format!` and never call
//! `Html::from_already_escaped`.

mod approvals;
mod chat;
mod composer;
mod layout;
mod pass;
mod requests;
mod rooms;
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
use nunchi_core::text::ExternalText;
use serde::Deserialize;

use crate::data::Unavailable;
use crate::send::{MAX_FORM_BYTES, acknowledge, forget, send};
use crate::{App, Lang, guard};

pub(crate) use composer::{
    check_the_list, full, none_sent, question, results, said, send_again, send_failed, sent,
    way_back,
};
#[cfg(test)]
pub(crate) use pass::MAX_PASS_FORM_BYTES;
pub(crate) use rooms::run::offer_stop;

/// Room for a name and ten agents, also where both are far too long.
const MAX_ROOM_FORM_BYTES: usize = 64 << 10;

/// The page or fragment of one thing.
#[derive(Deserialize)]
pub(crate) struct IdQuery {
    id: String,
}

pub(crate) fn routes(app: &Arc<App>) -> Router<Arc<App>> {
    let private = Router::new()
        .route("/chat", get(chat::page))
        .route("/tasks", get(tasks::page))
        .route("/task", get(tasks::detail_page))
        .route("/rooms", get(rooms::page))
        .route("/approvals", get(approvals::page))
        .merge(
            Router::new()
                .route("/requests", get(requests::page).post(requests::apply))
                .route("/requester", get(requests::review))
                .layer(axum::Extension(requests::Reviews::default()))
                .layer(DefaultBodyLimit::max(MAX_ROOM_FORM_BYTES)),
        )
        .route(
            "/request",
            get(requests::detail_page)
                .post(requests::decide)
                .layer(DefaultBodyLimit::max(requests::MAX_BYTES)),
        )
        .route("/search", get(search::page))
        .route("/part/nav", get(layout::nav_part))
        .route("/part/agents", get(composer::agents_part))
        .route("/part/chat", get(chat::part))
        .route("/part/room", get(chat::room_part))
        .route("/part/rooms", get(rooms::part))
        .route("/part/tasks", get(tasks::part))
        .route("/part/task", get(tasks::detail_part))
        .route("/part/approvals", get(approvals::part))
        .route("/part/requests", get(requests::part))
        .route("/part/request", get(requests::detail_part))
        .route("/part/search", get(search::part))
        .route("/app.js", get(layout::app_js))
        .route("/htmx.js", get(layout::htmx_js))
        .route(
            "/send",
            post(send).layer(DefaultBodyLimit::max(MAX_FORM_BYTES)),
        )
        .route(
            "/pass",
            get(pass::page)
                .post(pass::act)
                .layer(DefaultBodyLimit::max(pass::MAX_PASS_FORM_BYTES)),
        )
        // Each form posts to its own page, so asking for that page again shows what is stored.
        .merge(
            Router::new()
                .route("/room", get(chat::room_page).post(rooms::forms::archive))
                .route(
                    "/room/new",
                    get(rooms::forms::new_page).post(rooms::forms::create),
                )
                .route(
                    "/room/edit",
                    get(rooms::forms::edit_page).post(rooms::forms::edit),
                )
                .route(
                    "/room/relay",
                    get(rooms::relay::page).post(rooms::relay::act),
                )
                .route(
                    "/room/stop",
                    get(rooms::run::stop_page).post(rooms::run::stop),
                )
                .layer(DefaultBodyLimit::max(MAX_ROOM_FORM_BYTES)),
        )
        .route("/ack", post(acknowledge).layer(DefaultBodyLimit::max(256)))
        .route("/forget", post(forget).layer(DefaultBodyLimit::max(256)))
        .route_layer(middleware::from_fn(guard::deadline))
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
fn fragment(lang: Lang, result: Result<Html, Unavailable>) -> Response {
    match result {
        Ok(markup) => markup.into_response(),
        Err(why @ Unavailable::NotRunning) => {
            (StatusCode::SERVICE_UNAVAILABLE, unavailable(lang, &why)).into_response()
        }
        Err(why) => ([(UNREAD, "true")], unavailable(lang, &why)).into_response(),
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

impl Lang {
    pub(crate) fn bound(self, ko: &str, en: &str) -> String {
        match self {
            Self::Ko => bind(ko),
            Self::En => en.to_owned(),
        }
    }
}

/// Belongs under every notice that advises restarting the daemon.
fn restart_risk(lang: Lang) -> Html {
    html! { p class="restart-risk" { (lang.bound("다시 켜면 진행 중인 일이 끊길 수 있어.", "Restarting the daemon may interrupt tasks in progress.")) } }
}

/// What an older daemon could not do, and how to get a new one.
fn outdated(lang: Lang, ko: &str, en: &str) -> Html {
    html! {
        p {
            (lang.bound(ko, en))
            @match lang {
                Lang::Ko => { (bind(" 새로 빌드한 ")) (command("nunchi daemon")) "으로 다시\u{a0}켜." },
                Lang::En => { " Restart it with the new build of " (command("nunchi daemon")) "." },
            }
        }
        (restart_risk(lang))
    }
}

/// What a polled region shows when the daemon takes its request and never answers.
pub(crate) fn silent_notice(lang: Lang) -> Html {
    html! {
        div class="notice error" role="alert" {
            p { (lang.bound("데몬이 답하지 않아. 답하면 이어서 보여 줄게.", "The daemon isn't responding. Updates will resume when it responds.")) }
            (restart_risk(lang))
        }
    }
}

/// The same for a whole page. It asks again by itself, so it does not outlast the silence.
pub(crate) fn silent_page(lang: Lang) -> Html {
    html! {
        (DOCTYPE)
        html lang=(lang.code()) {
            (layout::head(lang.t("답 없음", "No response")))
            meta http-equiv="refresh" content="5";
            body class="login" {
                main {
                    h1 { (lang.t("답이 없어", "No response")) }
                    p { (lang.bound("데몬이 답하지 않아. 몇 초마다 다시 시도해.", "The daemon isn't responding. Retrying every few seconds.")) }
                    (restart_risk(lang))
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

fn state_label(lang: Lang, state: TaskState) -> &'static str {
    match state {
        TaskState::Submitted => lang.t("대기", "Queued"),
        TaskState::Working => lang.t("진행 중", "In progress"),
        TaskState::InputRequired => lang.t("선택 필요", "Needs input"),
        TaskState::AwaitingApproval => lang.t("승인 필요", "Needs approval"),
        TaskState::Completed => lang.t("완료", "Completed"),
        TaskState::Failed => lang.t("실패", "Failed"),
    }
}

fn state_badge(lang: Lang, state: TaskState) -> Html {
    html! { span class={ "badge " (state.as_str()) } { (state_label(lang, state)) } }
}

fn transport_label(lang: Lang, transport: Transport) -> &'static str {
    match transport {
        Transport::Local => lang.t("로컬", "Local"),
        Transport::Private => lang.t("비공개", "Private"),
        Transport::Slack => "Slack",
        Transport::Official => lang.t("공식", "Official"),
    }
}

/// Text the daemon or an agent wrote, under a label that says so. It is shown as it is, but for
/// what cannot be seen: an agent can write it, so nothing is read from it or translated.
fn recorded(label: &str, text: &ExternalText) -> Html {
    html! {
        div class="recorded" {
            span class="label" { (label) }
            div class="text" { (text.shown()) }
        }
    }
}

/// Why a task failed: what the dashboard knows, then what was recorded.
/// A warning about it goes after this, not inside it.
fn failure(lang: Lang, reason: &ExternalText) -> Html {
    html! {
        p { (lang.bound("이 일은 끝내지 못했어.", "The task could not be completed.")) }
        (recorded(lang.t("기록된 사유 (원문)", "Recorded reason (original)"), reason))
    }
}

fn kind_label(lang: Lang, kind: ApprovalKind) -> &'static str {
    match kind {
        ApprovalKind::Choice => lang.t("선택", "Choice"),
        ApprovalKind::Card => lang.t("확인", "Confirmation"),
        ApprovalKind::Otp => lang.t("인증번호", "Verification code"),
    }
}

/// A timestamp the page script writes out in the browser's time zone.
fn time(ms: i64) -> Html {
    html! { time data-ms=(ms) {} }
}

fn maybe_handled_warning(lang: Lang) -> Html {
    html! {
        p class="notice warn" {
            (lang.bound("비서가 가져간 뒤에 실패해서 일부는 이미 했을 수 있어. 다시 맡기기 전에 전화, 메시지, 예약, 결제부터 확인해.",
                "The task failed after the assistant picked it up. Some work may already be done. Check calls, messages, bookings and payments before sending it again."))
        }
    }
}

/// What an empty list says, with a link to the next step where the page has no other.
fn empty(text: String, next: Option<(String, &str)>) -> Html {
    html! {
        div class="empty" {
            p { (text) }
            @if let Some((href, label)) = next {
                a id="empty-next" href=(href) { (label) }
            }
        }
    }
}

fn unavailable(lang: Lang, why: &Unavailable) -> Html {
    let unread = lang.bound(
        "데몬에서 읽지 못했어.",
        "Could not read data from the daemon.",
    );
    let original = lang.t("오류 내용 (원문)", "Error (original)");
    html! {
        @match why {
            Unavailable::NotRunning => p class="notice error" role="alert" data-daemon-off {
                @match lang {
                    Lang::Ko => { "데몬이 꺼져 있어. 터미널에서 " (command("nunchi daemon")) (bind("을 켜면 이어서 보여 줄게.")) },
                    Lang::En => { "The daemon is off. Run " (command("nunchi daemon")) " in a terminal to resume updates." },
                }
            },
            Unavailable::Outdated => div class="notice error" role="alert" {
                (outdated(lang, "데몬이 이전 버전이라 이 화면을 못 보여 줘.", "The daemon is too old to show this page."))
            },
            Unavailable::Mismatch(message) => div class="notice error" role="alert" {
                p { (unread) }
                p {
                    @match lang {
                        Lang::Ko => { (command("nunchi web")) "과 " (command("nunchi daemon")) (bind("을 같은 빌드로 맞춰 줘.")) },
                        Lang::En => { "Use the same build for " (command("nunchi web")) " and " (command("nunchi daemon")) "." },
                    }
                }
                (restart_risk(lang))
                (recorded(original, message))
            },
            Unavailable::Other(message) => div class="notice error" role="alert" {
                p { (unread) }
                p { (lang.bound("잠시 뒤에도 같으면 터미널에서 데몬 로그를 확인해.", "If this continues, check the daemon logs in a terminal.")) }
                (recorded(original, message))
            },
        }
    }
}
