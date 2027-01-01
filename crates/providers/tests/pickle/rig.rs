//! A hub with the Pickle adapter wired to the fake backend and an in-memory secret store.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use nunchi_core::hub::Hub;
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{EventKind, HistoryQuery, Task};
use nunchi_core::provider::Provider;
use nunchi_providers::pickle::keychain::{MemoryStore, SecretStore};
use nunchi_providers::pickle::{Pickle, Settings};
use serde_json::Value;

use crate::fake::{self, Backend, Failure, Shared, Step};

/// Only ends a test that hangs.
pub const BOUND: Duration = Duration::from_secs(60);

pub struct Rig {
    pub hub: Hub,
    pub backend: Shared,
    pub store: Arc<MemoryStore>,
    /// The keychain account this fake backend's session lives under.
    pub account: String,
    pub pickle: Arc<Pickle>,
    pub posted: tokio::sync::mpsc::UnboundedReceiver<()>,
    _home: tempfile::TempDir,
}

/// A rig whose store already holds a session issued by its fake backend.
pub async fn rig(backend: Backend, extra: &str) -> Rig {
    let rig = rig_with(backend, extra, Arc::default()).await;
    let origin = format!(
        "http://{}",
        rig.account.trim_start_matches("pickle-session@")
    );
    let session = serde_json::json!({
        "login_session_token": "fake-token-0",
        "user_id": "fake-user",
        "origin": origin,
    });
    rig.store.set(&rig.account, &session.to_string()).unwrap();
    rig
}

/// A rig over `store` as it is.
pub async fn rig_with(backend: Backend, extra: &str, store: Arc<MemoryStore>) -> Rig {
    let (url, backend, posted) = fake::start(backend).await;
    let settings =
        format!("base_url = \"{url}\"\npoll_interval_secs = 0.01\nquiet_secs = 0.05\n{extra}");
    let settings = Settings::parse(&settings.parse().unwrap()).unwrap();
    let home = tempfile::tempdir().unwrap();
    let secrets = Arc::clone(&store) as Arc<dyn SecretStore>;
    let pickle = Arc::new(Pickle::new(settings, secrets, home.path()).unwrap());
    let hub = hub(&pickle);
    Rig {
        hub,
        backend,
        store,
        account: format!("pickle-session@{}", url.trim_start_matches("http://")),
        pickle,
        posted,
        _home: home,
    }
}

/// A hub over a fresh in-memory ledger, as after a daemon restart.
pub fn hub(pickle: &Arc<Pickle>) -> Hub {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    Hub::new(ledger, vec![Arc::clone(pickle) as Arc<dyn Provider>]).unwrap()
}

pub fn scripted(steps: Vec<Step>) -> Backend {
    Backend {
        script: steps.into(),
        ..Backend::default()
    }
}

pub fn failing_post(failure: Failure) -> Backend {
    Backend {
        fail_post: Some(failure),
        ..Backend::default()
    }
}

pub fn items(items: Vec<Value>) -> Step {
    Step {
        items,
        ..Step::default()
    }
}

/// A backend that shows `card`, then takes 20 seconds to say that nothing changed.
pub fn unanswered(card: Value) -> Backend {
    scripted(vec![
        items(vec![card]),
        Step {
            takes: Duration::from_secs(20),
            ..Step::default()
        },
    ])
}

pub async fn run(hub: &Hub, prompt: &str) -> Task {
    let task = hub.submit("pickle", prompt).await.unwrap();
    let done = hub.wait(&task.id, BOUND).await.unwrap();
    if !done.state.is_terminal() {
        panic!("task still {:?}: {:?}", done.state, history(hub).await);
    }
    done
}

pub async fn history(hub: &Hub) -> Vec<(EventKind, String)> {
    let query = HistoryQuery {
        limit: 100,
        include_details: true,
        ..HistoryQuery::default()
    };
    let events = hub.history(&query).await.unwrap();
    events
        .into_iter()
        .map(|e| (e.kind, e.text.unwrap().raw().to_owned()))
        .collect()
}
