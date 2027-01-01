//! Asking twice with the same idempotency key makes one task and sends once.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::hub::Hub;
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{
    ApprovalKind, Capabilities, Delivery, HistoryQuery, Submission, TaskQuery, TaskState, Transport,
};
use nunchi_core::provider::{
    ApprovalRequest, EventSink, OutboundTask, Provider, ProviderError, ProviderEvent,
};
use nunchi_core::{Error, ledger_path};
use rusqlite::Connection;
use tokio::sync::Notify;

struct Counting {
    id: &'static str,
    sends: Arc<AtomicUsize>,
    asked: Arc<Notify>,
}

#[async_trait]
impl Provider for Counting {
    fn id(&self) -> &str {
        self.id
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Sync,
            transport: Transport::Private,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        match task.prompt.raw() {
            "fail" => Err(ProviderError::Failed("offline".into())),
            "block" => Err(ProviderError::Blocked {
                reason: "suspended".into(),
            }),
            "pay" => {
                let request = ProviderEvent::Approval(ApprovalRequest {
                    key: "card".into(),
                    kind: ApprovalKind::Card,
                    question: "pay?".into(),
                    options: Vec::new(),
                });
                // Returns once the approval is recorded.
                sink.emit_with_state(request, "seen", "card").await?;
                self.asked.notify_one();
                Ok(())
            }
            text => sink.emit(ProviderEvent::Reply(format!("did {text}").into())),
        }
    }
}

struct Rig {
    hub: Arc<Hub>,
    sends: Arc<AtomicUsize>,
    asked: Arc<Notify>,
}

fn open(home: &Path) -> Rig {
    let sends = Arc::new(AtomicUsize::new(0));
    let asked = Arc::new(Notify::new());
    let agent = |id| -> Arc<dyn Provider> {
        Arc::new(Counting {
            id,
            sends: Arc::clone(&sends),
            asked: Arc::clone(&asked),
        })
    };
    let ledger = Ledger::open(&ledger_path(home)).unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![agent("a"), agent("b")]).unwrap());
    Rig { hub, sends, asked }
}

impl Rig {
    async fn ask(&self, agent: &str, prompt: &str, key: &str) -> nunchi_core::Result<Submission> {
        self.hub.submit_once(agent, prompt, Some(key)).await
    }

    async fn finish(&self, submission: &Submission) -> TaskState {
        let id = &submission.task.id;
        let bound = Duration::from_secs(10);
        self.hub.wait(id, bound).await.unwrap().state
    }

    fn sends(&self) -> usize {
        self.sends.load(Ordering::SeqCst)
    }

