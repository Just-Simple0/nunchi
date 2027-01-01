use async_trait::async_trait;
use nunchi_core::{
    Error,
    ledger::Ledger,
    ledger_path,
    model::{RouteBlock, Transport},
};
use nunchi_core::{
    hub::Hub,
    ipc::{Client, Server},
    model::{Capabilities, Delivery},
    provider::{EventSink, OutboundTask, Provider, ProviderError},
    socket_path,
};
use rusqlite::Connection;
use std::{sync::Arc, time::Duration};
use tokio::sync::Notify;

#[derive(Default)]
struct LongReasons([Notify; 2]);

#[async_trait]
impl Provider for LongReasons {
    fn id(&self) -> &str {
        "agent"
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
    async fn send(&self, task: OutboundTask, _: EventSink) -> Result<(), ProviderError> {
        self.0[usize::from(task.prompt == "B")].notified().await;
        Err(ProviderError::Blocked {
            reason: format!("{}{}", "x".repeat(512), task.prompt.raw()).into(),
        })
    }
}

#[tokio::test(start_paused = true)]
async fn two_admitted_provider_tasks_with_same_prefix_require_fresh_confirmation() {
    let provider = Arc::new(LongReasons::default());
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let hub = Hub::new(ledger, vec![provider.clone()]).unwrap();
    let a = hub.submit("agent", "A").await.unwrap();
    let b = hub.submit("agent", "B").await.unwrap();
    let mut blocks = Vec::new();
    for (gate, task) in provider.0.iter().zip([a, b]) {
        gate.notify_one();
        let done = hub.wait(&task.id, Duration::from_secs(3)).await.unwrap();
        assert!(done.error.unwrap().raw().contains("route blocked"));
        blocks.push(hub.routes().await.unwrap().remove(0).disabled.unwrap());
    }
    assert!(blocks[1].reason.raw().ends_with("(+1 more)"));
    assert!(matches!(
        hub.enable_route("agent", blocks[0].changed_ms, blocks[0].confirm.clone())
            .await,
        Err(Error::RouteNotConfirmed(_))
    ));
    assert!(
        hub.enable_route("agent", blocks[1].changed_ms, blocks[1].confirm.clone())
            .await
            .unwrap()
            .disabled
            .is_none()
    );
}

#[tokio::test]
async fn ipc_separator_collision_rejects_stale_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let socket = socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let client = Client::new(socket);
    let hub = Arc::new(
        Hub::new(
            Ledger::open(&ledger_path(dir.path())).unwrap(),
            vec![Arc::new(LongReasons::default())],
        )
        .unwrap(),
    );
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let scenario = async {
        let a = client
            .disable_route("agent", "account； warning")
            .await
            .unwrap()
            .disabled
            .unwrap();
        let b = client
            .disable_route("agent", "account; warning")
            .await
            .unwrap()
            .disabled
            .unwrap();
        assert!(b.changed_ms > a.changed_ms);
        assert!(
            client
                .enable_route("agent", a.changed_ms, a.confirm)
                .await
                .is_err()
        );
        assert_eq!(
            client
                .disable_route("agent", "account; warning")
                .await
                .unwrap()
                .disabled,
            Some(b.clone())
        );
        assert!(
            client
                .enable_route("agent", b.changed_ms, b.confirm)
                .await
                .unwrap()
                .disabled
                .is_none()
        );
        stop.send(()).unwrap();
    };
    let running = server.run(hub, async { shutdown.await.unwrap() });
    tokio::time::timeout(Duration::from_secs(60), async {
        let (result, ()) = tokio::join!(running, scenario);
        result.unwrap();
    })
    .await
    .unwrap();
}

fn block(ledger: &Ledger) -> RouteBlock {
    ledger
        .route_block("agent", Transport::Private)
        .unwrap()
        .unwrap()
}

