use std::sync::Arc;

use async_trait::async_trait;
use nunchi_core::{
    Error,
    hub::Hub,
    ipc::{Client, Server},
    ledger::Ledger,
    ledger_path,
    model::{BlockSource, Capabilities, Delivery, Transport},
    provider::{EventSink, OutboundTask, Provider, ProviderError},
    socket_path,
};

#[path = "route_recovery/route_clock.rs"]
mod route_clock;

struct Private;

#[tokio::test]
async fn recovery_unions_hidden_digests_and_retries_identical_signal() {
    let dir = tempfile::tempdir().unwrap();
    let path = ledger_path(dir.path());
    let ledger = Ledger::open(&path).unwrap();
    let disk = Ledger::open(&path).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![Arc::new(Private)]).unwrap());
    let socket = socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let client = Client::new(socket);
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let scenario = async {
        for n in 0..35 {
            disk.disable_route("private", Transport::Private, &format!("r{n}"))
                .unwrap();
        }
        db.execute_batch(
            "CREATE TRIGGER reject BEFORE INSERT ON routes BEGIN SELECT RAISE(ABORT,'full'); END;",
        )
        .unwrap();
        let memory = client
            .disable_route("private", "r35")
            .await
            .unwrap()
            .disabled
            .unwrap();
        assert_eq!(memory.source, BlockSource::Memory);
        assert!(memory.reason.ends_with("(+4 more)"));
        assert_eq!(
            client
                .disable_route("private", "r34")
                .await
                .unwrap()
                .disabled
                .unwrap(),
            memory
        );
        db.execute_batch("DROP TRIGGER reject").unwrap();
        disk.disable_route("private", Transport::Private, "r36")
            .unwrap();
        let before = disk
            .route_block("private", Transport::Private)
            .unwrap()
            .unwrap();
        let saved = client
            .disable_route("private", "r35")
            .await
            .unwrap()
            .disabled
            .unwrap();
        assert_eq!(saved.source, BlockSource::Ledger);
        assert!(saved.changed_ms > before.changed_ms);
        assert!(saved.reason.ends_with("(+5 more)"));
        for reason in ["r34", "r35", "r36"] {
            assert_eq!(
                client
                    .disable_route("private", reason)
                    .await
                    .unwrap()
                    .disabled
                    .unwrap(),
                saved
            );
        }
        stop.send(()).unwrap();
    };
    let running = server.run(hub, async { shutdown.await.unwrap() });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let (result, ()) = tokio::join!(running, scenario);
        result.unwrap();
    })
    .await
    .unwrap();
}

#[async_trait]
impl Provider for Private {
    fn id(&self) -> &str {
        "private"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            transport: Transport::Private,
            delivery: Delivery::Poll,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }
    async fn send(&self, _: OutboundTask, _: EventSink) -> Result<(), ProviderError> {
        panic!("blocked task reached provider")
    }
}