    async fn tasks(&self) -> usize {
        let query = TaskQuery {
            limit: 100,
            ..Default::default()
        };
        self.hub.tasks(query).await.unwrap().tasks.len()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn racing_requests_with_one_key_make_one_task() {
    let home = tempfile::tempdir().unwrap();
    let rig = open(home.path());
    let asks: Vec<_> = (0..16)
        .map(|_| {
            let hub = Arc::clone(&rig.hub);
            tokio::spawn(async move { hub.submit_once("a", "book", Some("k")).await.unwrap() })
        })
        .collect();
    let mut answers = Vec::new();
    for ask in asks {
        answers.push(ask.await.unwrap());
    }
    assert_eq!(answers.iter().filter(|answer| !answer.existing).count(), 1);
    assert!(answers.iter().all(|a| a.task.id == answers[0].task.id));
    assert_eq!(rig.finish(&answers[0]).await, TaskState::Completed);
    assert_eq!((rig.tasks().await, rig.sends()), (1, 1));
}

#[tokio::test]
async fn a_key_returns_the_current_task_also_failed_and_after_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let rig = open(home.path());
    let first = rig.ask("a", "fail", "k").await.unwrap();
    assert!(!first.existing);
    assert_eq!(rig.finish(&first).await, TaskState::Failed);
    let events = || HistoryQuery {
        limit: 100,
        ..Default::default()
    };
    let before = rig.hub.history(&events()).await.unwrap();
    let again = rig.ask("a", "fail", "k").await.unwrap();
    assert!(again.existing);
    assert_eq!(again.task.id, first.task.id);
    assert_eq!(
        again.task.error.as_ref().map(|text| text.raw()),
        Some("offline")
    );
    assert_eq!(rig.sends(), 1);
    drop(rig);

    let rig = open(home.path());
    assert_eq!(rig.ask("a", "fail", "k").await.unwrap(), again);
    assert_eq!(rig.hub.history(&events()).await.unwrap(), before);
    assert_eq!(rig.sends(), 0);
}

#[tokio::test]
async fn a_key_belongs_to_one_agent_and_one_prompt() {
    let home = tempfile::tempdir().unwrap();
    let rig = open(home.path());
    let first = rig.ask("a", "book", "k").await.unwrap();
    let err = rig.ask("a", "book two", "k").await.unwrap_err();
    assert!(
        matches!(&err, Error::IdempotencyKeyReused { task_id, .. } if *task_id == first.task.id),
        "{err}"
    );
    assert_eq!(rig.tasks().await, 1);
    let other = rig.ask("b", "book two", "k").await.unwrap();
    assert!(!other.existing);
    for submission in [&first, &other] {
        rig.finish(submission).await;
    }
    assert_eq!((rig.tasks().await, rig.sends()), (2, 2));
}

#[tokio::test]
async fn without_a_key_the_same_prompt_makes_a_new_task() {
    let home = tempfile::tempdir().unwrap();
    let rig = open(home.path());
    let first = rig.hub.submit("a", "book").await.unwrap();
    let second = rig.hub.submit("a", "book").await.unwrap();
    assert_ne!(first.id, second.id);
}

#[tokio::test]
async fn a_blocked_route_returns_known_keys_and_leaves_refused_ones_unused() {
    // With the trigger the block lives outside the ledger, which is a path of its own.
    for refuse in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let rig = open(home.path());
        if refuse {
            Connection::open(ledger_path(home.path()))
                .unwrap()
                .execute_batch(
                    "CREATE TRIGGER refuse BEFORE INSERT ON routes
                     BEGIN SELECT RAISE(ABORT,'disk full'); END;",
                )
                .unwrap();
        }
        let first = rig.ask("a", "block", "known").await.unwrap();
        assert_eq!(rig.finish(&first).await, TaskState::Failed);
        let again = rig.ask("a", "block", "known").await.unwrap();
        assert!(again.existing);
        assert_eq!(again.task.id, first.task.id);
        let refused = rig.ask("a", "book", "new").await;
        assert!(matches!(refused, Err(Error::RouteDisabled { .. })));
        assert!(matches!(
            rig.ask("a", "book", "known").await,
            Err(Error::IdempotencyKeyReused { .. })
        ));

        let route = rig.hub.routes().await.unwrap().remove(0);
        let block = route.disabled.unwrap();
        rig.hub
            .enable_route("a", block.changed_ms, block.confirm)
            .await
            .unwrap();
        let sent = rig.ask("a", "book", "new").await.unwrap();
        assert!(!sent.existing);
        assert_eq!(rig.finish(&sent).await, TaskState::Completed);
        assert_eq!(rig.sends(), 2);
    }
}

#[tokio::test]
async fn a_key_outside_the_allowed_form_is_refused_before_anything_is_stored() {
    let home = tempfile::tempdir().unwrap();
    let rig = open(home.path());
    for key in ["", "a b", "a\n", "키", &"k".repeat(129)] {
        let refused = rig.ask("a", "book", key).await;
        assert!(
            matches!(refused, Err(Error::InvalidIdempotencyKey)),
            "{key:?}"
        );
    }
    assert_eq!(rig.tasks().await, 0);
    let longest = "k".repeat(128);
    let sent = rig.ask("a", "book", &longest).await.unwrap();
    assert!(!sent.existing);
}

#[tokio::test]
async fn a_task_waiting_for_an_approval_is_returned_as_it_waits() {
    let home = tempfile::tempdir().unwrap();
    let rig = open(home.path());
    let first = rig.ask("a", "pay", "k").await.unwrap();
    rig.asked.notified().await;
    let again = rig.ask("a", "pay", "k").await.unwrap();
    assert!(again.existing);
    assert_eq!(again.task.id, first.task.id);
    assert_eq!(again.task.state, TaskState::AwaitingApproval);
    assert_eq!(rig.sends(), 1);
    assert_eq!(rig.hub.approvals(true).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_key_stays_unused_when_storing_the_task_fails() {
    for refused in ["INSERT ON tasks", "UPDATE OF idempotency_key ON tasks"] {
        let home = tempfile::tempdir().unwrap();
        let rig = open(home.path());
        let db = Connection::open(ledger_path(home.path())).unwrap();
        db.execute_batch(&format!(
            "CREATE TRIGGER refuse BEFORE {refused} BEGIN SELECT RAISE(ABORT,'disk full'); END;"
        ))
        .unwrap();
        let failed = rig.ask("a", "book", "k").await;
        assert!(matches!(failed, Err(Error::Ledger(_))), "{refused}");
        assert_eq!((rig.tasks().await, rig.sends()), (0, 0), "{refused}");
        db.execute_batch("DROP TRIGGER refuse").unwrap();
        let sent = rig.ask("a", "book", "k").await.unwrap();
        assert!(!sent.existing, "{refused}");
        assert_eq!(rig.finish(&sent).await, TaskState::Completed);
    }
}
