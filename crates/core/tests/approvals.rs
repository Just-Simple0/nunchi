use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::hub::Hub;
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{
    ApprovalKind, ApprovalOutcome, ApprovalQuery, ApprovalState, Capabilities, Delivery, EventKind,
    HistoryQuery, TaskState, Transport,
};
use nunchi_core::provider::{
    ApprovalRequest, EventSink, OutboundTask, Provider, ProviderError, ProviderEvent,
};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};

fn request(key: &str, kind: ApprovalKind) -> ProviderEvent {
    ProviderEvent::Approval(ApprovalRequest {
        key: key.into(),
        kind,
        question: format!("{key}?").into(),
        options: vec!["네".into(), "아니요".into()],
    })
}

fn resolved(key: &str, outcome: ApprovalOutcome) -> ProviderEvent {
    ProviderEvent::ApprovalResolved {
        key: key.into(),
        outcome,
    }
}

#[test]
fn approvals_hold_the_task_until_every_one_closes() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let task = ledger.create_task("agent", "book a table").unwrap();
    let other = ledger.create_task("agent", "other").unwrap();
    ledger
        .record(&other.id, &request("other-otp", ApprovalKind::Otp))
        .unwrap();
    let state = |event: ProviderEvent| ledger.record(&task.id, &event).unwrap().state;

    assert_eq!(state(ProviderEvent::Delivered), TaskState::Working);
    assert_eq!(
        state(request("choice", ApprovalKind::Choice)),
        TaskState::InputRequired
    );
    assert_eq!(
        state(ProviderEvent::Progress("thinking".into())),
        TaskState::InputRequired
    );
    assert_eq!(
        state(request("card", ApprovalKind::Card)),
        TaskState::AwaitingApproval
    );
    assert_eq!(
        state(resolved("choice", ApprovalOutcome::Answered)),
        TaskState::AwaitingApproval,
        "the card is still pending"
    );
    assert_eq!(
        state(resolved("unknown", ApprovalOutcome::Answered)),
        TaskState::AwaitingApproval
    );
    assert_eq!(
        state(resolved("card", ApprovalOutcome::Expired)),
        TaskState::Working
    );
    assert_eq!(
        state(ProviderEvent::Reply("booked".into())),
        TaskState::Completed
    );

    let pending = ledger.approvals(true).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        (pending[0].task_id.as_str(), pending[0].key.as_str()),
        (other.id.as_str(), "other-otp")
    );
    let all: Vec<_> = ledger
        .approvals(false)
        .unwrap()
        .into_iter()
        .map(|a| (a.key, a.kind, a.state, a.options))
        .collect();
    let options: Vec<nunchi_core::text::ExternalText> = vec!["네".into(), "아니요".into()];
    assert_eq!(
        all,
        [
            (
                "other-otp".to_owned(),
                ApprovalKind::Otp,
                ApprovalState::Pending,
                options.clone()
            ),
            (
                "choice".to_owned(),
                ApprovalKind::Choice,
                ApprovalState::Answered,
                options.clone()
            ),
            (
                "card".to_owned(),
                ApprovalKind::Card,
                ApprovalState::Expired,
                options
            ),
        ]
    );
    let history: Vec<_> = ledger
        .history(&HistoryQuery {
            search: Some("choice".into()),
            include_details: true,
            limit: 10,
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .map(|e| (e.kind, e.text.unwrap().raw().to_owned()))
        .collect();
    assert_eq!(
        history,
        [
            (EventKind::Approval, "choice?".to_owned()),
            (EventKind::ApprovalResolved, "choice answered".to_owned()),
        ]
    );
}

#[test]
fn repeated_key_reopens_the_same_approval_per_agent() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let task = ledger.create_task("agent", "pay").unwrap();
    ledger
        .record(&task.id, &request("card", ApprovalKind::Card))
        .unwrap();
    ledger
        .record(&task.id, &resolved("card", ApprovalOutcome::Superseded))
        .unwrap();
    let again = ApprovalRequest {
        key: "card".into(),
        kind: ApprovalKind::Card,
        question: "updated?".into(),
        options: vec![],
    };
    ledger
        .record(&task.id, &ProviderEvent::Approval(again.clone()))
        .unwrap();
    let approvals = ledger.approvals(false).unwrap();
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0].question, "updated?");
    assert_eq!(approvals[0].state, ApprovalState::Pending);

    let other_agent = ledger.create_task("someone-else", "pay").unwrap();
    ledger
        .record(&other_agent.id, &ProviderEvent::Approval(again))
        .unwrap();
    assert_eq!(ledger.approvals(true).unwrap().len(), 2);
}

