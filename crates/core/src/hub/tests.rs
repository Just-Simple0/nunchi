//! A failed inbox task wakes whoever waits for it, on a paused clock.

use std::path::Path;

use super::*;
use crate::inbox::Policy;
use crate::model::{Capabilities, Delivery, TaskState};

/// Longer than any wait here lasts unless nothing wakes it.
const LONG: Duration = Duration::from_secs(600);

struct Mailbox;

#[async_trait::async_trait]
impl Provider for Mailbox {
    fn id(&self) -> &str {
        "mailbox"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Inbound,
            transport: Transport::Local,
            wakeable: false,
            files: false,
            approvals: false,
        }
    }

    fn inbox(&self) -> Option<Policy> {
        Some(Policy {
            max_claims: 1,
            // The lease is over as soon as it starts.
            lease_secs: 0,
            expire_secs: 3600,
            max_reply_bytes: 1024,
            max_task_chars: None,
        })
    }

    async fn send(&self, _: OutboundTask, _: EventSink) -> Result<(), ProviderError> {
        unreachable!("an inbox task is picked up, not sent")
    }
}

/// A hub with one task whose only lease has run out, which nobody has noticed yet.
async fn overdue() -> (Hub, String) {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let hub = Hub::new(ledger, vec![Arc::new(Mailbox)]).unwrap();
    let id = hub.submit("mailbox", "x").await.unwrap().id;
    let claim = hub.inbox("mailbox".into(), Action::Claim(id.clone())).await;
    assert!(matches!(claim, Ok(Outcome::Claimed { claims: 1, .. })));
    assert_eq!(hub.task(&id).await.unwrap().state, TaskState::Working);
    (hub, id)
}

#[tokio::test(start_paused = true)]
async fn the_sweep_that_fails_a_task_wakes_its_waiter() {
    let (hub, id) = overdue().await;
    let start = Instant::now();
    let task = tokio::select! {
        task = hub.wait(&id, LONG) => task.unwrap(),
        () = hub.sweep_inboxes() => unreachable!("the hub is open"),
    };
    assert_eq!(task.state, TaskState::Failed);
    assert!(start.elapsed() < LONG, "only the deadline ended the wait");
}

#[tokio::test(start_paused = true)]
async fn an_inbox_request_that_fails_a_task_wakes_its_waiter() {
    let (hub, id) = overdue().await;
    let start = Instant::now();
    let request = async {
        // This moment passes only once the waiter is waiting.
        tokio::time::sleep(Duration::from_millis(1)).await;
        hub.inbox("mailbox".into(), Action::Count).await.unwrap();
    };
    let (task, ()) = tokio::join!(hub.wait(&id, LONG), request);
    assert_eq!(task.unwrap().state, TaskState::Failed);
    assert!(start.elapsed() < LONG, "only the deadline ended the wait");
}
