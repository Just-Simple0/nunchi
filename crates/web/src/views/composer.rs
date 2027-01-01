//! The form that hands a task to an agent, and the answers to it.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use nunchi_core::Error;
use nunchi_core::model::AgentInfo;
use nunchi_core::room::Room;
use serde::Deserialize;

use crate::auth::Secrets;
use crate::data::{self, Unavailable};
use crate::send::{Press, Results, Sent};
use crate::{App, Lang};
use axum::Extension;

use super::{UNREAD, bind, outdated, query_value, recorded, rooms};

/// Who a composer can send to.
#[derive(Clone, Copy)]
pub(super) enum To<'a> {
    Any,
    Agent(&'a str),
    /// The agents of the room with this id.
    Room(&'a str),
    /// The first agent in the order of this room, which passes replies on by itself.
    Relay(&'a Room),
}

/// The composer under a chat. It sits outside the polled log, so typing is never disturbed.
/// Without `agents` they could not be read: then nothing can be sent until the page script
/// sees the daemon answer again. Why is said by the notice above.
pub(super) fn form(
    lang: Lang,
    secrets: &Secrets,
    to: To<'_>,
    id: &str,
    agents: Option<&[AgentInfo]>,
) -> Html {
    let base = &secrets.base;
    // Only the form that picks an agent can have none to pick.
    let empty = matches!(to, To::Any | To::Room(_)) && agents.is_some_and(<[AgentInfo]>::is_empty);
    html! {
        form id="composer" method="post" action={ (base) "/send" }
            hx-post={ (base) "/send" } hx-target="#send-result" hx-swap="innerHTML"
            hx-sync="this:drop" hx-disinherit="*" {
            input type="hidden" name="csrf" value=(secrets.csrf);
            input type="hidden" name="form" id="form-id" value=(id);
            @if let To::Room(id) = to {
                input type="hidden" name="room" value=(id);
            }
            // Only the reader chooses: see `options` and `boxes`. A browser that restores the
            // page must not choose either, and could go by the place in the list.
            @match to {
                To::Agent(id) => input type="hidden" name="agent" value=(id);,
                To::Relay(room) => (relayed(lang, room)),
                To::Any => {
                    label for="agent" { (lang.t("받을 비서", "Assistant")) }
                    select id="agent" name="agent" required autocomplete="off" data-poll
                        hx-get={ (base) "/part/agents" } hx-trigger="nunchi-agents" hx-sync="this:drop"
                        hx-swap="innerHTML" {
                        @match agents {
                            Some(agents) => (options(lang, agents)),
                            None => option value="" disabled selected { (lang.t("비서 목록 없음", "Assistant list unavailable")) },
                        }
                    }
                }
                To::Room(id) => {
                    span class="label" id="agents-label" { (lang.t("받을 비서", "Assistants")) }
                    div id="agents" class="choices" role="group" aria-labelledby="agents-label" data-poll
                        hx-get={ (base) "/part/agents?room=" (query_value(id)) }
                        hx-trigger="nunchi-agents" hx-sync="this:drop" hx-swap="innerHTML" {
                        @match agents {
                            Some(agents) => (boxes(lang, agents)),
                            None => span class="hint" { (lang.t("비서 목록 없음", "Assistant list unavailable")) },
                        }
                    }
                }
            }
            label for="prompt" { (lang.t("맡길 일", "Task")) }
            textarea id="prompt" name="prompt" rows="2" required placeholder=(lang.t("예: 내일 일정을 알려 줘", "e.g. Show tomorrow's schedule")) {}
            div class="composer-foot" {
                div class="composer-said" {
                    // Apart from the answers, which replace each other: it stays until an
                    // assistant is chosen.
                    div id="agent-note" class="warn-text" role="status" {
                        @if empty {
                            (lang.bound("맡길 비서가 없어. 데몬 설정을 확인해.", "No assistants available. Check the daemon settings."))
                        }
                    }
                    div id="send-result" role="status" {
                        @if agents.is_none() {
                            span class="error-text" { (lang.bound("지금은 못 보내.", "Can't send right now.")) }
                        }
                    }
                }
                span class="shortcut" { "⌘/Ctrl + Enter" }
                button type="submit" disabled[agents.is_none() || empty]
                    data-offline[agents.is_none()] { (lang.t("맡기기", "Send")) }
            }
        }
    }
}

/// Whom the request goes through. The daemon refuses it if that has changed since.
fn relayed(lang: Lang, room: &Room) -> Html {
    let relay = &room.relay;
    html! {
        input type="hidden" name="room" value=(room.id);
        @if let Some(first) = relay.receiver(0) { input type="hidden" name="agent" value=(first); }
        @for agent in &relay.order { input type="hidden" name="path" value=(agent); }
        input type="hidden" name="hand_overs" value=(relay.hand_overs);
        span class="label" { (lang.t("순서", "Order")) }
        div id="path" {
            @if let Some(order) = rooms::relay::whole_order(relay) {
                (lang.t("이번 요청: ", "This request: ")) (rooms::relay::path(relay))
                div class="hint" id="whole-order" { (lang.t("전체 순서: ", "Whole order: ")) (order) }
            } @else {
                (rooms::relay::path(relay))
            }
            div class="hint" {
                @match lang {
                    Lang::Ko => { (bind("보내면 답을 ")) (relay.hand_overs) (bind("번 자동으로 넘겨. 넘기기 전에 묻지 않아.")) },
                    Lang::En => {
                        "Replies are passed on automatically, "
                        @if relay.hand_overs == 1 { "once" } @else { (relay.hand_overs) " times" }
                        ", without asking you first."
                    },
                }
            }
        }
    }
}

/// The first option chooses nobody. It is what the browser itself falls back to, with any page
/// script or none, and the picker is `required`, so the form is not sent like that.
fn options(lang: Lang, agents: &[AgentInfo]) -> Html {
    html! {
        option value="" disabled selected {
            @if agents.is_empty() {
                (lang.t("비서 없음", "No assistants"))
            } @else {
                (lang.t("비서를 골라", "Choose an assistant"))
            }
        }
        @for agent in agents {
            option value=(agent.id) { (agent.id) }
        }
    }
}

/// A box for each agent, never ticked. Sent like that, the server refuses it.
fn boxes(lang: Lang, agents: &[AgentInfo]) -> Html {
    html! {
        @if agents.is_empty() {
            span class="hint" { (lang.t("비서 없음", "No assistants")) }
        }
        @for agent in agents {
            label class="choice" {
                input type="checkbox" id={ "to-" (query_value(&agent.id)) } name="agent" value=(agent.id) autocomplete="off";
                span { (agent.id) }
            }
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct AgentsQuery {
    room: Option<String>,
}

async fn choices(app: &App, room: Option<&str>) -> Result<Vec<AgentInfo>, Unavailable> {
    let agents = app.client.agents().await?;
    let Some(id) = room else { return Ok(agents) };
    let room = data::room(&app.client, id).await?;
    Ok(room.map_or_else(Vec::new, |room| rooms::members(agents, &room)))
}

pub(crate) async fn agents_part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<AgentsQuery>,
) -> Response {
    match choices(&app, query.room.as_deref()).await {
        Ok(agents) if query.room.is_some() => boxes(lang, &agents).into_response(),
        Ok(agents) => options(lang, &agents).into_response(),
        // 503 tells the page script that the daemon is off, so nothing else may answer it.
        // Either way the options on screen stay; the page's own notice says what is wrong.
        Err(Unavailable::NotRunning) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(_) => (StatusCode::NO_CONTENT, [(UNREAD, "true")]).into_response(),
    }
}

/// The answer to a form that was sent, with the id for the next one. Without one the form
/// keeps its id, which repeats this answer instead of sending again.
pub(crate) fn sent(
    lang: Lang,
    secrets: &Secrets,
    results: &Results,
    form: &str,
    fresh: Option<&str>,
    repeated: bool,
) -> Response {
    let went = |sent: &Sent| matches!(sent, Sent::Yes(_));
    let all = results.iter().all(|(_, sent)| went(sent));
    let answer = html! {
        @if repeated && all {
            span data-repeat { (lang.bound("아까 맡겼어. 새로 보내지 않았어.", "Already sent. Not sent again.")) }
        } @else if repeated {
            span data-repeat { (lang.bound("아까 누른 결과야. 새로 보내지 않았어.", "This is the earlier result. Nothing new was sent.")) }
        }
        @match &results[..] {
            [(_, Sent::Unknown)] => span class="error-text" { (unconfirmed(lang, &secrets.base)) },
            [_] => @if !repeated { (lang.t("맡겼어.", "Sent.")) },
            _ => {
                (self::results(lang, &secrets.base, results))
                // The page script unticks these, so that pressing again is for the others.
                @if !all {
                    @for (agent, _) in results.iter().filter(|(_, sent)| !matches!(sent, Sent::No(_))) {
                        span data-done=(agent) {}
                    }
                }
            },
        }
        @match fresh {
            Some(fresh) => (next_form(fresh)),
            None => (lang.bound(" 다음 일은 새로 고친 뒤에 맡겨.", " Refresh before sending another task.")),
        }
        @if results.iter().any(|(_, sent)| went(sent)) { (seen(secrets, form)) }
    };
    // The box is cleared only when the text went to everyone.
    match all {
        true => ([("hx-trigger", "sent")], answer).into_response(),
        false => answer.into_response(),
    }
}

fn unconfirmed(lang: Lang, base: &str) -> Html {
    let unknown = lang.bound(
        "보냈는지 확인하지 못했어. ",
        "Could not confirm whether the task was sent. ",
    );
    check_the_list(lang, base, unknown)
}

/// What happened with each agent.
pub(crate) fn results(lang: Lang, base: &str, results: &Results) -> Html {
    html! {
        ul class="results" {
            @for (agent, sent) in results.iter() {
                li {
                    strong { (agent) }
                    div {
                        @match sent {
                            Sent::Yes(task) => {
                                (lang.t("맡겼어. ", "Sent. "))
                                a href={ (base) "/task?id=" (query_value(task)) } { (lang.t("작업 보기", "View task")) }
                            },
                            Sent::Unknown => span class="error-text" { (unconfirmed(lang, base)) },
                            Sent::No(err) => (not_taken(lang, err)),
                        }
                    }
                }
            }
        }
    }
}

/// The answer when certainly nobody got the text.
pub(crate) fn none_sent(lang: Lang, base: &str, results: &Results) -> Html {
    // What is wrong with the daemon itself is said once.
    let all = |wrong: fn(&Error) -> bool| {
        results
            .iter()
            .all(|(_, sent)| matches!(sent, Sent::No(err) if wrong(err)))
    };
    let daemon = all(|err| matches!(err, Error::DaemonUnavailable(_)))
        || all(|err| matches!(err, Error::DaemonOutdated));
    match &results[..] {
        [(_, Sent::No(err)), rest @ ..] if rest.is_empty() || daemon => not_taken(lang, err),
        _ => self::results(lang, base, results),
    }
}

/// Why certainly no task was made.
fn not_taken(lang: Lang, err: &Error) -> Html {
    match err {
        // The page script says so differently once the daemon is back.
        Error::DaemonUnavailable(_) => html! {
            span class="error-text" data-was-off { (lang.bound("데몬이 꺼져 있어서 못 보냈어.", "Not sent. The daemon is off.")) }
        },
        // The socket is there and could not be opened, so the daemon never saw the task.
        Error::Connect(_) => html! {
            span class="error-text" { (lang.bound("데몬에 연결하지 못해서 못 보냈어.", "Not sent. Could not connect to the daemon.")) }
            (recorded(lang.t("오류 내용 (원문)", "Error (original)"), &err.to_string().into()))
        },
        Error::DaemonOutdated => html! {
            div class="error-text" data-outdated {
                (outdated(lang, "데몬이 이전 버전이라 못 보냈어.", "Not sent. The daemon is too old for this."))
            }
        },
        Error::RequestTooLarge(_) => send_failed(
            said(
                lang,
                "내용이 너무 길어서 못 보냈어. 줄여서 다시 눌러 줘.",
                "Not sent. The task is too long. Shorten it and press Send again.",
            ),
            None,
        ),
        Error::Remote(message) => refused(lang, message),
        err => refused(lang, &err.to_string().into()),
    }
}

/// Part of an answer that says a task went: tells the server that it was seen, and the same
/// words can be handed over again without a question. Only the current page script fires the
/// event, once pressing again unchanged no longer reaches whoever got them. With an older one
/// or none the text and the choice may still be there, so the server has to go on asking.
pub(crate) fn seen(secrets: &Secrets, form: &str) -> Html {
    // Both values are hex.
    let values = format!(r#"{{"csrf":"{}","form":"{form}"}}"#, secrets.csrf);
    html! {
        span data-ack=(form) hx-post={ (secrets.base) "/ack" } hx-trigger="nunchi-seen" hx-swap="none"
            hx-params="csrf,form" hx-vals=(values) {}
    }
}

/// The same words may already have been handed over. `confirm` is the form id that sends
/// them anyway. `named` are the agents it is about, where the text goes to several.
pub(crate) fn question(lang: Lang, base: &str, named: &[String], confirm: Option<&str>) -> Html {
    let names = named.join(", ");
    html! {
        span class="warn-text" data-question {
            @match lang {
                Lang::Ko if !named.is_empty() => {
                    (bind("아무에게도 안 보냈어. ")) strong { (names) }
                    (bind("에게는 이 글을 이미 맡겼을 수 있어. "))
                    a href={ (base) "/tasks" } { (bind("작업 목록")) }
                    (bind("을 먼저 확인해. 그래도 고른 비서 모두에게 맡기려면 다시 눌러."))
                },
                Lang::En if !named.is_empty() => {
                    "Nothing was sent. This task may already have been sent to " strong { (names) } ". Check the "
                    a href={ (base) "/tasks" } { "task list" }
                    " first. Press Send again to send it to everyone you chose anyway."
                },
                Lang::Ko => {
                    (bind("이 글은 이미 맡겼을 수 있어. "))
                    a href={ (base) "/tasks" } { (bind("작업 목록")) }
                    (bind("을 먼저 확인해. 그래도 맡기려면 다시 눌러."))
                },
                Lang::En => {
                    "This task may already have been sent. Check the "
                    a href={ (base) "/tasks" } { "task list" }
                    " first. Press Send again to send it anyway."
                },
            }
        }
        @if let Some(confirm) = confirm { (next_form(confirm)) }
    }
}

/// A normal POST leaves the composer behind. Only its confirming id can answer this question.
pub(crate) fn send_again(
    lang: Lang,
    secrets: &Secrets,
    input: &Press,
    id: &str,
    question: Html,
    back: Html,
) -> Html {
    let label = lang.t("그래도 맡기기", "Send anyway");
    html! {
        (maud::DOCTYPE)
        html lang=(lang.code()) {
            (super::layout::head(label))
            body class="standalone" {
                main {
                    h1 { (lang.t("다시 맡길까?", "Send again?")) }
                    p class="notice warn" { (question) }
                    form class="actions" method="post" action={ (secrets.base) "/send" } {
                        input type="hidden" name="csrf" value=(secrets.csrf);
                        input type="hidden" name="form" id="form-id" value=(id);
                        @if let Some(room) = &input.room { input type="hidden" name="room" value=(room); }
                        @for agent in &input.agents { input type="hidden" name="agent" value=(agent); }
                        @if let Some(run) = &input.run {
                            @for agent in &run.order { input type="hidden" name="path" value=(agent); }
                            input type="hidden" name="hand_overs" value=(run.hand_overs);
                        }
                        input type="hidden" name="prompt" value=(input.text.raw());
                        button type="submit" { (label) }
                    }
                    (back)
                }
            }
        }
    }
}

pub(crate) fn full(lang: Lang, base: &str) -> Html {
    html! {
        span class="error-text" data-full {
            @match lang {
                Lang::Ko => {
                    (bind("확인하지 못한 전송이 너무 많아서 지금은 더 맡길 수 없어. "))
                    a href={ (base) "/tasks" } { (bind("작업 목록")) }
                    (bind("에서 확인하고 그 전송들의 기억을 지워."))
                },
                Lang::En => {
                    "Too many unconfirmed sends. You can't send more tasks yet. Check the "
                    a href={ (base) "/tasks" } { "task list" }
                    ", then forget those sends."
                },
            }
        }
    }
}

/// The daemon answered and did not take the task.
fn refused(lang: Lang, reason: &nunchi_core::text::ExternalText) -> Html {
    if let Some(why) = rooms::refusal(lang, reason.raw()) {
        return send_failed(
            html! { (lang.bound("못 보냈어. ", "Not sent. ")) (why) },
            None,
        );
    }
    html! {
        span class="error-text" { (lang.bound("데몬이 받지 않아서 못 보냈어.", "Not sent. The daemon refused the task.")) }
        (recorded(lang.t("오류 내용 (원문)", "Error (original)"), reason))
    }
}

/// From an answer that is a page of its own to where the text was written.
pub(crate) fn way_back(lang: Lang, base: &str, room: Option<&str>) -> Html {
    html! {
        p {
            @match room {
                Some(id) => a href={ (base) "/room?id=" (query_value(id)) } { (lang.t("방으로 돌아가기", "Back to the room")) },
                None => a href={ (base) "/chat" } { (lang.t("채팅으로 돌아가기", "Back to chat")) },
            }
        }
    }
}

/// One of the dashboard's own sentences, kept readable across lines.
pub(crate) fn said(lang: Lang, ko: &str, en: &str) -> Html {
    html! { (lang.bound(ko, en)) }
}

/// `before`, then the advice to look at the task list, as a link to it.
pub(crate) fn check_the_list(lang: Lang, base: &str, before: String) -> Html {
    html! {
        (before)
        @match lang {
            Lang::Ko => {
                a href={ (base) "/tasks" } { (bind("작업 목록")) }
                (bind("을 먼저 확인해."))
            },
            Lang::En => { "Check the " a href={ (base) "/tasks" } { "task list" } " first." },
        }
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
