//! The preview and its form are one fragment. A POST renders a fresh, stable receipt.
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use nunchi_core::inbox::Action;
use nunchi_core::model::TaskState;
use nunchi_core::relay::{Asked, Language, request_message};
use nunchi_core::request::{AgentRequest, Decision, DecisionOutcome, RequestAction, RequestState};
use serde::Deserialize;
use tokio::time::timeout;

use super::{View, find, length, missing, status};
use crate::auth::same;
use crate::data::{self, RequestWork};
use crate::send::line_feeds;
use crate::views::{IdQuery, query_value};
use crate::{App, Lang};

// Four UTF-8 bytes times three bytes per percent escape, plus framing and fields.
pub(in crate::views) const MAX_BYTES: usize = 12 * nunchi_core::request::MAX_TEXT_CHARS + 8192;

// Confirmation commits a task before dispatch. Even a successful lookup cannot
// establish that the recipient has picked it up.
async fn progress(lang: Lang, app: &App, row: &AgentRequest) -> Html {
    let Some(id) = &row.task_id else {
        return html! {};
    };
    let state = match timeout(Duration::from_secs(2), data::task(&app.client, id)).await {
        Ok(Ok(Some(task))) => Some(task.state),
        Ok(Ok(None) | Err(_)) | Err(_) => None,
    };
    let class = match state {
        Some(TaskState::Failed) => "notice error",
        None => "notice warn",
        Some(_) => "notice",
    };
    html! {
        p class=(class) role="status" {
            @match state {
                Some(TaskState::Failed) => (lang.bound(
                    "작업을 만들었지만 실패했어. 글이 받을 비서에게 도착했는지는 알 수 없어. 다시 부탁하기 전에 작업을 확인해.",
                    "The task was created but failed. It’s unclear whether it reached the recipient. Check the task before asking again.")),
                None => (lang.bound(
                    "부탁을 전달하기로 했어. 작업 진행 상황은 알 수 없어.",
                    "You confirmed the request, but task progress is unknown.")),
                Some(_) => @match lang {
                    Lang::Ko => { (row.recipient) "에게 맡길 작업을 만들었어. 여러 번 눌러도 작업은 하나만 만들어." },
                    Lang::En => { "A task for " (row.recipient) " was created. Pressing more than once creates only one task." },
                },
            }
        }
    }
}

pub(super) async fn render(view: View, app: &App, row: &AgentRequest) -> Html {
    let lang = view.lang;
    let pending = row.state == RequestState::Pending;
    let origin = if pending {
        match timeout(
            Duration::from_secs(2),
            data::working_on_request(&app.client, &row.requester),
        )
        .await
        {
            Ok(Ok(work)) => work,
            Ok(Err(_)) | Err(_) => RequestWork::Unknown,
        }
    } else {
        RequestWork::None
    };
    let preview = pending.then(|| {
        request_message(
            lang.into(),
            Asked {
                requester: &row.requester,
                recipient: &row.recipient,
                text: row.text.raw(),
                nonce: &row.nonce,
            },
        )
        .into()
    });
    let progress = progress(lang, app, row).await;
    html! {
        (progress)
        dl class="facts" {
            dt { (lang.t("부탁한 비서", "From")) } dd { (row.requester) }
            dt { (lang.t("받을 비서", "To")) } dd { (row.recipient) }
            dt { (lang.t("상태", "Status")) } dd { (status(lang, row)) " " (view.timing(row)) }
            dt { (lang.t("글 길이", "Length")) } dd { (length(lang, row)) }
            @if let Some(id) = &row.task_id {
                dt { (lang.t("작업", "Task")) }
                dd { a id="request-task" class="pass-on" href={ (app.secrets.base) "/task?id=" (query_value(id)) } { (lang.t("작업 보기", "View task")) } }
            }
        }
        @match origin {
            RequestWork::Found => p class="notice warn" {
                (lang.bound("부탁한 비서도 지금 다른 비서의 부탁을 처리하고 있어.", "The sender is also working on a request from another assistant."))
            },
            RequestWork::Unknown => p class="notice warn" {
                (lang.bound("부탁한 비서가 다른 부탁을 처리 중인지 확인하지 못했어.", "Could not check whether the sender is working on another request."))
            },
            RequestWork::None => {},
        }
        h2 {
            @if pending { (lang.t("전달문 미리 보기", "Delivery preview")) }
            @else { (lang.t("부탁 내용", "Request text")) }
        }
        @if row.cleaned {
            p class="hint" { (lang.bound("보이지 않는 문자 등을 정리한 글이야.", "nunchi cleaned up the text, removing any hidden characters.")) }
        }
        div class="block text" { (preview.as_ref().unwrap_or(&row.text).shown()) }
        @if let Some(text) = &preview {
            (controls(lang, app, (row, text.raw())).await)
        }
    }
}

