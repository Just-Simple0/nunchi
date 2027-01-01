use super::*;
use crate::hub::Hub;
use crate::inbox::Answer;
use crate::ledger::{SCHEMA_V1, SCHEMA_V2, insert_task};
use crate::model::{EventKind, HistoryQuery, Transport};

mod deadlines;
mod receipts;
mod redelivery;

#[test]
fn list_bounds_escaped_previews_without_truncating_count() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let route = (Transport::Official, Some(POLICY), None);
    ledger.submit("b", route, "other").unwrap();
    for _ in 0..50 {
        ledger.submit("a", route, &"\u{1}".repeat(200)).unwrap();
    }
    let Outcome::List(tasks) = ledger.inbox("a", POLICY, Action::List).unwrap().0 else {
        panic!()
    };
    assert_eq!(tasks.len(), 31);
    assert!(tasks.iter().all(|task| task.preview == "\u{1}".repeat(64)));
    let body = serde_json::json!({"tasks":tasks}).to_string();
    assert!(body.len() < 16 * 1024);
    assert!(matches!(
        ledger.inbox("a", POLICY, Action::Count).unwrap().0,
        Outcome::Count(50)
    ));
}

const POLICY: Policy = Policy {
    max_claims: 3,
    lease_secs: 600,
    expire_secs: 86400,
    max_reply_bytes: 6,
    max_task_chars: None,
};

fn reply(id: &str, lease: Option<&str>, key: &str) -> Action {
    reply_with(id, lease, key, key != "progress", "답변")
}

fn reply_with(id: &str, lease: Option<&str>, key: &str, is_final: bool, text: &str) -> Action {
    Action::Reply {
        id: id.into(),
        lease: lease.map(str::to_owned),
        answer: Answer {
            text: text.into(),
            is_final,
            idempotency_key: key.into(),
        },
    }
}

#[test]
fn replay_keeps_original_state_after_reply_limit_shrinks() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let id = ledger
        .submit("a", (Transport::Official, Some(POLICY), None), "test")
        .unwrap()
        .id;
    ledger
        .inbox("a", POLICY, Action::Claim(id.clone()))
        .unwrap();
    let progress = reply(&id, None, "progress");
    assert!(matches!(
        ledger.inbox("a", POLICY, progress.clone()).unwrap(),
        (
            Outcome::Replied {
                state: TaskState::Working,
                replayed: false
            },
            true
        )
    ));
    let smaller = Policy {
        max_reply_bytes: 5,
        ..POLICY
    };
    let query = HistoryQuery {
        limit: 10,
        ..Default::default()
    };
    let before = ledger.history(&query).unwrap();
    assert!(matches!(
        ledger.inbox("a", smaller, progress).unwrap(),
        (
            Outcome::Replied {
                state: TaskState::Working,
                replayed: true
            },
            false
        )
    ));
    assert!(matches!(
        ledger.inbox("a", smaller, reply(&id, None, "new")).unwrap(),
        (Outcome::TooLarge, false)
    ));
    assert_eq!(ledger.history(&query).unwrap(), before);
}

#[test]
fn v2_tasks_are_preserved_but_never_exposed_as_inbox_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(&format!("{SCHEMA_V1}{SCHEMA_V2} PRAGMA user_version=2;"))
        .unwrap();
    let old = insert_task(&conn, "a", "private").unwrap();
    drop(conn);
    let ledger = Ledger::open(&path).unwrap();
    assert_eq!(ledger.task(&old.id).unwrap().unwrap(), old);
    assert!(matches!(
        ledger.inbox("a", POLICY, Action::Get(old.id)).unwrap().0,
        Outcome::Missing
    ));
    let unclaimed = ledger
        .submit("a", (Transport::Official, Some(POLICY), None), "pending")
        .unwrap();
    let deadline = unclaimed.created_ms + 86_400_000;
    assert!(!ledger.expire(&ledger.lock(), deadline - 1).unwrap());
    assert!(ledger.expire(&ledger.lock(), deadline).unwrap());
    let failed = ledger.task(&unclaimed.id).unwrap().unwrap();
    assert_eq!(failed.state, TaskState::Failed);
    assert_eq!(
        failed.error.as_ref().map(|text| text.raw()),
        Some("expired: not picked up")
    );
}

