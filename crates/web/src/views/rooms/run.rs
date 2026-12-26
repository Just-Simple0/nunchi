//! What a room's run is doing or why it stopped, and the page that stops it. All of it works
//! without the page script.

use std::sync::Arc;

use axum::Extension;
use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use nunchi_core::Error;
use nunchi_core::room::Room;
use nunchi_core::run::{Run, RunStop};
use serde::Deserialize;

use super::forms::{refused, to_room};
use super::missing_page;
use crate::auth::same;
use crate::data::{self, Unavailable};
use crate::send::{Results, Sent};
use crate::views::composer::check_the_list;
use crate::views::layout::{Section, shell};
use crate::views::{IdQuery, query_value, unavailable};
use crate::{App, Lang};

pub(super) fn is_running(room: &Room) -> bool {
    room.run.as_ref().is_some_and(|run| run.stop.is_none())
}

/// What the room's latest run is doing, or why it stopped.
pub(in crate::views) fn status(lang: Lang, app: &App, room: &Room) -> Html {
    let base = &app.secrets.base;
    let Some(run) = &room.run else {
        return html! {};
    };
    let (step, all) = (run.step, run.hand_overs);
    let task = html! {
        a id="run-task" href={ (base) "/task?id=" (query_value(&run.task.id)) } { (lang.t("작업 보기", "View task")) }
    };
    let Some(why) = run.stop else {
        return html! {
            div id="run" class="notice run" {
                p {
                    strong { (lang.t("자동으로 넘기는 중", "Passing on automatically")) }
                    @match lang {
                        Lang::Ko => { " · " (all) "번 중 " (step) (lang.bound("번 넘겼어. 지금은 ", "")) strong { (run.task.agent) } (lang.bound("의 답을 기다려.", "")) },
                        Lang::En => { " · " (step) " of " (all) " done. Waiting for " strong { (run.task.agent) } "." },
                    }
                }
                (task)
                form method="post" action={ (base) "/room/stop?id=" (query_value(&room.id)) } {
                    input type="hidden" name="csrf" value=(app.secrets.csrf);
                    input type="hidden" name="run" value=(run.id);
                    button type="submit" id="run-stop" class="quiet" { (lang.t("멈추기", "Stop")) }
                }
            }
        };
    };
    let class = match why {
        RunStop::Done => "notice run",
        _ => "notice run warn",
    };
    html! {
        div id="run" class=(class) data-stop=(why.as_str()) {
            p {
                strong {
                    @if why == RunStop::Done { (lang.t("자동 넘기기가 끝났어", "Automatic passing is done")) }
                    @else { (lang.t("자동 넘기기가 멈췄어", "Automatic passing stopped")) }
                }
                @match lang {
                    Lang::Ko => { " · " (all) "번 중 " (step) (lang.bound("번 넘겼어. ", "")) },
                    Lang::En => { " · " (step) " of " (all) " done. " },
                }
                (reason(lang, base, run, why))
            }
            (task)
        }
    }
}

/// Why a run stopped, and what is left to the user.
fn reason(lang: Lang, base: &str, run: &Run, why: RunStop) -> Html {
    let agent = &run.task.agent;
    let said = |ko: &str, en: &str| html! { (lang.bound(ko, en)) };
    let by_hand = said(
        " 이어서 넘기려면 답 아래의 ‘넘기기’를 눌러.",
        " To go on, use “Pass on” under a reply.",
    );
    let goes_on = said(
        " 이미 넘긴 작업은 계속 진행될 수 있어.",
        " A task already handed over keeps running.",
    );
    match why {
        RunStop::Done => html! {},
        RunStop::Failed => html! {
            @match lang {
                Lang::Ko => { strong { (agent) } (lang.bound("의 작업이 실패했어.", "")) },
                Lang::En => { "The task of " strong { (agent) } " failed." },
            }
            (by_hand)
        },
        RunStop::Waiting => html! {
            @match lang {
                Lang::Ko => { strong { (agent) } (lang.bound("의 승인 요청이나 질문이 있어. 답은 그 비서의 앱에서 해. 답해도 자동으로 이어지지 않아.", "")) },
                Lang::En => { strong { (agent) } " asked for an approval or a choice. Answer in that assistant's own app. Automatic passing does not go on after that." },
            }
            (by_hand)
        },
        RunStop::RouteOff => html! {
            (said("다음 비서의 경로가 꺼져 있어서 안 넘겼어.", "The next assistant's route is off, so it was not sent."))
            (by_hand)
        },
        RunStop::Refused => html! {
            (said("다음 비서가 지금 데몬에 없어서 안 넘겼어.", "The next assistant is not set up in the daemon now, so it was not sent."))
            (by_hand)
        },
        RunStop::TooLong => html! {
            (said("답까지 합친 글이 너무 길어서 안 넘겼어. 글은 자르지 않아.", "The text with the reply is too long, so it was not sent. Nothing is cut to fit."))
        },
        RunStop::Unknown => check_the_list(
            lang,
            base,
            lang.bound(
                "비서가 알린 일을 기록하지 못했거나, 다음 비서에게 넘겼는지 확인하지 못했어. ",
                "Something an assistant reported could not be recorded, or it is unclear whether the reply was passed on. ",
            ),
        ),
        RunStop::Archived => html! {
            (said("방을 보관했어.", "The room was archived.")) (goes_on)
        },
        RunStop::Changed => html! {
            (said("비서나 순서, 횟수가 바뀌었어.", "The assistants, the order or the number changed.")) (goes_on)
        },
        RunStop::Switched => html! {
            (said("확인하고 넘기기로 바꿨어.", "You switched to confirming each time.")) (goes_on)
        },
        RunStop::Pressed => html! {
            (said("직접 멈췄어.", "You stopped it.")) (goes_on)
        },
        RunStop::Restarted => html! {
            (said("데몬이 꺼졌다가 다시 켜졌어. 저절로 이어 가지 않아.", "The daemon stopped and started again. It does not go on by itself.")) (by_hand)
        },
    }
}

