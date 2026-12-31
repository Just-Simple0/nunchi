use super::*;
use crate::ledger::rollback::Refuse;

#[test]
fn a_rollback_outage_rejects_standalone_writes_and_dirty_receipts() {
    // Drop, then one recovery attempt per operation below.
    static FAULT: Refuse = Refuse::once_then(10);
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let route = (Transport::Local, None, None);
    let options = AskOptions {
        idempotency_key: Some("k"),
        ..Default::default()
    };
    let submit = || ledger.submit_once("a", route, "x", options);
    let logs = Logs::start();
    FAULT.install(&ledger);
    assert!(matches!(submit(), Err(Error::Commit(_))));
    assert!(ledger.keyed_task("a", "x", options).is_err());
    assert!(ledger.due_runs().is_err());
    assert!(ledger.set_provider_state("a", "cursor", "1").is_err());
    assert!(ledger.provider_state("a", "cursor").is_err());
    assert!(ledger.enable_confirmed("a", route.0, (1, 1)).is_err());
    assert!(ledger.pending_block("a", route.0).is_err());
    assert!(ledger.fail_interrupted_tasks().is_err());
    assert!(matches!(submit(), Err(Error::Ledger(_))));
    assert!(ledger.task("missing").is_err());
    assert!(FAULT.exhausted());
    assert_eq!(logs.with("could not roll back").len(), 1);
    assert!(!submit().unwrap().existing);
    assert!(ledger.provider_state("a", "cursor").unwrap().is_none());
}

#[tokio::test]
async fn a_failed_step_is_not_recreated_after_a_late_rollback() {
    static FAULT: Refuse = Refuse::once_then(1);
    interrupted(&FAULT, false).await;
}

#[tokio::test]
async fn an_owner_stop_survives_commit_and_rollback_failure() {
    static FAULT: Refuse = Refuse::once_then(1);
    interrupted(&FAULT, true).await;
}

async fn interrupted(fault: &'static Refuse, stop: bool) {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    daemon.begin("other", ["a", "b"]).await;
    let (_, _, _other) = daemon.arrival().await;
    let id = daemon.run("r").await.id;
    let other = daemon.run("other").await.id;
    assert!(id < other, "settle r first");
    let db = daemon.db();
    db.execute_batch(
        "CREATE TRIGGER other_loss BEFORE UPDATE OF stop ON runs
         WHEN OLD.room_id='other' AND EXISTS(
             SELECT 1 FROM runs WHERE room_id='r' AND stop IS NOT NULL)
         BEGIN SELECT RAISE(ROLLBACK, 'other write failed'); END;",
    )
    .unwrap();
    // After the due list was read but before hand_over takes its write lock.
    let ledger = Arc::clone(&daemon.hub.ledger);
    let mut next = Some(other);
    *lock(&daemon.on_look) = Some(Box::new(move || {
        if let Some(other) = next.take() {
            fault.install(&ledger);
            if stop {
                let result = ledger.stop_run(&id, RunStop::Pressed);
                assert!(matches!(result, Err(Error::Commit(_))));
            }
            ledger.lose(&other);
        }
    }));
    let logs = Logs::start();
    answer(&sink, "answer");
    timeout(LIMIT, logs.wait_for("other write failed"))
        .await
        .unwrap();
    *lock(&daemon.on_look) = None;
    db.execute_batch("DROP TRIGGER other_loss").unwrap();
    let mut changes = daemon.hub.changed.subscribe();
    let run = timeout(LIMIT, async {
        loop {
            let run = daemon.run("r").await;
            if run.step > 0 || run.stop.is_some() {
                break run;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    if run.step > 0 {
        let (agent, task, _sink) = daemon.arrival().await;
        assert_eq!(task.id, run.task.id);
        eprintln!("unexpected delivery to {agent}");
    }
    let count = daemon.count().await;
    let (_, pending) = daemon.stop_and_count_pending().await;
    assert!(fault.exhausted());
    assert_eq!(
        (run.step, run.stop, count, pending),
        (0, Some(RunStop::Unknown), 2, 0)
    );
}
