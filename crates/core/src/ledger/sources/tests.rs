use std::path::Path;

use rusqlite::StatementStatus;

use super::super::{Ledger, select_events};
use super::*;
use crate::model::{AskOptions, HistoryQuery, Transport};
use crate::provider::ProviderEvent;
use crate::room::{NewRoom, RoomChange};

const ROUTE: crate::ledger::Route = (Transport::Local, None, None);

fn ledger() -> Ledger {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    for id in ["r1", "r2"] {
        let new = NewRoom {
            id: id.into(),
            name: id.into(),
            agents: vec!["a".into(), "b".into()],
        };
        ledger.create_room(&new, |_| true).unwrap();
    }
    ledger
}

fn send(ledger: &Ledger, room: Option<&str>, source: Option<&str>) -> Result<Task> {
    let options = AskOptions {
        room_id: room,
        source_task_id: source,
        ..Default::default()
    };
    Ok(ledger.submit_once("a", ROUTE, "x", options)?.task)
}

fn answered(ledger: &Ledger, room: Option<&str>) -> Task {
    let task = send(ledger, room, None).unwrap();
    let reply = ProviderEvent::Reply("found it".into());
    ledger.record(&task.id, &reply).unwrap()
}

fn count(ledger: &Ledger) -> u32 {
    ledger
        .lock()
        .query_row("SELECT count(*) FROM tasks", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn a_task_and_the_one_whose_reply_it_passes_on_name_each_other() {
    let ledger = ledger();
    for room in [None, Some("r1")] {
        let source = answered(&ledger, room);
        let tasks = [(); 2].map(|()| send(&ledger, room, Some(&source.id)).unwrap());
        for task in &tasks {
            assert_eq!(task.source.as_ref().unwrap().id, source.id);
            assert_eq!(ledger.task(&task.id).unwrap().as_ref(), Some(task));
        }
        let passed_to = ledger.task(&source.id).unwrap().unwrap().passed_to;
        let ids: Vec<&str> = passed_to.iter().map(|task| &*task.id).collect();
        assert_eq!(ids, [&*tasks[0].id, &*tasks[1].id]);
    }
}

#[test]
fn only_the_reply_of_a_completed_task_in_the_same_room_is_passed_on() {
    let ledger = ledger();
    let open = send(&ledger, None, None).unwrap();
    let failed = send(&ledger, None, None).unwrap();
    for event in [
        ProviderEvent::Failed("no".into()),
        ProviderEvent::Reply("too late to count".into()),
    ] {
        ledger.record(&failed.id, &event).unwrap();
    }
    let (inside, outside) = (answered(&ledger, Some("r1")), answered(&ledger, None));
    let before = count(&ledger);
    for source in [&open.id, &failed.id] {
        let refused = send(&ledger, None, Some(source));
        assert!(matches!(refused, Err(Error::SourceNotCompleted)));
    }
    let missing = send(&ledger, None, Some("t-0"));
    assert!(matches!(missing, Err(Error::SourceNotFound(id)) if id == "t-0"));
    for (room, source) in [
        (Some("r2"), &inside.id),
        (None, &inside.id),
        (Some("r1"), &outside.id),
    ] {
        let refused = send(&ledger, room, Some(source));
        assert!(matches!(refused, Err(Error::SourceInOtherRoom)), "{room:?}");
    }
    let archive = RoomChange {
        room_id: "r1".into(),
        archived: Some(true),
        ..Default::default()
    };
    ledger.change_room(&archive, |_| true).unwrap();
    let archived = send(&ledger, Some("r1"), Some(&inside.id));
    assert!(matches!(archived, Err(Error::RoomArchived)));
    // Each was inserted before its source was checked: none of it may stay.
    assert_eq!(count(&ledger), before);
}

#[test]
fn a_task_whose_source_cannot_be_stored_is_not_stored_either() {
    let ledger = ledger();
    let source = answered(&ledger, None);
    ledger
        .lock()
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE UPDATE OF source_task_id ON tasks
             BEGIN SELECT RAISE(ABORT,'disk full'); END;",
        )
        .unwrap();
    let failed = send(&ledger, None, Some(&source.id));
    assert!(matches!(failed, Err(Error::Ledger(_))));
    assert_eq!(count(&ledger), 1);
}

#[test]
fn a_key_belongs_to_one_source() {
    let ledger = ledger();
    let sources = [(); 2].map(|()| answered(&ledger, None));
    let ask = |source| {
        let options = AskOptions {
            idempotency_key: Some("k"),
            source_task_id: source,
            ..Default::default()
        };
        ledger.submit_once("a", ROUTE, "x", options)
    };
    let first = ask(Some(&sources[0].id)).unwrap();
    for other in [Some(&*sources[1].id), None] {
        let refused = ask(other);
        assert!(
            matches!(&refused, Err(Error::IdempotencyKeyReused { task_id, differs: "source", .. }) if *task_id == first.task.id),
            "{refused:?}"
        );
    }
    let again = ask(Some(&sources[0].id)).unwrap();
    assert!(again.existing);
    assert_eq!(again.task, first.task);
}

#[test]
fn a_task_names_only_the_latest_it_was_passed_on_to() {
    let ledger = ledger();
    let source = answered(&ledger, None);
    let sent: Vec<String> = (0..MAX_PASSED_TO + 5)
        .map(|_| send(&ledger, None, Some(&source.id)).unwrap().id)
        .collect();
    let named = ledger.task(&source.id).unwrap().unwrap().passed_to;
    let named: Vec<String> = named.into_iter().map(|task| task.id).collect();
    assert_eq!(named, sent[4..], "and one more, to say there are more");
}

#[test]
fn reading_progress_does_not_look_for_earlier_replies() {
    let ledger = ledger();
    let task = send(&ledger, None, None).unwrap();
    for n in 0..2_000 {
        let progress = ProviderEvent::Progress(n.to_string().into());
        ledger.record(&task.id, &progress).unwrap();
    }
    let conn = ledger.lock();
    let mut sql = select_events(&HistoryQuery::default());
    sql.push_str(" ORDER BY e.seq DESC LIMIT 100");
    let mut stmt = conn.prepare(&sql).unwrap();
    let read = stmt.query_map([], |_| Ok(())).unwrap().count();
    assert_eq!(read, 100);
    // One look through this task's events alone takes more than 2,000 steps.
    let steps = stmt.get_status(StatementStatus::VmStep);
    assert!(steps < 100 * 100, "{steps}");
}

#[test]
fn history_marks_the_stored_reply_and_the_source_of_a_task() {
    let ledger = ledger();
    let source = answered(&ledger, None);
    let late = ProviderEvent::Reply("one more".into());
    ledger.record(&source.id, &late).unwrap();
    let failed = send(&ledger, None, Some(&source.id)).unwrap();
    for event in [ProviderEvent::Failed("no".into()), late] {
        ledger.record(&failed.id, &event).unwrap();
    }
    let query = HistoryQuery {
        limit: 100,
        ..Default::default()
    };
    let events = ledger.history(&query).unwrap();
    let results: Vec<&str> = events
        .iter()
        .filter(|event| event.is_result)
        .map(|event| event.text.as_ref().unwrap().raw())
        .collect();
    assert_eq!(results, ["found it"]);
    for event in &events {
        assert_eq!(event.source.is_some(), event.task_id == failed.id);
    }
}
