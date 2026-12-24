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
                    }
                }
                span class="shortcut" { "⌘/Ctrl + Enter" }
                button type="submit" disabled[agents.is_none()] data-offline[agents.is_none()] { "맡기기" }
            }
        }
    }
}

fn options(agents: &[AgentInfo]) -> Html {
    html! {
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
pub(crate) fn sent(outcome: Sent, fresh: Option<&str>) -> Response {
    match outcome {
        Sent::Yes => (
            [("hx-trigger", "sent")],
            html! {
                "맡겼어."
                @match fresh {
                    Some(fresh) => (next_form(fresh)),
                    None => (bind(" 다음 일은 새로 고친 뒤에 맡겨.")),
                }
            },
        )
            .into_response(),
        Sent::Unknown => unconfirmed(html! {
            span class="error-text" { (bind("보냈는지 확인하지 못했어. 작업 목록을 먼저 확인해.")) }
            @if let Some(fresh) = fresh { (next_form(fresh)) }
        }),
    }
}

/// Marks an answer about a send whose outcome is not known, so that the page goes on
/// remembering what was sent.
pub(crate) fn unconfirmed(markup: Html) -> Response {
    ([("nunchi-unconfirmed", "true")], markup).into_response()
}

/// The daemon answered and did not take the task.
pub(crate) fn send_refused(reason: &str) -> Html {
    html! {
        span class="error-text" { (bind("데몬이 받지 않아서 못 보냈어.")) }
        (recorded("오류 내용 (원문)", reason))
    }
}

pub(crate) fn send_failed(why: &str, fresh: Option<&str>) -> Html {
    html! {
        span class="error-text" { (bind(why)) }
        @if let Some(fresh) = fresh { (next_form(fresh)) }
    }
}

fn next_form(id: &str) -> Html {
    html! { input type="hidden" name="form" id="form-id" value=(id) hx-swap-oob="true"; }
}