/// Under an answer that nothing was sent because a run goes on: the way to stop it.
pub(crate) fn offer_stop(lang: Lang, base: &str, room: Option<&str>, results: &Results) -> Html {
    let busy = Error::RunActive.to_string();
    let refused =
        |(_, sent): &(String, Sent)| matches!(sent, Sent::No(err) if err.to_string() == busy);
    html! {
        @if let Some(room) = room && results.iter().any(refused) {
            " " a href={ (base) "/room/stop?id=" (query_value(room)) } { (lang.t("보고 멈추기", "See it and stop it")) }
        }
    }
}

async fn stop_shell(lang: Lang, app: &App, room_id: &str, what: Html) -> Html {
    let body = html! {
        (what)
        a class="more" href={ (app.secrets.base) "/room?id=" (query_value(room_id)) } { (lang.t("방으로 돌아가기", "Back to the room")) }
    };
    let title = lang.t("자동 넘기기", "Automatic passing");
    shell(lang, app, Section::Room(room_id), title, body).await
}

pub(crate) async fn stop_page(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
) -> Response {
    let what = match data::room(&app.client, &query.id).await {
        Ok(Some(room)) if room.run.is_some() => status(lang, &app, &room),
        Ok(Some(_)) => html! {
            p class="notice" { (lang.bound("자동으로 넘기고 있지 않아.", "Nothing is being passed on automatically.")) }
        },
        Ok(None) => return missing_page(lang, &app).await,
        Err(why) => unavailable(lang, &why),
    };
    stop_shell(lang, &app, &query.id, what)
        .await
        .into_response()
}

#[derive(Deserialize)]
pub(crate) struct StopForm {
    csrf: String,
    run: String,
}

pub(crate) async fn stop(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
    Form(input): Form<StopForm>,
) -> Response {
    if !same(&app.secrets.csrf, &input.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let room = match data::room(&app.client, &query.id).await {
        Ok(Some(room)) => room,
        Ok(None) => return missing_page(lang, &app).await,
        Err(why) => return unsure(lang, &app, &query.id, &why).await,
    };
    // A run stays in its room and never goes on again, so nothing can change either answer
    // before the daemon is asked.
    let why = match &room.run {
        Some(run) if run.id == input.run && run.stop.is_none() => None,
        Some(run) if run.id == input.run => Some(lang.bound(
            "이미 끝났거나 멈춘 자동 넘기기야. 아무것도 바꾸지 않았어.",
            "This had already ended or stopped. Nothing was changed.",
        )),
        _ => Some(lang.bound(
            "이 방에서 마지막으로 시작한 자동 넘기기가 아니야. 예전 것이거나 다른 방의 것이야. 아무것도 멈추지 않았어.",
            "This is not the latest automatic passing of this room. It is an earlier one or belongs to another room. Nothing was stopped.",
        )),
    };
    if let Some(why) = why {
        let what = html! {
            p class="notice error" role="alert" { (why) }
            (status(lang, &app, &room))
        };
        return refused(stop_shell(lang, &app, &room.id, what).await);
    }
    match app.client.stop_run(&input.run).await {
        Ok(room) => to_room(&app, &room.id),
        Err(err) => unsure(lang, &app, &room.id, &err.into()).await,
    }
}

async fn unsure(lang: Lang, app: &App, room_id: &str, why: &Unavailable) -> Response {
    let what = html! {
        p class="notice error" role="alert" { (lang.bound("멈췄는지 확인하지 못했어. 방에서 확인하고 다시 눌러 줘.",
            "Could not confirm that it stopped. Check the room and press Stop again.")) }
        (unavailable(lang, why))
    };
    refused(stop_shell(lang, app, room_id, what).await)
}

#[cfg(test)]
mod tests;
