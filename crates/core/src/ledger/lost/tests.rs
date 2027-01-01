use std::path::Path;
use std::time::Duration;

use super::*;
use crate::inbox::{Action, Answer, Outcome, Policy};
use crate::ledger::Route;
use crate::model::{AskOptions, Task, TaskState, Transport};
use crate::provider::ProviderEvent;
use crate::relay::Language;
use crate::room::{NewRoom, RoomChange, RoomQuery};
use crate::run::{Run, StartRun};

mod commit;

const POLICY: Policy = Policy {
    max_claims: 3,
    lease_secs: 600,
    expire_secs: 600,
    max_reply_bytes: 1000,
    max_task_chars: None,
};
const ROUTE: Route = (Transport::Local, Some(POLICY), None);

const NO_EVENT: &str = "CREATE TRIGGER no_event BEFORE INSERT ON events
     BEGIN SELECT RAISE(ABORT, 'disk full'); END";
const NO_END: &str = "CREATE TRIGGER no_end BEFORE UPDATE OF stop ON runs WHEN OLD.room_id = 'r'
     BEGIN SELECT RAISE(ABORT, 'disk full'); END";

/// A run whose first task waits in the inbox of `a`, and another connection to its ledger.
fn begin(path: &Path) -> (Ledger, Connection, Task) {
    let ledger = Ledger::open(path).unwrap();
    ledger.lock().busy_timeout(Duration::ZERO).unwrap();
    let task = begin_in(&ledger, "r");
    (ledger, Connection::open(path).unwrap(), task)
}

/// Such a run in a new room.
fn begin_in(ledger: &Ledger, room: &str) -> Task {
    automatic_room(ledger, room);
    ask(ledger, room).unwrap()
}

fn automatic_room(ledger: &Ledger, room: &str) {
    let order = vec!["a".to_owned(), "b".to_owned()];
    let new = NewRoom {
        id: room.into(),
        name: "trip".into(),
        agents: order.clone(),
    };
    ledger.create_room(&new, |_| true).unwrap();
    let on = RoomChange {
        room_id: room.into(),
        automatic: Some(true),
        order: Some(order.clone()),
        ..Default::default()
    };
    ledger.change_room(&on, |_| true).unwrap();
}

fn ask(ledger: &Ledger, room: &str) -> Result<Task> {
    let start = StartRun {
        order: vec!["a".into(), "b".into()],
        hand_overs: 3,
        language: Language::En,
    };
    let options = AskOptions {
        room_id: Some(room),
        run: Some(&start),
        ..Default::default()
    };
    Ok(ledger.submit_once("a", ROUTE, "x", options)?.task)
}

fn run(ledger: &Ledger) -> Run {
    run_in(ledger, "r")
}

fn run_in(ledger: &Ledger, room: &str) -> Run {
    let query = RoomQuery {
        room_id: Some(room.into()),
        ..Default::default()
    };
    let mut page = ledger.rooms(&query).unwrap();
    page.rooms.remove(0).run.unwrap()
}

fn count(ledger: &Ledger) -> u32 {
    let sql = "SELECT count(*) FROM tasks";
    ledger.lock().query_row(sql, [], |row| row.get(0)).unwrap()
}

fn claim(ledger: &Ledger, task: &Task, lease_secs: u32) -> Result<String> {
    let policy = Policy {
        lease_secs,
        ..POLICY
    };
    let claimed = ledger.inbox("a", policy, Action::Claim(task.id.clone()))?;
    let Outcome::Claimed { lease, .. } = claimed.0 else {
        panic!("not claimed");
    };
    Ok(lease)
}

fn reply(ledger: &Ledger, task: &Task, lease: &str, is_final: bool) -> Result<Outcome> {
    let action = Action::Reply {
        id: task.id.clone(),
        lease: Some(lease.into()),
        answer: Answer {
            text: "answer".into(),
            is_final,
            idempotency_key: format!("{is_final}"),
        },
    };
    Ok(ledger.inbox("a", POLICY, action)?.0)
}

/// Passes on like a hub that found the run due just before it lost an event.
fn pass(ledger: &Ledger) -> Option<Task> {
    let due = run(ledger).id;
    let next = ledger.next_receiver(&due).unwrap().unwrap();
    let routes = [(next, ROUTE)].into();
    ledger.hand_over(&due, &routes, |_, _| false).unwrap()
}

fn progress(ledger: &Ledger, task: &Task) -> Result<()> {
    let event = ProviderEvent::Progress("x".into());
    ledger.record(&task.id, &event).map(drop)
}

fn noted(ledger: &Ledger) -> Vec<String> {
    ledger.lost.ids().keys().cloned().collect()
}