#[test]
fn resolution_from_another_task_leaves_every_row_untouched() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let owner = ledger.create_task("agent", "pay").unwrap();
    let late = ledger.create_task("agent", "later").unwrap();
    ledger
        .record(&owner.id, &request("card", ApprovalKind::Card))
        .unwrap();
    ledger
        .record(&late.id, &request("choice", ApprovalKind::Choice))
        .unwrap();
    let before = ledger.approvals(false).unwrap();

    let task = ledger
        .record(&late.id, &resolved("card", ApprovalOutcome::Answered))
        .unwrap();
    assert_eq!(
        task.state,
        TaskState::InputRequired,
        "its own choice is open"
    );
    assert_eq!(ledger.approvals(false).unwrap(), before);
}

#[test]
fn one_task_reads_only_its_own_approvals_and_events() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let task = ledger.create_task("agent", "mine").unwrap();
    let other = ledger.create_task("agent", "other").unwrap();
    for (task, key) in [(&task, "answered"), (&other, "theirs"), (&task, "pending")] {
        ledger
            .record(&task.id, &request(key, ApprovalKind::Card))
            .unwrap();
    }
    ledger
        .record(&task.id, &resolved("answered", ApprovalOutcome::Answered))
        .unwrap();
    let keys = |task_id: &str, all| -> Vec<String> {
        ledger
            .approvals_matching(&ApprovalQuery {
                all,
                task_id: Some(task_id.into()),
                limit: None,
                include_details: true,
            })
            .unwrap()
            .into_iter()
            .map(|a| a.key)
            .collect()
    };
    let events = |task_id: &str| {
        ledger
            .history(&HistoryQuery {
                task_id: Some(task_id.into()),
                limit: 20,
                ..Default::default()
            })
            .unwrap()
    };
    assert_eq!(keys(&task.id, true), ["answered", "pending"]);
    assert_eq!(keys(&task.id, false), ["pending"]);
    assert_eq!(events(&task.id).len(), 4);
    assert!(events(&task.id).iter().all(|e| e.task_id == task.id));
    for id in ["no-such-task", "' OR '1'='1", "%", ""] {
        assert!(keys(id, true).is_empty(), "{id:?}");
        assert!(events(id).is_empty(), "{id:?}");
    }
}

#[test]
fn a_limit_keeps_pending_approvals_first_then_the_newest() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let task = ledger.create_task("agent", "many").unwrap();
    for key in ["waiting", "old", "new"] {
        ledger
            .record(&task.id, &request(key, ApprovalKind::Card))
            .unwrap();
    }
    for key in ["old", "new"] {
        ledger
            .record(&task.id, &resolved(key, ApprovalOutcome::Answered))
            .unwrap();
    }
    let kept = |limit| -> Vec<String> {
        ledger
            .approvals_matching(&ApprovalQuery {
                all: true,
                task_id: None,
                limit: Some(limit),
                include_details: true,
            })
            .unwrap()
            .into_iter()
            .map(|a| a.key)
            .collect()
    };
    assert_eq!(kept(1), ["waiting"]);
    assert_eq!(kept(2), ["waiting", "new"]);
    assert_eq!(kept(9), ["waiting", "old", "new"]);
}