#[tokio::test]
async fn memory_overlay_rejects_disk_confirmation_and_clears_only_covered_reasons() {
    for retry in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let path = ledger_path(home.path());
        let socket = socket_path(home.path());
        let server = Server::bind(&socket).await.unwrap();
        let client = Client::new(socket);
        let hub =
            Arc::new(Hub::new(Ledger::open(&path).unwrap(), vec![Arc::new(Private)]).unwrap());
        let db = rusqlite::Connection::open(&path).unwrap();
        let (stop, shutdown) = tokio::sync::oneshot::channel();
        let scenario = async {
            let first = client
                .disable_route("private", "A")
                .await
                .unwrap()
                .disabled
                .unwrap();
            db.execute_batch(
                "CREATE TRIGGER fail_update BEFORE UPDATE ON routes
                WHEN NEW.enabled=0 BEGIN SELECT RAISE(ABORT,'disk full'); END;",
            )
            .unwrap();
            let memory = client
                .disable_route("private", "B")
                .await
                .unwrap()
                .disabled
                .unwrap();
            assert_eq!(memory.source, BlockSource::Memory);
            assert_eq!(memory.reason, "A; B");
            assert!(matches!(
                hub.enable_route("private", first.changed_ms, first.confirm)
                    .await,
                Err(Error::RouteNotConfirmed(_))
            ));
            assert!(matches!(
                hub.submit("private", "stale").await,
                Err(Error::RouteDisabled { .. })
            ));
            db.execute_batch("DROP TRIGGER fail_update").unwrap();
            let current = if retry {
                let saved = client
                    .disable_route("private", "C")
                    .await
                    .unwrap()
                    .disabled
                    .unwrap();
                assert_eq!(saved.source, BlockSource::Ledger);
                assert_eq!(saved.reason, "A; B; C");
                assert!(
                    client
                        .enable_route("private", memory.changed_ms, memory.confirm)
                        .await
                        .is_err()
                );
                saved
            } else {
                memory
            };
            assert_eq!(
                client
                    .enable_route("private", current.changed_ms, current.confirm)
                    .await
                    .unwrap()
                    .disabled,
                None
            );
            assert!(
                Ledger::open(&path)
                    .unwrap()
                    .route_block("private", Transport::Private)
                    .unwrap()
                    .is_none()
            );
            stop.send(()).unwrap();
        };
        let running = server.run(hub.clone(), async { shutdown.await.unwrap() });
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let (result, ()) = tokio::join!(running, scenario);
            result.unwrap();
        })
        .await
        .unwrap();
    }
}

#[test]
fn long_first_reason_makes_room_for_new_signal_marker() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let current = || {
        ledger
            .route_block("demo", Transport::Private)
            .unwrap()
            .unwrap()
    };
    ledger
        .disable_route("demo", Transport::Private, &"경".repeat(200))
        .unwrap();
    let first = current();
    ledger
        .disable_route("demo", Transport::Private, "B")
        .unwrap();
    let both = current();
    assert!(both.reason.ends_with("(+1 more)"));
    assert!(both.reason.len() <= 512);
    assert!(both.changed_ms > first.changed_ms);
}

#[test]
fn overflow_preserves_oldest_reasons_and_invalidates_stale_confirmation() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let current = || {
        ledger
            .route_block("demo", Transport::Private)
            .unwrap()
            .unwrap()
    };
    for n in 0..100 {
        let reason = format!("경고-{n:03}-{}", "x".repeat(48));
        ledger
            .disable_route("demo", Transport::Private, &reason)
            .unwrap();
    }
    let summary = current();
    assert!(summary.reason.len() <= 512);
    assert!(summary.reason.starts_with("경고-000-"));
    let visible = summary.reason.matches("경고-").count();
    assert!(
        summary
            .reason
            .ends_with(&format!("(+{} more)", 100 - visible))
    );
    ledger
        .disable_route("demo", Transport::Private, "new restriction")
        .unwrap();
    let next = current();
    assert!(next.changed_ms > summary.changed_ms);
    assert!(next.reason.ends_with(&format!("(+{} more)", 101 - visible)));
    assert!(
        !ledger
            .enable_route("demo", Transport::Private, summary.changed_ms)
            .unwrap()
    );
}

#[test]
fn direct_disable_is_idempotent_only_for_an_identical_signal() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let block = || {
        ledger
            .route_block("demo", Transport::Private)
            .unwrap()
            .unwrap()
    };
    ledger
        .disable_route("demo", Transport::Private, "original")
        .unwrap();
    let first = block();
    ledger
        .disable_route("demo", Transport::Private, "original")
        .unwrap();
    assert_eq!(block(), first);
    ledger
        .disable_route("demo", Transport::Private, "later")
        .unwrap();
    let combined = block();
    assert_eq!(combined.reason, "original; later");
    assert!(combined.changed_ms > first.changed_ms);
    assert!(
        !ledger
            .enable_route("demo", Transport::Private, first.changed_ms)
            .unwrap()
    );
    assert!(
        ledger
            .enable_route("demo", Transport::Private, combined.changed_ms)
            .unwrap()
    );
    ledger
        .disable_route("demo", Transport::Private, "new")
        .unwrap();
    assert_eq!(block().reason, "new");
    assert!(block().changed_ms > first.changed_ms);
}
