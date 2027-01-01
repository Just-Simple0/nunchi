use super::*;
use nunchi_core::{
    Error,
    ipc::{Client, Server},
    ledger_path,
    model::{BlockSource, RouteBlock},
    socket_path,
};

async fn login_refusal(rig: &Rig, body: &str) {
    rig.backend.lock().unwrap().fail = Some((403, body.into()));
    let login = rig.muse.queue.lock().await;
    assert!(login.save("hatch_sess=second-cookie", None).await.is_err());
}

async fn block(hub: &Hub) -> RouteBlock {
    hub.routes().await.unwrap().remove(0).disabled.unwrap()
}

#[tokio::test]
async fn restart_keeps_unrecorded_block_and_rejects_its_confirmation_after_another_login() {
    for (recover, overlay) in [(true, false), (false, false), (true, true)] {
        let mut rig = Rig::new("").await;
        let home = rig.home.path();
        let path = ledger_path(home);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "INSERT INTO routes VALUES ('muse','private',0,'old',4102444800000);
             CREATE TRIGGER refuse BEFORE INSERT ON routes
             BEGIN SELECT RAISE(ABORT,'disk full'); END;",
        )
        .unwrap();
        if !overlay {
            let old = block(&rig.hub).await;
            assert!(
                rig.hub
                    .enable_route("muse", 4_102_444_800_000, old.confirm)
                    .await
                    .unwrap()
                    .disabled
                    .is_none()
            );
        }
        let client = Client::new(socket_path(home));
        let server = Server::bind(&socket_path(home)).await.unwrap();
        let (stop, shutdown) = tokio::sync::oneshot::channel();
        let first = async {
            login_refusal(&rig, "warning").await;
            let seen = client.routes().await.unwrap().remove(0).disabled.unwrap();
            assert_eq!(seen.source, BlockSource::Marker);
            stop.send(()).unwrap();
            seen
        };
        let running = server.run(rig.hub.clone(), async { shutdown.await.unwrap() });
        let (result, seen) = super::super::tests::paired(running, first).await;
        result.unwrap();
        if recover {
            db.execute_batch("DROP TRIGGER refuse").unwrap();
        }
        let settings = rig.muse.queue.lock().await.settings.clone();
        rig.muse = Arc::new(Muse::new(settings, rig.store.clone(), home));
        rig.hub = Arc::new(Hub::new(Ledger::open(&path).unwrap(), vec![rig.muse.clone()]).unwrap());
        let server = Server::bind(&socket_path(home)).await.unwrap();
        let (stop, shutdown) = tokio::sync::oneshot::channel();
        let second = async {
            login_refusal(&rig, "suspended").await;
            let fresh = client.routes().await.unwrap().remove(0).disabled.unwrap();
            assert!(fresh.changed_ms > seen.changed_ms);
            assert_eq!(
                fresh.reason,
                format!("{}; blocked: suspend", seen.reason.raw())
            );
            assert!(matches!(
                rig.hub
                    .enable_route("muse", seen.changed_ms, seen.confirm)
                    .await,
                Err(Error::RouteNotConfirmed(_))
            ));
            assert_eq!(block(&rig.hub).await, fresh);
            assert!(
                client
                    .ask("muse", "stale")
                    .await
                    .unwrap_err()
                    .is_route_disabled()
            );
            assert!(rig.fake.upgrades.lock().unwrap().is_empty());
            client
                .enable_route("muse", fresh.changed_ms, fresh.confirm)
                .await
                .unwrap();
            rig.backend.lock().unwrap().fail = None;
            let mut posts = 0;
            let done = rig
                .run(|path, body| {
                    if path == "/chat/stream" {
                        posts += 1;
                    }
                    normal(path, body)
                })
                .await;
            assert_eq!((done.state, posts), (TaskState::Completed, 1));
            stop.send(()).unwrap();
        };
        let running = server.run(rig.hub.clone(), async { shutdown.await.unwrap() });
        super::super::tests::paired(running, second)
            .await
            .0
            .unwrap();
    }
}

#[tokio::test]
async fn stale_confirmation_after_second_login_signal_never_posts() {
    let rig = Rig::new("").await;
    let home = rig.home.path();
    let server = Server::bind(&socket_path(home)).await.unwrap();
    let client = Client::new(socket_path(home));
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let scenario = async {
        login_refusal(&rig, "warning").await;
        let seen = block(&rig.hub).await;
        login_refusal(&rig, "suspended").await;
        let updated = block(&rig.hub).await;
        assert!(matches!(
            rig.hub
                .enable_route("muse", seen.changed_ms, seen.confirm)
                .await,
            Err(Error::RouteNotConfirmed(_))
        ));
        assert_eq!(updated.reason, "blocked: warning; blocked: suspend");
        assert!(updated.changed_ms > seen.changed_ms);
        assert!(
            client
                .ask("muse", "stale")
                .await
                .unwrap_err()
                .is_route_disabled()
        );
        assert!(rig.fake.upgrades.lock().unwrap().is_empty());
        assert!(
            client
                .enable_route("muse", updated.changed_ms, updated.confirm)
                .await
                .unwrap()
                .disabled
                .is_none()
        );
        rig.backend.lock().unwrap().fail = None;
        assert_eq!(rig.run(normal).await.state, TaskState::Completed);
        stop.send(()).unwrap();
    };
    let running = server.run(rig.hub.clone(), async { shutdown.await.unwrap() });
    super::super::tests::paired(running, scenario)
        .await
        .0
        .unwrap();
}

#[tokio::test]
async fn unregistered_recovered_ledger_keeps_all_reasons_after_restart() {
    for second in ["warning", "suspended"] {
        let rig = Rig::new("").await;
        let home = rig.home.path();
        let ledger = || Ledger::open(&ledger_path(home)).unwrap();
        let db = rusqlite::Connection::open(ledger_path(home)).unwrap();
        db.execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON routes
            BEGIN SELECT RAISE(ABORT,'disk full'); END;",
        )
        .unwrap();
        let daemon = Arc::new(Hub::new(ledger(), vec![Arc::new(crate::Echo)]).unwrap());
        let server = Server::bind(&socket_path(home)).await.unwrap();
        let (stop, shutdown) = tokio::sync::oneshot::channel();
        let scenario = async {
            login_refusal(&rig, "warning").await;
            assert!(rig.hub.routes().await.unwrap()[0].disabled.is_none());
            db.execute_batch("DROP TRIGGER refuse").unwrap();
            login_refusal(&rig, second).await;
            stop.send(()).unwrap();
        };
        let running = server.run(daemon, async { shutdown.await.unwrap() });
        super::super::tests::paired(running, scenario)
            .await
            .0
            .unwrap();
        let restarted = Hub::new(ledger(), vec![rig.muse.clone()]).unwrap();
        assert!(matches!(
            restarted.submit("muse", "probe").await,
            Err(Error::RouteDisabled { .. })
        ));
        let saved = block(&restarted).await;
        assert_eq!(saved.source, BlockSource::Ledger);
        assert_eq!(
            saved.reason,
            if second == "warning" {
                "blocked: warning"
            } else {
                "blocked: warning; blocked: suspend"
            }
        );
        assert!(rig.fake.upgrades.lock().unwrap().is_empty());
    }
}
