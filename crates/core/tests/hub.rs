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
use tokio::sync::{Notify, mpsc};
use tokio::time::{Instant, timeout};

enum Adapter {
    Reply,
    Error,
    Panic,
    QueuedPanic,
    Silent,
    ReplyThenError,
    Deferred(mpsc::Sender<EventSink>),
    Gated(Arc<Notify>),
}

#[async_trait]
impl Provider for Adapter {
    fn id(&self) -> &str {
        match self {
            Self::Reply => "reply",
            Self::Error => "error",
            Self::Panic => "panic",
            Self::QueuedPanic => "queued-panic",
            Self::Silent => "silent",
            Self::ReplyThenError => "reply-error",
            Self::Deferred(_) => "deferred",
            Self::Gated(_) => "gated",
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
                sink.emit(ProviderEvent::Reply(
                    format!("answer: {}", task.prompt.raw()).into(),
                ))
            }
            Self::Error => Err(ProviderError::Failed("offline".into())),
            Self::Panic => panic!("adapter crashed"),
            Self::QueuedPanic => {
                sink.emit(ProviderEvent::Delivered)?;
                sink.emit(ProviderEvent::Progress("last update".into()))?;
                panic!("adapter crashed after progress");
            }
            Self::Silent => sink.emit(ProviderEvent::Delivered),
            Self::ReplyThenError => {
                sink.emit(ProviderEvent::Reply("first".into()))?;
                Err(ProviderError::Failed("late failure".into()))
            }
            Self::Deferred(tx) => tx
                .try_send(sink.clone())
                .map_err(|_| ProviderError::SinkClosed),
            Self::Gated(gate) => {
                gate.notified().await;
                sink.emit(ProviderEvent::Reply("released".into()))
            }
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
    let task = hub.submit(agent, "hello").await.unwrap();
    hub.wait(&task.id, Duration::from_secs(2)).await.unwrap()
}

#[tokio::test(start_paused = true)]
async fn reply_completes_task_and_preserves_event_order() {
    let hub = hub([Adapter::Reply]).unwrap();
    let task = run(&hub, "reply").await;
    assert_eq!(task.state, TaskState::Completed);
    assert_eq!(
        task.result.as_ref().map(|text| text.raw()),
        Some("answer: hello")
    );

    let events = hub
        .history(&HistoryQuery {
            limit: 10,
            ..Default::default()
        })
        .await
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
    assert_eq!(task.error.as_ref().map(|text| text.raw()), Some(expected));
    assert_eq!(run(&hub, "reply").await.state, TaskState::Completed);
}

#[tokio::test(start_paused = true)]
async fn adapter_error_fails_only_its_task() {
    check_isolation(Adapter::Error, "offline").await;
}

#[tokio::test(start_paused = true)]
async fn adapter_panic_fails_only_its_task() {
    check_isolation(Adapter::Panic, "agent adapter panicked").await;
}

#[tokio::test(start_paused = true)]
async fn queued_events_precede_adapter_panic_failure() {
    let hub = hub([Adapter::QueuedPanic]).unwrap();
    let task = run(&hub, "queued-panic").await;
    assert_eq!(task.state, TaskState::Failed);
    let events = hub
        .history(&HistoryQuery {
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap();
    let sequence: Vec<_> = events
        .iter()
        .map(|e| (e.kind, e.text.as_ref().unwrap().raw()))
        .collect();
    assert_eq!(
        sequence,
        [
            (EventKind::Submitted, "hello"),
            (EventKind::Delivered, ""),
            (EventKind::Progress, "last update"),
            (EventKind::Failed, "agent adapter panicked"),
        ]
    );
}

#[tokio::test]
async fn unknown_agent_is_rejected() {
    let hub = hub([]).unwrap();
    assert!(
        matches!(hub.submit("missing", "hello").await, Err(Error::UnknownProvider(id)) if id == "missing")
    );
}

#[tokio::test(start_paused = true)]
async fn timeout_leaves_unanswered_task_open() {
    let hub = hub([Adapter::Silent]).unwrap();
    let task = hub.submit("silent", "hello").await.unwrap();
    let started = Instant::now();
    let duration = Duration::from_millis(20);
    let current = timeout(Duration::from_secs(2), hub.wait(&task.id, duration))
        .await
        .expect("wait missed its deadline")
        .unwrap();
    assert_eq!(started.elapsed(), duration);
    assert_eq!(current.id, task.id);
    assert!(!current.state.is_terminal());
}

#[tokio::test(start_paused = true)]
async fn cloned_sink_records_reply_after_send_returns() {
    let (tx, mut rx) = mpsc::channel(1);
    let hub = hub([Adapter::Deferred(tx)]).unwrap();
    let task = hub.submit("deferred", "hello").await.unwrap();
    let sink = timeout(Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    sink.emit(ProviderEvent::Reply("later".into())).unwrap();
    let done = hub.wait(&task.id, Duration::from_secs(2)).await.unwrap();
    assert_eq!(done.state, TaskState::Completed);
    assert_eq!(done.result.as_ref().map(|text| text.raw()), Some("later"));
    assert_eq!(
        hub.history(&HistoryQuery::default()).await.unwrap()[0].kind,
        EventKind::Reply
    );
}

#[tokio::test(start_paused = true)]
async fn gated_reply_wakes_pending_wait_before_deadline() {
    let gate = Arc::new(Notify::new());
    let hub = hub([Adapter::Gated(Arc::clone(&gate))]).unwrap();
    let task = hub.submit("gated", "hello").await.unwrap();
    let duration = Duration::from_secs(600);
    let started = Instant::now();
    let wait = hub.wait(&task.id, duration);
    tokio::pin!(wait);
    tokio::select! {
        biased;
        early = &mut wait => panic!("wait returned before reply: {early:?}"),
        () = std::future::ready(()) => gate.notify_one(),
    }
    let done = timeout(duration * 2, wait).await.unwrap().unwrap();
    assert!(started.elapsed() < duration);
    assert_eq!(done.state, TaskState::Completed);
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("released")
    );
}

#[tokio::test(start_paused = true)]
async fn reply_wins_but_send_error_is_logged() {
    let hub = hub([Adapter::ReplyThenError]).unwrap();
    let task = run(&hub, "reply-error").await;
    assert_eq!(task.state, TaskState::Completed);
    assert_eq!(task.result.as_ref().map(|text| text.raw()), Some("first"));
    let events = hub
        .history(&HistoryQuery {
            limit: 3,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(events[1].kind, EventKind::Reply);
    assert_eq!(events[2].kind, EventKind::Failed);
    assert_eq!(events[2].text, Some("late failure".into()));
    assert_eq!(hub.task(&task.id).await.unwrap(), task);
}

#[tokio::test(start_paused = true)]
async fn restart_fails_unfinished_tasks_without_resending() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let ledger = Ledger::open(&path).unwrap();
    let hub = Hub::new(
        ledger,
        vec![Arc::new(Adapter::Silent), Arc::new(Adapter::Reply)],
    )
    .unwrap();
    let completed = run(&hub, "reply").await;
    let task = hub.submit("silent", "pending").await.unwrap();
    let working = hub.wait(&task.id, Duration::from_secs(1)).await.unwrap();
    assert_eq!(working.state, TaskState::Working);
    drop(hub);
    let submitted = Ledger::open(&path)
        .unwrap()
        .create_task("silent", "queued")
        .unwrap();
    let reason = "the daemon stopped before the agent finished; not re-sent";
    for _ in 0..2 {
        let reopened = Hub::new(Ledger::open(&path).unwrap(), vec![]).unwrap();
        assert_eq!(reopened.task(&completed.id).await.unwrap(), completed);
        let history = reopened
            .history(&HistoryQuery {
                limit: 20,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(history.len(), 9);
        for id in [&task.id, &submitted.id] {
            let failed = reopened.task(id).await.unwrap();
            assert_eq!(failed.state, TaskState::Failed);
            assert_eq!(failed.error.as_ref().map(|text| text.raw()), Some(reason));
            assert!(history.iter().any(|e| &e.task_id == id
                && e.kind == EventKind::Failed
                && e.text.as_ref().unwrap().raw() == reason));
        }
    }
}

#[test]
fn duplicate_agent_ids_are_rejected() {
    assert!(matches!(
        hub([Adapter::Reply, Adapter::Reply]),
        Err(Error::Config(_))
    ));
}
