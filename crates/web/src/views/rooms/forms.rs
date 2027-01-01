//! The forms that make, change, archive and restore a room. They work without the page script.

use std::sync::Arc;

use axum::Extension;
use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use maud::{Html, html};
use nunchi_core::Error;
use nunchi_core::model::AgentInfo;
use nunchi_core::room::{NewRoom, Room, RoomChange};
use nunchi_core::run::Relay;
use serde::Deserialize;

use super::run::is_running;
use super::{missing_page, refusal, relay};
use crate::auth::{random, same};
use crate::data::{self, Unavailable};
use crate::views::layout::{Section, shell};
use crate::views::{IdQuery, query_value, recorded, unavailable};
use crate::{App, Lang};

/// Why a room was not saved.
pub(super) fn not_saved(lang: Lang, err: Error) -> Html {
    let original = lang.t("오류 내용 (원문)", "Error (original)");
    if err.is_outcome_unknown() {
        return html! {
            div class="notice error" role="alert" {
                p { (lang.bound("저장했는지 확인하지 못했어. 다시 눌러도 방이 두 개가 되지는 않아.", "Could not confirm whether the change was saved. Pressing the button again won't make a second room.")) }
                (recorded(original, &err.to_string().into()))
            }
        };
    }
    if let Error::Remote(message) = &err {
        return html! {
            div class="notice error" role="alert" {
                @match refusal(lang, message.raw()) {
                    Some(why) => p { (why) },
                    None => {
                        p { (lang.bound("데몬이 받지 않아서 저장하지 못했어.", "Not saved. The daemon refused the change.")) }
                        (recorded(original, message))
                    }
                }
            }
        };
    }
    html! {
        p class="notice error" role="alert" { (lang.bound("저장하지 못했어.", "Not saved.")) }
        (unavailable(lang, &err.into()))
    }
}

/// What a room form holds, as it was typed.
struct Draft {
    id: String,
    name: String,
    agents: Vec<String>,
}

impl Draft {
    fn of(room: &Room) -> Self {
        Self {
            id: room.id.clone(),
            name: room.name.clone(),
            agents: room.agents.clone(),
        }
    }

    /// The posted fields, unless the session token is wrong. An agent is posted once for
    /// each box that is ticked.
    fn posted(app: &App, fields: Vec<(String, String)>) -> Option<Self> {
        let mut draft = Self {
            id: String::new(),
            name: String::new(),
            agents: Vec::new(),
        };
        let mut allowed = false;
        for (field, value) in fields {
            match field.as_str() {
                "csrf" => allowed = same(&app.secrets.csrf, &value),
                "id" => draft.id = value,
                "name" => draft.name = value,
                "agent" => draft.agents.push(value),
                _ => {}
            }
        }
        allowed.then_some(draft)
    }
}

/// The name and the agents, as the form for a new room and the one for an existing room show them.
fn fields(lang: Lang, draft: &Draft, agents: &[AgentInfo]) -> Html {
    // The chosen ones first: the order of the boxes is the order the room keeps.
    let others = agents
        .iter()
        .map(|agent| &agent.id)
        .filter(|id| !draft.agents.contains(id));
    html! {
        div class="field" {
            label for="room-name" { (lang.t("방 이름", "Room name")) }
            input type="text" id="room-name" name="name" value=(draft.name) required autocomplete="off"
                aria-describedby="room-name-hint" placeholder=(lang.t("예: 부산 여행", "e.g. Busan trip"));
            p class="hint" id="room-name-hint" { (lang.bound("80자까지 쓸 수 있어.", "Up to 80 characters.")) }
        }
        fieldset {
            legend { (lang.t("이 방의 비서", "Assistants in this room")) }
            p class="hint" { (lang.bound("하나 이상, 10개까지 골라.", "Choose 1 to 10.")) }
            @if draft.agents.is_empty() && agents.is_empty() {
                p class="warn-text" { (lang.bound("고를 비서가 없어. 데몬 설정을 확인해.", "No assistants available. Check the daemon settings.")) }
            }
            @for (index, id) in draft.agents.iter().chain(others).enumerate() {
                label class="choice" {
                    input type="checkbox" id={ "room-agent-" (index) } name="agent" value=(id) checked[index < draft.agents.len()];
                    span { (id) }
                }
            }
        }
        p class="notice" {
            (lang.bound("방은 nunchi 안에서만 작업을 나눠. 비서 앱의 대화는 나뉘지 않고 그대로 이어져.",
                "Rooms separate tasks inside nunchi only. In the assistant's own app, the conversation is not separated."))
        }
    }
}

