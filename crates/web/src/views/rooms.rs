//! The list of rooms and what its other pages share. The forms are in `forms`, the chat of a
//! room is in `chat`.

use std::sync::Arc;

use axum::Extension;
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use nunchi_core::Error;
use nunchi_core::model::AgentInfo;
use nunchi_core::room::{Room, RoomQuery};
use serde::Deserialize;

use super::layout::{Section, shell};
use super::{empty, fragment, query_value, unavailable};
use crate::data::{self, Unavailable};
use crate::{App, Lang};

pub(super) mod forms;
pub(super) mod relay;
pub(super) mod run;

/// The agents a room can send to now, in the room's order.
pub(super) fn members(agents: Vec<AgentInfo>, room: &Room) -> Vec<AgentInfo> {
    let place = |agent: &AgentInfo| room.agents.iter().position(|id| *id == agent.id);
    let mut inside: Vec<AgentInfo> = agents
        .into_iter()
        .filter(|agent| place(agent).is_some())
        .collect();
    inside.sort_by_key(place);
    inside
}

/// A rule about rooms that the daemon refused something for, in the page's language. It
/// reports errors as text, so its own wording of each is compared whole.
pub(super) fn refusal(lang: Lang, message: &str) -> Option<String> {
    [
        (
            Error::InvalidRoomName,
            "이름은 1자에서 80자까지 한 줄로 적어 줘.",
            "Enter a name of 1 to 80 characters on one line.",
        ),
        (
            Error::InvalidRoomAgents,
            "비서를 하나 이상, 10개까지 골라 줘.",
            "Choose 1 to 10 assistants.",
        ),
        (
            Error::TooManyRooms,
            "열린 방이 이미 200개야. 다른 방을 먼저 보관해 줘.",
            "There are already 200 open rooms. Archive another room first.",
        ),
        (
            Error::RoomIdTaken,
            "이 화면으로 이미 방을 만들었어. 모든 방에서 확인해.",
            "This form already created a room. Check All rooms.",
        ),
        (
            Error::RoomArchived,
            "보관한 방이야. 먼저 되돌려 줘.",
            "This room is archived. Restore it first.",
        ),
        (
            Error::AgentNotInRoom,
            "이 비서는 이 방에 없어.",
            "This assistant is not in the room.",
        ),
        (
            Error::InvalidRelay,
            "이 방의 서로 다른 비서를 둘 이상 고르고, 넘기는 횟수는 1번에서 10번으로 정해 줘.",
            "Choose at least two different assistants of this room, and 1 to 10 hand-overs.",
        ),
        (
            Error::RunNotAsShown,
            "이 방의 넘기는 방식이 이 화면과 달라. 새로 고쳐서 순서와 횟수를 확인해 줘.",
            "This room no longer passes replies on the way this page shows. Refresh and check the order and the number.",
        ),
        (
            Error::RunActive,
            "이 방에서 자동으로 넘기는 중이야. 끝나거나 멈춘 뒤에 보낼 수 있어.",
            "Replies are being passed on automatically in this room. You can send after it ends or you stop it.",
        ),
    ]
    .into_iter()
    .find(|(error, ..)| error.to_string() == message)
    .map(|(_, ko, en)| lang.bound(ko, en))
}

pub(super) fn missing(lang: Lang, base: &str) -> Html {
    empty(
        lang.bound("그런 방이 없어.", "Room not found."),
        Some((
            format!("{base}/rooms"),
            lang.t("모든 방 보기", "View all rooms"),
        )),
    )
}

pub(super) async fn missing_page(lang: Lang, app: &App) -> Response {
    let body = missing(lang, &app.secrets.base);
    shell(lang, app, Section::Rooms, lang.t("방", "Room"), body)
        .await
        .into_response()
}

#[derive(Deserialize)]
pub(crate) struct ListQuery {
    #[serde(default)]
    archived: bool,
    before: Option<String>,
}

async fn list(lang: Lang, app: &App, query: &ListQuery) -> Result<Html, Unavailable> {
    let base = &app.secrets.base;
    let wanted = RoomQuery {
        archived: query.archived,
        before: query.before.clone(),
        ..Default::default()
    };
    let page = data::rooms(&app.client, wanted).await?;
    Ok(html! {
        @if page.rooms.is_empty() {
            @if query.archived {
                (empty(lang.bound("보관한 방이 없어.", "No archived rooms."), None))
            } @else {
                (empty(lang.bound("열린 방이 없어. 주제마다 방을 만들면 그 방의 작업만 모아 볼 수 있어.", "No open rooms. Make a room per topic to see only its tasks."),
                    Some((format!("{base}/room/new"), lang.t("새 방 만들기", "Create a room")))))
            }
        }
        ul class="activity" {
            @for room in &page.rooms {
                li {
                    a id={ "room-" (room.id) } href={ (base) "/room?id=" (query_value(&room.id)) } {
                        span class="name" { (room.name) }
                        @if room.relay.automatic { span class="hint" { (lang.t("자동으로 넘기기", "Automatic")) } }
                        span class="hint" { (room.agents.join(", ")) }
                    }
                }
            }
        }
        @if let Some(next) = &page.next {
            a class="more" id="older" href={ (base) "/rooms?archived=" (query.archived) "&before=" (query_value(next)) } {
                (lang.t("이전 방 더 보기", "View older rooms"))
            }
        }
    })
}

pub(crate) async fn page(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<ListQuery>,
) -> Html {
    let base = &app.secrets.base;
    let current = |here: bool| here.then_some("page");
    let list = list(lang, &app, &query).await;
    let before = query
        .before
        .as_deref()
        .map_or_else(String::new, |id| format!("&before={}", query_value(id)));
    let body = html! {
        ul class="filters" aria-label=(lang.t("범위", "Scope")) {
            li { a href={ (base) "/rooms" } aria-current=[current(!query.archived)] { (lang.t("열린 방", "Open")) } }
            li { a href={ (base) "/rooms?archived=true" } aria-current=[current(query.archived)] { (lang.t("보관한 방", "Archived")) } }
        }
        div id="live" data-poll data-read[list.is_ok()] hx-get={ (base) "/part/rooms?archived=" (query.archived) (before) }
            hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
            (list.unwrap_or_else(|why| unavailable(lang, &why)))
        }
    };
    shell(
        lang,
        &app,
        Section::Rooms,
        lang.t("모든 방", "All rooms"),
        body,
    )
    .await
}

pub(crate) async fn part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<ListQuery>,
) -> Response {
    fragment(lang, list(lang, &app, &query).await)
}
