use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::hub::Hub;
use nunchi_core::ipc::Server;
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{Capabilities, Delivery, EventKind, HistoryQuery, TaskState, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

struct DeliveryGate {
    release: oneshot::Sender<()>,
    delivered: oneshot::Receiver<()>,
}

struct Blocked(mpsc::Sender<DeliveryGate>);

#[async_trait]
impl Provider for Blocked {
    fn id(&self) -> &str {
        "blocked"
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

    async fn send(&self, _: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        drop(sink);
        let (release, gate) = oneshot::channel();
        let (delivery, delivered) = oneshot::channel();
        self.0
            .try_send(DeliveryGate { release, delivered })
            .unwrap();
        gate.await.unwrap();
        delivery.send(()).unwrap();
        Ok(())
    }
}

/// Signals a suspension as soon as it is polled.
struct Suspends(Option<&'static str>);

#[async_trait]
impl Provider for Suspends {
    fn id(&self) -> &str {
        "suspends"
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
        sink.emit(ProviderEvent::Delivered)?;
        let reason = "account suspended".into();
        Err(match self.0 {
            None => ProviderError::Blocked { reason },
            Some(note) => ProviderError::BlockedWithNote { reason, note },
        })
    }
}

#[tokio::test(start_paused = true)]
async fn block_signal_racing_shutdown_still_disables_the_route() {
    for (note, error) in [
        (None, "route blocked by the agent: account suspended"),
        (
            Some("check the app"),
            "route blocked by the agent: account suspended; check the app",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::bind(&nunchi_core::socket_path(dir.path()))
            .await
            .unwrap();
        let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
        let hub = Arc::new(Hub::new(ledger, vec![Arc::new(Suspends(note))]).unwrap());
        // On this current-thread runtime the send and its recorder only run once the test
        // yields, inside `run`: shutdown is signalled first, the send (spawned first) then
        // finishes with the block, and the recorder takes its shutdown branch.
        let task = hub.submit("suspends", "hello").await.unwrap();
        timeout(
            Duration::from_secs(2),
            server.run(Arc::clone(&hub), async {}),
        )
        .await
        .unwrap()
        .unwrap();

        let failed = hub.task(&task.id).await.unwrap();
        assert_eq!(failed.error.as_deref(), Some(error));
        let routes = hub.routes().await.unwrap();
        assert_eq!(
            routes[0]
                .disabled
                .as_ref()
                .map(|block| block.reason.as_str()),
            Some("account suspended")
        );
    }
}

#[tokio::test(start_paused = true)]
async fn shutdown_drops_blocked_send_before_reconciliation() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::bind(&nunchi_core::socket_path(dir.path()))
        .await
        .unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    let (started, mut gates) = mpsc::channel(1);
    let hub = Arc::new(Hub::new(ledger, vec![Arc::new(Blocked(started))]).unwrap());
    let task = hub.submit("blocked", "hello").await.unwrap();
    let bound = Duration::from_secs(2);
    let DeliveryGate {
        release,
        mut delivered,
    } = timeout(bound, gates.recv()).await.unwrap().unwrap();

    timeout(bound, server.run(Arc::clone(&hub), async {}))
        .await
        .unwrap()
        .unwrap();

    assert!(release.is_closed(), "send is still running after shutdown");
    assert!(release.send(()).is_err());
    assert_eq!(
        delivered.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    );
    let failed = hub.task(&task.id).await.unwrap();
    assert_eq!(failed.state, TaskState::Failed);
    let reason = "the daemon stopped before the agent finished; not re-sent";
    assert_eq!(failed.error.as_deref(), Some(reason));
    let history = hub
        .history(&HistoryQuery {
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].kind, EventKind::Failed);
    assert_eq!(history[1].text, reason);
}
