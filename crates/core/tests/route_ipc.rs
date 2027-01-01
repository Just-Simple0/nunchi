use std::fs::{File, TryLockError};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::hub::Hub;
use nunchi_core::ipc::{Client, Request, Server, block_login};
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{BlockSource, Capabilities, Delivery, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use nunchi_core::{ledger_path, socket_path};

/// Only ends a test that hangs.
const LIMIT: Duration = Duration::from_secs(60);

#[test]
fn round2_disable_route_rejects_enable_fields() {
    for field in [r#""enabled":true"#, r#""changed_ms":1"#] {
        let request =
            format!(r#"{{"op":"disable_route","agent":"demo","reason":"warning",{field}}}"#);
        assert!(serde_json::from_str::<Request>(&request).is_err());
    }
}

#[tokio::test]
async fn round2_offline_block_waits_for_lock_and_survives_start() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let socket = socket_path(home);
    let held = File::create(home.join("daemon.lock")).unwrap();
    held.try_lock().unwrap();
    assert!(Server::bind(&socket).await.is_err());
    let block = block_login(home, "demo", "warning");
    tokio::pin!(block);
    tokio::time::pause();
    assert!(
        tokio::time::timeout(Duration::from_millis(150), &mut block)
            .await
            .is_err()
    );
    assert!(!ledger_path(home).try_exists().unwrap());
    drop(held);
    tokio::time::resume();
    assert_eq!(block.await.unwrap(), BlockSource::Ledger);
    let server = Server::bind(&socket).await.unwrap();
    let probe = File::open(home.join("daemon.lock")).unwrap();
    assert!(matches!(probe.try_lock(), Err(TryLockError::WouldBlock)));
    let ledger = Ledger::open(&ledger_path(home)).unwrap();
    assert!(
        ledger
            .create_task_on("demo", Transport::Private, "probe")
            .unwrap_err()
            .is_route_disabled()
    );
    let hub = nunchi_core::hub::Hub::new(ledger, vec![]).unwrap();
    server.run(Arc::new(hub), async {}).await.unwrap();
}

struct Demo(AtomicUsize);

#[tokio::test]
async fn distinct_signals_invalidate_confirmation_in_ledger_and_memory() {
    for memory in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let socket = socket_path(home);
        let server = Server::bind(&socket).await.unwrap();
        let client = Client::new(socket);
        let provider = Arc::new(Demo(AtomicUsize::new(0)));
        let ledger = Ledger::open(&ledger_path(home)).unwrap();
        let db = rusqlite::Connection::open(ledger_path(home)).unwrap();
        if memory {
            db.execute_batch(
                "CREATE TRIGGER reject_block BEFORE INSERT ON routes
                BEGIN SELECT RAISE(ABORT,'disk full'); END;",
            )
            .unwrap();
        }
        let hub = Arc::new(Hub::new(ledger, vec![provider.clone()]).unwrap());
        let (stop, shutdown) = tokio::sync::oneshot::channel();
        let scenario = async {
            let first = client
                .disable_route("demo", "suspended")
                .await
                .unwrap()
                .disabled
                .unwrap();
            assert_eq!(
                first.source,
                if memory {
                    BlockSource::Marker
                } else {
                    BlockSource::Ledger
                }
            );
            assert_eq!(first.reason, "suspended");
            let repeated = client.disable_route("demo", "suspended").await.unwrap();
            assert_eq!(repeated.disabled.as_ref(), Some(&first));
            let combined = client
                .disable_route("demo", "different")
                .await
                .unwrap()
                .disabled
                .unwrap();
            assert_eq!(combined.reason, "suspended; different");
            assert!(combined.changed_ms > first.changed_ms);
            assert!(
                client
                    .enable_route("demo", first.changed_ms, first.confirm.clone())
                    .await
                    .is_err()
            );
            assert_eq!(provider.0.load(Ordering::SeqCst), 0);
            if memory {
                db.execute_batch("DROP TRIGGER reject_block").unwrap();
            }
            let saved = client
                .disable_route("demo", "suspended")
                .await
                .unwrap()
                .disabled
                .unwrap();
            assert_eq!(saved.reason, combined.reason);
            assert_eq!(saved.changed_ms, combined.changed_ms);
            assert_eq!(saved.source, BlockSource::Ledger);
            assert!(
                client
                    .enable_route("demo", first.changed_ms - 1, first.confirm.clone())
                    .await
                    .is_err()
            );
            assert_eq!(
                client
                    .enable_route("demo", saved.changed_ms, saved.confirm)
                    .await
                    .unwrap()
                    .disabled,
                None
            );
            assert_eq!(provider.0.load(Ordering::SeqCst), 1);
            let next = client
                .disable_route("demo", "next")
                .await
                .unwrap()
                .disabled
                .unwrap();
            assert_eq!(next.reason, "next");
            assert!(next.changed_ms > first.changed_ms);
            assert!(
                client
                    .enable_route("demo", first.changed_ms, first.confirm)
                    .await
                    .is_err()
            );
            stop.send(()).unwrap();
        };
        let running = server.run(hub, async { shutdown.await.unwrap() });
        tokio::time::timeout(LIMIT, async {
            let (result, ()) = tokio::join!(running, scenario);
            result.unwrap();
        })
        .await
        .unwrap();
    }
}

