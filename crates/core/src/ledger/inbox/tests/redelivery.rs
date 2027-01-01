use super::*;
use std::collections::BTreeMap;

#[test]
fn startup_restores_only_missing_deadlines_from_the_last_requeue() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let task = ledger
        .submit("a", (Transport::Official, Some(POLICY), None), "test")
        .unwrap();
    // Requeued a minute after it was created.
    let requeued = task.created_ms + 60_000;
    ledger
        .lock()
        .execute_batch(&format!(
            "UPDATE inbox SET claims=1,deadline=NULL; UPDATE tasks SET updated_ms={requeued};"
        ))
        .unwrap();
    let ledger = ledger
        .with_pickup_limits(BTreeMap::from([("a".into(), 7)]))
        .unwrap();
    let ledger = ledger
        .with_pickup_limits(BTreeMap::from([("a".into(), 20)]))
        .unwrap();
    assert!(!ledger.expire(&ledger.lock(), requeued + 6999).unwrap());
    assert!(ledger.expire(&ledger.lock(), requeued + 7000).unwrap());
    assert_eq!(
        ledger.task(&task.id).unwrap().unwrap().state,
        TaskState::Failed
    );
}

#[test]
fn requeued_tasks_expire_once_unless_reclaimed_before_the_new_deadline() {
    let policy = Policy {
        expire_secs: 7,
        ..POLICY
    };
    let ledger = Ledger::open(std::path::Path::new(":memory:"))
        .unwrap()
        .with_pickup_limits(BTreeMap::from([("a".into(), policy.expire_secs)]))
        .unwrap();
    let submit = || {
        ledger
            .submit("a", (Transport::Official, Some(POLICY), None), "test")
            .unwrap()
            .id
    };
    let idle = submit();
    let reclaimed = submit();
    let conn = ledger.lock();
    let claim = |id: &str, now| {
        let queue = Queue {
            conn: &conn,
            route: ClaimRoute::CheckLedger(Transport::Official),
            policy,
            now,
        };
        let Outcome::Claimed {
            lease_expires_at, ..
        } = queue.run("a", Action::Claim(id.into())).unwrap()
        else {
            panic!("expected claim")
        };
        lease_expires_at
    };
    let start = now_ms();
    claim(&idle, start);
    let requeue = claim(&reclaimed, start) + 500;
    assert!(ledger.expire(&conn, requeue).unwrap());
    let deadline = requeue + 7000;
    assert!(!ledger.expire(&conn, deadline - 1).unwrap());
    let renewed = claim(&reclaimed, deadline - 1);
    assert!(ledger.expire(&conn, deadline).unwrap());
    assert!(!ledger.expire(&conn, renewed - 1).unwrap());
    drop(conn);
    let failed = ledger.task(&idle).unwrap().unwrap();
    assert_eq!(failed.state, TaskState::Failed);
    assert_eq!(
        failed.error.as_ref().map(|text| text.raw()),
        Some(
            "expired: not picked up again after 1 delivery; it may have been partly handled — check before resubmitting"
        )
    );
    assert_eq!(
        ledger.task(&reclaimed).unwrap().unwrap().state,
        TaskState::Working
    );
    let events = ledger
        .history(&HistoryQuery {
            limit: 20,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == EventKind::Failed)
            .count(),
        1
    );
    assert!(ledger.expire(&ledger.lock(), renewed).unwrap());
    assert_eq!(
        ledger.task(&reclaimed).unwrap().unwrap().state,
        TaskState::Submitted
    );
    assert!(ledger.expire(&ledger.lock(), renewed + 7000).unwrap());
    assert_eq!(
        ledger
            .task(&reclaimed)
            .unwrap()
            .unwrap()
            .error
            .as_ref()
            .map(|text| text.raw()),
        Some(
            "expired: not picked up again after 2 deliveries; it may have been partly handled — check before resubmitting"
        )
    );
}

