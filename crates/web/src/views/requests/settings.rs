//! One live review per requester. A later review invalidates an old tab, and the
//! confirmation is consumed before the write, even if its response goes missing.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Extension;
use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use nunchi_core::request::{AgentRequests, RequestQuery, RequestState};
use serde::Deserialize;
use tokio::time::timeout;

use super::{index, result_page, unknown};
use crate::auth::{random, same};
use crate::views::{query_value, unavailable};
use crate::{App, Lang};

#[derive(Clone, Default)]
pub(in crate::views) struct Reviews(Arc<Mutex<BTreeMap<String, Review>>>);

struct Review {
    form: String,
    allowed: bool,
}

impl Reviews {
    fn take(&self, input: &Input) -> Option<Review> {
        let mut pages = self.0.lock().unwrap_or_else(|err| err.into_inner());
        let page = pages.get(&input.agent)?;
        if page.allowed != input.allowed || !same(&page.form, &input.form) {
            return None;
        }
        pages.remove(&input.agent)
    }
}

pub(super) fn back(lang: Lang, app: &App) -> Html {
    html! {
        a class="more" href={ (app.secrets.base) "/requests" } { (lang.t("부탁 목록 보기", "View requests")) }
    }
}

pub(super) fn links(lang: Lang, app: &App, data: &AgentRequests) -> Html {
    html! {
        @if !data.requesters.is_empty() {
            h2 { (lang.t("비서별 부탁 설정", "Requests by assistant")) }
            ul class="activity" {
                @for (agent, on) in &data.requesters {
                    li {
                        a id={ "requester-" (query_value(agent)) } href={ (app.secrets.base) "/requester?agent=" (query_value(agent)) "&allowed=" (!on) } {
                            span class="choice" {
                                strong { (agent) }
                                @if *on {
                                    span class="badge completed" { (lang.t("켜짐", "On")) }
                                    (lang.t("끄기…", "Turn off…"))
                                } @else {
                                    span class="badge" { (lang.t("꺼짐", "Off")) }
                                    (lang.t("켜기…", "Turn on…"))
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Choice {
    agent: String,
    allowed: bool,
}

// Do not quote a count if the daemon could have omitted waiting requests.
fn waiting(data: &AgentRequests, agent: &str) -> Option<usize> {
    let pending = data
        .page
        .requests
        .iter()
        .take_while(|r| r.state == RequestState::Pending);
    if data.page.more && pending.clone().count() == data.page.requests.len() {
        return None;
    }
    Some(pending.filter(|r| r.requester == agent).count())
}

async fn stale(lang: Lang, app: &App) -> Response {
    let body = html! {
        p class="notice warn" role="alert" {
            (lang.bound("이 확인 화면은 더 이상 쓸 수 없어. 부탁 목록에서 현재 설정과 대기 중인 부탁을 확인해.",
                "This confirmation is out of date. Check the current settings and waiting requests."))
        }
        (back(lang, app))
    };
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        result_page(lang, app, body).await,
    )
        .into_response()
}

pub(in crate::views) async fn review(
    Extension(lang): Extension<Lang>,
    Extension(reviews): Extension<Reviews>,
    State(app): State<Arc<App>>,
    Query(Choice { agent, allowed }): Query<Choice>,
) -> Response {
    let data = match app.client.agent_requests(RequestQuery::default()).await {
        Ok(data) => data,
        Err(err) => {
            let body = html! { (unavailable(lang,&err.into())) (back(lang,&app)) };
            return result_page(lang, &app, body).await.into_response();
        }
    };
    if data.requesters.get(&agent) == Some(&allowed) {
        return result_page(lang, &app, index(lang, &app, &data))
            .await
            .into_response();
    }
    if !data.requesters.contains_key(&agent) {
        return stale(lang, &app).await;
    }
    let Ok(form) = random() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let action = if allowed {
        lang.t("부탁 켜기", "Turn on requests")
    } else {
        lang.t("부탁 끄기", "Turn off requests")
    };
    let body = html! {
        h2 { (agent) " · " (action) }
        @if allowed {
            p { (lang.bound("이 비서가 다른 비서에게 부탁을 남기고 답을 읽을 수 있어. 네가 부탁마다 직접 전달해야 글이 넘어가.",
                "This assistant can ask another assistant for help and read the answer. Nothing is sent unless you deliver each request.")) }
            p { (lang.bound("한 번에 3건까지 대기할 수 있고, 24시간에 10건까지 남길 수 있어. 한 건에 20,000자까지야. 72시간이 지나면 만료돼.",
                "Up to 3 requests can wait at once, with 10 in any 24 hours. Each can have 20,000 characters and expires after 72 hours.")) }
        } @else {
            p class="notice warn" {
                @if let Some(count) = waiting(&data, &agent) {
                    @match lang {
                        Lang::Ko => { "지금 대기 중인 부탁은 " (count) "건이야. " },
                        Lang::En => { "Waiting now: " (count) ". " },
                    }
                }
                (lang.t("끄면 이 비서의 대기 중인 부탁을 모두 거절해.", "Turning requests off declines all waiting requests from this assistant."))
            }
            p { (lang.t("이미 만든 작업은 멈추지 않아.", "This does not stop existing tasks.")) }
        }
        form class="actions" method="post" action={ (app.secrets.base) "/requests" } {
            input type="hidden" name="csrf" value=(app.secrets.csrf);
            input type="hidden" name="form" value=(form);
            input type="hidden" name="agent" value=(agent);
            input type="hidden" name="allowed" value=(allowed);
            button type="submit" { (action) }
            a class="more" href={ (app.secrets.base) "/requests" } { (lang.t("취소", "Cancel")) }
        }
    };
    reviews
        .0
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(agent, Review { form, allowed });
    result_page(lang, &app, body).await.into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    #[serde(default)]
    csrf: String,
    form: String,
    agent: String,
    allowed: bool,
}

pub(in crate::views) async fn apply(
    Extension(lang): Extension<Lang>,
    Extension(reviews): Extension<Reviews>,
    State(app): State<Arc<App>>,
    Form(input): Form<Input>,
) -> Response {
    if !same(&app.secrets.csrf, &input.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let reviewed = reviews.take(&input).is_some();
    let read = || {
        timeout(
            Duration::from_secs(4),
            app.client.agent_requests(RequestQuery::default()),
        )
    };
    let Ok(Ok(before)) = read().await else {
        return result_page(lang, &app, unknown(lang, &app, None))
            .await
            .into_response();
    };
    let agent = &input.agent;
    if before.requesters.get(agent) == Some(&input.allowed) {
        return result_page(lang, &app, index(lang, &app, &before))
            .await
            .into_response();
    }
    if !reviewed || !before.requesters.contains_key(agent) {
        return stale(lang, &app).await;
    }
    let write = timeout(
        Duration::from_secs(8),
        app.client.set_requester(agent, input.allowed),
    )
    .await;
    let body = match read().await {
        Ok(Ok(data)) => html! {
            @if data.requesters.get(agent) != Some(&input.allowed) && !matches!(write, Ok(Ok(()))) {
                (unknown(lang,&app,None))
            } @else if data.requesters.get(agent) != Some(&input.allowed) {
                p class="notice warn" { (lang.t("설정이 다시 바뀌었어.", "The setting changed again.")) }
            }
            (index(lang,&app,&data))
        },
        Ok(Err(_)) | Err(_) => unknown(lang, &app, None),
    };
    result_page(lang, &app, body).await.into_response()
}
