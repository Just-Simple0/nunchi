//! The form that hands a task to an agent, and the answers to it.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use nunchi_core::Error;
use nunchi_core::model::AgentInfo;

use crate::App;
use crate::auth::Secrets;
use crate::send::Sent;

use super::{UNREAD, bind, recorded};

/// The composer under a chat. It sits outside the polled log, so typing is never disturbed.
/// Without `agents` they could not be read: then nothing can be sent until the page script
/// sees the daemon answer again. Why is said by the notice above.
pub(super) fn form(
    secrets: &Secrets,
    agent: Option<&str>,
    id: &str,
    agents: Option<&[AgentInfo]>,
) -> Html {
    let base = &secrets.base;
    // Only the form that picks an agent can have none to pick.
    let empty = agent.is_none() && agents.is_some_and(<[AgentInfo]>::is_empty);
    html! {
        form id="composer" method="post" action={ (base) "/send" }
            hx-post={ (base) "/send" } hx-target="#send-result" hx-swap="innerHTML"
            hx-sync="this:drop" hx-disinherit="*" {
            input type="hidden" name="csrf" value=(secrets.csrf);
            input type="hidden" name="form" id="form-id" value=(id);
            @if let Some(id) = agent {
                input type="hidden" name="agent" value=(id);
            } @else {
                label for="agent" { "받을 비서" }
                select id="agent" name="agent" required data-poll hx-get={ (base) "/part/agents" }
                    hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
                    @match agents {
                        Some(agents) => (options(agents)),
                        None => option value="" disabled selected { "비서 목록 없음" },
                    }
                }
            }
            label for="prompt" { "맡길 일" }
            textarea id="prompt" name="prompt" rows="2" required placeholder="예: 내일 일정을 알려 줘" {}
            div class="composer-foot" {
                div id="send-result" role="status" {
                    @if agents.is_none() {
                        span class="error-text" { (bind("지금은 못 보내.")) }
                    } @else if empty {
                        span class="warn-text" data-no-agents {
                            (bind("맡길 비서가 없어. 데몬 설정을 확인해."))
                        }
                    }
                }
                span class="shortcut" { "⌘/Ctrl + Enter" }
                button type="submit" disabled[agents.is_none() || empty]
                    data-offline[agents.is_none()] { "맡기기" }
            }
        }
    }
}

fn options(agents: &[AgentInfo]) -> Html {
    html! {
        @if agents.is_empty() {
            option value="" disabled selected { "비서 없음" }
        }
        @for agent in agents {
            option value=(agent.id) { (agent.id) }
        }
    }
}

pub(crate) async fn agents_part(State(app): State<Arc<App>>) -> Response {
    match app.client.agents().await {
        Ok(agents) => options(&agents).into_response(),
        // 503 tells the page script that the daemon is off, so nothing else may answer it.
        // Either way the options on screen stay; the page's own notice says what is wrong.
        Err(Error::DaemonUnavailable(_)) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(_) => (StatusCode::NO_CONTENT, [(UNREAD, "true")]).into_response(),
    }
}

/// The answer to a form that was sent, with the id for the next one. Without one the form
/// keeps its id, which repeats this answer instead of sending again.
pub(crate) fn sent(
    secrets: &Secrets,
    outcome: Sent,
    form: &str,
    fresh: Option<&str>,
    repeated: bool,
) -> Response {
    match outcome {
        Sent::Yes => (
            [("hx-trigger", "sent")],
            html! {
                @if repeated {
                    span data-repeat { (bind("아까 맡겼어. 새로 보내지 않았어.")) }
                } @else {
                    "맡겼어."
                }
                @match fresh {
                    Some(fresh) => (next_form(fresh)),
                    None => (bind(" 다음 일은 새로 고친 뒤에 맡겨.")),
                }
                (seen(secrets, form))
            },
        )
            .into_response(),
        Sent::Unknown => html! {
            span class="error-text" { (check_the_list(&secrets.base, "보냈는지 확인하지 못했어. ")) }
            @if let Some(fresh) = fresh { (next_form(fresh)) }
        }
        .into_response(),
    }
}

/// Part of an answer that says a task went: once the page has it, htmx tells the server, and
/// the same words can be handed over again without a question.
pub(crate) fn seen(secrets: &Secrets, form: &str) -> Html {
    // Both values are hex.
    let values = format!(r#"{{"csrf":"{}","form":"{form}"}}"#, secrets.csrf);
    html! {
        span data-ack=(form) hx-post={ (secrets.base) "/ack" } hx-trigger="load, refresh" hx-swap="none"
            hx-params="csrf,form" hx-vals=(values) {}
    }
}

/// The same words may already have been handed over. `confirm` is the form id that sends
/// them anyway.
pub(crate) fn question(base: &str, confirm: Option<&str>) -> Html {
    html! {
        span class="warn-text" data-question {
            (bind("이 글은 이미 맡겼을 수 있어. "))
            a href={ (base) "/tasks" } { (bind("작업 목록")) }
            (bind("을 먼저 확인해. 그래도 맡기려면 다시 눌러."))
        }
        @if let Some(confirm) = confirm { (next_form(confirm)) }
    }
}

pub(crate) fn full(base: &str) -> Html {
    html! {
        span class="error-text" data-full {
            (bind("확인하지 못한 전송이 너무 많아서 지금은 더 맡길 수 없어. "))
            a href={ (base) "/tasks" } { (bind("작업 목록")) }
            (bind("에서 확인하고 그 전송들의 기억을 지워."))
        }
    }
}

/// The daemon answered and did not take the task.
pub(crate) fn send_refused(reason: &str) -> Html {
    html! {
        span class="error-text" { (bind("데몬이 받지 않아서 못 보냈어.")) }
        (recorded("오류 내용 (원문)", reason))
    }
}

/// One of the dashboard's own sentences, kept readable across lines.
pub(crate) fn said(sentence: &str) -> Html {
    html! { (bind(sentence)) }
}

/// `before`, then the advice to look at the task list, as a link to it.
pub(crate) fn check_the_list(base: &str, before: &str) -> Html {
    html! {
        (bind(before))
        a href={ (base) "/tasks" } { (bind("작업 목록")) }
        (bind("을 먼저 확인해."))
    }
}

/// The daemon was off. The page script says so differently once it is back.
pub(crate) fn send_while_off() -> Response {
    html! {
        span class="error-text" data-was-off { (bind("데몬이 꺼져 있어서 못 보냈어.")) }
    }
    .into_response()
}

/// The socket is there and could not be opened, so the daemon never saw the task.
pub(crate) fn send_unconnected(reason: &str) -> Html {
    html! {
        span class="error-text" { (bind("데몬에 연결하지 못해서 못 보냈어.")) }
        (recorded("오류 내용 (원문)", reason))
    }
}

pub(crate) fn send_failed(why: Html, fresh: Option<&str>) -> Html {
    html! {
        span class="error-text" { (why) }
        @if let Some(fresh) = fresh { (next_form(fresh)) }
    }
}

fn next_form(id: &str) -> Html {
    html! { input type="hidden" name="form" id="form-id" value=(id) hx-swap-oob="true"; }
}
