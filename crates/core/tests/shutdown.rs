use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::hub::Hub;
use nunchi_core::ipc::Server;
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{Capabilities, Delivery, EventKind, HistoryQuery, TaskState, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError};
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

#[tokio::test]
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
