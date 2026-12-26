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

const POLICY: Policy = Policy {
    max_claims: 3,
    lease_secs: 600,
    expire_secs: 600,
    max_reply_bytes: 1000,
    max_task_chars: None,
};
const ROUTE: Route = (Transport::Local, Some(POLICY));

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
    ask(ledger, room).unwrap()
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
    assert_eq!(next, "b");
    let routes = [(next, ROUTE)].into();
    ledger.hand_over(&due, &routes, |_, _| false).unwrap()
}

/// What fails, after the first claim.
type Lose = fn(&Ledger, &Task, &str);

#[test]
fn whatever_event_is_lost_the_reply_after_it_is_stored_and_not_passed_on() {
    let ways: [(&str, u32, Lose); 5] = [
        ("nothing", 600, |_, _, _| {}),
        ("adapter", 600, |ledger, task, _| {
            let event = ProviderEvent::Progress("x".into());
            ledger.record(&task.id, &event).unwrap_err();
        }),
        ("progress", 600, |ledger, task, lease| {
            reply(ledger, task, lease, false).unwrap_err();
        }),
        ("reply", 600, |ledger, task, lease| {
            reply(ledger, task, lease, true).unwrap_err();
        }),
        ("expiry", 0, |ledger, _, _| {
            ledger.sweep().unwrap_err();
        }),
    ];
    // The event itself cannot be written, or the write cannot even begin.
    for (busy, (name, lease_secs, lose)) in [false, true]
        .into_iter()
        .flat_map(|busy| ways.map(|way| (busy, way)))
    {
        let dir = tempfile::tempdir().unwrap();
        let (ledger, db, task) = begin(&dir.path().join("ledger.db"));
        let mut lease = claim(&ledger, &task, lease_secs).unwrap();
        let (refuse, allow) = match busy {
            true => ("BEGIN IMMEDIATE", "ROLLBACK"),
            false => (NO_EVENT, "DROP TRIGGER no_event"),
        };
        db.execute_batch(refuse).unwrap();
        lose(&ledger, &task, &lease);
        db.execute_batch(allow).unwrap();
        if name == "expiry" {
            assert!(ledger.sweep().unwrap());
            lease = claim(&ledger, &task, 600).unwrap();
        }
        let stored = reply(&ledger, &task, &lease, true).unwrap();
        assert!(matches!(
            stored,
            Outcome::Replied {
                state: TaskState::Completed,
                replayed: false
            }
        ));
        let lost = name != "nothing";
        assert_eq!(ledger.due_runs().unwrap().is_empty(), lost, "{name} {busy}");
        assert_eq!(pass(&ledger).is_none(), lost, "{name} {busy}");
        let why = lost.then_some(RunStop::Unknown);
        assert_eq!(run(&ledger).stop, why, "{name} {busy}");
    }
}

/// What goes on while no event of room `s` can be stored, or nothing at all.
type Request = fn(&Ledger, &Task, &str) -> Result<Outcome>;

#[test]
fn a_request_that_would_not_have_stored_anything_loses_nothing() {
    let requests: [(&str, bool, Request); 6] = [
        ("replayed", false, |ledger, task, lease| {
            reply(ledger, task, lease, false)
        }),
        ("refused", false, |ledger, task, _| {
            reply(ledger, task, "another lease", true)
        }),
        ("foreign", false, |ledger, task, lease| {
            let answer = Answer {
                text: "answer".into(),
                is_final: true,
                idempotency_key: "k".into(),
            };
            let action = Action::Reply {
                id: task.id.clone(),
                lease: Some(lease.into()),
                answer,
            };
            Ok(ledger.inbox("b", POLICY, action)?.0)
        }),
        ("claimed again", false, |ledger, task, _| {
            Ok(ledger.inbox("a", POLICY, Action::Claim(task.id.clone()))?.0)
        }),
        ("read", false, |ledger, task, _| {
            Ok(ledger.inbox("a", POLICY, Action::Get(task.id.clone()))?.0)
        }),
        ("new", true, |ledger, task, lease| {
            reply(ledger, task, lease, true)
        }),
    ];
    for (busy, (name, loses, request)) in [false, true]
        .into_iter()
        .flat_map(|busy| requests.map(|request| (busy, request)))
    {
        let dir = tempfile::tempdir().unwrap();
        let (ledger, db, task) = begin(&dir.path().join("ledger.db"));
        let lease = claim(&ledger, &task, 600).unwrap();
        reply(&ledger, &task, &lease, false).unwrap();
        let expiring = begin_in(&ledger, "s");
        claim(&ledger, &expiring, 0).unwrap();
        db.execute_batch(match busy {
            true => "BEGIN IMMEDIATE",
            false => NO_EVENT,
        })
        .unwrap();
        assert!(request(&ledger, &task, &lease).is_err(), "{name} {busy}");
        let noted: Vec<String> = ledger.lost.ids().keys().cloned().collect();
        let mut expected = vec![expiring.id];
        expected.extend(loses.then(|| task.id.clone()));
        expected.sort();
        assert_eq!(noted, expected, "{name} {busy}");
    }
}