#[test]
fn legacy_text_is_one_signal_and_upgrades_only_on_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = ledger_path(dir.path());
    let ledger = Ledger::open(&path).unwrap();
    let db = Connection::open(&path).unwrap();
    let legacy = "A; B; (+2 more)";
    db.execute("INSERT INTO routes(agent,transport,enabled,reason,changed_ms) VALUES('agent','private',0,?1,123)",[legacy]).unwrap();
    let raw = || {
        db.query_row("SELECT reason FROM routes WHERE agent='agent'", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap()
    };
    assert_eq!(block(&ledger).changed_ms, 123);
    assert_eq!(raw(), legacy);
    assert_eq!(signal(&ledger, legacy).changed_ms, 123);
    let value: serde_json::Value = serde_json::from_str(&raw()).unwrap();
    assert_eq!(value["v"], 2);
    assert_eq!(value["reasons"].as_array().unwrap().len(), 1);
    let combined = signal(&ledger, "B");
    assert!(combined.changed_ms > 123);
    assert_eq!(signal(&ledger, legacy), combined);
    assert!(!combined.reason.raw().contains("\"v\":"));
}

fn signal(ledger: &Ledger, reason: &str) -> RouteBlock {
    ledger
        .disable_route("agent", Transport::Private, reason)
        .unwrap();
    block(ledger)
}

#[test]
fn elided_reasons_are_counted_once_even_after_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let path = ledger_path(dir.path());
    let ledger = Ledger::open(&path).unwrap();
    for i in 0..70 {
        signal(&ledger, &format!("r{i:02}"));
    }
    let before = block(&ledger);
    assert!(before.reason.raw().starts_with("r00; r01"));
    assert!(before.reason.raw().ends_with("r31; (+38 more)"));
    drop(ledger);
    let ledger = Ledger::open(&path).unwrap();
    for i in [0, 31, 32, 69] {
        assert_eq!(signal(&ledger, &format!("r{i:02}")), before);
    }
    let next = signal(&ledger, "r70");
    assert!(next.changed_ms > before.changed_ms);
    assert!(next.reason.raw().ends_with("(+39 more)"));
    assert_eq!(signal(&ledger, "r70"), next);
}

#[test]
fn display_elision_does_not_change_identity_before_storage_cap() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    for n in 0..24 {
        signal(&ledger, &format!("blocked: 계정 경고 신호 {n:02}"));
    }
    let before = block(&ledger);
    assert!(before.reason.raw().ends_with(" more)"));
    assert_eq!(signal(&ledger, "blocked: 계정 경고 신호 23"), before);
    assert!(
        ledger
            .enable_reviewed(
                "agent",
                Transport::Private,
                (before.changed_ms, before.confirm.as_deref().unwrap())
            )
            .unwrap()
    );
}

#[test]
fn different_full_reasons_invalidate_confirmation_even_when_display_collides() {
    let prefix = "x".repeat(512);
    for (a, b) in [
        (format!("{prefix}A"), format!("{prefix}B")),
        ("risk; detail".into(), "risk； detail".into()),
    ] {
        let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
        let first = signal(&ledger, &a);
        let second = signal(&ledger, &b);
        assert!(second.changed_ms > first.changed_ms);
        assert!(
            !ledger
                .enable_reviewed(
                    "agent",
                    Transport::Private,
                    (first.changed_ms, first.confirm.as_deref().unwrap())
                )
                .unwrap()
        );
        assert!(
            !ledger
                .enable_reviewed(
                    "agent",
                    Transport::Private,
                    (second.changed_ms, first.confirm.as_deref().unwrap())
                )
                .unwrap()
        );
        assert!(matches!(
            ledger.create_task_on("agent", Transport::Private, "blocked"),
            Err(Error::RouteDisabled { .. })
        ));
        assert_eq!(signal(&ledger, &a), second);
        assert!(
            ledger
                .enable_reviewed(
                    "agent",
                    Transport::Private,
                    (second.changed_ms, second.confirm.as_deref().unwrap())
                )
                .unwrap()
        );
    }
}
