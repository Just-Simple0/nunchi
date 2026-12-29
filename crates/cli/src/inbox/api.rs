use super::*;
use axum::extract::Path;
use axum::http::header::CACHE_CONTROL;
use nunchi_core::inbox::Answer;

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
        let Some(outcome) = self.call(action).await else {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error":"daemon unavailable"})),
            )
                .into_response();
        };
        response(outcome, self.settings.approval)
    }
}

fn response(outcome: Outcome, approval: &str) -> Response {
    match outcome {
        Outcome::Request(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error":"daemon unavailable"})),
        )
            .into_response(),
        Outcome::Count(count) => Json(json!({"count":count})).into_response(),
        Outcome::List(tasks) => Json(json!({"tasks":tasks})).into_response(),
        Outcome::Task {
            requester: _,
            id,
            text,
            state,
            claims,
        } => {
            let notice = notice(approval, state, claims);
            // Jobs set up before `notice` and `task` existed read only `text`. It leads them to the
            // task but holds no delegated text, so they cannot read the task without the notice.
            let legacy = format!("{notice}\n\n작업 본문은 이 응답의 `task` 필드에 있습니다.");
            Json(json!({
                "id": id,
                "notice": notice,
                "task": text,
                "text": legacy,
                "state": state,
                "claims": claims,
            }))
            .into_response()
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
        Outcome::Replied { state, replayed } => {
            Json(json!({"state":state,"replayed":replayed})).into_response()
        }
        Outcome::KeyReused => {
            (StatusCode::CONFLICT, Json(json!({"error":KEY_REUSED}))).into_response()
        }
        Outcome::Missing => StatusCode::NOT_FOUND.into_response(),
        Outcome::Conflict => StatusCode::CONFLICT.into_response(),
        Outcome::TooLarge => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Outcome::InvalidKey => StatusCode::BAD_REQUEST.into_response(),
    }
}

#[tokio::test]
async fn task_response_keeps_the_notice_apart_from_the_delegated_text() {
    for (state, claims, warns) in [
        (TaskState::Submitted, 0, false),
        (TaskState::Working, 1, false),
        (TaskState::Completed, 1, false),
        (TaskState::Submitted, 1, true),
        (TaskState::Submitted, 2, true),
        (TaskState::Working, 2, true),
        (TaskState::Working, 3, true),
    ] {
        let task = Outcome::Task {
            requester: None,
            id: "task".into(),
            text: "위임 글".into(),
            state,
            claims,
        };
        let body = response(task, "승인 카드").into_body();
        let bytes = axum::body::to_bytes(body, 4096).await.unwrap();
        let task: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(task["claims"], claims);
        assert_eq!(task["task"], "위임 글");
        // A job that still reads `text` gets the notice too, and no delegated text without it.
        for field in ["notice", "text"] {
            let notice = task[field].as_str().unwrap();
            assert!(notice.contains("승인 카드"));
            assert_eq!(notice.contains("반복하지"), warns, "{state:?} {claims}");
            assert!(!notice.contains("위임 글"));
        }
        assert!(task["text"].as_str().unwrap().contains("`task`"));
    }
}
