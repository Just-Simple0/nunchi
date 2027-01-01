use super::*;
use crate::ledger::rollback::Refuse;
use std::sync::atomic::Ordering::SeqCst;

const PUSH: Route = (Transport::Local, None, None);

#[test]
fn a_second_rollback_failure_keeps_the_stop_until_it_commits() {
    static FAULT: Refuse = Refuse::once_then(2);
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    begin_in(&ledger, "r");
    let id = run(&ledger).id;
    FAULT.install(&ledger);
    let stop = ledger.stop_run(&id, RunStop::Pressed);
    assert!(matches!(stop, Err(Error::Commit(_))));
    assert!(matches!(
        ledger.settle_lost(),
        (false, Err(Error::Ledger(_)))
    ));
    assert!(FAULT.exhausted());
    assert_eq!(noted(&ledger), [id]);
    assert!(matches!(ledger.settle_lost(), (true, Ok(()))));
    assert!(noted(&ledger).is_empty());
    assert_eq!(run(&ledger).stop, Some(RunStop::Unknown));
}

#[test]
fn an_uncommitted_terminal_event_cannot_hide_a_loss() {
    static FAULT: Refuse = Refuse::once_then(1);
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let task = begin_in(&ledger, "r");
    FAULT.install(&ledger);
    let failed = ledger.record(&task.id, &ProviderEvent::Failed("stop".into()));
    assert!(matches!(failed, Err(Error::Ledger(_))));
    assert!(FAULT.exhausted());
    assert_eq!(noted(&ledger), [task.id]);
}

#[test]
fn an_uncertain_rename_does_not_lose_an_active_run() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    begin_in(&ledger, "r");
    let rename = RoomChange {
        room_id: "r".into(),
        name: Some("new".into()),
        ..Default::default()
    };
    ledger.report_commit_failure.store(true, SeqCst);
    let result = ledger.change_room(&rename, |_| true);
    assert!(matches!(result, Err(Error::Commit(_))));
    assert!(noted(&ledger).is_empty());
}

#[test]
fn rolled_back_commit_leaves_no_phantom_task_and_the_connection_is_reusable() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let triggers = "CREATE TABLE bad(id TEXT REFERENCES tasks(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER bad_task AFTER INSERT ON tasks
         BEGIN INSERT INTO bad VALUES('missing'); END;
         CREATE TRIGGER bad_room AFTER INSERT ON rooms
         BEGIN INSERT INTO bad VALUES('missing'); END;";
    ledger.lock().execute_batch(triggers).unwrap();
    let room = NewRoom {
        id: "r".into(),
        name: "trip".into(),
        agents: vec!["a".into()],
    };
    let err = ledger.create_room(&room, |_| true).unwrap_err();
    assert!(matches!(err, Error::Commit(_)) && err.is_outcome_unknown());
    assert!(noted(&ledger).is_empty());

    let options = AskOptions {
        idempotency_key: Some("key"),
        ..Default::default()
    };
    let ask = || ledger.submit_once("a", PUSH, "x", options);
    assert!(matches!(ask(), Err(Error::Commit(_))));
    let missing = noted(&ledger).pop().unwrap();
    assert!(ledger.task(&missing).unwrap().is_none());
    ledger
        .lock()
        .execute_batch("DROP TRIGGER bad_task; DROP TRIGGER bad_room")
        .unwrap();
    ledger.create_room(&room, |_| true).unwrap();
    let fresh = ask().unwrap();
    assert!(!fresh.existing);
    assert!(matches!(ledger.settle_lost(), (false, Ok(()))));
    assert!(noted(&ledger).is_empty());
    let retry = ask().unwrap();
    assert!(retry.existing);
    assert_eq!(retry.task, fresh.task);
    assert_eq!(count(&ledger), 1);
}

fn settle(ledger: &Ledger, id: &str, route: Route) {
    let task = || ledger.task(id).unwrap().unwrap();
    assert_eq!(task().state, TaskState::Submitted);
    assert_eq!(
        noted(ledger),
        if route.1.is_some() { vec![] } else { vec![id] }
    );
    ledger.settle_lost().1.unwrap();
    if let Some(policy) = route.1 {
        assert_eq!(task().state, TaskState::Submitted);
        let claimed = ledger
            .inbox(&task().agent, policy, Action::Claim(id.into()))
            .unwrap();
        assert!(matches!(claimed.0, Outcome::Claimed { .. }));
        ledger.settle_lost().1.unwrap();
        assert_eq!(task().state, TaskState::Working);
        assert_eq!(run(ledger).stop, None);
    } else {
        assert_eq!(task().state, TaskState::Failed);
        assert_eq!(
            task().error.as_ref().map(|text| text.raw()),
            Some("not sent: could not confirm the ledger commit")
        );
        assert_eq!(run(ledger).stop, Some(RunStop::Failed));
    }
}

#[test]
fn uncertain_start_keeps_one_keyed_task_before_and_after_recovery() {
    for route in [PUSH, ROUTE] {
        let ledger = Ledger::open(Path::new(":memory:")).unwrap();
        automatic_room(&ledger, "r");
        let start = StartRun {
            order: vec!["a".into(), "b".into()],
            hand_overs: 3,
            language: Language::En,
        };
        let options = AskOptions {
            idempotency_key: Some("first"),
            room_id: Some("r"),
            run: Some(&start),
            ..Default::default()
        };
        let ask = || ledger.submit_once("a", route, "x", options);
        ledger.report_commit_failure.store(true, SeqCst);
        assert!(matches!(ask(), Err(Error::Commit(_))));
        let first = run(&ledger).task.id;
        let retry = ask().unwrap();
        assert!(retry.existing && retry.task.id == first);
        assert_eq!(retry.task.state, TaskState::Submitted);
        settle(&ledger, &first, route);
        let retry = ask().unwrap();
        assert!(retry.existing);
        assert_eq!(retry.task, ledger.task(&first).unwrap().unwrap());
        assert_eq!(count(&ledger), 1);
    }
}

#[test]
fn uncertain_hand_over_only_fails_a_push() {
    for route in [PUSH, ROUTE] {
        let ledger = Ledger::open(Path::new(":memory:")).unwrap();
        let first = begin_in(&ledger, "r");
        let lease = claim(&ledger, &first, 600).unwrap();
        reply(&ledger, &first, &lease, true).unwrap();
        let routes = [("b".into(), route)].into();
        ledger.report_commit_failure.store(true, SeqCst);
        let result = ledger.hand_over(&run(&ledger).id, &routes, |_, _| false);
        assert!(matches!(result, Err(Error::Commit(_))));
        let next = run(&ledger);
        assert_eq!(next.step, 1);
        settle(&ledger, &next.task.id, route);
        assert_eq!(count(&ledger), 2);
    }
}

#[test]
fn uncertain_list_is_a_ledger_error_unless_it_expires_a_request() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    ledger.report_commit_failure.store(true, SeqCst);
    assert!(matches!(ledger.list("a", 1), Err(Error::Ledger(_))));
    ledger.list("a", 1).unwrap();
    ledger
        .with_requests(|| 1, |tx| tx.set_requester("a", true))
        .unwrap();
    let request = crate::request::NewRequest {
        requester: "a",
        recipient: "b",
        text: "x",
        idempotency_key: "one",
    };
    ledger.file(request, |_| true, 2).unwrap();
    ledger.report_commit_failure.store(true, SeqCst);
    assert!(matches!(ledger.list("a", i64::MAX), Err(Error::Commit(_))));
    assert!(noted(&ledger).is_empty());
}
