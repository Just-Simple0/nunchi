//! Owner-only requests. No assistant text in the index or the navigation.

use std::borrow::Cow;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Extension;
use axum::extract::{Query, State, rejection::QueryRejection};
use axum::response::Response;
use maud::{Html, html};
use nunchi_core::inbox::Action;
use nunchi_core::relay::{Asked, request_message};
use nunchi_core::request::{AgentRequest, RequestAction, RequestQuery, RequestState};

use super::layout::{Section, shell};
use super::{IdQuery, empty, fragment, query_value, unavailable};
use crate::data::{self, RequestWork, Unavailable};
use crate::{App, Lang};

#[cfg(test)]
#[path = "../tests/agent_requests/time.rs"]
mod tests;

fn length(lang: Lang, row: &AgentRequest) -> Html {
    let n = row.text.chars().count();
    html! { (n) (lang.t("자", if n == 1 { " character" } else { " characters" })) }
}

fn status(lang: Lang, row: &AgentRequest) -> Html {
    let (class, label) = match row.state {
        RequestState::Pending => ("badge pending", lang.t("대기", "Waiting")),
        RequestState::Confirmed => ("badge submitted", lang.t("작업 생성", "Task created")),
        RequestState::Declined => ("badge", lang.t("거절", "Declined")),
        RequestState::Expired => ("badge", lang.t("만료", "Expired")),
    };
    html! { span class=(class) { (label) } }
}

fn now_ms() -> i64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(now.as_millis()).unwrap_or(i64::MAX)
}

/// The script replaces relative decision times with the reader's local clock.
fn timing(lang: Lang, row: &AgentRequest, now: i64) -> Html {
    let ms = row.decided_ms.map_or_else(
        || row.expires_ms.saturating_sub(now),
        |at| now.saturating_sub(at),
    );
    let minutes = ms.max(0) / 60_000;
    let duration = match (minutes, lang) {
        (0, _) if row.decided_ms.is_some() => {
            return html! { time data-ms=[row.decided_ms] { (lang.t("방금", "Just now")) } };
        }
        (0, Lang::Ko) => "1분 미만".into(),
        (0, Lang::En) => "Less than 1 min".into(),
        (1..60, Lang::Ko) => format!("{minutes}분"),
        (1..60, Lang::En) => format!("{minutes} min"),
        (_, Lang::Ko) => format!("{}시간 {}분", minutes / 60, minutes % 60),
        (_, Lang::En) => format!("{} hr {} min", minutes / 60, minutes % 60),
    };
    html! {
        time data-ms=[row.decided_ms] {
            (duration)
            @if row.decided_ms.is_none() { (lang.t(" 남음", " left")) } @else { (lang.t(" 전", " ago")) }
        }
    }
}

