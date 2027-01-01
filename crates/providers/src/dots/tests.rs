use std::time::Duration;

use axum::extract::Query;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use nunchi_core::config::Config;
use nunchi_core::hub::Hub;
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{EventKind, HistoryQuery, Task};
use serde_json::{Value, json};
use tokio::net::UnixListener;
use tokio::sync::mpsc;

use super::*;
use crate::keychain::MemoryStore;
use crate::testing::leap;

/// Only ends a test that hangs.
const LIMIT: Duration = Duration::from_secs(60);

const CONFIG: &str = "[agents.dots]\ntransport='official'\npublic_base_url='https://test.example'\nredirect_uri='https://chatgpt.com/callback'\n";

pub(super) fn parse(extra: &str) -> Settings {
    settings(Path::new("/nonexistent"), extra)
}

fn settings(home: &Path, extra: &str) -> Settings {
    Settings::parse(
        &Config::parse(&format!("{CONFIG}{extra}")).unwrap().agents["dots"],
        home,
    )
    .unwrap()
}

mod configuration;

struct Fake {
    listener: UnixListener,
    hub: Hub,
    api: String,
    _home: tempfile::TempDir,
}

impl Fake {
    async fn new(extra: &str) -> Self {
        let home = tempfile::tempdir_in("/tmp").unwrap();
        nunchi_core::prepare_home(home.path()).unwrap();
        let socket = home.path().join("fake.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let mut s = settings(
            home.path(),
            &format!("bridge_socket='{}'\n{extra}", socket.display()),
        );
        s.poll = Duration::from_millis(1);
        let store = Arc::new(MemoryStore::default());
        Keys::load_or_create(store.as_ref(), home.path(), &s).unwrap();
        let api = keys::api_key(store.as_ref(), home.path(), &s).unwrap();
        let dots = Dots::new(s, store, home.path());
        let hub = Hub::new(
            Ledger::open(Path::new(":memory:")).unwrap(),
            vec![Arc::new(dots)],
        )
        .unwrap();
        Self {
            listener,
            hub,
            api,
            _home: home,
        }
    }

    async fn run(self, router: Router, prompt: &str) -> (Task, Hub) {
        let task = self.hub.submit("dots", prompt).await.unwrap();
        let result = tokio::select! {
            result = self.hub.wait(&task.id, LIMIT) => result.unwrap(),
            result = axum::serve(self.listener, router) => panic!("server stopped: {result:?}"),
        };
        assert!(result.state.is_terminal());
        (result, self.hub)
    }
}

fn accepted() -> (StatusCode, Json<Value>) {
    (
        StatusCode::ACCEPTED,
        Json(json!({"request_id":"req_1","delivery_status":"accepted"})),
    )
}

fn routes(status: Value, messages: Value) -> Router {
    Router::new()
        .route("/api/messages", post(async || accepted()))
        .route("/api/messages/req_1", get(async move || Json(status)))
        .route(
            "/api/messages/req_1/responses",
            get(async move || Json(json!({"messages": messages}))),
        )
}

