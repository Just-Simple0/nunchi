//! Owner-only requests. No assistant text in the index or the navigation.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Extension;
use axum::extract::{Query, State, rejection::QueryRejection};
use axum::response::Response;
use maud::{Html, html};
use nunchi_core::inbox::Action;
use nunchi_core::request::{
    AgentRequest, AgentRequests, RequestAction, RequestQuery, RequestState,
};
use tokio::time::timeout;

use super::layout::{Section, frame, navigation, shell};
use super::{IdQuery, empty, fragment, query_value, unavailable};
use crate::data::Unavailable;
use crate::{App, Lang};

mod decision;
mod settings;
pub(super) use decision::{MAX_BYTES, decide};
pub(super) use settings::{Reviews, apply, review};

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

#[derive(Clone, Copy)]
enum Surface {
    Page,
    Poll,
}

#[derive(Clone, Copy)]
struct View {
    lang: Lang,
    surface: Surface,
    now: i64,
}

impl View {
    fn new(lang: Lang, surface: Surface) -> Self {
        Self {
            lang,
            surface,
            now: now_ms(),
        }
    }

    fn timing(self, row: &AgentRequest) -> Html {
        // Full pages work without JavaScript. Polls only carry the stable instant so
        // neither a countdown nor a neighbouring decision can replace a live form.
        let remaining = row.decided_ms.is_none().then_some(row.expires_ms);
        html! {
            time data-ms=[row.decided_ms] data-remaining=[remaining] {
                @if matches!(self.surface, Surface::Page) { (relative(self.lang, row, self.now)) }
            }
        }
    }
}

fn relative(lang: Lang, row: &AgentRequest, now: i64) -> Html {
    let ms = row.decided_ms.map_or_else(
        || row.expires_ms.saturating_sub(now),
        |at| now.saturating_sub(at),
    );
    let minutes = ms.max(0) / 60_000;
    let duration = match (minutes, lang) {
        (0, _) if row.decided_ms.is_some() => {
            return html! { (lang.t("방금", "Just now")) };
        }
        (0, Lang::Ko) => "1분 미만".into(),
        (0, Lang::En) => "Less than 1 min".into(),
        (1..60, Lang::Ko) => format!("{minutes}분"),
        (1..60, Lang::En) => format!("{minutes} min"),
        (_, Lang::Ko) => format!("{}시간 {}분", minutes / 60, minutes % 60),
        (_, Lang::En) => format!("{} hr {} min", minutes / 60, minutes % 60),
    };
    html! {
        (duration)
        @if row.decided_ms.is_none() { (lang.t(" 남음", " left")) } @else { (lang.t(" 전", " ago")) }
    }
}

fn list(view: View, app: &App, data: &AgentRequests) -> Html {
    html! {
        (rows(view, app, data))
        (settings::links(view.lang, app, data))
    }
}

fn rows(view: View, app: &App, data: &AgentRequests) -> Html {
    let lang = view.lang;
    let page = &data.page;
    if page.requests.is_empty() {
        let message = if !data.requesters.is_empty() && data.requesters.values().all(|on| !on) {
            lang.bound(
                "아직 부탁이 없어. 아래에서 비서를 고르고 부탁을 켜 줘.",
                "No requests yet. Choose an assistant below to turn on requests.",
            )
        } else {
            lang.bound(
                "비서가 다른 비서에게 부탁을 남기면 여기에 보여.",
                "Requests from one assistant to another will appear here.",
            )
        };
        return empty(message, None);
    }
    let split = page
        .requests
        .partition_point(|r| r.state == RequestState::Pending);
    let (waiting, recent) = page.requests.split_at(split);
    html! {
        @if page.more {
            p class="hint" data-partial {
                @if recent.is_empty() {
                    (lang.bound("일부만 보여 줘. 대기 중인 부탁이 더 있을 수 있어.", "Some requests are not shown. More may be waiting."))
                } @else {
                    (lang.t("더 일찍 결정한 부탁은 뺐어.", "Requests decided earlier are not shown."))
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
                                    (view.timing(row))
                                }
                            }
                        }
                    }
                }
            }
        }
    }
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
    let body = match app.client.agent_requests(RequestQuery::default()).await {
        Ok(data) => index(lang, &app, &data),
        Err(why) => live(
            lang,
            format!("{}/part/requests", app.secrets.base),
            Err(why.into()),
        ),
    };
    shell(
        lang,
        &app,
        Section::Requests,
        lang.t("부탁", "Requests"),
        body,
    )
    .await
}

fn index(lang: Lang, app: &App, data: &AgentRequests) -> Html {
    let url = format!("{}/part/requests", app.secrets.base);
    live(
        lang,
        url,
        Ok(list(View::new(lang, Surface::Page), app, data)),
    )
}

pub(crate) async fn part(
    Extension(lang): Extension<Lang>,
    State(app): State<Arc<App>>,
) -> Response {
    let data = app.client.agent_requests(RequestQuery::default()).await;
    fragment(
        lang,
        data.map(|data| list(View::new(lang, Surface::Poll), &app, &data))
            .map_err(Into::into),
    )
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

type Selection = Result<Query<IdQuery>, QueryRejection>;

async fn detail(view: View, app: &App, selection: Selection) -> Result<Option<Html>, Unavailable> {
    let Ok(Query(IdQuery { id })) = selection else {
        return Ok(None);
    };
    if !Action::Request(RequestAction::Get(id.clone())).has_valid_id() {
        return Ok(None);
    }
    match find(app, id).await? {
        Some(row) => Ok(Some(decision::render(view, app, &row).await)),
        None => Ok(None),
    }
}

async fn find(app: &App, id: String) -> Result<Option<AgentRequest>, Unavailable> {
    let query = RequestQuery {
        id: Some(id),
        state: None,
    };
    Ok(app.client.agent_requests(query).await?.page.requests.pop())
}

fn unknown(lang: Lang, app: &App, id: Option<&str>) -> Html {
    html! {
        p class="notice error" role="alert" {
            (lang.bound("결과를 확인하지 못했어. 데몬이 응답하면 부탁과 설정을 다시 확인해.",
                "The result is unknown. Check requests and settings again when the daemon responds."))
        }
        @if let Some(id) = id {
            a class="more" href={ (app.secrets.base) "/request?id=" (query_value(id)) } {
                (lang.t("이 부탁 다시 확인하기", "Check this request again"))
            }
        }
        (settings::back(lang, app))
    }
}

// A slow menu must not take the receipt past the page deadline.
async fn result_page(lang: Lang, app: &App, body: Html) -> Html {
    let section = Section::Requests;
    let menu = timeout(Duration::from_secs(2), navigation(lang, app, section)).await;
    frame(
        lang,
        app,
        section,
        lang.t("부탁", "Requests"),
        menu.unwrap_or_default(),
        body,
    )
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
    let body = match (
        url,
        detail(View::new(lang, Surface::Page), &app, selection).await,
    ) {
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
    let found = detail(View::new(lang, Surface::Poll), &app, selection).await;
    fragment(
        lang,
        found.map(|x| x.unwrap_or_else(|| missing(lang, &app.secrets.base))),
    )
}
