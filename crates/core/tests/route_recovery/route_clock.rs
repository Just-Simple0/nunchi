use std::time::Duration;

use super::*;

const FUTURE: i64 = 4_102_444_800_000;

fn enable_future(ledger: &Ledger, agent: &str, transport: Transport) {
    let old = ledger.route_block(agent, transport).unwrap().unwrap();
    assert!(
        ledger
            .enable_reviewed(agent, transport, (FUTURE, &old.confirm.unwrap()))
            .unwrap()
    );
}

#[tokio::test]
async fn identical_promotion_keeps_confirmation_after_future_enable() {
    let dir = tempfile::tempdir().unwrap();
    let path = ledger_path(dir.path());
    let ledger = Ledger::open(&path).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "INSERT INTO routes VALUES ('private','private',0,'old',?1)",
        [FUTURE],
    )
    .unwrap();
    enable_future(&ledger, "private", Transport::Private);
    let enabled: i64 = db
        .query_row("SELECT changed_ms FROM routes", [], |row| row.get(0))
        .unwrap();
    drop(ledger);
    db.execute_batch(
        "CREATE TRIGGER reject BEFORE INSERT ON routes BEGIN SELECT RAISE(ABORT,'full'); END;",
    )
    .unwrap();
    let socket = socket_path(dir.path());
    let server = Server::bind(&socket).await.unwrap();
    let client = Client::new(socket);
    let hub = Arc::new(Hub::new(Ledger::open(&path).unwrap(), vec![Arc::new(Private)]).unwrap());
    let (stop, shutdown) = tokio::sync::oneshot::channel();
    let scenario = async {
        let report = || async {
            client
                .disable_route("private", "blocked: suspend")
                .await
                .unwrap()
                .disabled
                .unwrap()
        };
        let memory = report().await;
        assert_eq!(memory.source, BlockSource::Memory);
        assert_eq!(memory.reason, "blocked: suspend");
        assert!(matches!(
            hub.submit("private", "blocked").await,
            Err(Error::RouteDisabled { .. })
        ));
        db.execute_batch("DROP TRIGGER reject").unwrap();
        let saved = report().await;
        assert_eq!(saved.source, BlockSource::Ledger);
        assert_eq!(saved.changed_ms, memory.changed_ms);
        assert!(memory.changed_ms > enabled);
        assert!(matches!(
            hub.enable_route("private", FUTURE, memory.confirm.clone())
                .await,
            Err(Error::RouteNotConfirmed(_))
        ));
        let route = hub
            .enable_route("private", memory.changed_ms, memory.confirm)
            .await
            .unwrap();
        assert_eq!(route.disabled, None);

        // No durable update fences the next signal when a memory-only block is cleared.
        db.execute_batch(
            "CREATE TRIGGER reject BEFORE INSERT ON routes BEGIN SELECT RAISE(ABORT,'full'); END;",
        )
        .unwrap();
        let first = report().await;
        assert_eq!(first.source, BlockSource::Memory);
        hub.enable_route("private", first.changed_ms, first.confirm.clone())
            .await
            .unwrap();
        let next = report().await;
        assert!(next.changed_ms > first.changed_ms);
        assert!(matches!(
            hub.enable_route("private", first.changed_ms, first.confirm)
                .await,
            Err(Error::RouteNotConfirmed(_))
        ));
        stop.send(()).unwrap();
    };
    let running = server.run(hub.clone(), async { shutdown.await.unwrap() });
    tokio::time::timeout(Duration::from_secs(10), async {
        let (result, ()) = tokio::join!(running, scenario);
        result.unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn each_route_transition_advances_past_the_previous_future_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = ledger_path(dir.path());
    let ledger = Ledger::open(&path).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "INSERT INTO routes VALUES ('other','local',0,'old',?1)",
        [FUTURE],
    )
    .unwrap();
    let version = || {
        db.query_row("SELECT changed_ms FROM routes", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    };
    enable_future(&ledger, "other", Transport::Local);
    assert_eq!(version(), FUTURE + 1);
    for (reason, expected) in [("a", FUTURE + 2), ("a", FUTURE + 2), ("b", FUTURE + 3)] {
        ledger
            .disable_route("other", Transport::Local, reason)
            .unwrap();
        assert_eq!(version(), expected);
    }
}