#[tokio::test]
async fn accepted_once_then_progress_and_reply_with_sequence_cursor() {
    let fake = Fake::new("channel='work'").await;
    let auth = format!("Bearer {}", fake.api);
    let (tx, mut rx) = mpsc::channel(1);
    let app = Router::new()
        .route(
            "/api/messages",
            post(async move |headers: HeaderMap, Json(body): Json<Value>| {
                assert!(headers["authorization"] == auth);
                assert_eq!(headers["host"], "127.0.0.1");
                tx.send(body).await.unwrap();
                accepted()
            }),
        )
        .route(
            "/api/messages/req_1",
            get(async || Json(json!({"delivery_status":"accepted","reply_status":"pending"}))),
        )
        .route(
            "/api/messages/req_1/responses",
            get(
                async |Query(q): Query<std::collections::HashMap<String, u64>>| {
                    Json(match q["after"] {
                        0 => json!({"messages":[{"kind":"progress","sequence":7,"text":"진행"}]}),
                        7 => json!({"messages":[{"kind":"reply","sequence":9,"text":"완료"}]}),
                        _ => panic!("unexpected cursor"),
                    })
                },
            ),
        );
    let prompt = "가".repeat(16_000);
    let (task, hub) = fake.run(app, &prompt).await;
    assert_eq!(task.result.as_ref().map(|text| text.raw()), Some("완료"));
    assert_eq!(
        rx.try_recv().unwrap(),
        json!({"text":prompt,"channel":"work","idempotency_key":task.id,"metadata":{"nunchi_task":task.id}})
    );
    let mut events = hub
        .history(&HistoryQuery {
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap();
    events.sort_by_key(|e| e.seq);
    assert_eq!(
        events.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [
            EventKind::Submitted,
            EventKind::Delivered,
            EventKind::Progress,
            EventKind::Reply
        ]
    );
    assert_eq!(events[2].text, Some("진행".into()));
}

#[tokio::test]
async fn terminal_status_and_response_failures_reach_the_ledger() {
    const CANCELLED: &str = "dots request was cancelled: the subscription was removed or authorization revoked; reconnect the plugin and ask the dot to subscribe again";
    for (delivery, code) in [
        ("failed", "webhook_http_410"),
        ("cancelled", "authorization_revoked"),
        ("cancelled", "subscription_removed"),
        ("cancelled", "subscription_expired"),
    ] {
        let status = json!({"delivery_status":delivery,"reply_status":"cancelled","error":code});
        let (task, _) = Fake::new("")
            .await
            .run(routes(status, json!([])), "go")
            .await;
        assert_eq!(
            task.error.as_ref().map(|text| text.raw()),
            Some(
                format!("{code}: reconnect the plugin and ask the dot to subscribe again").as_str()
            )
        );
    }
    let cancelled = |delivery: &str, error: Value| json!({"delivery_status":delivery,"reply_status":"cancelled","error":error});
    for (status, expected) in [
        (cancelled("failed", json!("")), CANCELLED),
        (cancelled("cancelled", Value::Null), CANCELLED),
        (json!({"delivery_status":"failed"}), "dots delivery failed"),
        (
            json!({"delivery_status":"failed","error":"delivery_error"}),
            "delivery_error",
        ),
        (
            json!({"delivery_status":"cancelled","error":"revoked"}),
            "revoked",
        ),
        (
            json!({"reply_status":"expired"}),
            "dots did not reply within 3600 seconds",
        ),
        (
            json!({"delivery_status":"accepted","reply_status":"cancelled"}),
            CANCELLED,
        ),
    ] {
        let (task, _) = Fake::new("")
            .await
            .run(routes(status, json!([])), "go")
            .await;
        assert_eq!(task.error.as_ref().map(|text| text.raw()), Some(expected));
    }
    let status = json!({"delivery_status":"cancelled","error":"request_superseded","reply_status":"cancelled","superseded_by":"req_2"});
    let messages = json!([{"kind":"cancel","sequence":1,"superseded_by":"req_2"}]);
    let (task, _) = Fake::new("")
        .await
        .run(routes(status, messages), "go")
        .await;
    assert_eq!(
        task.error.as_ref().map(|text| text.raw()),
        Some("superseded by req_2")
    );
}

#[tokio::test]
async fn max_wait_interrupts_a_stalled_poll() {
    let app = Router::new()
        .route("/api/messages", post(async || accepted()))
        .route(
            "/api/messages/req_1",
            get(async || {
                leap(Duration::from_secs(10));
                std::future::pending::<StatusCode>().await
            }),
        );
    let (task, _) = Fake::new("max_wait_secs=10").await.run(app, "go").await;
    assert_eq!(
        task.error.as_ref().map(|text| text.raw()),
        Some("dots did not reply within 10 seconds")
    );
    let shortest = Dots::new(
        parse("max_wait_secs=1"),
        Arc::new(MemoryStore::default()),
        Path::new("/"),
    );
    assert_eq!(
        shortest.expired().to_string(),
        "dots did not reply within 1 second"
    );
}

#[tokio::test]
async fn oversized_unicode_prompt_never_reaches_bridge() {
    let (task, _) = Fake::new("")
        .await
        .run(Router::new(), &"가".repeat(16001))
        .await;
    assert_eq!(
        task.error.as_ref().map(|text| text.raw()),
        Some("dots prompt exceeds 16000 characters")
    );
}

mod transport;
