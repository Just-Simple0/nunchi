//! A real hub, temporary ledger, in-memory secret store and two loopback servers.
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
};
use nunchi_core::{
    hub::Hub,
    ledger::Ledger,
    model::{EventKind, HistoryQuery, Task, TaskState},
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinSet};

use super::{
    Muse, Settings,
    testing::FakeGateway,
    wire::{ApplicationResponse, FrameKind, ServiceType},
};
use crate::keychain::{MemoryStore, SecretStore};
use crate::testing::leap;

mod auth;
mod chat;
mod guards;
mod limits;
mod migration;
mod ordering;
mod privacy;
mod regressions;
mod round2;
mod round3;
mod round4;
mod round5;
mod safety;
mod unseen;

#[derive(Default)]
struct Backend {
    calls: Vec<String>,
    fail: Option<(u16, String)>,
    vm_missing: bool,
    session_reply: Option<Value>,
    /// How long each `/api/session` answer takes.
    session_takes: Duration,
    second_vm: bool,
    on_hatch: Option<Box<dyn FnOnce() + Send>>,
}

async fn answer(
    State(state): State<Arc<Mutex<Backend>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: String,
) -> (StatusCode, String) {
    let mut backend = state.lock().unwrap();
    backend.calls.push(uri.path().into());
    for (key, val) in [
        ("origin", "https://muse.ai"),
        ("referer", "https://muse.ai/"),
        ("sec-fetch-site", "same-origin"),
        ("sec-fetch-mode", "cors"),
        ("sec-fetch-dest", "empty"),
        ("user-agent", "test-browser"),
        ("accept", "application/json"),
    ] {
        assert_eq!(headers[key], val);
    }
    assert!(matches!(
        headers["cookie"].to_str().unwrap(),
        "hatch_sess=test-cookie" | "hatch_sess=second-cookie"
    ));
    let access = if headers["cookie"] == "hatch_sess=second-cookie" {
        "second-access"
    } else {
        "test-access"
    };
    if uri.path() != "/api/auth/check" {
        assert_eq!(headers["authorization"], format!("Bearer {access}"));
    }
    let reply = match (method.as_str(), uri.path()) {
        ("POST", "/api/auth/check") => {
            assert!(!headers.contains_key("authorization") && body.is_empty());
            if let Some((code, body)) = &backend.fail {
                return (StatusCode::from_u16(*code).unwrap(), body.clone());
            }
            json!({"access_token":access})
        }
        ("GET", "/api/session")
            if backend.second_vm && headers["cookie"] == "hatch_sess=second-cookie" =>
        {
            json!({"vm_id":"other-vm"})
        }
        ("GET", "/api/session") if backend.vm_missing => {
            leap(backend.session_takes);
            json!({"status":"unavailable"})
        }
        ("GET", "/api/session") => backend
            .session_reply
            .take()
            .unwrap_or_else(|| json!({"vm_id":"test-vm","vmName":"server"})),
        ("POST", "/api/hatch/token") if body.contains("wss://vm-test-") => {
            json!({"token":"test-hatch-3"})
        }
        ("POST", "/api/hatch/token") => {
            if let Some(action) = backend.on_hatch.take() {
                action();
            }
            if backend.second_vm && headers["cookie"] == "hatch_sess=second-cookie" {
                return (StatusCode::OK, json!({"token":"other-hatch"}).to_string());
            }
            assert_eq!(
                serde_json::from_str::<Value>(&body).unwrap(),
                json!({"vmAddress":"wss://test-vm.metaaivm.com/","vmName":"server"})
            );
            json!({"token":format!("test-hatch-{}",backend.calls.len())})
        }
        ("POST", "/api/hatch/vm/wake") => {
            assert_eq!(
                serde_json::from_str::<Value>(&body).unwrap(),
                json!({"vm_id":"test-vm","retry_count":0})
            );
            json!({})
        }
        _ => panic!("unexpected auth route"),
    };
    (StatusCode::OK, reply.to_string())
}

struct Rig {
    hub: Arc<Hub>,
    muse: Arc<Muse>,
    fake: FakeGateway,
    backend: Arc<Mutex<Backend>>,
    store: Arc<MemoryStore>,
    account: String,
    _http: JoinSet<()>,
    home: tempfile::TempDir,
}

fn hub(muse: &Arc<Muse>) -> Hub {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    Hub::new(ledger, vec![muse.clone()]).unwrap()
}

