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
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use super::*;
use crate::keychain::MemoryStore;

const CONFIG: &str = "[agents.dots]\ntransport='official'\npublic_base_url='https://test.example'\nredirect_uri='https://chatgpt.com/callback'\n";

pub(super) fn parse(extra: &str) -> Settings {
    Settings::parse(&Config::parse(&format!("{CONFIG}{extra}")).unwrap().agents["dots"]).unwrap()
}

#[test]
fn registration_validates_transport_and_loopback_before_dispatch() {
    let s = parse("");
    assert_eq!(s.base.as_str(), "http://127.0.0.1:8765/");
    assert_eq!(s.channel, "default");
    assert_eq!(s.poll.as_secs(), 5);
    assert_eq!(s.max_wait.as_secs(), 3600);
    assert!(s.bridge_command.is_none());
    let build = |raw: &str| crate::build(&Config::parse(raw).unwrap(), Path::new("/nonexistent"));
    assert!(build(CONFIG).unwrap().iter().any(|p| p.id() == "dots"));
    for bad in [
        "typo=1",
        "bridge_url='http://example.com'",
        "bridge_url='https://localhost'",
        "bridge_url='http://localhost@remote.example'",
        "bridge_port=0",
        "poll_interval_secs=0",
        "max_wait_secs=0",
    ] {
        assert!(build(&format!("{CONFIG}{bad}")).is_err(), "{bad}");
    }
    for transport in ["private", "slack", "local"] {
        assert!(build(&CONFIG.replace("official", transport)).is_err());
    }
}

#[test]
fn config_round_trips_only_public_bridge_fields() {
    let s = parse("bridge_port=12345\nchannel='other'\nbridge_command='/tmp/bridge'");
    let config: toml::Table = toml::from_str(&s.bridge_config()).unwrap();
    assert_eq!(config.len(), 5);
    assert_eq!(
        config["public_base_url"].as_str(),
        Some("https://test.example")
    );
    assert_eq!(
        config["redirect_uri"].as_str(),
        Some("https://chatgpt.com/callback")
    );
    assert_eq!(config["host"].as_str(), Some("127.0.0.1"));
    assert_eq!(config["port"].as_integer(), Some(12345));
    assert_eq!(config["db_path"].as_str(), Some("data/bridge.sqlite3"));
}

struct Fake {
    listener: TcpListener,
    hub: Hub,
    api: String,
    _home: tempfile::TempDir,
}

impl Fake {
    async fn new(extra: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut s = parse(&format!(
            "bridge_url='http://{}'\n{extra}",
            listener.local_addr().unwrap()
        ));
        s.poll = Duration::from_millis(1);
        let home = tempfile::tempdir().unwrap();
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
            result = self.hub.wait(&task.id, Duration::from_secs(5)) => result.unwrap(),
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
    assert_eq!(task.result.as_deref(), Some("완료"));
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
    assert_eq!(events[2].text, "진행");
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
            task.error.as_deref(),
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
        assert_eq!(task.error.as_deref(), Some(expected));
    }
    let status = json!({"delivery_status":"cancelled","error":"request_superseded","reply_status":"cancelled","superseded_by":"req_2"});
    let messages = json!([{"kind":"cancel","sequence":1,"superseded_by":"req_2"}]);
    let (task, _) = Fake::new("")
        .await
        .run(routes(status, messages), "go")
        .await;
    assert_eq!(task.error.as_deref(), Some("superseded by req_2"));
}

#[tokio::test]
async fn max_wait_interrupts_a_stalled_poll() {
    let app = Router::new()
        .route("/api/messages", post(async || accepted()))
        .route(
            "/api/messages/req_1",
            get(std::future::pending::<StatusCode>),
        );
    let (task, _) = Fake::new("max_wait_secs=1").await.run(app, "go").await;
    assert_eq!(
        task.error.as_deref(),
        Some("dots did not reply within 1 second")
    );
}

#[tokio::test]
async fn oversized_unicode_prompt_never_reaches_bridge() {
    let (task, _) = Fake::new("")
        .await
        .run(Router::new(), &"가".repeat(16001))
        .await;
    assert_eq!(
        task.error.as_deref(),
        Some("dots prompt exceeds 16000 characters")
    );
}

mod transport;
