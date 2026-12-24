//! The form that hands a task to an agent, and the answers to it.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use nunchi_core::model::AgentInfo;

use crate::App;
use crate::auth::Secrets;
use crate::send::Sent;

/// The composer under a chat. It sits outside the polled log, so typing is never disturbed.
pub(super) fn form(secrets: &Secrets, agent: Option<&str>, id: &str, agents: &[AgentInfo]) -> Html {
    let base = &secrets.base;
    html! {
        form id="composer" method="post" action={ (base) "/send" }
            hx-post={ (base) "/send" } hx-target="#send-result" hx-swap="innerHTML"
            hx-sync="this:drop" hx-disabled-elt="find button" hx-disinherit="*" {
            input type="hidden" name="csrf" value=(secrets.csrf);
            input type="hidden" name="form" id="form-id" value=(id);
            @if let Some(id) = agent {
                input type="hidden" name="agent" value=(id);
            } @else {
                label class="picker" for="agent" { "받을 비서" }
                select id="agent" name="agent" required data-poll hx-get={ (base) "/part/agents" }
                    hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
                    (options(agents))
                }
            }
            label class="sr" for="prompt" { "맡길 일" }
            textarea id="prompt" name="prompt" rows="2" required placeholder="맡길 일을 적어" {}
            div class="composer-foot" {
                div id="send-result" role="status" {}
                span class="shortcut" { "⌘/Ctrl + Enter" }
                button type="submit" { "맡기기" }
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
        // Keep the options already on screen; the navigation says what is wrong.
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// The answer to a form that was sent, with the id for the next one.
pub(crate) fn sent(outcome: Sent, fresh: &str) -> Response {
    match outcome {
        Sent::Yes => (
            [("hx-trigger", "sent")],
            html! { "맡겼어." (next_form(fresh)) },
        )
            .into_response(),
        Sent::Unknown => html! {
            span class="error-text" { "보냈는지 확인하지 못했어. 작업 목록을 먼저 확인해." }
            (next_form(fresh))
        }
        .into_response(),
    }
}

pub(crate) fn send_failed(why: &str, fresh: Option<&str>) -> Html {
    html! {
        span class="error-text" { (why) }
        @if let Some(fresh) = fresh { (next_form(fresh)) }
    }
}

fn next_form(id: &str) -> Html {
    html! { input type="hidden" name="form" id="form-id" value=(id) hx-swap-oob="true"; }
}
