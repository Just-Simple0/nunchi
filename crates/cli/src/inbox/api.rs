use super::*;
use axum::extract::Path;
use axum::http::header::CACHE_CONTROL;
use nunchi_core::inbox::{Action, Answer, Outcome};
use tokio::time::timeout;

pub(super) async fn bootstrap(State(inbox): State<Arc<Inbox>>, request: Request) -> Response {
    let code = single(
        request.headers(),
        HeaderName::from_static("x-nunchi-bootstrap"),
    )
    .filter(|v| *v == "1")
    .and_then(|_| request.uri().path().strip_prefix("/v1/bootstrap/"));
    match inbox.auth.bootstrap(code).await {
        Ok(value) => ([(CACHE_CONTROL, "no-store")], value).into_response(),
        Err(status) => status.into_response(),
    }
}

pub(super) async fn count(State(inbox): State<Arc<Inbox>>) -> Response {
    inbox.dispatch(Action::Count).await
}
pub(super) async fn list(State(inbox): State<Arc<Inbox>>) -> Response {
    inbox.dispatch(Action::List).await
}
pub(super) async fn task(State(inbox): State<Arc<Inbox>>, Path(id): Path<String>) -> Response {
    inbox.dispatch(Action::Get(id)).await
}
pub(super) async fn claim(
    State(inbox): State<Arc<Inbox>>,
    Path(id): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if body != json!({}) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    inbox.dispatch(Action::Claim(id)).await
}
pub(super) async fn reply(
    State(inbox): State<Arc<Inbox>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(answer): Json<Answer>,
) -> Response {
    if answer.text.len() > inbox.settings.policy.max_reply_bytes {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let lease = single(&headers, HeaderName::from_static(LEASE));
    if headers.contains_key(LEASE) && !lease.is_some_and(|v| v.len() == 36) {
        return StatusCode::CONFLICT.into_response();
    }
    inbox
        .dispatch(Action::Reply {
            id,
            lease: lease.map(str::to_owned),
            answer,
        })
        .await
}

impl Inbox {
    async fn dispatch(&self, action: Action) -> Response {
        let query = self.client.inbox(&self.agent, action);
        let Ok(Ok(outcome)) = timeout(Duration::from_secs(5), query).await else {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error":"daemon unavailable"})),
            )
                .into_response();
        };
        match outcome {
            Outcome::Count(count) => Json(json!({"count":count})).into_response(),
            Outcome::List(tasks) => Json(json!({"tasks":tasks})).into_response(),
            Outcome::Task { id, text, state } => {
                let text = format!(
                    "다른 에이전트가 nunchi를 통해 위임한 작업입니다. 결제·메시지 발송·통화는 반드시 피클 승인 카드로 사용자에게 확인받으세요.\n\n{text}"
                );
                Json(json!({"id":id,"text":text,"state":state})).into_response()
            }
            Outcome::Claimed {
                lease_expires_at,
                lease,
            } => (
                [(LEASE, lease)],
                Json(json!({"lease_expires_at":lease_expires_at})),
            )
                .into_response(),
            Outcome::Replied(state) => Json(json!({"state":state})).into_response(),
            Outcome::Missing => StatusCode::NOT_FOUND.into_response(),
            Outcome::Conflict => StatusCode::CONFLICT.into_response(),
            Outcome::TooLarge => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
            Outcome::InvalidKey => StatusCode::BAD_REQUEST.into_response(),
        }
    }
}
