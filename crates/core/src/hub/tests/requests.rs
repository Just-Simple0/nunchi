//! Request decisions across the hub, the ledger and the daemon socket.
use crate::hub::Hub;
use crate::inbox::{Action, Outcome, Policy};
use crate::ledger::{Ledger, now_ms};
use crate::model::{Capabilities, Delivery, TaskQuery, TaskState, Transport};
use crate::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use crate::relay::{Asked, Language, request_message};
use crate::request::{
    AgentRequest, Decision, DecisionOutcome as D, RequestAction as A, RequestOutcome as R,
    RequestStatus,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
};
use std::time::Duration;

mod configuration;
mod recovery;
mod socket;

const POLICY: Policy = Policy {
    max_claims: 2,
    lease_secs: 300,
    expire_secs: 600,
    max_reply_bytes: 500,
    max_task_chars: None,
};
struct Agent {
    id: &'static str,
    inbox: Option<Policy>,
    limit: Option<crate::provider::TaskLimit>,
    sends: AtomicUsize,
    broken: AtomicBool,
}
fn agent(id: &'static str, inbox: Option<Policy>) -> Arc<Agent> {
    Arc::new(Agent {
        id,
        inbox,
        limit: None,
        sends: AtomicUsize::new(0),
        broken: AtomicBool::new(false),
    })
}
#[async_trait::async_trait]
impl Provider for Agent {
    fn id(&self) -> &str {
        self.id
    }
    fn capabilities(&self) -> Capabilities {
        assert!(!self.broken.load(SeqCst));
        Capabilities {
            delivery: if self.inbox.is_some() {
                Delivery::Inbound
            } else {
                Delivery::Sync
            },
            transport: Transport::Private,
            wakeable: false,
            files: false,
            approvals: false,
        }
    }
    fn task_limit(&self) -> Option<crate::provider::TaskLimit> {
        self.limit
    }
    fn inbox(&self) -> Option<Policy> {
        self.inbox
    }
    async fn send(&self, _: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        self.sends.fetch_add(1, SeqCst);
        sink.emit(ProviderEvent::Reply("done".into()))
    }
}
fn file(to: &str, key: &str) -> Action {
    Action::Request(A::File {
        to: to.into(),
        text: "test".into(),
        idempotency_key: key.into(),
    })
}
fn confirm(row: &AgentRequest) -> Decision {
    let language = Language::Ko;
    let shown = request_message(
        language,
        Asked {
            requester: &row.requester,
            recipient: &row.recipient,
            text: row.text.raw(),
            nonce: &row.nonce,
        },
    );
    Decision::Confirm { language, shown }
}
struct Rig {
    _dir: tempfile::TempDir,
    db: rusqlite::Connection,
    hub: Hub,
    row: AgentRequest,
}
impl Rig {
    async fn new() -> Self {
        Self::with_recipient(None).await
    }