#[test]
fn receipt_replays_only_for_the_lease_that_created_it() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let id = ledger
        .submit("a", (Transport::Official, Some(POLICY), None), "test")
        .unwrap()
        .id;
    let run = |action| ledger.inbox("a", POLICY, action).unwrap();
    let Outcome::Claimed { lease: first, .. } = run(Action::Claim(id.clone())).0 else {
        panic!()
    };
    assert!(matches!(
        run(reply(&id, None, "progress")),
        (
            Outcome::Replied {
                state: TaskState::Working,
                replayed: false
            },
            true
        )
    ));
    let last = ledger.task(&id).unwrap().unwrap().updated_ms;
    assert!(
        ledger
            .expire(&ledger.lock(), last + i64::from(POLICY.lease_secs) * 1000)
            .unwrap()
    );
    let Outcome::Claimed { lease: second, .. } = run(Action::Claim(id.clone())).0 else {
        panic!()
    };
    for header in [None, Some(second.as_str())] {
        for is_final in [false, true] {
            assert!(matches!(
                run(reply_with(&id, header, "progress", is_final, "답변")),
                (Outcome::Conflict, false)
            ));
        }
    }
    assert!(matches!(
        run(reply_with(&id, Some(&first), "progress", true, "답변")),
        (Outcome::KeyReused, false)
    ));
    assert!(matches!(
        run(reply(&id, Some(&second), "done")),
        (
            Outcome::Replied {
                state: TaskState::Completed,
                replayed: false
            },
            true
        )
    ));
    assert!(matches!(
        run(reply(&id, None, "progress")),
        (Outcome::Conflict, false)
    ));
    assert!(matches!(
        run(reply(&id, Some(&first), "progress")),
        (
            Outcome::Replied {
                state: TaskState::Working,
                replayed: true
            },
            false
        )
    ));
    for header in [None, Some(first.as_str())] {
        assert!(matches!(
            run(reply(&id, header, "done")),
            (Outcome::Conflict, false)
        ));
    }
    assert!(matches!(
        run(reply(&id, Some(&second), "done")),
        (
            Outcome::Replied {
                state: TaskState::Completed,
                replayed: true
            },
            false
        )
    ));
}

#[test]
fn claim_count_and_cap_survive_reopen_and_last_expiry_fails_once() {
    for limit in [3, 1] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.db");
        let policy = Policy {
            max_claims: limit,
            ..POLICY
        };
        let id = Ledger::open(&path)
            .unwrap()
            .submit("a", (Transport::Official, Some(policy), None), "test")
            .unwrap()
            .id;
        for expected in 1..=limit {
            let ledger = Ledger::open(&path).unwrap();
            let Outcome::Claimed {
                claims,
                lease_expires_at,
                ..
            } = ledger
                .inbox("a", POLICY, Action::Claim(id.clone()))
                .unwrap()
                .0
            else {
                panic!("expected a claim")
            };
            assert_eq!(claims, expected);
            drop(ledger);
            let reopened = Ledger::open(&path).unwrap();
            let Outcome::Task { claims, .. } = reopened
                .inbox("a", POLICY, Action::Get(id.clone()))
                .unwrap()
                .0
            else {
                panic!("missing task")
            };
            assert_eq!(claims, expected);
            assert!(reopened.expire(&reopened.lock(), lease_expires_at).unwrap());
        }
        let ledger = Ledger::open(&path).unwrap();
        assert!(!ledger.expire(&ledger.lock(), i64::MAX).unwrap());
        assert!(matches!(
            ledger
                .inbox("a", POLICY, Action::Claim(id.clone()))
                .unwrap()
                .0,
            Outcome::Missing
        ));
        let task = ledger.task(&id).unwrap().unwrap();
        let reason = format!(
            "expired: lease expired {limit} times; it may have been partly handled — check before resubmitting"
        );
        assert_eq!(task.state, TaskState::Failed);
        assert_eq!(task.error.as_ref().map(|t| t.raw()), Some(reason.as_str()));
        let events = ledger
            .history(&HistoryQuery {
                limit: 20,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|e| e.kind == EventKind::Failed)
                .count(),
            1
        );
        assert_eq!(events.last().unwrap().text, Some(reason.into()));
    }
}