async fn new_form(lang: Lang, app: &App, draft: &Draft, problem: Option<Html>) -> Html {
    let base = &app.secrets.base;
    let agents = match app.client.agents().await {
        Ok(agents) => agents,
        // Nothing to choose from yet, and nothing typed that could be lost.
        Err(err) if problem.is_none() => {
            let body = unread(lang, &format!("{base}/room/new"), &err.into());
            return shell(
                lang,
                app,
                Section::NewRoom,
                lang.t("새 방", "New room"),
                body,
            )
            .await;
        }
        Err(_) => Vec::new(),
    };
    let body = html! {
        @if let Some(problem) = problem { (problem) }
        form class="room-form" method="post" action={ (base) "/room/new" } {
            input type="hidden" name="csrf" value=(app.secrets.csrf);
            input type="hidden" name="id" value=(draft.id);
            (fields(lang, draft, &agents))
            button type="submit" { (lang.t("방 만들기", "Create room")) }
        }
    };
    shell(
        lang,
        app,
        Section::NewRoom,
        lang.t("새 방", "New room"),
        body,
    )
    .await
}

fn unread(lang: Lang, again: &str, why: &Unavailable) -> Html {
    html! {
        (unavailable(lang, why))
        a class="more" href=(again) { (lang.t("다시 불러오기", "Try again")) }
    }
}

pub(crate) async fn new_page(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
) -> Response {
    // The id names the room this form makes, so posting it twice makes one.
    let Ok(id) = random() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let draft = Draft {
        id,
        name: String::new(),
        agents: Vec::new(),
    };
    new_form(lang, &app, &draft, None).await.into_response()
}

pub(crate) async fn create(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Form(posted): Form<Vec<(String, String)>>,
) -> Response {
    let Some(draft) = Draft::posted(&app, posted) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let new = NewRoom {
        id: draft.id.clone(),
        name: draft.name.clone(),
        agents: draft.agents.clone(),
    };
    match app.client.create_room(new).await {
        Ok(room) => to_room(&app, &room.id),
        Err(err) => {
            let problem = Some(not_saved(lang, err));
            refused(new_form(lang, &app, &draft, problem).await)
        }
    }
}

/// The page that edits this room, with how it passes replies on as it was typed.
pub(super) async fn edit_again(
    lang: Lang,
    app: &App,
    room: &Room,
    typed: &Relay,
    problem: Option<Html>,
) -> Html {
    edit_form(lang, app, &Draft::of(room), Some((room, typed)), problem).await
}

/// `stored` is the room and how its form passes replies on, unless the room cannot be read.
async fn edit_form(
    lang: Lang,
    app: &App,
    draft: &Draft,
    stored: Option<(&Room, &Relay)>,
    problem: Option<Html>,
) -> Html {
    let base = &app.secrets.base;
    let id = query_value(&draft.id);
    // While they cannot be read, the ones already in the room still show.
    let agents = app.client.agents().await.unwrap_or_default();
    let body = html! {
        @if let Some(problem) = problem { (problem) }
        @if stored.is_some_and(|(room, _)| is_running(room)) {
            p class="notice warn" { (lang.bound("지금 자동으로 넘기는 중이야. 이 방의 비서를 더하거나 빼거나 방을 보관하면 그건 멈춰. 이름만 바꾸면 계속돼.",
                "Replies are being passed on right now. Adding or removing an assistant of this room, or archiving it, stops that. Changing only the name does not.")) }
        }
        form class="room-form" method="post" action={ (base) "/room/edit?id=" (id) } {
            input type="hidden" name="csrf" value=(app.secrets.csrf);
            (fields(lang, draft, &agents))
            div class="actions" {
                button type="submit" { (lang.t("저장", "Save")) }
                a class="more" href={ (base) "/room?id=" (id) } { (lang.t("취소", "Cancel")) }
            }
        }
        @if let Some((room, relay)) = stored { (relay::settings(lang, app, room, relay)) }
        h2 { (lang.t("방 보관", "Archive room")) }
        p { (lang.bound("보관하면 새 일을 맡길 수 없고 메뉴에서 빠져. 대화는 그대로 남고, 언제든 되돌릴 수 있어.",
            "An archived room takes no new tasks and leaves the menu. Its conversation stays, and you can restore it at any time.")) }
        (archive_form(lang, app, &draft.id, true))
    };
    shell(
        lang,
        app,
        Section::Room(&draft.id),
        lang.t("방 고치기", "Edit room"),
        body,
    )
    .await
}

