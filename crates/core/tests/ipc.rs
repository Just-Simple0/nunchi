use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::Error;
use nunchi_core::hub::Hub;
use nunchi_core::ipc::{Client, Server};
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{Capabilities, Delivery, EventKind, HistoryQuery, TaskState, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use tokio::sync::oneshot;
use tokio::time::timeout;

struct Responder;

#[async_trait]
impl Provider for Responder {
    fn id(&self) -> &str {
        "responder"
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
        sink.emit(ProviderEvent::Reply(format!("received: {}", task.prompt)))
    }
}

#[tokio::test]
async fn client_round_trip_and_exclusive_socket_lifetime() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![Arc::new(Responder)]).unwrap());
    let server = Server::bind(&socket).await.unwrap();
    let (stop, shutdown) = oneshot::channel();
    let running = tokio::spawn(server.run(hub, async move { shutdown.await.unwrap() }));
    let client = Client::new(socket.clone());

    timeout(Duration::from_secs(5), async {
        let agents = client.agents().await.unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].id, "responder");
        assert!(Server::bind(&socket).await.is_err());

        let task = client.ask("responder", "안녕\nhello").await.unwrap();
        let done = client.wait(&task.id, Duration::from_secs(2)).await.unwrap();
        assert_eq!(done.id, task.id);
        assert_eq!(done.state, TaskState::Completed);
        assert_eq!(done.result.as_deref(), Some("received: 안녕\nhello"));
        let events = client
            .history(HistoryQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(
            events
                .iter()
                .any(|e| e.task_id == task.id && e.kind == EventKind::Reply)
        );
        assert!(matches!(
            client.status("missing").await,
            Err(Error::Remote(_))
        ));

        stop.send(()).unwrap();
        running.await.unwrap().unwrap();
        assert!(!socket.try_exists().unwrap());
    })
    .await
    .expect("IPC round trip or shutdown timed out");
}

#[tokio::test]
async fn bind_preserves_regular_file_at_socket_path() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    std::fs::write(&socket, b"keep").unwrap();
    assert!(Server::bind(&socket).await.is_err());
    assert_eq!(std::fs::read(socket).unwrap(), b"keep");
}

#[tokio::test]
async fn stale_socket_is_reclaimed_but_shutdown_preserves_a_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    let server = Server::bind(&socket).await.unwrap();
    std::fs::rename(&socket, dir.path().join("original.sock")).unwrap();
    let replacement = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![]).unwrap());
    timeout(Duration::from_secs(2), server.run(hub, async {}))
        .await
        .unwrap()
        .unwrap();
    assert!(socket.try_exists().unwrap());
    drop(replacement);
}