    async fn with_recipient(policy: Option<Policy>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = crate::ledger_path(dir.path());
        let hub = Hub::new(
            Ledger::open(&path).unwrap(),
            vec![agent("a", Some(POLICY)), agent("b", policy)],
        )
        .unwrap();
        hub.set_requester("a".into(), true).await.unwrap();
        hub.inbox("a".into(), file("b", "first")).await.unwrap();
        let row = hub
            .agent_requests(Default::default())
            .await
            .unwrap()
            .page
            .requests
            .remove(0);
        Self {
            _dir: dir,
            db: rusqlite::Connection::open(path).unwrap(),
            hub,
            row,
        }
    }
    async fn decide(&self, d: Decision) -> D {
        self.hub
            .decide_request(self.row.id.clone(), d)
            .await
            .unwrap()
    }
    fn pending(&self) {
        let counts: (u32, u32, u32) = self
            .db
            .query_row(
                "SELECT (SELECT count(*) FROM tasks),(SELECT count(*) FROM events),
             (SELECT count(*) FROM agent_requests WHERE state='pending')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(counts, (0, 0, 1));
    }
}

#[tokio::test]
async fn confirm_and_decline_first_commit_wins_in_both_orders() {
    for deliver in [true, false] {
        let rig = Rig::new().await;
        let send = confirm(&rig.row);
        let (one, two) = if deliver {
            (send, Decision::Decline)
        } else {
            (Decision::Decline, send)
        };
        let result = rig.decide(one).await;
        assert_eq!(rig.decide(two).await, result);
        if deliver {
            assert!(matches!(result, D::Delivered(_)))
        } else {
            assert_eq!(result, D::Declined)
        }
        assert_eq!(
            rig.hub
                .tasks(TaskQuery {
                    limit: 10,
                    ..Default::default()
                })
                .await
                .unwrap()
                .tasks
                .len(),
            usize::from(deliver)
        );
    }
}

#[tokio::test]
async fn memory_block_refuses_pickup_when_the_ledger_cannot_store_the_block() {
    let rig = Rig::new().await;
    let id = rig.hub.submit("a", "work").await.unwrap().id;
    rig.db
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON routes BEGIN SELECT RAISE(ABORT,'full'); END",
        )
        .unwrap();
    let block = rig
        .hub
        .disable_route("a".into(), "blocked".into())
        .await
        .unwrap()
        .disabled
        .unwrap();
    let claim = || rig.hub.inbox("a".into(), Action::Claim(id.clone()));
    assert!(matches!(claim().await.unwrap(), Outcome::RouteOff));
    assert_eq!(rig.hub.task(&id).await.unwrap().state, TaskState::Submitted);
    rig.hub
        .enable_route("a", block.changed_ms, block.confirm)
        .await
        .unwrap();
    assert!(matches!(
        claim().await.unwrap(),
        Outcome::Claimed { claims: 1, .. }
    ));
}

#[tokio::test]
async fn memory_and_stored_blocks_precede_preview_and_allow_later_delivery() {
    for memory in [false, true] {
        let rig = Rig::new().await;
        if memory {
            rig.db.execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON routes BEGIN SELECT RAISE(ABORT,'full'); END").unwrap();
        }
        let block = rig
            .hub
            .disable_route("b".into(), "blocked".into())
            .await
            .unwrap()
            .disabled
            .unwrap();
        assert_eq!(
            rig.db
                .query_row("SELECT count(*) FROM routes", [], |r| r.get::<_, u32>(0))
                .unwrap(),
            u32::from(!memory)
        );
        for d in [
            confirm(&rig.row),
            Decision::Confirm {
                language: Language::Ko,
                shown: String::new(),
            },
        ] {
            assert_eq!(rig.decide(d).await, D::RouteOff);
            rig.pending();
        }
        rig.hub
            .enable_route("b", block.changed_ms, block.confirm)
            .await
            .unwrap();
        assert!(matches!(
            rig.decide(confirm(&rig.row)).await,
            D::Delivered(_)
        ));
    }
}

#[tokio::test]
async fn missing_recipient_and_short_inbox_refuse_but_unrelated_failure_does_not() {
    let rig = Rig::new().await;
    let path = crate::ledger_path(rig._dir.path());
    let a = agent("a", Some(POLICY));
    let b = agent("b", None);
    let short = agent(
        "b",
        Some(Policy {
            max_task_chars: Some(1),
            ..POLICY
        }),
    );
    let mut limited = agent("b", None);
    Arc::get_mut(&mut limited).unwrap().limit = Some(crate::provider::TaskLimit {
        max: 8,
        overhead: 1,
        ampersand_extra: 4,
        angle_bracket_extra: 3,
    });
    for (agents, why) in [
        (vec![a.clone(), limited], D::TooLong),
        (vec![a.clone()], D::Unregistered),
        (vec![a.clone(), short], D::TooLong),
    ] {
        let hub = Hub::new(
            Ledger::open(&path).unwrap(),
            agents
                .into_iter()
                .map(|p| -> Arc<dyn Provider> { p })
                .collect(),
        )
        .unwrap();
        assert_eq!(
            hub.decide_request(rig.row.id.clone(), confirm(&rig.row))
                .await
                .unwrap(),
            why
        );
        rig.pending();
    }
    let other = agent("c", None);
    let hub = Hub::new(Ledger::open(&path).unwrap(), vec![a, b, other.clone()]).unwrap();
    other.broken.store(true, SeqCst);
    assert!(matches!(
        hub.decide_request(rig.row.id.clone(), confirm(&rig.row))
            .await
            .unwrap(),
        D::Delivered(_)
    ));
}
