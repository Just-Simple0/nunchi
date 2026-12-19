use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::Error;
use nunchi_core::hub::Hub;
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{
    Capabilities, Delivery, EventKind, HistoryQuery, Task, TaskState, Transport,
};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use tokio::time::timeout;

enum Adapter {
    Reply,
    Error,
    Panic,
    Silent,
}

#[async_trait]
impl Provider for Adapter {
    fn id(&self) -> &str {
        match self {
            Self::Reply => "reply",
            Self::Error => "error",
            Self::Panic => "panic",
            Self::Silent => "silent",
        }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Sync,
            transport: Transport::Local,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        match self {
            Self::Reply => {
                sink.emit(ProviderEvent::Delivered)?;
                sink.emit(ProviderEvent::Progress("processing".into()))?;
                sink.emit(ProviderEvent::Reply(format!("answer: {}", task.prompt)))
            }
            Self::Error => Err(ProviderError::Failed("offline".into())),
            Self::Panic => panic!("adapter crashed"),
            Self::Silent => sink.emit(ProviderEvent::Delivered),
        }
    }
}

fn hub<const N: usize>(adapters: [Adapter; N]) -> nunchi_core::Result<Hub> {
    let ledger = Ledger::open(Path::new(":memory:"))?;
    let providers = adapters
        .into_iter()
        .map(|a| -> Arc<dyn Provider> { Arc::new(a) })
        .collect();
    Hub::new(ledger, providers)
}

async fn run(hub: &Hub, agent: &str) -> Task {
    let task = hub.submit(agent, "hello").unwrap();
    hub.wait(&task.id, Duration::from_secs(2)).await.unwrap()
}

#[tokio::test]
async fn reply_completes_task_and_preserves_event_order() {
    let hub = hub([Adapter::Reply]).unwrap();
    let task = run(&hub, "reply").await;
    assert_eq!(task.state, TaskState::Completed);
    assert_eq!(task.result.as_deref(), Some("answer: hello"));

    let events = hub
        .history(&HistoryQuery {
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    let kinds: Vec<_> = events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        [
            EventKind::Submitted,
            EventKind::Delivered,
            EventKind::Progress,
            EventKind::Reply
        ]
    );
}

async fn check_isolation(adapter: Adapter, expected: &str) {
    let id = adapter.id().to_owned();
    let hub = hub([adapter, Adapter::Reply]).unwrap();
    let task = run(&hub, &id).await;
    assert_eq!(task.state, TaskState::Failed);
    assert_eq!(task.error.as_deref(), Some(expected));
    assert_eq!(run(&hub, "reply").await.state, TaskState::Completed);
}

#[tokio::test]
async fn adapter_error_fails_only_its_task() {
    check_isolation(Adapter::Error, "offline").await;
}

#[tokio::test]
async fn adapter_panic_fails_only_its_task() {
    check_isolation(Adapter::Panic, "agent adapter panicked").await;
}

#[test]
fn unknown_agent_is_rejected() {
    let hub = hub([]).unwrap();
    assert!(
        matches!(hub.submit("missing", "hello"), Err(Error::UnknownProvider(id)) if id == "missing")
    );
}

#[tokio::test]
async fn timeout_leaves_unanswered_task_open() {
    let hub = hub([Adapter::Silent]).unwrap();
    let task = hub.submit("silent", "hello").unwrap();
    let current = timeout(
        Duration::from_secs(2),
        hub.wait(&task.id, Duration::from_millis(20)),
    )
    .await
    .expect("wait missed its deadline")
    .unwrap();
    assert_eq!(current.id, task.id);
    assert!(!current.state.is_terminal());
}

#[test]
fn duplicate_agent_ids_are_rejected() {
    assert!(matches!(
        hub([Adapter::Reply, Adapter::Reply]),
        Err(Error::Config(_))
    ));
}
