//! Failed writes, stale pages and daemon restarts.
use super::*;

#[tokio::test]
async fn stale_preview_or_wrong_language_leaves_pending() {
    let rig = Rig::new().await;
    let Decision::Confirm { language, shown } = confirm(&rig.row) else {
        panic!()
    };
    for decision in [
        Decision::Confirm {
            language,
            shown: format!("{shown} "),
        },
        Decision::Confirm {
            language: Language::En,
            shown,
        },
    ] {
        assert_eq!(rig.decide(decision).await, D::TextDiffers);
        rig.pending();
    }
}

#[tokio::test]
async fn failed_link_rolls_back_task_event_and_decision_before_retry() {
    let rig = Rig::new().await;
    rig.db
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE UPDATE OF task_id ON agent_requests
         BEGIN SELECT RAISE(ABORT,'full'); END",
        )
        .unwrap();
    for _ in 0..2 {
        assert!(matches!(
            rig.hub
                .decide_request(rig.row.id.clone(), confirm(&rig.row))
                .await,
            Err(crate::Error::Ledger(_))
        ));
        rig.pending();
    }
    rig.db.execute_batch("DROP TRIGGER refuse").unwrap();
    assert!(matches!(
        rig.decide(confirm(&rig.row)).await,
        D::Delivered(_)
    ));
}

#[tokio::test]
async fn exact_deadline_expires_and_read_only_expiry_notifies() {
    let rig = Rig::new().await;
    let ((answer, task), changed) = rig
        .hub
        .ledger
        .with_requests(
            || rig.row.expires_ms,
            |tx| tx.decide(&rig.row.id, &confirm(&rig.row), |_, _| panic!()),
        )
        .unwrap();
    assert!(changed && task.is_none());
    assert_eq!(answer, D::Expired);
    rig.hub
        .inbox("a".into(), file("b", "second"))
        .await
        .unwrap();
    rig.db
        .execute_batch("UPDATE agent_requests SET created_ms=0,expires_ms=1 WHERE state='pending'")
        .unwrap();
    let mut changes = rig.hub.changed.subscribe();
    for expected in [true, false] {
        rig.hub
            .inbox("a".into(), Action::Request(A::List))
            .await
            .unwrap();
        assert_eq!(changes.has_changed().unwrap(), expected);
        changes.borrow_and_update();
    }
}

#[tokio::test]
async fn restart_after_commit_never_pushes_but_keeps_pickup_and_pending() {
    for policy in [None, Some(POLICY)] {
        let rig = Rig::new().await;
        let path = crate::ledger_path(rig._dir.path());
        rig.hub.inbox("a".into(), file("b", "other")).await.unwrap();
        let ((answer, task), _) = rig
            .hub
            .ledger
            .with_requests(now_ms, |tx| {
                tx.decide(&rig.row.id, &confirm(&rig.row), |_, _| {
                    Some(((Transport::Private, policy), false))
                })
            })
            .unwrap();
        let id = task.unwrap().id;
        assert_eq!(answer, D::Delivered(id.clone()));
        let row = rig.row;
        drop(rig.hub);
        drop(rig.db);
        let b = agent("b", policy);
        for restart in 0..2 {
            let hub = Hub::new(
                Ledger::open(&path).unwrap(),
                vec![agent("a", Some(POLICY)), b.clone()],
            )
            .unwrap();
            assert_eq!(
                hub.decide_request(row.id.clone(), confirm(&row))
                    .await
                    .unwrap(),
                answer
            );
            let Outcome::Request(R::List(page)) = hub
                .inbox("a".into(), Action::Request(A::List))
                .await
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(page.requests.len(), 2);
            let waiting = page.requests.iter().find(|r| r.id != row.id).unwrap();
            assert_eq!(waiting.state, RequestStatus::Pending);
            let tasks = hub
                .tasks(TaskQuery {
                    limit: 10,
                    ..Default::default()
                })
                .await
                .unwrap()
                .tasks;
            assert_eq!(tasks.len(), 1);
            if policy.is_some() {
                if restart == 0 {
                    assert_eq!(tasks[0].state, TaskState::Submitted);
                    assert!(matches!(
                        hub.inbox("b".into(), Action::Claim(id.clone()))
                            .await
                            .unwrap(),
                        Outcome::Claimed { .. }
                    ));
                }
                assert_eq!(hub.task(&id).await.unwrap().state, TaskState::Working);
            } else {
                assert_eq!(tasks[0].state, TaskState::Failed);
                let failed = page.requests.iter().find(|r| r.id == row.id).unwrap();
                assert_eq!(failed.state, RequestStatus::Failed);
            }
            hub.close(tokio::time::Instant::now() + Duration::from_secs(5))
                .await;
            assert_eq!(b.sends.load(SeqCst), 0);
        }
    }
}