#[async_trait]
impl Provider for Demo {
    fn id(&self) -> &str {
        "demo"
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
        sink.emit(ProviderEvent::Reply(task.prompt))
    }

    fn route_enabled(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn disable_then_confirmed_enable_clears_block_and_calls_hook_once() {
    let dir = tempfile::tempdir().unwrap();
    let socket = socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let client = Client::new(socket);
    let provider = Arc::new(Demo(AtomicUsize::new(0)));
    let ledger = Ledger::open(&ledger_path(dir.path())).unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![provider.clone()]).unwrap());
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let scenario = async {
        let disabled = client.disable_route("demo", "warning").await.unwrap();
        let block = disabled.disabled.unwrap();
        assert_eq!(block.reason, "warning");
        assert!(
            client
                .enable_route("demo", block.changed_ms - 1, block.confirm.clone())
                .await
                .is_err()
        );
        assert!(
            client
                .ask("demo", "blocked")
                .await
                .unwrap_err()
                .is_route_disabled()
        );
        assert_eq!(provider.0.load(Ordering::SeqCst), 0);

        let confirmed = client.routes().await.unwrap().remove(0).disabled.unwrap();
        assert_eq!(confirmed, block);
        let route = client
            .enable_route("demo", confirmed.changed_ms, confirmed.confirm.clone())
            .await
            .unwrap();
        assert_eq!(route.disabled, None);
        assert!(
            client
                .enable_route("demo", confirmed.changed_ms, confirmed.confirm)
                .await
                .is_err()
        );
        assert_eq!(provider.0.load(Ordering::SeqCst), 1);
        let task = client.ask("demo", "after").await.unwrap();
        let done = client.wait(&task.id, LIMIT).await.unwrap();
        assert_eq!(done.result.as_ref().map(|text| text.raw()), Some("after"));
        stop.send(()).unwrap();
    };
    let running = server.run(hub, async { shutdown.await.unwrap() });
    tokio::time::timeout(LIMIT, async {
        let (result, ()) = tokio::join!(running, scenario);
        result.unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn enable_route_request_without_confirm_deserializes_as_none() {
    let request = r#"{"op":"enable_route","agent":"demo","changed_ms":1}"#;
    assert!(matches!(
        serde_json::from_str::<Request>(request).unwrap(),
        Request::EnableRoute { confirm: None, .. }
    ));
}

#[tokio::test]
async fn enable_requires_the_displayed_confirm_and_never_defaults_it() {
    let dir = tempfile::tempdir().unwrap();
    let socket = socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let client = Client::new(socket);
    let provider = Arc::new(Demo(AtomicUsize::new(0)));
    let ledger = Ledger::open(&ledger_path(dir.path())).unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![provider.clone()]).unwrap());
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let scenario = async {
        let block = client
            .disable_route("demo", "warning")
            .await
            .unwrap()
            .disabled
            .unwrap();
        for confirm in [Some("other".to_owned()), None] {
            let err = client
                .enable_route("demo", block.changed_ms, confirm)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("no disabled route matching"));
            let still = client.routes().await.unwrap().remove(0).disabled;
            assert_eq!(still.as_ref(), Some(&block));
        }
        assert_eq!(provider.0.load(Ordering::SeqCst), 0);
        let route = client
            .enable_route("demo", block.changed_ms, block.confirm)
            .await
            .unwrap();
        assert_eq!(route.disabled, None);
        assert_eq!(provider.0.load(Ordering::SeqCst), 1);
        stop.send(()).unwrap();
    };
    let running = server.run(hub, async { shutdown.await.unwrap() });
    tokio::time::timeout(LIMIT, async {
        let (result, ()) = tokio::join!(running, scenario);
        result.unwrap();
    })
    .await
    .unwrap();
}