#[test]
fn after_a_lost_event_the_reply_is_stored_and_not_passed_on() {
    // The event itself cannot be written, or the write cannot even begin.
    for (refuse, allow) in [
        (NO_EVENT, "DROP TRIGGER no_event"),
        ("BEGIN IMMEDIATE", "ROLLBACK"),
        ("SELECT 1", "SELECT 1"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (ledger, db, task) = begin(&dir.path().join("ledger.db"));
        db.execute_batch(refuse).unwrap();
        let lost = progress(&ledger, &task).is_err();
        db.execute_batch(allow).unwrap();
        assert_eq!(lost, refuse != "SELECT 1");
        let reply = ProviderEvent::Reply("answer".into());
        let stored = ledger.record(&task.id, &reply).unwrap();
        assert_eq!(stored.state, TaskState::Completed);
        assert_eq!(ledger.due_runs().unwrap().is_empty(), lost, "{refuse}");
        assert_eq!(pass(&ledger).is_none(), lost, "{refuse}");
        let why = lost.then_some(RunStop::Unknown);
        assert_eq!(run(&ledger).stop, why, "{refuse}");
    }
}

#[test]
fn a_reply_refused_by_another_rooms_expiry_is_repeated_and_passed_on_once() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, db, task) = begin(&dir.path().join("ledger.db"));
    let lease = claim(&ledger, &task, 600).unwrap();
    let expiring = begin_in(&ledger, "s");
    claim(&ledger, &expiring, 0).unwrap();
    let only = format!("ON events WHEN NEW.task_id = '{}'", expiring.id);
    db.execute_batch(&NO_EVENT.replace("ON events", &only))
        .unwrap();
    for is_final in [false, true] {
        assert!(reply(&ledger, &task, &lease, is_final).is_err());
    }
    assert!(claim(&ledger, &expiring, 600).is_err());
    assert!(ledger.sweep().is_err());
    // Nothing was stored and nothing is lost.
    assert_eq!(noted(&ledger), [""; 0]);
    assert!(ledger.due_runs().unwrap().is_empty());
    let open = ledger.task(&task.id).unwrap().unwrap();
    assert_eq!((open.state, count(&ledger)), (TaskState::Working, 2));

    db.execute_batch("DROP TRIGGER no_event").unwrap();
    for replayed in [false, true] {
        let answered = reply(&ledger, &task, &lease, true).unwrap();
        let Outcome::Replied {
            state: TaskState::Completed,
            replayed: again,
        } = answered
        else {
            panic!("{answered:?}");
        };
        assert_eq!((again, pass(&ledger).is_some()), (replayed, !replayed));
    }
    assert_eq!((run(&ledger).stop, run(&ledger).step), (None, 1));
    assert_eq!(count(&ledger), 3);
    // The other one was expired by the first request that could, and can be fetched again.
    assert_eq!(run_in(&ledger, "s").stop, None);
    claim(&ledger, &expiring, 600).unwrap();
}

#[test]
fn an_expiry_that_was_refused_comes_before_the_next_request() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, db, task) = begin(&dir.path().join("ledger.db"));
    let lease = claim(&ledger, &task, 600).unwrap();
    // The last lease there is runs out.
    ledger
        .lock()
        .execute("UPDATE inbox SET deadline = 0, claims = max_claims", [])
        .unwrap();
    db.execute_batch(NO_EVENT).unwrap();
    assert!(reply(&ledger, &task, &lease, true).is_err());
    assert_eq!((noted(&ledger), run(&ledger).stop), (vec![], None));
    db.execute_batch("DROP TRIGGER no_event").unwrap();
    let late = reply(&ledger, &task, &lease, true).unwrap();
    assert!(matches!(late, Outcome::Conflict), "{late:?}");
    let failed = ledger.task(&task.id).unwrap().unwrap();
    assert_eq!((failed.state, failed.result), (TaskState::Failed, None));
    assert_eq!(run(&ledger).stop, Some(RunStop::Failed));
    assert_eq!((pass(&ledger), count(&ledger)), (None, 1));
}

#[test]
fn an_event_after_the_end_of_its_task_is_no_loss() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, db, task) = begin(&dir.path().join("ledger.db"));
    let reply = ProviderEvent::Reply("answer".into());
    ledger.record(&task.id, &reply).unwrap();
    let second = pass(&ledger).unwrap();
    db.execute_batch(NO_EVENT).unwrap();
    progress(&ledger, &task).unwrap_err();
    assert_eq!(noted(&ledger), [""; 0]);
    progress(&ledger, &second).unwrap_err();
    assert_eq!(noted(&ledger), [second.id]);
}

