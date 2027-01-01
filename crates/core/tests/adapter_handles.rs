use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::hub::Hub;
use nunchi_core::ipc::Server;
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{Capabilities, Delivery, EventKind, HistoryQuery, TaskState, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use tokio::sync::mpsc;
use tokio::time::timeout;

fn capabilities() -> Capabilities {
    Capabilities {
        delivery: Delivery::Poll,
        transport: Transport::Local,
        wakeable: true,
        files: false,
        approvals: false,
    }
}

/// Replies with the cursor it stored last time, then stores the prompt as the new cursor.
struct Cursor(&'static str);

#[async_trait]
impl Provider for Cursor {
    fn id(&self) -> &str {
        self.0
    }

    fn capabilities(&self) -> Capabilities {
        capabilities()
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        let previous = sink.state().get("cursor").await?;
        sink.state().set("cursor", task.prompt.raw()).await?;
        sink.emit(ProviderEvent::Reply(
            previous.unwrap_or_else(|| "none".into()).into(),
        ))
    }
}

async fn reply(hub: &Hub, agent: &str, prompt: &str) -> String {
    let task = hub.submit(agent, prompt).await.unwrap();
    let done = hub.wait(&task.id, Duration::from_secs(2)).await.unwrap();
    assert_eq!(done.state, TaskState::Completed);
    done.result.unwrap().raw().to_owned()
}

fn cursor_hub(path: &Path) -> Hub {
    let providers: Vec<Arc<dyn Provider>> = vec![Arc::new(Cursor("a")), Arc::new(Cursor("b"))];
    Hub::new(Ledger::open(path).unwrap(), providers).unwrap()
}

#[tokio::test(start_paused = true)]
async fn provider_state_survives_restart_and_is_scoped_per_agent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let hub = cursor_hub(&path);
    assert_eq!(reply(&hub, "a", "1").await, "none");
    assert_eq!(reply(&hub, "a", "2").await, "1");
    assert_eq!(reply(&hub, "b", "x").await, "none");
    drop(hub);

    let reopened = cursor_hub(&path);
    assert_eq!(reply(&reopened, "a", "3").await, "2");
    assert_eq!(reply(&reopened, "b", "y").await, "x");
}

struct Talkative;

#[async_trait]
impl Provider for Talkative {
    fn id(&self) -> &str {
        "talkative"
    }

    fn capabilities(&self) -> Capabilities {
        capabilities()
    }

    async fn send(&self, _: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        for n in 1..=2050 {
            sink.emit(ProviderEvent::Progress(n.to_string().into()))?;
        }
        sink.emit(ProviderEvent::Reply("finished".into()))
    }
}

#[tokio::test]
async fn progress_limit_keeps_the_reply_and_one_notice() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let hub = Hub::new(ledger, vec![Arc::new(Talkative)]).unwrap();
    let task = hub.submit("talkative", "hello").await.unwrap();
    let done = hub.wait(&task.id, Duration::from_secs(30)).await.unwrap();
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("finished")
    );
    let tail = hub
        .history(&HistoryQuery {
            limit: 3,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(tail[0].text, Some("2048".into()));
    assert_eq!(tail[1].kind, EventKind::Progress);
    let notice = tail[1].text.as_ref().unwrap();
    assert!(notice.raw().starts_with("[생략한 진행 기록]"));
    assert_eq!(tail[2].kind, EventKind::Reply);
}

struct Deferred(mpsc::Sender<EventSink>);

#[async_trait]
impl Provider for Deferred {
    fn id(&self) -> &str {
        "deferred"
    }

    fn capabilities(&self) -> Capabilities {
        capabilities()
    }

    async fn send(&self, _: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        self.0.try_send(sink).map_err(|_| ProviderError::SinkClosed)
    }
}

#[tokio::test(start_paused = true)]
async fn accepted_emits_are_recorded_and_later_ones_get_sink_closed() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::bind(&nunchi_core::socket_path(dir.path()))
        .await
        .unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    let (tx, mut rx) = mpsc::channel(1);
    let hub = Arc::new(Hub::new(ledger, vec![Arc::new(Deferred(tx))]).unwrap());
    let task = hub.submit("deferred", "hello").await.unwrap();
    let bound = Duration::from_secs(2);
    let sink = timeout(bound, rx.recv()).await.unwrap().unwrap();

    // Shut down before the recorder gets a turn to record this emit.
    sink.emit(ProviderEvent::Progress("before".into())).unwrap();
    timeout(bound, server.run(Arc::clone(&hub), async {}))
        .await
        .unwrap()
        .unwrap();

    assert!(matches!(
        sink.emit(ProviderEvent::Progress("after".into())),
        Err(ProviderError::SinkClosed)
    ));
    let history: Vec<_> = hub
        .history(&HistoryQuery {
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_iter()
        .map(|e| (e.kind, e.text.unwrap()))
        .collect();
    assert_eq!(history.len(), 3);
    assert_eq!(history[0], (EventKind::Submitted, "hello".into()));
    assert_eq!(history[1], (EventKind::Progress, "before".into()));
    assert_eq!(history[2].0, EventKind::Failed);
    assert_eq!(hub.task(&task.id).await.unwrap().state, TaskState::Failed);
}

/// Moves its cursor together with the event that tells about it.
struct Joint;

#[async_trait]
impl Provider for Joint {
    fn id(&self) -> &str {
        "joint"
    }

    fn capabilities(&self) -> Capabilities {
        capabilities()
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        sink.emit(ProviderEvent::Delivered)?;
        let moved = ProviderEvent::Progress(format!("moved to {}", task.prompt.raw()).into());
        sink.emit_with_state(moved, "cursor", task.prompt.raw())
            .await?;
        let stored = sink.state().get("cursor").await?;
        sink.emit(ProviderEvent::Reply(stored.unwrap_or_default().into()))
    }
}

#[tokio::test]
async fn an_event_and_its_state_are_stored_together_or_not_at_all() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let hub = Hub::new(Ledger::open(&path).unwrap(), vec![Arc::new(Joint)]).unwrap();
    assert_eq!(reply(&hub, "joint", "1").await, "1");
    let db = rusqlite::Connection::open(&path).unwrap();
    let cursor = || {
        Ledger::open(&path)
            .unwrap()
            .provider_state("joint", "cursor")
    };
    for (table, condition) in [
        ("events", "NEW.text LIKE 'moved to%'"),
        ("provider_state", "NEW.key = 'cursor'"),
    ] {
        db.execute_batch(&format!(
            "CREATE TRIGGER refuse BEFORE INSERT ON {table} WHEN {condition}
             BEGIN SELECT RAISE(ABORT,'refused'); END;"
        ))
        .unwrap();
        let task = hub.submit("joint", "2").await.unwrap();
        let done = hub.wait(&task.id, Duration::from_secs(10)).await.unwrap();
        assert_eq!(done.state, TaskState::Failed, "{table}");
        assert!(done.error.unwrap().raw().contains("refused"), "{table}");
        assert_eq!(cursor().unwrap().as_deref(), Some("1"), "{table}");
        db.execute_batch("DROP TRIGGER refuse").unwrap();
    }
    let moves = hub
        .history(&HistoryQuery {
            search: Some("moved to".into()),
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(moves.len(), 1, "{moves:?}");
}
