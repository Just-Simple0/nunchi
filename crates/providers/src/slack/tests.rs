//! A real hub and ledger with an in-memory secret store and a loopback Slack server.

use std::sync::Mutex;
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use nunchi_core::config::Config;
use nunchi_core::hub::Hub;
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{EventKind, HistoryQuery, Task, TaskState};
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::*;
use crate::keychain::MemoryStore;

mod blocks;
mod login;
mod polling;
mod reading;
mod receiving;
mod sending;

/// Only ends a test that hangs.
const LIMIT: Duration = Duration::from_secs(60);
const DOT: &str = "U0DOT00001";
const DOT_APP: &str = "A0DOT00001";
const CONFIG: &str = "[agents.dots]\ntransport='slack'\nslack_channel='C0CHANNEL1'\n\
    slack_user='U0DOT00001'\nslack_app='A0DOT00001'\n";
const TOKEN: &str = "xoxb-1-secret";
const ROOT: &str = "1000.000001";

fn settings(extra: &str) -> Settings {
    parse(&format!("{CONFIG}{extra}"))
}

fn parse(config: &str) -> Settings {
    let config = Config::parse(config).unwrap();
    Settings::parse("dots", &config.agents["dots"].extra).unwrap()
}

struct Fake {
    listener: TcpListener,
    hub: Hub,
    settings: Settings,
    store: Arc<MemoryStore>,
    home: tempfile::TempDir,
}

impl Fake {
    async fn new() -> Self {
        Self::configured(CONFIG).await
    }

    async fn configured(config: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = format!(
            "{config}base_url='http://{}'",
            listener.local_addr().unwrap()
        );
        let mut fast = parse(&config);
        fast.poll = Duration::from_millis(1);
        let store = Arc::new(MemoryStore::default());
        let account = token_account(home.path(), &fast.base).unwrap();
        store.set(&account, TOKEN).unwrap();
        let slack = Slack::new("dots", fast, store.clone(), home.path());
        let ledger = Ledger::open(Path::new(":memory:")).unwrap();
        Self {
            listener,
            hub: Hub::new(ledger, vec![Arc::new(slack)]).unwrap(),
            settings: parse(&config),
            store,
            home,
        }
    }

    async fn run(self, router: Router, prompt: &str) -> (Task, Hub) {
        let task = self.hub.submit("dots", prompt).await.unwrap();
        let task = tokio::select! {
            result = self.hub.wait(&task.id, LIMIT) => result.unwrap(),
            result = axum::serve(self.listener, router) => panic!("server stopped: {result:?}"),
        };
        assert!(task.state.is_terminal());
        assert!(
            !task
                .error
                .as_ref()
                .map(|text| text.raw())
                .unwrap_or_default()
                .contains(TOKEN)
        );
        (task, self.hub)
    }
}

async fn events(hub: &Hub) -> Vec<(EventKind, String)> {
    let query = HistoryQuery {
        limit: 100,
        ..Default::default()
    };
    let mut events = hub.history(&query).await.unwrap();
    events.sort_by_key(|event| event.seq);
    events
        .into_iter()
        .map(|e| (e.kind, e.text.unwrap().raw().to_owned()))
        .collect()
}

fn accepted() -> Json<Value> {
    Json(json!({"ok": true, "channel": "C0CHANNEL1", "ts": ROOT, "message": {}}))
}

/// Records every chat.postMessage and answers it with `respond`.
fn posting<R: axum::response::IntoResponse + 'static>(
    posts: &Arc<Mutex<Vec<Value>>>,
    respond: impl Fn() -> R + Clone + Send + Sync + 'static,
) -> Router {
    let posts = Arc::clone(posts);
    Router::new().route(
        "/api/chat.postMessage",
        post(async move |headers: HeaderMap, Json(body): Json<Value>| {
            assert!(headers["authorization"] == format!("Bearer {TOKEN}"));
            posts.lock().unwrap().push(body);
            respond()
        }),
    )
}

fn marker(posts: &Mutex<Vec<Value>>) -> String {
    let posts = posts.lock().unwrap();
    let text = posts[0]["text"].as_str().unwrap();
    let start = text.rfind("[nunchi:done ").unwrap();
    text[start..=start + text[start..].find(']').unwrap()].to_owned()
}