async fn list(lang: Lang, app: &App) -> Result<Html, Unavailable> {
    let page = app
        .client
        .agent_requests(RequestQuery::default())
        .await?
        .page;
    if page.requests.is_empty() {
        return Ok(empty(
            lang.bound(
                "비서가 다른 비서에게 부탁을 남기면 여기에 보여.",
                "Requests from one assistant to another will appear here.",
            ),
            None,
        ));
    }
    let split = page
        .requests
        .partition_point(|r| r.state == RequestState::Pending);
    let (waiting, recent) = page.requests.split_at(split);
    let now = now_ms();
    Ok(html! {
        @if page.more {
            p class="hint" data-partial {
                @if recent.is_empty() {
                    (lang.bound("일부만 보여 줘. 대기 중인 부탁이 더 있을 수 있어.", "Some requests are not shown. More may be waiting."))
                } @else {
                    (lang.t("더 오래된 부탁은 뺐어.", "Older requests are not shown."))
                }
            }
        }
        @for (heading, rows) in [(lang.t("대기 중", "Waiting"), waiting), (lang.t("최근 결정", "Recent decisions"), recent)] {
            @if !rows.is_empty() {
                h2 { (heading) }
                ul class="activity" {
                    @for row in rows {
                        li {
                            a id={ "request-" (row.id) } href={ (app.secrets.base) "/request?id=" (query_value(&row.id)) } {
                                strong { (row.requester) " → " (row.recipient) }
                                span class="meta" {
                                    @if row.state != RequestState::Pending { (status(lang, row)) }
                                    span { (length(lang, row)) }
                                    (timing(lang, row, now))
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn live(lang: Lang, url: String, body: Result<Html, Unavailable>) -> Html {
    html! {
        div id="live" data-poll data-read[body.is_ok()] hx-get=(url)
            hx-trigger="every 3s, refresh" hx-swap="innerHTML" {
            (body.unwrap_or_else(|why| unavailable(lang, &why)))
        }
    }
}

pub(crate) async fn page(Extension(lang): Extension<Lang>, State(app): State<Arc<App>>) -> Html {
    let url = format!("{}/part/requests", app.secrets.base);
    let body = live(lang, url, list(lang, &app).await);
    shell(
        lang,
        &app,
        Section::Requests,
        lang.t("부탁", "Requests"),
        body,
    )
    .await
}

pub(crate) async fn part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
) -> Response {
    fragment(lang, list(lang, &app).await)
}

fn missing(lang: Lang, base: &str) -> Html {
    empty(
        lang.bound("그런 부탁이 없어.", "Request not found."),
        Some((
            format!("{base}/requests"),
            lang.t("부탁 목록 보기", "View requests"),
        )),
    )
}

fn message(lang: Lang, row: &AgentRequest) -> String {
    request_message(
        lang.into(),
        Asked {
            requester: &row.requester,
            recipient: &row.recipient,
            text: &row.text,
            nonce: &row.nonce,
        },
    )
}

type Selection = Result<Query<IdQuery>, QueryRejection>;

async fn detail(lang: Lang, app: &App, selection: Selection) -> Result<Option<Html>, Unavailable> {
    let Ok(Query(IdQuery { id })) = selection else {
        return Ok(None);
    };
    if !Action::Request(RequestAction::Get(id.clone())).has_valid_id() {
        return Ok(None);
    }
    let query = RequestQuery {
        id: Some(id),
        state: None,
    };
    let Some(row) = app.client.agent_requests(query).await?.page.requests.pop() else {
        return Ok(None);
    };
    let (origin, heading, text) = match row.state {
        RequestState::Pending => (
            data::working_on_request(&app.client, &row.requester)
                .await
                .unwrap_or(RequestWork::Unknown),
            lang.t("전달문 미리 보기", "Delivery preview"),
            Cow::Owned(message(lang, &row)),
        ),
        RequestState::Confirmed | RequestState::Declined | RequestState::Expired => (
            RequestWork::None,
            lang.t("부탁 내용", "Request text"),
            Cow::Borrowed(row.text.as_str()),
        ),
    };
    Ok(Some(html! {
        dl class="facts" {
            dt { (lang.t("부탁한 비서", "From")) } dd { (row.requester) }
            dt { (lang.t("받을 비서", "To")) } dd { (row.recipient) }
            dt { (lang.t("상태", "Status")) } dd { (status(lang, &row)) " " (timing(lang, &row, now_ms())) }
            dt { (lang.t("글 길이", "Length")) } dd { (length(lang, &row)) }
            @if let Some(id) = &row.task_id {
                dt { (lang.t("작업", "Task")) }
                dd { a id="request-task" href={ (app.secrets.base) "/task?id=" (query_value(id)) } { (lang.t("작업 보기", "View task")) } }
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
        h2 { (heading) }
        @if row.cleaned {
            p class="hint" { (lang.bound("보이지 않는 문자 등을 정리한 글이야.", "nunchi cleaned up the text, removing any hidden characters.")) }
        }
        div class="block text" { (text) }
    }))
}

pub(crate) async fn detail_page(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    selection: Selection,
) -> Html {
    let base = &app.secrets.base;
    let url = selection
        .as_ref()
        .ok()
        .map(|q| format!("{base}/part/request?id={}", query_value(&q.id)));
    let body = match (url, detail(lang, &app, selection).await) {
        (Some(url), Ok(Some(body))) => live(lang, url, Ok(body)),
        (Some(url), Err(why)) => live(lang, url, Err(why)),
        _ => missing(lang, base),
    };
    shell(
        lang,
        &app,
        Section::Requests,
        lang.t("부탁 상세", "Request details"),
        body,
    )
    .await
}

pub(crate) async fn detail_part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
    selection: Selection,
) -> Response {
    let found = detail(lang, &app, selection).await;
    fragment(
        lang,
        found.map(|x| x.unwrap_or_else(|| missing(lang, &app.secrets.base))),
    )
}
