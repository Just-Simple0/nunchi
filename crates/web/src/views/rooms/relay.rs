//! How a room passes replies on: the settings and the page that confirms the automatic mode.
//! Both work without the page script.

use std::sync::Arc;

use axum::Extension;
use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use maud::{Html, html};
use nunchi_core::Error;
use nunchi_core::room::{Room, RoomChange};
use nunchi_core::run::Relay;

use super::forms::{edit_again, not_saved, refused, to_room};
use super::missing_page;
use super::run::is_running;
use crate::auth::same;
use crate::data;
use crate::send::{Switched, issue_switch, switch};
use crate::views::layout::{Section, frame, nav, shell};
use crate::views::{IdQuery, query_value, unavailable};
use crate::{App, Lang};

/// Everyone a request goes through, in turn.
pub(in crate::views) fn path(relay: &Relay) -> String {
    let stops: Vec<&str> = (0..=relay.hand_overs)
        .filter_map(|step| relay.receiver(step))
        .map(String::as_str)
        .collect();
    stops.join(" → ")
}

/// The whole stored order, where one request takes another way: not to everyone, or round again.
pub(in crate::views) fn whole_order(relay: &Relay) -> Option<String> {
    (relay.order.len() != usize::from(relay.hand_overs) + 1).then(|| relay.order.join(" → "))
}

/// The part of the page that edits a room. `relay` is what its form holds: what is
/// stored, or what was typed into a refused one.
pub(super) fn settings(lang: Lang, app: &App, room: &Room, relay: &Relay) -> Html {
    let action = format!(
        "{}/room/relay?id={}",
        app.secrets.base,
        query_value(&room.id)
    );
    html! {
        h2 id="relay" { (lang.t("답 넘기는 방식", "How replies are passed on")) }
        @if room.relay.automatic {
            p { strong { (lang.t("지금: 자동으로 넘기기", "Now: automatic")) } }
            p id="relay-path" { (path(&room.relay)) }
            form method="post" action=(action) {
                input type="hidden" name="csrf" value=(app.secrets.csrf);
                button type="submit" name="step" value="off" { (lang.t("확인하고 넘기기로 바꾸기", "Switch to confirming each time")) }
            }
        } @else {
            p { strong { (lang.t("지금: 확인하고 넘기기", "Now: confirm each time")) } }
            p { (lang.bound("답마다 읽고 직접 눌러야 넘어가.", "A reply is passed on only after you read it and press Send.")) }
        }
        @if room.agents.len() < 2 {
            p class="hint" { (lang.bound("자동으로 넘기려면 이 방에 비서가 둘 이상 있어야 해.", "Automatic mode needs at least two assistants in this room.")) }
        } @else {
            form class="room-form relay-form" method="post" action=(action) {
                input type="hidden" name="csrf" value=(app.secrets.csrf);
                fieldset {
                    legend { (lang.t("자동으로 넘기는 순서", "Order for automatic mode")) }
                    p class="hint" { (lang.bound("1번이 먼저 받고, 마지막 다음에는 1번으로 돌아가. 둘 이상 골라.",
                        "Number 1 goes first. After the last one it starts again at number 1. Choose at least two.")) }
                    ol class="turns" {
                        @for turn in 0..room.agents.len() {
                            li {
                                label for={ "turn-" (turn) } { (turn + 1) (lang.t("번", "")) }
                                select id={ "turn-" (turn) } name="agent" required[turn < 2] autocomplete="off" {
                                    @let chosen = relay.order.get(turn);
                                    option value="" selected[chosen.is_none()] {
                                        @if turn < 2 { (lang.t("비서를 골라", "Choose an assistant")) }
                                        @else { (lang.t("없음", "None")) }
                                    }
                                    @for agent in &room.agents {
                                        option value=(agent) selected[chosen == Some(agent)] { (agent) }
                                    }
                                }
                            }
                        }
                    }
                }
                div class="field" {
                    label for="hand-overs" { (lang.t("한 번 맡긴 뒤 넘기는 횟수", "Hand-overs after one request")) }
                    select id="hand-overs" name="hand_overs" autocomplete="off" {
                        @for count in 1..=10u8 { option value=(count) selected[count == relay.hand_overs] { (count) } }
                    }
                }
                button type="submit" name="step" value="review" class=[room.relay.automatic.then_some("quiet")] {
                    (lang.t("다음: 자동으로 넘기기 확인", "Next: review automatic mode"))
                }
            }
        }
    }
}

