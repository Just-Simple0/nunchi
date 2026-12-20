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
        response(outcome)
    }
}

fn response(outcome: Outcome) -> Response {
    match outcome {
        Outcome::Count(count) => Json(json!({"count":count})).into_response(),
        Outcome::List(tasks) => Json(json!({"tasks":tasks})).into_response(),
        Outcome::Task {
            id,
            text,
            state,
            claims,
        } => {
            let warning = if claims >= 2 {
                "\n이전에 수령한 작업입니다. 통화·메시지 발송·예약·결제 내역을 먼저 확인하고 이미 처리한 일은 반복하지 마세요."
            } else {
                ""
            };
            let text = format!(
                "다른 에이전트가 nunchi를 통해 위임한 작업입니다. 결제·메시지 발송·통화는 반드시 피클 승인 카드로 사용자에게 확인받으세요.{warning}\n\n{text}"
            );
            Json(json!({"id":id,"text":text,"state":state,"claims":claims})).into_response()
        }
        Outcome::Claimed {
            lease_expires_at,
            lease,
            claims,
        } => (
            [(LEASE, lease)],
            Json(json!({"lease_expires_at":lease_expires_at,"claims":claims})),
        )
            .into_response(),
        Outcome::Replied(state) => Json(json!({"state":state})).into_response(),
        Outcome::Missing => StatusCode::NOT_FOUND.into_response(),
        Outcome::Conflict => StatusCode::CONFLICT.into_response(),
        Outcome::TooLarge => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Outcome::InvalidKey => StatusCode::BAD_REQUEST.into_response(),
    }
}

#[tokio::test]
async fn task_response_warns_only_from_second_claim() {
    use nunchi_core::model::TaskState;
    for claims in 0..=3 {
        let body = response(Outcome::Task {
            id: "task".into(),
            text: "원문".into(),
            state: if claims == 0 {
                TaskState::Submitted
            } else {
                TaskState::Working
            },
            claims,
        })
        .into_body();
        let bytes = axum::body::to_bytes(body, 4096).await.unwrap();
        let task: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(task["claims"], claims);
        let (header, prompt) = task["text"].as_str().unwrap().split_once("\n\n").unwrap();
        assert_eq!(prompt, "원문");
        assert!(header.contains("승인 카드"));
        assert_eq!(header.contains("반복하지"), claims >= 2);
    }
}