async fn controls(lang: Lang, app: &App, (row, text): (&AgentRequest, &str)) -> Html {
    let local = matches!(
        timeout(Duration::from_secs(2), app.client.agents()).await,
        Ok(Ok(agents)) if data::all_local(&agents, [&row.recipient])
    );
    html! {
        ul class="options" {
            li {
                @if local {
                    (lang.bound("받을 비서는 이 컴퓨터 안에서만 동작해. 글은 일반 작업으로 남아서 코딩 에이전트도 읽을 수 있어.",
                        "The recipient runs only on this computer. The text becomes a regular task that coding agents can read."))
                } @else {
                    (lang.bound("이 글은 받을 비서를 만든 회사로 가. 일반 작업으로 남아서 코딩 에이전트도 읽을 수 있어.",
                        "This text goes to the company behind the recipient. It becomes a regular task that coding agents can read."))
                }
            }
            li { (lang.bound("답이 오면 부탁한 비서와 그 회사가 바로 읽을 수 있어. 너보다 먼저 볼 수도 있어.",
                "The requester and its company can read the answer as soon as it arrives, even before you do.")) }
            li { (lang.bound("전달만 하는 거야. 결제, 메시지 발송, 통화, 예약, 삭제는 따로 확인해야 해.",
                "Delivery does not confirm payments, messages, calls, bookings or deletions.")) }
        }
        form class="actions" method="post" action={ (app.secrets.base) "/request?id=" (query_value(&row.id)) } {
            input type="hidden" name="csrf" value=(app.secrets.csrf);
            input type="hidden" name="id" value=(row.id);
            input type="hidden" name="language" value=(lang.code());
            input type="hidden" name="text" value=(text);
            button type="submit" id="deliver" name="step" value="deliver" {
                @match lang {
                    Lang::Ko => { (row.recipient) "에게 이 글 전달" },
                    Lang::En => { "Deliver this text to " (row.recipient) },
                }
            }
            button type="submit" id="decline" class="quiet" name="step" value="decline" { (lang.t("거절", "Decline")) }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Step {
    Deliver,
    Decline,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    #[serde(default)]
    csrf: String,
    id: String,
    step: Step,
    language: Language,
    text: String,
}

pub(in crate::views) async fn decide(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    Query(query): Query<IdQuery>,
    Form(input): Form<Input>,
) -> Response {
    if !same(&app.secrets.csrf, &input.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if query.id != input.id || !Action::Request(RequestAction::Get(query.id)).has_valid_id() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let decision = match input.step {
        Step::Deliver => Decision::Confirm {
            language: input.language,
            shown: line_feeds(&input.text),
        },
        Step::Decline => Decision::Decline,
    };
    let id = input.id;
    let answer = timeout(
        Duration::from_secs(10),
        app.client.decide_request(&id, decision),
    )
    .await;
    let outcome = match answer {
        Ok(Ok(value)) => Some(value),
        Ok(Err(_)) | Err(_) => None,
    };
    // A lost reply can follow a commit. Only a fresh read can supply the state and task link.
    let body = match timeout(Duration::from_secs(4), find(&app, id.clone())).await {
        Ok(Ok(Some(row))) => {
            let receipt = match (&input.step, row.state) {
                (Step::Decline, RequestState::Confirmed) => html! {
                    p class="notice warn" role="status" {
                        (lang.bound("이미 작업을 만들어서 거절할 수 없어.", "A task already exists. You cannot decline this request."))
                    }
                },
                _ => receipt(lang, row.state, outcome),
            };
            html! { (receipt) (render(View::new(lang), &app, &row).await) }
        }
        Ok(Ok(None)) => missing(lang, &app.secrets.base),
        Ok(Err(_)) | Err(_) => super::unknown(lang, &app, Some(&id)),
    };
    super::result_page(lang, &app, body).await.into_response()
}

fn receipt(lang: Lang, state: RequestState, outcome: Option<DecisionOutcome>) -> Html {
    let (ko, en) = match state {
        RequestState::Confirmed => return html! {},
        RequestState::Declined => (
            "거절한 부탁이야. 전달하지 않았어.",
            "Declined. This request was not delivered.",
        ),
        RequestState::Expired => (
            "만료된 부탁이라 전달할 수 없어.",
            "Expired. This request can no longer be delivered.",
        ),
        RequestState::Pending => match outcome {
            Some(DecisionOutcome::TextDiffers) => (
                "미리 본 글과 제출한 글이 달라서 안 보냈어. 아래 글을 다시 읽어 줘.",
                "The submitted text differs from the preview. Nothing was sent. Read the new preview below.",
            ),
            Some(DecisionOutcome::RouteOff) => {
                return html! {
                    p class="notice warn" role="status" {
                        (lang.t("받을 비서의 경로가 꺼져 있어. 아직 대기 중이야. 터미널에서 ", "The recipient’s route is off. Still waiting. In a terminal, run "))
                        (crate::views::command("nunchi route list"))
                        (lang.bound("로 사유를 확인해. 직접 경로를 켠 뒤 다시 눌러 줘.", " to check why. Enable the route yourself, then try again."))
                    }
                };
            }
            Some(DecisionOutcome::Unregistered) => (
                "부탁한 비서나 받을 비서가 데몬 설정에 없어. 설정을 확인해.",
                "The requester or recipient is not configured. Check the daemon settings.",
            ),
            Some(DecisionOutcome::TooLong) => (
                "받을 비서에게 보내기엔 글이 너무 길어. 더 짧게 부탁해 달라고 해.",
                "This text is too long for the recipient. Ask for a shorter request.",
            ),
            None
            | Some(
                DecisionOutcome::Delivered(_)
                | DecisionOutcome::Declined
                | DecisionOutcome::Expired
                | DecisionOutcome::Unknown,
            ) => (
                "결과를 확인하지 못했어. 방금 읽었을 때는 대기 중이었어. 부탁 목록에서 다시 확인해.",
                "The result is unknown. The last check showed this request waiting. Check the request list again.",
            ),
        },
    };
    let class = if state == RequestState::Pending {
        "notice warn"
    } else {
        "notice"
    };
    html! { p class=(class) role="status" { (lang.bound(ko,en)) } }
}