/// The page that turns the automatic mode on, after saying what can go wrong. Its id does so
/// once, for exactly the room, the order and the number shown here.
async fn review(
    lang: Lang,
    app: &App,
    room: &Room,
    relay: &Relay,
    problem: Option<Html>,
) -> Response {
    let base = &app.secrets.base;
    let Ok(id) = issue_switch(app, &room.id, relay) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let failed = problem.is_some();
    let tasks = u16::from(relay.hand_overs) + 1;
    let section = Section::Room(&room.id);
    let menu = nav(lang, app, section).await;
    let receivers = (1..=relay.hand_overs).filter_map(|step| relay.receiver(step));
    let body = html! {
        @if let Some(problem) = problem { (problem) }
        dl class="facts" {
            dt { (lang.t("방", "Room")) } dd { (room.name) }
            @if let Some(order) = whole_order(relay) {
                dt { (lang.t("전체 순서", "Whole order")) } dd id="review-order" { (order) }
                dt { (lang.t("한 번 맡기면", "One request")) } dd id="review-path" { (path(relay)) }
            } @else {
                dt { (lang.t("순서", "Order")) } dd id="review-path" { (path(relay)) }
            }
            dt { (lang.t("넘기는 횟수", "Hand-overs")) } dd { (relay.hand_overs) }
        }
        h2 { (lang.t("켜기 전에 확인해", "Before you turn it on")) }
        ul class="options" {
            li { (lang.bound("답에 숨은 지시가 있으면 다음 비서가 따를 수 있어. 따르지 말라는 안내를 붙이지만 완전히 막지는 못해.",
                "A reply can carry hidden instructions to the next assistant. nunchi adds a warning, but that cannot fully prevent it.")) }
            li {
                @if data::all_local(&menu.agents, receivers) {
                    (lang.bound("네가 먼저 읽지 않은 글이 다음 비서에게 전달돼. 답을 넘겨받는 비서는 모두 이 컴퓨터 안에서만 동작해.",
                        "The text goes to the next assistant before you have read it. Every assistant that gets a passed-on reply runs only on this computer."))
                } @else {
                    (lang.bound("네가 먼저 읽지 않은 글이 다음 비서를 만든 회사로 보내져.",
                        "The text goes to the company behind the next assistant before you have read it."))
                }
            }
            li {
                @match lang {
                    Lang::Ko => { (lang.bound("일을 한 번 맡기면 작업이 ", "")) (tasks) (lang.bound("개까지 생기고, 그만큼 비서의 사용 한도를 써.", "")) },
                    Lang::En => { "One request can make up to " (tasks) " tasks, which use up your assistants' quotas." },
                }
            }
            li { (lang.bound("결제, 메시지, 통화, 예약은 지금처럼 비서 앱에서 직접 승인해. 비서가 승인이나 선택을 기다리면 넘기기를 멈춰.",
                "You still approve payments, messages, calls and bookings in the assistant's own app. Passing on stops when an assistant waits for an approval or a choice.")) }
        }
        @if is_running(room) {
            p class="notice warn" { (lang.bound("지금 자동으로 넘기는 중이야. 순서나 횟수를 바꾸면 그건 멈춰.",
                "Replies are being passed on right now. Changing the order or the number stops that.")) }
        }
        form class="actions" method="post" action={ (base) "/room/relay?id=" (query_value(&room.id)) } {
            input type="hidden" name="csrf" value=(app.secrets.csrf);
            input type="hidden" name="form" value=(id);
            @for agent in &relay.order { input type="hidden" name="agent" value=(agent); }
            input type="hidden" name="hand_overs" value=(relay.hand_overs);
            button type="submit" name="step" value="on" { (lang.t("자동으로 넘기기 켜기", "Turn on automatic mode")) }
            button type="submit" name="step" value="edit" class="quiet" { (lang.t("고치기", "Edit")) }
        }
    };
    let title = lang.t("자동으로 넘기기", "Automatic mode");
    let page = frame(lang, app, section, title, menu.markup, body);
    match failed {
        true => refused(page),
        false => page.into_response(),
    }
}

