use super::*;
use crate::model::{Event, Task};

struct Claimed {
    ledger: Ledger,
    task: Task,
    lease: String,
}

type Recorded = (Task, Vec<Event>, (Option<i64>, Option<String>));

impl Claimed {
    fn new() -> Self {
        let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
        let task = ledger
            .submit("a", (Transport::Official, Some(POLICY), None), "test")
            .unwrap();
        let claim = Action::Claim(task.id.clone());
        let Outcome::Claimed { lease, .. } = ledger.inbox("a", POLICY, claim).unwrap().0 else {
            panic!("expected a claim")
        };
        Self {
            ledger,
            task,
            lease,
        }
    }

    fn reply(&self, after_ms: i64, key: &str, is_final: bool, text: &str) -> Outcome {
        let action = reply_with(&self.task.id, Some(&self.lease), key, is_final, text);
        Queue {
            conn: &self.ledger.lock(),
            route: ClaimRoute::CheckLedger(Transport::Official),
            policy: POLICY,
            now: self.task.created_ms + after_ms,
        }
        .run("a", action)
        .unwrap()
    }

    fn recorded(&self) -> Recorded {
        let task = self.ledger.task(&self.task.id).unwrap().unwrap();
        let events = self
            .ledger
            .history(&HistoryQuery {
                limit: 20,
                ..Default::default()
            })
            .unwrap();
        let inbox = self
            .ledger
            .lock()
            .query_row(
                "SELECT deadline,lease FROM inbox WHERE task_id=?1",
                [&self.task.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        (task, events, inbox)
    }
}

#[test]
fn progress_count_limit_survives_redelivery_without_renewing_the_lease() {
    let mut claimed = Claimed::new();
    for n in 0..2048 {
        assert!(matches!(
            claimed.reply(1000, &n.to_string(), false, ""),
            Outcome::Replied {
                replayed: false,
                ..
            }
        ));
    }
    let before = claimed.recorded();
    assert!(matches!(
        claimed.reply(2000, "extra", false, "more"),
        Outcome::ProgressLimit
    ));
    assert_eq!(claimed.recorded(), before);
    assert!(matches!(
        claimed.reply(3000, "0", false, ""),
        Outcome::Replied { replayed: true, .. }
    ));
    assert_eq!(claimed.recorded(), before);

    let ledger = &claimed.ledger;
    ledger.expire(&ledger.lock(), before.2.0.unwrap()).unwrap();
    let claim = Action::Claim(claimed.task.id.clone());
    let Outcome::Claimed {
        lease, claims: 2, ..
    } = ledger.inbox("a", POLICY, claim).unwrap().0
    else {
        panic!("expected redelivery")
    };
    claimed.lease = lease;
    let before = claimed.recorded();
    assert!(matches!(
        claimed.reply(4000, "extra", false, "more"),
        Outcome::ProgressLimit
    ));
    assert_eq!(claimed.recorded(), before);
    assert!(matches!(
        claimed.reply(5000, "extra", true, "done"),
        Outcome::Replied {
            state: TaskState::Completed,
            replayed: false
        }
    ));
}

#[test]
fn a_key_reused_for_the_other_kind_of_reply_records_nothing() {
    let claimed = Claimed::new();
    claimed.reply(1000, "one", false, "half");
    let before = claimed.recorded();
    assert!(matches!(
        claimed.reply(2000, "one", true, "done"),
        Outcome::KeyReused
    ));
    assert_eq!(claimed.recorded(), before);

    assert!(matches!(
        claimed.reply(3000, "two", true, "done"),
        Outcome::Replied {
            state: TaskState::Completed,
            replayed: false
        }
    ));
    let before = claimed.recorded();
    assert_eq!(
        before.0.result.as_ref().map(|text| text.raw()),
        Some("done")
    );
    assert!(matches!(
        claimed.reply(4000, "two", false, "half"),
        Outcome::KeyReused
    ));
    assert_eq!(claimed.recorded(), before);
}

#[test]
fn a_replay_records_nothing_even_when_the_text_differs() {
    let claimed = Claimed::new();
    claimed.reply(1000, "one", false, "half");
    let before = claimed.recorded();
    for text in ["half", "more"] {
        assert!(matches!(
            claimed.reply(2000, "one", false, text),
            Outcome::Replied {
                state: TaskState::Working,
                replayed: true
            }
        ));
        assert_eq!(claimed.recorded(), before);
    }
}
