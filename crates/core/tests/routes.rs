use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::Error;
use nunchi_core::hub::Hub;
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{
    BlockSource, Capabilities, Delivery, EventKind, HistoryQuery, Route, TaskState, Transport,
};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};

/// Reports progress, then a suspension signal on its first send; replies afterwards.
/// The second flag records the hub's `route_enabled` call.
struct Suspending(AtomicBool, AtomicBool);

fn suspending() -> Arc<Suspending> {
    Arc::new(Suspending(AtomicBool::new(true), AtomicBool::new(false)))
}

#[async_trait]
impl Provider for Suspending {
    fn id(&self) -> &str {
        "suspending"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Poll,
            transport: Transport::Private,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        sink.emit(ProviderEvent::Delivered)?;
        if self.0.swap(false, Ordering::SeqCst) {
            sink.emit(ProviderEvent::Progress("checking".into()))?;
            return Err(ProviderError::Blocked {
                reason: "account suspended".into(),
            });
        }
        sink.emit(ProviderEvent::Reply(
            format!("ok: {}", task.prompt.raw()).into(),
        ))
    }

    fn route_enabled(&self) {
        self.1.store(true, Ordering::SeqCst);
    }
}

fn route<'a>(routes: &'a [Route], agent: &str) -> &'a Route {
    routes.iter().find(|route| route.agent == agent).unwrap()
}

#[tokio::test(start_paused = true)]
async fn blocked_send_disables_route_until_confirmed_enable() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let adapter = suspending();
    let hub = Hub::new(ledger, vec![adapter.clone(), Arc::new(Steady)]).unwrap();
    let bound = Duration::from_secs(2);
    let task = hub.submit("suspending", "hello").await.unwrap();
    let failed = hub.wait(&task.id, bound).await.unwrap();
    assert_eq!(failed.state, TaskState::Failed);
    assert_eq!(
        failed.error.as_ref().map(|text| text.raw()),
        Some("route blocked by the agent: account suspended")
    );
    let kinds: Vec<_> = hub
        .history(&HistoryQuery {
            agent: Some("suspending".into()),
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            EventKind::Submitted,
            EventKind::Delivered,
            EventKind::Progress,
            EventKind::Failed
        ]
    );

    let routes = hub.routes().await.unwrap();
    let block = route(&routes, "suspending").disabled.clone().unwrap();
    assert_eq!(route(&routes, "suspending").transport, Transport::Private);
    assert_eq!(
        (block.reason.raw(), block.source),
        ("account suspended", BlockSource::Ledger)
    );
    assert_eq!(route(&routes, "steady").disabled, None);
    assert!(matches!(
        hub.submit("suspending", "again").await,
        Err(Error::RouteDisabled { agent, transport: Transport::Private, reason })
            if agent == "suspending" && reason == "account suspended"
    ));
    assert_eq!(
        hub.history(&HistoryQuery {
            search: Some("again".into()),
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap(),
        [],
        "a rejected submission is not recorded"
    );
    let other = hub.submit("steady", "x").await.unwrap();
    assert_eq!(
        hub.wait(&other.id, bound).await.unwrap().state,
        TaskState::Completed
    );

    assert!(matches!(
        hub.enable_route("suspending", block.changed_ms - 1, block.confirm.clone())
            .await,
        Err(Error::RouteNotConfirmed(agent)) if agent == "suspending"
    ));
    assert!(
        !adapter.1.load(Ordering::SeqCst),
        "no hook without a confirmed enable"
    );
    let enabled = hub
        .enable_route("suspending", block.changed_ms, block.confirm.clone())
        .await
        .unwrap();
    assert_eq!(enabled.disabled, None);
    assert!(
        adapter.1.load(Ordering::SeqCst),
        "the adapter hears of the enable"
    );
    assert!(matches!(
        hub.enable_route("suspending", block.changed_ms, block.confirm)
            .await,
        Err(Error::RouteNotConfirmed(_))
    ));
    assert_eq!(
        route(&hub.routes().await.unwrap(), "suspending").disabled,
        None
    );
    let task = hub.submit("suspending", "after").await.unwrap();
    let done = hub.wait(&task.id, bound).await.unwrap();
    assert_eq!(done.state, TaskState::Completed);
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("ok: after")
    );
}

#[tokio::test(start_paused = true)]
async fn block_the_ledger_refuses_still_rejects_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let path = nunchi_core::ledger_path(dir.path());
    let adapter = suspending();
    let hub = Hub::new(
        Ledger::open(&path).unwrap(),
        vec![adapter.clone(), Arc::new(Steady)],
    )
    .unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER refuse_blocks BEFORE INSERT ON routes
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
    let bound = Duration::from_secs(2);

    let task = hub.submit("suspending", "hello").await.unwrap();
    let failed = hub.wait(&task.id, bound).await.unwrap();
    assert_eq!(
        failed.error.as_ref().map(|text| text.raw()),
        Some("route blocked by the agent: account suspended")
    );
    let block = route(&hub.routes().await.unwrap(), "suspending")
        .disabled
        .clone()
        .unwrap();
    assert_eq!(
        (block.reason.raw(), block.source),
        ("account suspended", BlockSource::Marker),
        "the list shows the block the ledger refused"
    );
    assert!(matches!(
        hub.submit("suspending", "again").await,
        Err(Error::RouteDisabled { agent, reason, .. })
            if agent == "suspending" && reason == "account suspended"
    ));
    let other = hub.submit("steady", "x").await.unwrap();
    assert_eq!(
        hub.wait(&other.id, bound).await.unwrap().state,
        TaskState::Completed
    );

    assert!(matches!(
        hub.enable_route("suspending", block.changed_ms + 1, block.confirm.clone())
            .await,
        Err(Error::RouteNotConfirmed(_))
    ));
    let enabled = hub
        .enable_route("suspending", block.changed_ms, block.confirm)
        .await
        .unwrap();
    assert_eq!(enabled.disabled, None);
    assert!(adapter.1.load(Ordering::SeqCst));
    let task = hub.submit("suspending", "after").await.unwrap();
    assert_eq!(
        hub.wait(&task.id, bound).await.unwrap().state,
        TaskState::Completed
    );
}

#[tokio::test]
async fn block_from_another_writer_and_unreadable_state_reject_submissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = nunchi_core::ledger_path(dir.path());
    let hub = Hub::new(Ledger::open(&path).unwrap(), vec![Arc::new(Steady)]).unwrap();
    let unrecorded = || async {
        hub.history(&HistoryQuery {
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap()
    };

    let writer = Ledger::open(&path).unwrap();
    writer
        .disable_route("steady", Transport::Private, "warned")
        .unwrap();
    assert!(matches!(
        hub.submit("steady", "x").await,
        Err(Error::RouteDisabled { reason, .. }) if reason == "warned"
    ));
    assert_eq!(unrecorded().await, []);

    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TABLE routes")
        .unwrap();
    let block = route(&hub.routes().await.unwrap(), "steady")
        .disabled
        .clone()
        .unwrap();
    assert_eq!(block.source, BlockSource::Unreadable);
    assert!(hub.submit("steady", "y").await.is_err());
    assert_eq!(unrecorded().await, [], "no task without a readable route");
}

struct Steady;

#[async_trait]
impl Provider for Steady {
    fn id(&self) -> &str {
        "steady"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Sync,
            transport: Transport::Private,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }

    async fn send(&self, _: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        sink.emit(ProviderEvent::Reply("steady".into()))
    }
}
