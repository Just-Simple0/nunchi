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

/// A run whose first task waits in the inbox of `a`, and another connection to its ledger.
fn begin(path: &Path) -> (Ledger, Connection, Task) {
    let ledger = Ledger::open(path).unwrap();
    let order = vec!["a".to_owned(), "b".to_owned()];
    let new = NewRoom {
        id: "r".into(),
        name: "trip".into(),
        agents: order.clone(),
    };
    ledger.create_room(&new, |_| true).unwrap();
    let on = RoomChange {
        room_id: "r".into(),
        automatic: Some(true),
        order: Some(order.clone()),
        ..Default::default()
    };
    ledger.change_room(&on, |_| true).unwrap();
    let start = StartRun {
        order,
        hand_overs: 3,
        language: Language::En,
    };
    let options = AskOptions {
        room_id: Some("r"),
        run: Some(&start),
        ..Default::default()
    };
    let task = ledger.submit_once("a", ROUTE, "x", options).unwrap().task;
    (ledger, Connection::open(path).unwrap(), task)
}

fn run(ledger: &Ledger) -> Run {
    let query = RoomQuery {
        room_id: Some("r".into()),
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

/// Passes on what is due, as the hub does before it has stored that a run stopped.
fn pass(ledger: &Ledger) -> Option<Task> {
    let due = ledger.due_runs().unwrap().pop()?;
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
        // Without its write lock an expiry has not begun: nothing was due yet to be lost.
        if busy && name == "expiry" {
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let (ledger, db, task) = begin(&dir.path().join("ledger.db"));
        ledger.lock().busy_timeout(Duration::ZERO).unwrap();
        let mut lease = claim(&ledger, &task, lease_secs).unwrap();
        let (refuse, allow) = match busy {
            true => ("BEGIN IMMEDIATE", "ROLLBACK"),
            false => (
                "CREATE TRIGGER no_event BEFORE INSERT ON events
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END",
                "DROP TRIGGER no_event",
            ),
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
        assert_eq!(pass(&ledger).is_none(), lost, "{name} {busy}");
        let why = lost.then_some(RunStop::Unknown);
        assert_eq!(run(&ledger).stop, why, "{name} {busy}");
    }
}

#[test]
fn a_claim_that_is_not_stored_loses_the_run_and_a_refused_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let (ledger, db, task) = begin(&dir.path().join("ledger.db"));
    let lease = claim(&ledger, &task, 600).unwrap();
    let again = Action::Claim(task.id.clone());
    let refused = ledger.inbox("a", POLICY, again).unwrap().0;
    assert!(matches!(refused, Outcome::Conflict));
    assert!(!ledger.end_lost_runs().unwrap());
    reply(&ledger, &task, &lease, true).unwrap();
    let second = pass(&ledger).unwrap();

    db.execute_batch(
        "CREATE TRIGGER no_event BEFORE INSERT ON events
         BEGIN SELECT RAISE(ABORT, 'disk full'); END",
    )
    .unwrap();
    let action = Action::Claim(second.id);
    assert!(ledger.inbox("b", POLICY, action).is_err());
    assert!(ledger.end_lost_runs().unwrap());
    assert_eq!(run(&ledger).stop, Some(RunStop::Unknown));
    assert!(!ledger.end_lost_runs().unwrap(), "only once");
}

#[test]
fn a_restart_before_the_stop_is_stored_ends_the_run_too() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let (ledger, db, task) = begin(&path);
    let lease = claim(&ledger, &task, 600).unwrap();
    db.execute_batch(
        "CREATE TRIGGER no_event BEFORE INSERT ON events
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;
         CREATE TRIGGER no_end BEFORE UPDATE OF stop ON runs
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    )
    .unwrap();
    reply(&ledger, &task, &lease, false).unwrap_err();
    db.execute_batch("DROP TRIGGER no_event").unwrap();
    reply(&ledger, &task, &lease, true).unwrap();
    for _ in 0..2 {
        assert!(ledger.end_lost_runs().is_err());
        let due = ledger.due_runs().unwrap().remove(0);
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
    let lost = Lost::default();
    let write = std::panic::AssertUnwindSafe(|| {
        let _storing = lost.storing();
        lost.event_of("t");
        panic!("broken");
    });
    assert!(std::panic::catch_unwind(write).is_err());
    assert!(lost.ids().lost.contains("t"));
}