#[test]
fn ending_a_task_closes_its_approvals_and_later_events_are_history_only() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let task = ledger.create_task("agent", "pay").unwrap();
    let other = ledger.create_task("agent", "other").unwrap();
    ledger
        .record(&task.id, &request("card", ApprovalKind::Card))
        .unwrap();
    ledger
        .record(&other.id, &request("otp", ApprovalKind::Otp))
        .unwrap();
    ledger
        .record(&task.id, &ProviderEvent::Failed("gone".into()))
        .unwrap();
    let states = |ledger: &Ledger| -> Vec<_> {
        ledger
            .approvals(false)
            .unwrap()
            .into_iter()
            .map(|a| (a.key, a.state))
            .collect()
    };
    let closed = vec![
        ("card".to_owned(), ApprovalState::Closed),
        ("otp".to_owned(), ApprovalState::Pending),
    ];
    assert_eq!(states(&ledger), closed);

    for late in [
        resolved("card", ApprovalOutcome::Answered),
        request("card", ApprovalKind::Card),
        request("otp", ApprovalKind::Otp),
        request("new", ApprovalKind::Choice),
    ] {
        let kept = ledger.record(&task.id, &late).unwrap();
        assert_eq!(kept.state, TaskState::Failed);
    }
    assert_eq!(states(&ledger), closed);
    assert_eq!(ledger.approvals(true).unwrap()[0].task_id, other.id);
    let kinds: Vec<_> = ledger
        .history(&HistoryQuery {
            limit: 20,
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .filter(|e| e.task_id == task.id)
        .map(|e| e.kind)
        .collect();
    assert_eq!(kinds.len(), 7, "late events are still logged: {kinds:?}");
}

#[tokio::test]
async fn restart_interruption_closes_pending_approvals() {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let task = ledger.create_task("agent", "pay").unwrap();
    ledger
        .record(&task.id, &request("card", ApprovalKind::Card))
        .unwrap();
    let restarted = Hub::new(ledger, vec![]).unwrap();
    assert_eq!(
        restarted.task(&task.id).await.unwrap().state,
        TaskState::Failed
    );
    let approvals = restarted.approvals(false).await.unwrap();
    assert_eq!(
        approvals.into_iter().map(|a| a.state).collect::<Vec<_>>(),
        [ApprovalState::Closed]
    );
}

struct Deferred(mpsc::Sender<EventSink>);

#[async_trait]
impl Provider for Deferred {
    fn id(&self) -> &str {
        "deferred"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Poll,
            transport: Transport::Local,
            wakeable: true,
            files: false,
            approvals: true,
        }
    }

    async fn send(&self, _: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        self.0.try_send(sink).map_err(|_| ProviderError::SinkClosed)
    }
}

#[tokio::test(start_paused = true)]
async fn wait_keeps_waiting_while_an_approval_is_pending() {
    let (tx, mut rx) = mpsc::channel(1);
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let hub = Hub::new(ledger, vec![Arc::new(Deferred(tx))]).unwrap();
    let task = hub.submit("deferred", "book").await.unwrap();
    let sink = timeout(Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    sink.emit(request("choice", ApprovalKind::Choice)).unwrap();

    let duration = Duration::from_secs(30);
    let started = Instant::now();
    let waiting = hub.wait(&task.id, duration).await.unwrap();
    assert_eq!(started.elapsed(), duration);
    assert_eq!(waiting.state, TaskState::InputRequired);
    assert_eq!(hub.approvals(true).await.unwrap().len(), 1);

    sink.emit(resolved("choice", ApprovalOutcome::Answered))
        .unwrap();
    sink.emit(ProviderEvent::Reply("booked".into())).unwrap();
    let done = hub.wait(&task.id, duration).await.unwrap();
    assert_eq!(done.state, TaskState::Completed);
    assert!(hub.approvals(true).await.unwrap().is_empty());
    assert_eq!(
        hub.approvals(false).await.unwrap()[0].state,
        ApprovalState::Answered
    );
}