#[test]
fn an_event_after_the_end_of_its_task_is_no_loss() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, db, task) = begin(&dir.path().join("ledger.db"));
    let lease = claim(&ledger, &task, 600).unwrap();
    reply(&ledger, &task, &lease, true).unwrap();
    let second = pass(&ledger).unwrap();
    db.execute_batch(NO_EVENT).unwrap();
    let late = ProviderEvent::Progress("late".into());
    ledger.record(&task.id, &late).unwrap_err();
    assert!(ledger.lost.ids().is_empty());
    ledger.record(&second.id, &late).unwrap_err();
    assert!(ledger.lost.ids().contains_key(&second.id));
}

#[test]
fn a_run_that_cannot_be_ended_keeps_no_other_from_ending() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, db, first) = begin(&dir.path().join("ledger.db"));
    let other = begin_in(&ledger, "s");
    db.execute_batch(NO_EVENT).unwrap();
    for task in [&first, &other] {
        claim(&ledger, task, 600).unwrap_err();
    }
    db.execute_batch("DROP TRIGGER no_event").unwrap();
    db.execute_batch(NO_END).unwrap();
    let (stored, settled) = ledger.settle_lost();
    assert!(stored && settled.is_err());
    assert_eq!(run_in(&ledger, "s").stop, Some(RunStop::Unknown));
    ask(&ledger, "s").unwrap();
    // Only the first is left to try again, and its room goes on refusing.
    let left: Vec<String> = ledger.lost.ids().keys().cloned().collect();
    assert_eq!((run(&ledger).stop, left), (None, vec![first.id]));
    assert!(matches!(ask(&ledger, "r"), Err(Error::RunActive)));
    db.execute_batch("DROP TRIGGER no_end").unwrap();
    assert!(matches!(ledger.settle_lost(), (true, Ok(()))));
    assert_eq!(run(&ledger).stop, Some(RunStop::Unknown));
    assert!(matches!(ledger.settle_lost(), (false, Ok(()))));
    assert_eq!(run_in(&ledger, "s").stop, None, "the new one goes on");
}

#[test]
fn a_task_that_was_fetched_meanwhile_is_not_failed_as_unsent() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, db, task) = begin(&dir.path().join("ledger.db"));
    db.execute_batch(NO_EVENT).unwrap();
    ledger.fail_unsent(&task.id, "not sent").unwrap_err();
    db.execute_batch("DROP TRIGGER no_event").unwrap();
    claim(&ledger, &task, 600).unwrap();
    assert!(matches!(ledger.settle_lost(), (true, Ok(()))));
    let state = ledger.task(&task.id).unwrap().unwrap().state;
    assert_eq!(
        (state, run(&ledger).stop),
        (TaskState::Working, Some(RunStop::Unknown))
    );
}

#[test]
fn a_restart_before_the_stop_is_stored_ends_the_run_too() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let (ledger, db, task) = begin(&path);
    let lease = claim(&ledger, &task, 600).unwrap();
    db.execute_batch(NO_EVENT).unwrap();
    db.execute_batch(NO_END).unwrap();
    reply(&ledger, &task, &lease, false).unwrap_err();
    db.execute_batch("DROP TRIGGER no_event").unwrap();
    reply(&ledger, &task, &lease, true).unwrap();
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
        let conn = ledger.lock();
        let loses = |_: &Connection| Some(task.id.clone());
        ledger.recording(&conn, loses, |_| -> Result<()> { panic!("broken") })
    });
    assert!(catch_unwind(write).is_err());
    assert!(ledger.lost.ids().contains_key(&task.id));
    // The transaction is over, too.
    claim(&ledger, &task, 600).unwrap();
}