fn archive_form(lang: Lang, app: &App, id: &str, archived: bool) -> Html {
    html! {
        form method="post" action={ (app.secrets.base) "/room?id=" (query_value(id)) } {
            input type="hidden" name="csrf" value=(app.secrets.csrf);
            input type="hidden" name="archived" value=(archived);
            @if archived {
                button type="submit" class="quiet" { (lang.t("보관하기", "Archive")) }
            } @else {
                button type="submit" { (lang.t("되돌리기", "Restore")) }
            }
        }
    }
}

pub(crate) async fn edit_page(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
) -> Response {
    match data::room(&app.client, &query.id).await {
        // Restoring comes first, and the room's own page offers that.
        Ok(Some(room)) if room.archived_ms.is_some() => to_room(&app, &room.id),
        Ok(Some(room)) => {
            let stored = Some((&room, &room.relay));
            edit_form(lang, &app, &Draft::of(&room), stored, None)
                .await
                .into_response()
        }
        Ok(None) => missing_page(lang, &app).await,
        Err(why) => {
            let again = format!(
                "{}/room/edit?id={}",
                app.secrets.base,
                query_value(&query.id)
            );
            let title = lang.t("방 고치기", "Edit room");
            let body = unread(lang, &again, &why);
            shell(lang, &app, Section::Room(&query.id), title, body)
                .await
                .into_response()
        }
    }
}

pub(crate) async fn edit(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
    Form(posted): Form<Vec<(String, String)>>,
) -> Response {
    let Some(mut draft) = Draft::posted(&app, posted) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    draft.id = query.id;
    let change = RoomChange {
        room_id: draft.id.clone(),
        name: Some(draft.name.clone()),
        agents: Some(draft.agents.clone()),
        ..Default::default()
    };
    match app.client.change_room(change).await {
        Ok(room) => to_room(&app, &room.id),
        Err(err) => {
            let problem = Some(not_saved(lang, err));
            let room = data::room(&app.client, &draft.id).await.ok().flatten();
            let stored = room.as_ref().map(|room| (room, &room.relay));
            refused(edit_form(lang, &app, &draft, stored, problem).await)
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct ArchiveForm {
    csrf: String,
    archived: bool,
}

pub(crate) async fn archive(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
    Form(input): Form<ArchiveForm>,
) -> Response {
    if !same(&app.secrets.csrf, &input.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let change = RoomChange {
        room_id: query.id.clone(),
        archived: Some(input.archived),
        ..Default::default()
    };
    match app.client.change_room(change).await {
        Ok(room) => to_room(&app, &room.id),
        Err(err) => {
            let body = html! {
                (not_saved(lang, err))
                a class="more" href={ (app.secrets.base) "/room?id=" (query_value(&query.id)) } { (lang.t("방으로 돌아가기", "Back to the room")) }
            };
            let title = lang.t("방", "Room");
            refused(shell(lang, &app, Section::Room(&query.id), title, body).await)
        }
    }
}

pub(super) fn to_room(app: &App, id: &str) -> Response {
    Redirect::to(&format!("{}/room?id={}", app.secrets.base, query_value(id))).into_response()
}

pub(super) fn refused(page: Html) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, page).into_response()
}

/// An archived room: `log` to read, and the way back.
pub(in crate::views) async fn archived_page(
    lang: Lang,
    app: &App,
    room: &Room,
    log: Html,
) -> Response {
    let body = html! {
        (log)
        div class="archived" {
            p { (lang.bound("보관한 방이야. 대화는 볼 수 있고, 새 일은 되돌린 뒤에 맡길 수 있어.",
                "This room is archived. You can read it, and send new tasks after restoring it.")) }
            (archive_form(lang, app, &room.id, false))
        }
    };
    shell(lang, app, Section::Room(&room.id), &room.name, body)
        .await
        .into_response()
}