impl Rig {
    async fn new(extra: &str) -> Self {
        let fake = FakeGateway::bind().await;
        let backend = Arc::new(Mutex::new(Backend::default()));
        let app = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&backend));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut http = JoinSet::new();
        http.spawn(async move { axum::serve(listener, app).await.unwrap() });
        let store = Arc::new(MemoryStore::default());
        let config = format!(
            "base_url='http://{addr}'\ngateway_url='{}'\nuser_agent='test-browser'\npoll_interval_secs=0.01\napprovals_interval_secs=0.01\nquiet_secs=0.015\n{extra}",
            fake.base
        );
        let settings = Settings::parse(&config.parse().unwrap()).unwrap();
        let account = format!("muse-session@{addr}");
        store.set(&account,&json!({"cookie":"hatch_sess=test-cookie","user_agent":"test-browser","origin":format!("http://{addr}")}).to_string()).unwrap();
        let home = tempfile::tempdir().unwrap();
        let muse = Arc::new(Muse::new(settings, store.clone(), home.path()));
        Self {
            hub: Arc::new(
                Hub::new(
                    Ledger::open(&nunchi_core::ledger_path(home.path())).unwrap(),
                    vec![muse.clone()],
                )
                .unwrap(),
            ),
            home,
            muse,
            fake,
            backend,
            store,
            account,
            _http: http,
        }
    }

    fn count(&self, path: &str) -> usize {
        self.backend
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|p| *p == path)
            .count()
    }

    async fn run(&self, mut handler: impl FnMut(&str, &[u8]) -> (i32, Value)) -> Task {
        let serve = async {
            loop {
                self.fake
                    .serve(0, |service, req| {
                        match req.path.as_str() {
                            "/approvals" => assert_eq!(
                                (service, req.verb.as_str()),
                                (ServiceType::Sentinel, "GET")
                            ),
                            "/chat/stream" => assert_eq!(
                                (service, req.verb.as_str()),
                                (ServiceType::Daemon, "POST")
                            ),
                            "/chat/history?limit=1"
                            | "/chat/history?limit=30"
                            | "/chat/history?limit=100" => assert_eq!(
                                (service, req.verb.as_str()),
                                (ServiceType::Daemon, "GET")
                            ),
                            _ => panic!("unexpected RPC"),
                        }
                        let (status, value) = handler(&req.path, &req.body);
                        vec![FrameKind::Response(ApplicationResponse {
                            status,
                            body: value.to_string().into_bytes(),
                            end_body: true,
                            ..Default::default()
                        })]
                    })
                    .await;
            }
        };
        tokio::select! {
            task=run(&self.hub)=>task,
            ()=serve=>unreachable!(),
        }
    }

    async fn events(&self) -> Vec<(EventKind, String)> {
        self.hub
            .history(&HistoryQuery {
                limit: 100,
                include_details: true,
                ..Default::default()
            })
            .await
            .unwrap()
            .into_iter()
            .map(|e| (e.kind, e.text.unwrap().raw().to_owned()))
            .collect()
    }
}

async fn run(hub: &Hub) -> Task {
    let task = hub.submit("muse", "question").await.unwrap();
    let done = hub.wait(&task.id, super::tests::LIMIT).await.unwrap();
    assert!(done.state.is_terminal(), "{done:?}");
    done
}

/// The texts of the recorded progress events that report unstored messages.
fn unstored(events: &[(EventKind, String)]) -> Vec<&str> {
    events
        .iter()
        .filter(|(kind, text)| {
            *kind == EventKind::Progress && text.starts_with("[저장하지 않은 메시지]")
        })
        .map(|(_, text)| text.as_str())
        .collect()
}

fn history(events: Value) -> Value {
    json!({"ok":true,"result":{"chat_events":events}})
}

fn normal(path: &str, _: &[u8]) -> (i32, Value) {
    if path == "/chat/history?limit=100" {
        return (400, json!({}));
    }
    (
        200,
        match path {
            "/approvals" => json!({"pending_approvals":[]}),
            "/chat/history?limit=1" => history(json!([])),
            "/chat/stream" => json!({"message_id":"ours"}),
            "/chat/history?limit=30" => history(
                json!([{"seq":1,"event_name":"message.assistant","status":"done","display_text":"answer"}]),
            ),
            _ => unreachable!(),
        },
    )
}
