use super::*;
use std::collections::BTreeMap;

/// Task id, state, `updated_ms`, and its inbox deadline, lease and claims.
type Stored = (
    String,
    String,
    i64,
    Option<i64>,
    Option<String>,
    Option<u32>,
);

fn stored(conn: &Connection) -> Vec<Stored> {
    conn.prepare(
        "SELECT id,state,updated_ms,deadline,lease,claims
         FROM tasks LEFT JOIN inbox ON id=task_id ORDER BY id",
    )
    .unwrap()
    .query_map([], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
        ))
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

fn submit(ledger: &Ledger) -> String {
    ledger
        .submit("a", (Transport::Official, Some(POLICY)), "test")
        .unwrap()
        .id
}

fn set(conn: &Connection, id: &str, state: TaskState, claims: u32, deadline: Option<i64>) {
    conn.execute("UPDATE tasks SET state=?2 WHERE id=?1", params![id, state])
        .unwrap();
    conn.execute(
        "UPDATE inbox SET claims=?2,deadline=?3 WHERE task_id=?1",
        params![id, claims, deadline],
    )
    .unwrap();
}

#[test]
fn startup_leaves_every_row_that_is_not_waiting_for_redelivery_alone() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    for (state, claims) in [
        (TaskState::Completed, 1),
        (TaskState::Failed, 1),
        (TaskState::Working, 1),
        (TaskState::Submitted, 0),
    ] {
        let id = submit(&ledger);
        set(&ledger.lock(), &id, state, claims, None);
    }
    ledger.create_task("a", "no inbox row").unwrap();
    let requeued = submit(&ledger);
    set(&ledger.lock(), &requeued, TaskState::Submitted, 1, None);
    let mut expected = stored(&ledger.lock());
    let ledger = ledger
        .with_pickup_limits(BTreeMap::from([("a".into(), 7)]))
        .unwrap();
    let row = expected.iter_mut().find(|row| row.0 == requeued).unwrap();
    row.3 = Some(row.2 + 7000);
    assert_eq!(stored(&ledger.lock()), expected);
}

#[test]
fn startup_correction_respects_a_claim_committed_while_it_waited() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let ledger = Ledger::open(&path).unwrap();
    let id = submit(&ledger);
    set(&ledger.lock(), &id, TaskState::Submitted, 1, None);
    let other = Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    set(&other, &id, TaskState::Working, 2, Some(42));
    // The other writer commits only once the correction is blocked on its lock.
    ledger
        .lock()
        .busy_handler(Some(move |_| other.execute_batch("COMMIT").is_ok()))
        .unwrap();
    let ledger = ledger.with_pickup_limits(BTreeMap::new()).unwrap();
    let rows = stored(&ledger.lock());
    assert_eq!((rows[0].1.as_str(), rows[0].3), ("working", Some(42)));
}

#[test]
fn hub_start_fails_interrupted_tasks_then_restores_deadlines_then_sweeps() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let ledger = Ledger::open(&path).unwrap();
    let interrupted = ledger.create_task("live", "test").unwrap().id;
    let requeued = submit(&ledger);
    {
        let conn = ledger.lock();
        set(&conn, &requeued, TaskState::Submitted, 1, None);
        // The restored deadline is long past, so only a later sweep can fail the task.
        conn.execute_batch(
            "UPDATE tasks SET updated_ms=0;
             CREATE TABLE steps(n INTEGER PRIMARY KEY, id TEXT, step TEXT);
             CREATE TRIGGER state_step AFTER UPDATE OF state ON tasks BEGIN
                 INSERT INTO steps(id,step) VALUES(new.id,new.state);
             END;
             CREATE TRIGGER deadline_step AFTER UPDATE OF deadline ON inbox
             WHEN new.deadline IS NOT NULL BEGIN
                 INSERT INTO steps(id,step) VALUES(new.task_id,'restored');
             END;",
        )
        .unwrap();
    }
    drop(ledger);
    drop(Hub::new(Ledger::open(&path).unwrap(), vec![]).unwrap());
    let steps: Vec<(String, String)> = Connection::open(&path)
        .unwrap()
        .prepare("SELECT id,step FROM steps ORDER BY n")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        steps,
        [
            (interrupted, "failed".into()),
            (requeued.clone(), "restored".into()),
            (requeued, "failed".into()),
        ]
    );
}

#[test]
fn a_task_waiting_for_the_user_keeps_its_lease_and_can_still_expire_afterwards() {
    for state in [TaskState::InputRequired, TaskState::AwaitingApproval] {
        let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
        let id = submit(&ledger);
        set(&ledger.lock(), &id, state, 1, Some(1));
        ledger
            .lock()
            .execute("UPDATE inbox SET lease='lease'", [])
            .unwrap();
        let before = stored(&ledger.lock());
        assert!(!ledger.sweep().unwrap());
        assert_eq!(stored(&ledger.lock()), before);
        set(&ledger.lock(), &id, TaskState::Working, 1, Some(1));
        assert!(ledger.sweep().unwrap());
        assert_eq!(
            ledger.task(&id).unwrap().unwrap().state,
            TaskState::Submitted
        );
    }
}

#[test]
fn a_due_row_of_an_ended_task_is_cleared_without_reporting_a_change() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    for state in [TaskState::Completed, TaskState::Failed] {
        let id = submit(&ledger);
        set(&ledger.lock(), &id, state, 1, Some(1));
    }
    ledger
        .lock()
        .execute("UPDATE inbox SET lease='lease'", [])
        .unwrap();
    let query = HistoryQuery {
        limit: 10,
        ..Default::default()
    };
    let events = ledger.history(&query).unwrap();
    let mut expected = stored(&ledger.lock());
    assert!(!ledger.sweep().unwrap());
    for row in &mut expected {
        (row.3, row.4) = (None, None);
    }
    assert_eq!(stored(&ledger.lock()), expected);
    assert_eq!(ledger.history(&query).unwrap(), events);
}
