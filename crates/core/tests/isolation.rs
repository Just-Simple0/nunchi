//! One misbehaving agent or client must not take the hub away from the others.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::hub::Hub;
use nunchi_core::ipc::{Client, Server};
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{Capabilities, Delivery, HistoryQuery, TaskState, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

const BOUND: Duration = Duration::from_secs(60);
/// Events a flood has queued before the test goes on.
const BACKLOG: usize = 1000;

enum Adapter {
    Reply,
    /// Never returns from `send`; signals once it is there.
    Hang(mpsc::Sender<()>),
    /// Emits without end, also when the queue is full; signals once the backlog is queued.
    Flood(mpsc::Sender<()>),
}

#[async_trait]
impl Provider for Adapter {
    fn id(&self) -> &str {
        match self {
            Self::Reply => "reply",
            Self::Hang(_) | Self::Flood(_) => "stuck",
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

    async fn send(&self, _: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        match self {
            Self::Reply => sink.emit(ProviderEvent::Reply("done".into())),
            Self::Hang(reached) => {
                reached.send(()).await.unwrap();
                std::future::pending().await
            }
            Self::Flood(reached) => {
                for _ in 0..BACKLOG {
                    sink.emit(ProviderEvent::Progress("flood".into()))?;
                }
                reached.send(()).await.unwrap();
                loop {
                    let _ = sink.emit(ProviderEvent::Progress("flood".into()));
                    tokio::task::yield_now().await;
                }
            }
        }
    }
}

async fn check_others_work(stuck: impl FnOnce(mpsc::Sender<()>) -> Adapter) {
    let (reached, mut signal) = mpsc::channel(1);
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let hub = Hub::new(
        ledger,
        vec![Arc::new(stuck(reached)), Arc::new(Adapter::Reply)],
    )
    .unwrap();
    timeout(BOUND, async {
        let held = hub.submit("stuck", "hold").await.unwrap();
        signal.recv().await.unwrap();

        let other = hub.submit("reply", "work").await.unwrap();
        let done = hub.wait(&other.id, BOUND).await.unwrap();
        assert_eq!(done.state, TaskState::Completed);

        let query = HistoryQuery {
            agent: Some("reply".into()),
            limit: 10,
            ..Default::default()
        };
        assert_eq!(hub.history(&query).await.unwrap().len(), 2);
        assert_eq!(hub.approvals(false).await.unwrap(), []);
        assert_eq!(hub.routes().await.unwrap().len(), 2);
        let held = hub.task(&held.id).await.unwrap();
        assert!(!held.state.is_terminal(), "the agent stopped being stuck");
    })
    .await
    .expect("a stuck agent blocked the hub");
}

#[tokio::test]
async fn agent_that_never_returns_leaves_the_hub_usable() {
    check_others_work(Adapter::Hang).await;
}

#[tokio::test]
async fn agent_that_floods_events_leaves_the_hub_usable() {
    check_others_work(Adapter::Flood).await;
}

#[tokio::test]
async fn client_that_vanishes_before_its_reply_leaves_the_daemon_answering() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![Arc::new(Adapter::Reply)]).unwrap());
    let (stop, shutdown) = oneshot::channel();
    let (result, ()) = timeout(BOUND, async {
        tokio::join!(server.run(hub, async { shutdown.await.unwrap() }), async {
            // The server shares this thread, so it first runs after the connection is gone.
            let mut gone = UnixStream::connect(&socket).await.unwrap();
            let request = format!(
                "{{\"v\":{},\"body\":{{\"op\":\"agents\"}}}}\n",
                nunchi_core::ipc::PROTOCOL_VERSION
            );
            gone.write_all(request.as_bytes()).await.unwrap();
            drop(gone);
            let client = Client::new(socket.clone());
            for _ in 0..2 {
                assert_eq!(client.agents().await.unwrap().len(), 1);
            }
            stop.send(()).unwrap();
        })
    })
    .await
    .expect("the daemon stopped answering");
    result.unwrap();
}
