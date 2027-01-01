//! Failed writes, stale pages and daemon restarts.
use super::*;

#[tokio::test]
async fn uncertain_confirmation_only_fails_a_push() {
    for policy in [None, Some(POLICY)] {
        let rig = Rig::with_recipient(policy).await;
        let hub = &rig.hub;
        hub.ledger.report_commit_failure.store(true, SeqCst);
        let result = hub
            .decide_request(rig.row.id.clone(), confirm(&rig.row))
            .await;
        assert!(matches!(result, Err(crate::Error::Commit(_))));
        let D::Delivered(id) = rig.decide(confirm(&rig.row)).await else {
            panic!("missing confirmation");
        };
        hub.ledger.settle_lost().1.unwrap();
        let task = hub.task(&id).await.unwrap();
        if policy.is_some() {
            assert_eq!(task.state, TaskState::Submitted);
            assert!(matches!(
                hub.inbox("b".into(), Action::Claim(id.clone()))
                    .await
                    .unwrap(),
                Outcome::Claimed { .. }
            ));
            hub.ledger.settle_lost().1.unwrap();
            assert_eq!(hub.task(&id).await.unwrap().state, TaskState::Working);
        } else {
            assert_eq!(task.state, TaskState::Failed);
            assert_eq!(
                task.error.as_ref().map(|text| text.raw()),
                Some("not sent: could not confirm the ledger commit")
            );
        }
    }
}

#[tokio::test]
async fn quoted_requests_from_both_senders_are_redacted_before_get_and_replay_cut() {
    use crate::inbox::{Answer, escaped_len};
    use crate::request::{MAX_ANSWER_UNITS, RequestQuery};

    let recipient = Policy {
        max_reply_bytes: 150_000,
        ..POLICY
    };
    let hub = Hub::new(
        Ledger::open(std::path::Path::new(":memory:")).unwrap(),
        vec![
            agent("a", Some(POLICY)),
            agent("b", Some(recipient)),
            agent("c", Some(POLICY)),
        ],
    )
    .unwrap();
    for sender in ["a", "c"] {
        hub.set_requester(sender.into(), true).await.unwrap();
    }
    let mut quotes = String::new();
    let mut expected = String::new();
    let mut earlier = Vec::<String>::new();
    for (sender, key) in [("a", "first"), ("c", "other"), ("a", "last")] {
        let Outcome::Request(R::Request(filed)) =
            hub.inbox(sender.into(), file("b", key)).await.unwrap()
        else {
            panic!()
        };
        let query = RequestQuery {
            id: Some(filed.id.clone()),
            state: None,
        };
        let mut owner = hub.agent_requests(query).await.unwrap();
        let row = owner.page.requests.remove(0);
        let D::Delivered(id) = hub
            .decide_request(filed.id.clone(), confirm(&row))
            .await
            .unwrap()
        else {
            panic!()
        };
        let Outcome::Claimed { lease, .. } = hub
            .inbox("b".into(), Action::Claim(id.clone()))
            .await
            .unwrap()
        else {
            panic!()
        };
        let Outcome::Task { text, .. } = hub
            .inbox("b".into(), Action::Get(id.clone()))
            .await
            .unwrap()
        else {
            panic!()
        };
        assert!(text.raw().contains(&row.nonce));
        quotes.push_str(text.raw());
        expected.push_str(&text.raw().replace(&row.nonce, "[…]"));
        let last = key == "last";
        if last {
            let padding = "x".repeat(MAX_ANSWER_UNITS - escaped_len(&expected) - 3);
            quotes.push_str(&padding);
            quotes.push_str(&earlier[0]);
            quotes.push('!');
            expected.push_str(&padding);
            expected.push_str("[…]");
        }
        earlier.push(row.nonce);
        let reply = Action::Reply {
            id: id.clone(),
            lease: Some(lease),
            answer: Answer {
                text: quotes.clone().into(),
                is_final: true,
                idempotency_key: key.into(),
            },
        };
        assert!(matches!(
            hub.inbox("b".into(), reply).await.unwrap(),
            Outcome::Replied {
                state: TaskState::Completed,
                ..
            }
        ));
        if last {
            let mut results = Vec::new();
            for action in [Action::Request(A::Get(filed.id.clone())), file("b", key)] {
                let Outcome::Request(R::Request(view)) =
                    hub.inbox(sender.into(), action).await.unwrap()
                else {
                    panic!()
                };
                let answer = view.answer.unwrap();
                let leaks = earlier
                    .iter()
                    .map(|code| answer.raw().contains(code))
                    .collect::<Vec<_>>();
                results.push((leaks, answer == expected, view.truncated));
            }
            assert_eq!(results, vec![(vec![false; 3], true, true); 2]);
            assert!(
                hub.task(&id)
                    .await
                    .unwrap()
                    .result
                    .as_ref()
                    .map(|t| t.raw())
                    == Some(quotes.as_str())
            );
        }
    }
}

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
                    Some(((Transport::Private, policy, None), false))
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