/// The settings are part of the page that edits the room.
pub(crate) async fn page(State(app): State<Arc<App>>, Query(query): Query<IdQuery>) -> Response {
    let id = query_value(&query.id);
    Redirect::to(&format!("{}/room/edit?id={id}", app.secrets.base)).into_response()
}

pub(crate) async fn act(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    let (mut allowed, mut step, mut id) = (false, String::new(), String::new());
    let mut relay = Relay {
        automatic: true,
        ..Default::default()
    };
    for (field, value) in fields {
        match field.as_str() {
            "csrf" => allowed = same(&app.secrets.csrf, &value),
            "step" => step = value,
            "form" => id = value,
            "agent" if !value.is_empty() => relay.order.push(value),
            // Zero is refused like any other number out of range.
            "hand_overs" => relay.hand_overs = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    if !allowed {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut change = RoomChange {
        room_id: query.id.clone(),
        ..Default::default()
    };
    // What a daemon that was asked did not do, and whether an earlier press asked it.
    let (mut failed, mut before) = (None, false);
    if step == "off" {
        change.automatic = Some(false);
        match app.client.change_room(change).await {
            Ok(room) => return to_room(&app, &room.id),
            Err(err) => failed = Some(err),
        }
    } else if step == "on" {
        change.automatic = Some(true);
        change.order = Some(relay.order.clone());
        change.hand_overs = Some(relay.hand_overs);
        let client = app.client.clone();
        let change = async move { client.change_room(change).await };
        match switch(&app, &id, (&query.id, &relay), change).await {
            Switched::Now(Ok(room)) => return to_room(&app, &room.id),
            Switched::Now(Err(err)) => failed = Some(err),
            Switched::Before => before = true,
            Switched::Unconfirmed => {}
        }
    }
    let title = lang.t("자동으로 넘기기", "Automatic mode");
    let problem = failed.map(|err| not_saved(lang, err));
    let room = match data::room(&app.client, &query.id).await {
        Ok(Some(room)) => room,
        Ok(None) => return missing_page(lang, &app).await,
        Err(why) => {
            let body = problem.unwrap_or_else(|| unavailable(lang, &why));
            return refused(shell(lang, &app, Section::Room(&query.id), title, body).await);
        }
    };
    if room.archived_ms.is_some() {
        let archived = || not_saved(lang, Error::Remote(Error::RoomArchived.to_string().into()));
        let body = problem.unwrap_or_else(archived);
        return refused(shell(lang, &app, Section::Room(&query.id), title, body).await);
    }
    // A second press of the button that turned it on.
    if before && room.relay == relay {
        return to_room(&app, &room.id);
    }
    if problem.is_some() {
        // The form that switches back holds no order.
        let shown = if step == "off" { &room.relay } else { &relay };
        return refused(edit_again(lang, &app, &room, shown, problem).await);
    }
    if step == "edit" {
        return edit_again(lang, &app, &room, &relay, None)
            .await
            .into_response();
    }
    if let Err(err) = relay.check(&room.agents) {
        // Worded as the daemon would report it.
        let problem = not_saved(lang, Error::Remote(err.to_string().into()));
        return refused(edit_again(lang, &app, &room, &relay, Some(problem)).await);
    }
    let unconfirmed = (step == "on").then(|| {
        html! {
            p class="notice error" role="alert" {
                (lang.bound("아무것도 바꾸지 않았어. 확인 화면에서 본 설정과 다르거나 그 화면이 오래됐어. 아래 내용을 읽고 다시 눌러 줘.",
                    "Nothing was changed. This is not what a confirmation page showed, or that page is out of date. Read this and press again."))
            }
        }
    });
    review(lang, &app, &room, &relay, unconfirmed).await
}
