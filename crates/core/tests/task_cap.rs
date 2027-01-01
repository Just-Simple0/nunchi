use std::sync::Arc;

use async_trait::async_trait;
use nunchi_core::Error;
use nunchi_core::hub::Hub;
use nunchi_core::inbox::Policy;
use nunchi_core::ipc::{Client, Server};
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{Capabilities, Delivery, HistoryQuery, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError};
use tokio::sync::oneshot;

struct Mailbox(&'static str, Option<usize>);

#[async_trait]
impl Provider for Mailbox {
    fn id(&self) -> &str {
        self.0
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Inbound,
            transport: Transport::Official,
            wakeable: false,
            files: false,
            approvals: false,
        }
    }

    fn inbox(&self) -> Option<Policy> {
        Some(Policy {
            max_claims: 3,
            lease_secs: 600,
            expire_secs: 86400,
            max_reply_bytes: 6,
            max_task_chars: self.1,
        })
    }

    async fn send(&self, _: OutboundTask, _: EventSink) -> Result<(), ProviderError> {
        unreachable!("inbox tasks are claimed")
    }
}

#[tokio::test]
async fn a_task_over_the_cap_is_refused_before_it_is_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let socket = nunchi_core::socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
    let agents: Vec<Arc<dyn Provider>> = vec![
        Arc::new(Mailbox("capped", Some(12))),
        Arc::new(Mailbox("open", None)),
    ];
    let hub = Arc::new(Hub::new(ledger, agents).unwrap());
    let client = Client::new(socket);
    let (stop, shutdown) = oneshot::channel();
    let (result, ()) = tokio::join!(
        server.run(hub.clone(), async { shutdown.await.unwrap() }),
        async {
            let mut accepted = Vec::new();
            for (fits, over, length) in [
                ("가".repeat(12), "가".repeat(13), 13),
                ("🌊".repeat(6), "🌊".repeat(7), 14),
                ("\"\\\n\r\t\u{8}".into(), "\"\\\n\r\t\u{8}x".into(), 13),
                ("\u{1}\u{1f}".into(), "\u{1}\u{1f}\u{7f}".into(), 13),
                ("\u{1}".repeat(2), "\u{1}".repeat(3), 18),
            ] {
                let err = hub.submit("capped", &over).await.unwrap_err();
                assert!(matches!(
                    &err,
                    Error::TaskTooLong { agent, length: got, limit: 12 }
                        if agent == "capped" && *got == length
                ));
                let relayed = client.ask("capped", &over).await.unwrap_err();
                assert_eq!(relayed.to_string(), err.to_string());

                client.ask("capped", &fits).await.unwrap();
                client.ask("open", &over).await.unwrap();
                accepted.extend([fits, over]);
            }
            let query = HistoryQuery {
                limit: 100,
                ..Default::default()
            };
            let events = hub.history(&query).await.unwrap();
            let recorded: Vec<_> = events.into_iter().map(|e| e.text.unwrap()).collect();
            assert_eq!(recorded, accepted);

            Ledger::open(&nunchi_core::ledger_path(dir.path()))
                .unwrap()
                .disable_route("capped", Transport::Official, "stopped")
                .unwrap();
            let blocked = client.ask("capped", &"x".repeat(13)).await.unwrap_err();
            assert!(blocked.is_route_disabled(), "{blocked}");
            stop.send(()).unwrap();
        }
    );
    result.unwrap();
}