#[tokio::test]
async fn token_errors_point_to_the_login_command() {
    let refused = |code: &str| Json(json!({"ok": false, "error": code}));
    let posts = Arc::new(Mutex::new(Vec::new()));
    let on_post = posting(&posts, move || refused("invalid_auth"));
    let on_read = posting(&posts, accepted).route(
        "/api/conversations.replies",
        get(async move || refused("token_revoked")),
    );
    for (router, delivered) in [(on_post, false), (on_read, true)] {
        let (task, _) = Fake::new().await.run(router, "go").await;
        let error = task.error.unwrap();
        assert!(error.raw().contains("`nunchi login slack`"));
        assert_eq!(
            error.raw().contains("already in Slack"),
            delivered,
            "{error:?}"
        );
    }
    assert_eq!(posts.lock().unwrap().len(), 2);

    let fake = Fake::new().await;
    let account = token_account(fake.home.path(), &fake.settings.base).unwrap();
    assert!(fake.store.delete(&account).unwrap());
    let (task, _) = fake.run(Router::new(), "go").await;
    assert!(task.error.unwrap().raw().contains("`nunchi login slack`"));
}

#[test]
fn only_verified_assistants_register_with_strict_settings() {
    let build = |raw: &str| crate::build(&Config::parse(raw).unwrap(), Path::new("/nonexistent"));
    let providers = build(CONFIG).unwrap();
    assert_eq!(providers[1].id(), "dots");
    assert_eq!(
        providers[1].capabilities(),
        Capabilities {
            delivery: Delivery::Poll,
            transport: Transport::Slack,
            wakeable: true,
            files: false,
            approvals: false,
        }
    );
    let defaults = settings("");
    assert_eq!(
        [defaults.poll, defaults.quiet, defaults.max_wait].map(|d| d.as_secs()),
        [5, 360, 3600]
    );
    for agent in ["muse", "pickle", "duet"] {
        let config = CONFIG.replace("dots", agent) + "slack_call='이름'";
        let providers = build(&config).unwrap();
        assert_eq!(providers[1].id(), agent);
        // Nothing notifies an assistant that looks for its name.
        assert!(!providers[1].capabilities().wakeable);
    }
    assert!(build(&CONFIG.replace("dots", "echo")).is_err());
    let max_wait = |extra| settings(extra).max_wait.as_secs();
    assert_eq!(max_wait("slack_call='Claude'"), 7200);
    assert_eq!(max_wait("slack_call='Claude'\nmax_wait_secs=60"), 60);
    assert!(build(&format!("{CONFIG}slack_call='{}'", "가".repeat(80))).is_ok());
    assert!(build(&format!("{CONFIG}slack_call='{}'", "가".repeat(81))).is_err());
    for bad in [
        "typo=1",
        "slack_call=' '",
        "slack_call=\"a\\nb\"",
        "public_base_url='https://x'",
        "poll_interval_secs=0",
        "quiet_secs=0",
        "max_wait_secs=0",
        "base_url='https://slack.example'",
        "base_url='http://slack.com'",
        "base_url='http://127.0.0.1/path'",
    ] {
        assert!(build(&format!("{CONFIG}{bad}")).is_err(), "{bad}");
    }
    for (from, to) in [
        ("C0CHANNEL1", "general"),
        ("C0CHANNEL1", "D0CHANNEL1"),
        ("C0CHANNEL1", "c0channel1"),
        ("U0DOT00001", "B0DOT00001"),
        ("U0DOT00001", "U0DOT> <!c"),
        ("U0DOT00001", ""),
        (DOT_APP, "B0DOT00001"),
        ("slack_app='A0DOT00001'", ""),
        ("slack_user='U0DOT00001'", ""),
        ("slack_channel='C0CHANNEL1'", ""),
    ] {
        assert!(build(&CONFIG.replace(from, to)).is_err(), "{to}");
    }
}

#[test]
fn every_pair_of_assistants_needs_separate_channels() {
    let build = |raw: &str| crate::build(&Config::parse(raw).unwrap(), Path::new("/nonexistent"));
    let agents = ["dots", "duet", "muse", "pickle"];
    let own = |agent: &str| {
        CONFIG
            .replace("dots", agent)
            .replace("C0CHANNEL1", &format!("C0CHANNEL{}", agent.to_uppercase()))
    };
    let separate: String = agents.iter().map(|agent| own(agent)).collect();
    assert_eq!(build(&separate).unwrap().len(), 1 + agents.len());
    for (index, first) in agents.iter().enumerate() {
        for second in &agents[index + 1..] {
            let shared = CONFIG.replace("dots", first) + &CONFIG.replace("dots", second);
            let error = build(&shared).err().unwrap().to_string();
            assert!(error.contains(first) && error.contains(second), "{error}");
        }
    }
}