#[test]
fn a_run_that_cannot_be_ended_keeps_no_other_from_ending() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, db, first) = begin(&dir.path().join("ledger.db"));
    let other = begin_in(&ledger, "s");
    db.execute_batch(NO_EVENT).unwrap();
    for task in [&first, &other] {
        progress(&ledger, task).unwrap_err();
    }
    db.execute_batch("DROP TRIGGER no_event").unwrap();
    db.execute_batch(NO_END).unwrap();
    let (stored, settled) = ledger.settle_lost();
    assert!(stored && settled.is_err());
    assert_eq!(run_in(&ledger, "s").stop, Some(RunStop::Unknown));
    ask(&ledger, "s").unwrap();
    // Only the first is left to try again, and its room goes on refusing.
    assert_eq!((run(&ledger).stop, noted(&ledger)), (None, vec![first.id]));
    assert!(matches!(ask(&ledger, "r"), Err(Error::RunActive)));
    db.execute_batch("DROP TRIGGER no_end").unwrap();
    assert!(matches!(ledger.settle_lost(), (true, Ok(()))));
    assert_eq!(run(&ledger).stop, Some(RunStop::Unknown));
    assert!(matches!(ledger.settle_lost(), (false, Ok(()))));
    assert_eq!(run_in(&ledger, "s").stop, None, "the new one goes on");
}

#[test]
fn a_task_that_was_fetched_meanwhile_is_not_failed_as_unsent() {
    // It is still being worked on, or its lease has run out and it can be fetched again.
    for (lease_secs, state) in [(600, TaskState::Working), (0, TaskState::Submitted)] {
        let dir = tempfile::tempdir().unwrap();
        let (ledger, db, task) = begin(&dir.path().join("ledger.db"));
        db.execute_batch(NO_EVENT).unwrap();
        ledger.fail_unsent(&task.id, "not sent").unwrap_err();
        db.execute_batch("DROP TRIGGER no_event").unwrap();
        claim(&ledger, &task, lease_secs).unwrap();
        ledger.sweep().unwrap();
        assert!(matches!(ledger.settle_lost(), (true, Ok(()))));
        assert_eq!(ledger.task(&task.id).unwrap().unwrap().state, state);
        assert_eq!(run(&ledger).stop, Some(RunStop::Unknown));
        if state == TaskState::Submitted {
            claim(&ledger, &task, 600).unwrap();
        }
    }
}

#[test]
fn a_restart_before_the_stop_is_stored_ends_the_run_too() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let (ledger, db, task) = begin(&path);
    db.execute_batch(NO_EVENT).unwrap();
    db.execute_batch(NO_END).unwrap();
    progress(&ledger, &task).unwrap_err();
    db.execute_batch("DROP TRIGGER no_event").unwrap();
    let reply = ProviderEvent::Reply("answer".into());
    ledger.record(&task.id, &reply).unwrap();
    for _ in 0..2 {
        assert!(ledger.settle_lost().1.is_err());
        assert!(ledger.due_runs().unwrap().is_empty());
        let due = run(&ledger).id;
        let routes = [("b".to_owned(), ROUTE)].into();
        assert!(ledger.hand_over(&due, &routes, |_, _| false).is_err());
    }
    assert_eq!(run(&ledger).stop, None);
    db.execute_batch("DROP TRIGGER no_end").unwrap();
    drop(ledger);

    let ledger = Ledger::open(&path).unwrap();
    // The first thing a hub does with it.
    ledger.fail_interrupted_tasks().unwrap();
    assert_eq!(run(&ledger).stop, Some(RunStop::Restarted));
    assert!(ledger.due_runs().unwrap().is_empty());
}

#[test]
fn a_write_that_panics_counts_as_lost() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, _db, task) = begin(&dir.path().join("ledger.db"));
    let write = AssertUnwindSafe(|| {
        ledger.recording(&task.id, None, |_| -> Result<()> { panic!("broken") })
    });
    assert!(catch_unwind(write).is_err());
    assert!(ledger.lost.ids().contains_key(&task.id));
    // The transaction is over, too.
    claim(&ledger, &task, 600).unwrap();
}

#[test]
fn a_panic_while_an_unsent_task_fails_keeps_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, _db, task) = begin(&dir.path().join("ledger.db"));
    let write = |_: &Connection| -> Result<()> { panic!("broken") };
    let failing = AssertUnwindSafe(|| ledger.recording(&task.id, Some("not sent"), write));
    assert!(catch_unwind(failing).is_err());
    assert!(matches!(ledger.settle_lost(), (true, Ok(()))));
    let failed = ledger.task(&task.id).unwrap().unwrap();
    assert_eq!(failed.state, TaskState::Failed);
    assert_eq!(
        failed.error.as_ref().map(|text| text.raw()),
        Some("not sent")
    );
    assert_eq!(noted(&ledger), [""; 0]);
}
