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

pub const BOUND: Duration = Duration::from_secs(10);
const SESSION: &str = r#"{"login_session_token":"fake-token-0","user_id":"fake-user"}"#;

pub struct Rig {
    pub hub: Hub,
    pub backend: Shared,
    pub store: Arc<MemoryStore>,
    pub pickle: Arc<Pickle>,
    pub posted: tokio::sync::mpsc::UnboundedReceiver<()>,
    _home: tempfile::TempDir,
}

pub async fn rig(backend: Backend, extra: &str) -> Rig {
    let (url, backend, posted) = fake::start(backend).await;
    let settings = format!(
        "base_url = \"{url}\"\npoll_interval_secs = 0.01\nquiet_secs = 0.05\nmax_wait_secs = 10\n{extra}"
    );
    let settings = Settings::parse(&settings.parse().unwrap()).unwrap();
    let store = Arc::new(MemoryStore::default());
    store.set("pickle-session", SESSION).unwrap();
    let home = tempfile::tempdir().unwrap();
    let secrets = Arc::clone(&store) as Arc<dyn SecretStore>;
    let pickle = Arc::new(Pickle::new(settings, secrets, home.path()).unwrap());
    let hub = hub(&pickle);
    Rig {
        hub,
        backend,
        store,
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
        ..HistoryQuery::default()
    };
    let events = hub.history(&query).await.unwrap();
    events.into_iter().map(|e| (e.kind, e.text)).collect()
}
