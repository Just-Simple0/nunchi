use super::*;

#[test]
fn receipt_replays_only_for_the_lease_that_created_it() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let id = ledger
        .submit("a", (Transport::Official, Some(POLICY)), "test")
        .unwrap()
        .id;
    let run = |action| ledger.inbox("a", POLICY, action).unwrap();
    let Outcome::Claimed { lease: first, .. } = run(Action::Claim(id.clone())).0 else {
        panic!()
    };
    assert!(matches!(
        run(reply(&id, None, "progress")),
        (Outcome::Replied(TaskState::Working), true)
    ));
    let last = ledger.task(&id).unwrap().unwrap().updated_ms;
    assert!(expire(&ledger.lock(), last + i64::from(POLICY.lease_secs) * 1000).unwrap());
    let Outcome::Claimed { lease: second, .. } = run(Action::Claim(id.clone())).0 else {
        panic!()
    };
    assert!(matches!(
        run(reply(&id, Some(&second), "progress")),
        (Outcome::Conflict, false)
    ));
    assert!(matches!(
        run(reply(&id, Some(&second), "done")),
        (Outcome::Replied(TaskState::Completed), true)
    ));
    for header in [None, Some(first.as_str())] {
        assert!(matches!(
            run(reply(&id, header, "progress")),
            (Outcome::Replied(TaskState::Working), false)
        ));
        assert!(matches!(
            run(reply(&id, header, "done")),
            (Outcome::Conflict, false)
        ));
    }
    assert!(matches!(
        run(reply(&id, Some(&second), "done")),
        (Outcome::Replied(TaskState::Completed), false)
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
            .submit("a", (Transport::Official, Some(policy)), "test")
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
            assert!(expire(&reopened.lock(), lease_expires_at).unwrap());
        }
        let ledger = Ledger::open(&path).unwrap();
        assert!(!expire(&ledger.lock(), i64::MAX).unwrap());
        assert!(matches!(
            ledger
                .inbox("a", POLICY, Action::Claim(id.clone()))
                .unwrap()
                .0,
            Outcome::Missing
        ));
        let task = ledger.task(&id).unwrap().unwrap();
        let reason = format!("expired: lease expired {limit} times");
        assert_eq!(task.state, TaskState::Failed);
        assert_eq!(task.error.as_ref(), Some(&reason));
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
        assert_eq!(events.last().unwrap().text, reason);
    }
}