#[test]
fn progress_renews_lease_and_old_holder_cannot_answer_after_reclaim() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let task = ledger
        .submit("a", (Transport::Official, Some(POLICY), None), "test")
        .unwrap();
    let id = &task.id;
    let at = |offset, action| {
        let conn = ledger.lock();
        let now = task.created_ms + offset;
        ledger.expire(&conn, now).unwrap();
        Queue {
            conn: &conn,
            route: ClaimRoute::CheckLedger(Transport::Official),
            policy: POLICY,
            now,
        }
        .run("a", action)
        .unwrap()
    };
    let Outcome::Claimed { lease, .. } = at(0, Action::Claim(id.clone())) else {
        panic!()
    };
    assert!(matches!(
        at(1000, reply(id, None, "progress")),
        Outcome::Replied {
            state: TaskState::Working,
            replayed: false
        }
    ));
    assert!(matches!(at(600_000, Action::Count), Outcome::Count(0)));
    assert!(matches!(at(601_000, Action::Count), Outcome::Count(1)));
    assert!(matches!(
        at(601_000, reply(id, Some(&lease), "late")),
        Outcome::Conflict
    ));
    let Outcome::Claimed { lease: new, .. } = at(601_001, Action::Claim(id.clone())) else {
        panic!()
    };
    for stale in [None, Some(lease.as_str())] {
        assert!(matches!(
            at(601_002, reply(id, stale, "late")),
            Outcome::Conflict
        ));
    }
    assert!(matches!(
        at(601_003, reply(id, Some(&new), "done")),
        Outcome::Replied {
            state: TaskState::Completed,
            replayed: false
        }
    ));
    let events = ledger
        .history(&HistoryQuery {
            limit: 20,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        events.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [
            EventKind::Submitted,
            EventKind::Delivered,
            EventKind::Progress,
            EventKind::LeaseExpired,
            EventKind::Delivered,
            EventKind::Reply
        ]
    );
}

#[tokio::test]
async fn restart_preserves_live_claim_and_original_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let ledger = Ledger::open(&path).unwrap();
    let id = ledger
        .submit("a", (Transport::Official, Some(POLICY), None), "test")
        .unwrap()
        .id;
    for action in [
        Action::Get(id.clone()),
        Action::Claim(id.clone()),
        reply(&id, None, "x"),
    ] {
        assert!(matches!(
            ledger.inbox("b", POLICY, action).unwrap().0,
            Outcome::Missing
        ));
    }
    let Outcome::Claimed { lease, .. } = ledger
        .inbox("a", POLICY, Action::Claim(id.clone()))
        .unwrap()
        .0
    else {
        panic!()
    };
    let progress = reply(&id, Some(&lease), "progress");
    let done = reply(&id, Some(&lease), "done");
    ledger.inbox("a", POLICY, progress.clone()).unwrap();
    let hub = Hub::new(ledger, vec![]).unwrap();
    assert_eq!(hub.task(&id).await.unwrap().state, TaskState::Working);
    drop(hub);
    let ledger = Ledger::open(&path).unwrap();
    assert!(matches!(
        ledger
            .inbox("a", POLICY, Action::Claim(id.clone()))
            .unwrap()
            .0,
        Outcome::Conflict
    ));
    assert!(matches!(
        ledger.inbox("a", POLICY, done.clone()).unwrap(),
        (
            Outcome::Replied {
                state: TaskState::Completed,
                replayed: false
            },
            true
        )
    ));
    drop(ledger);
    let ledger = Ledger::open(&path).unwrap();
    assert!(matches!(
        ledger.inbox("a", POLICY, progress).unwrap(),
        (
            Outcome::Replied {
                state: TaskState::Working,
                replayed: true
            },
            false
        )
    ));
    assert!(matches!(
        ledger.inbox("a", POLICY, done).unwrap(),
        (
            Outcome::Replied {
                state: TaskState::Completed,
                replayed: true
            },
            false
        )
    ));
    assert!(matches!(
        ledger.inbox("a", POLICY, Action::Claim(id)).unwrap().0,
        Outcome::Missing
    ));
    assert_eq!(
        ledger
            .history(&HistoryQuery {
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .len(),
        4
    );
}
