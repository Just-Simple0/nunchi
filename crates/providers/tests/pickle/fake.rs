//! A local stand-in for the Pickle backend. After the prompt is posted, each delta
//! request reveals the next scripted step, so the adapter sees a fixed order of
//! activity without the test waiting on time.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::{StreamExt, stream};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::testing::leap;

pub const HEAD_SEQ: i64 = 10;

#[derive(Default)]
pub struct Step {
    pub items: Vec<Value>,
    pub card_states: Vec<Value>,
    /// How long the backend takes to answer with this step.
    pub takes: Duration,
}

pub struct Failure {
    pub status: StatusCode,
    pub content_type: &'static str,
    pub body: &'static str,
}

impl Failure {
    pub fn json(status: StatusCode, body: &'static str) -> Self {
        Self {
            status,
            content_type: "application/json",
            body,
        }
    }
}

/// What a delta request gets instead of a delta.
pub enum Fault {
    Refused(Failure),
    /// [`READABLE`], then the connection closes before the announced length.
    Cut(StatusCode),
    /// [`READABLE`], padded past the 16 MiB the adapter reads.
    Huge(StatusCode),
}

/// On a 401 this would mean "log in again" instead of a block, so a test can tell whether
/// the part that arrived was used.
const READABLE: &str = r#"{"detail":"session_not_found"}"#;

#[derive(Default)]
pub struct Backend {
    pub script: VecDeque<Step>,
    pub refresh_tokens: Vec<String>,
    pub posts: Vec<String>,
    /// Every `POST /messages`, refused ones included.
    pub post_attempts: usize,
    pub unauthorised: usize,
    pub fail_refresh: Option<Failure>,
    pub fail_post: Option<Failure>,
    /// Used up one by one by the delta requests after a posted prompt.
    pub delta_faults: VecDeque<Fault>,
    pub messages: Vec<Value>,
    pub card_states: Vec<Value>,
    /// Replaces the rooms `/api/sync` lists (a DM and the character room).
    pub rooms: Option<Value>,
    pub posted: bool,
    pub posted_signal: Option<mpsc::UnboundedSender<()>>,
}

pub type Shared = Arc<Mutex<Backend>>;

impl Backend {
    /// Queues `step` as the answer to the next posted prompt, not to the last one.
    pub fn answer_next_prompt(&mut self, step: Step) {
        self.posted = false;
        self.script.push_back(step);
    }
}

pub fn user(text: &str) -> Value {
    json!({"role": "user", "text": text})
}

pub fn assistant(text: &str) -> Value {
    json!({"role": "assistant", "text": format!("<bubble>{text}</bubble>")})
}

/// Starts the fake on a loopback port; returns its base URL, its state and a channel
/// that receives one signal per posted prompt.
pub async fn start(backend: Backend) -> (String, Shared, mpsc::UnboundedReceiver<()>) {
    let (signal, posted) = mpsc::unbounded_channel();
    let shared = Arc::new(Mutex::new(Backend {
        posted_signal: Some(signal),
        ..backend
    }));
    let app = axum::Router::new()
        .route("/api/login-sessions/refresh", post(refresh))
        .route("/api/sync", get(sync))
        .route("/api/rooms/{room}/history/delta", get(delta))
        .route("/api/rooms/{room}/messages", post(message))
        .with_state(Arc::clone(&shared));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, shared, posted)
}

fn fail(failure: &Failure) -> Response {
    (
        failure.status,
        [(header::CONTENT_TYPE, failure.content_type)],
        failure.body,
    )
        .into_response()
}

fn cut_body() -> Body {
    let chunks = [Ok(READABLE), Err(std::io::Error::other("cut"))];
    // The server flushes what it has when the stream yields, so the start always arrives.
    Body::from_stream(stream::iter(chunks).then(|chunk| async {
        tokio::task::yield_now().await;
        chunk
    }))
}

fn authorised(backend: &mut Backend, headers: &HeaderMap) -> bool {
    let expected = format!("Bearer fake-jwt-{}", backend.refresh_tokens.len());
    let ok = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        == Some(&expected);
    backend.unauthorised += usize::from(!ok);
    ok
}

async fn refresh(State(shared): State<Shared>, Json(body): Json<Value>) -> Response {
    let mut backend = shared.lock().unwrap();
    if let Some(failure) = &backend.fail_refresh {
        return fail(failure);
    }
    backend.refresh_tokens.push(
        body["login_session_token"]
            .as_str()
            .unwrap_or("")
            .to_owned(),
    );
    let n = backend.refresh_tokens.len();
    Json(json!({"login_session_jwt": format!("fake-jwt-{n}"), "login_session_token": format!("fake-token-{n}")}))
        .into_response()
}

async fn sync(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    let mut backend = shared.lock().unwrap();
    authorised(&mut backend, &headers);
    let rooms = backend.rooms.clone().unwrap_or_else(
        || json!([{"kind": "dm", "room_id": "other"}, {"kind": "character", "room_id": "room-1"}]),
    );
    Json(json!({ "rooms": rooms })).into_response()
}

#[derive(Deserialize)]
struct DeltaQuery {
    after_seq: i64,
    limit: Option<u32>,
}

async fn delta(
    State(shared): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<DeltaQuery>,
) -> Response {
    let mut backend = shared.lock().unwrap();
    authorised(&mut backend, &headers);
    if query.limit == Some(1) && query.after_seq == 0 {
        return Json(json!({"head_seq": HEAD_SEQ, "items": []})).into_response();
    }
    if backend.posted
        && let Some(fault) = backend.delta_faults.pop_front()
    {
        return match fault {
            Fault::Refused(failure) => fail(&failure),
            Fault::Cut(status) => {
                (status, [(header::CONTENT_LENGTH, "100")], cut_body()).into_response()
            }
            Fault::Huge(status) => {
                (status, READABLE.to_owned() + &" ".repeat(16 << 20)).into_response()
            }
        };
    }
    if backend.posted {
        match backend.script.pop_front() {
            Some(step) => {
                leap(step.takes);
                for mut item in step.items {
                    item["seq"] = json!(HEAD_SEQ + 1 + backend.messages.len() as i64);
                    backend.messages.push(item);
                }
                backend.card_states = step.card_states;
            }
            // Steps added later wait for the next posted prompt.
            None => backend.posted = false,
        }
    }
    let items: Vec<&Value> = backend
        .messages
        .iter()
        .filter(|m| m["seq"].as_i64() > Some(query.after_seq))
        .collect();
    let next = items
        .last()
        .map_or(query.after_seq, |m| m["seq"].as_i64().unwrap());
    Json(json!({"items": items, "next_after": next, "card_states": backend.card_states}))
        .into_response()
}

async fn message(
    State(shared): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut backend = shared.lock().unwrap();
    authorised(&mut backend, &headers);
    backend.post_attempts += 1;
    if let Some(failure) = &backend.fail_post {
        return fail(failure);
    }
    backend
        .posts
        .push(body["text"].as_str().unwrap_or("").to_owned());
    backend.posted = true;
    if let Some(signal) = &backend.posted_signal {
        // The test may have dropped the receiver; the signal is only a convenience.
        let _ = signal.send(());
    }
    Json(json!({"status": "ok", "seq": null})).into_response()
}
