use std::sync::{Arc, TryLockError, mpsc};
use std::time::Duration;

use rusqlite::{Connection, TransactionBehavior};
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::hub::Hub;
use crate::ledger::Ledger;
use crate::model::{Capabilities, Delivery, Transport};
use crate::provider::{EventSink, OutboundTask, Provider, ProviderError};

struct Idle;

#[async_trait::async_trait]
impl Provider for Idle {
    fn id(&self) -> &str {
        "idle"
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

    async fn send(&self, _: OutboundTask, _: EventSink) -> Result<(), ProviderError> {
        Ok(())
    }
}

#[tokio::test]
async fn no_block_can_land_between_the_submit_check_and_the_insert() {
    // Only ends a test that hangs.
    let bound = Duration::from_secs(60);
    let dir = tempfile::tempdir().unwrap();
    let path = crate::ledger_path(dir.path());
    let ledger = Ledger::open(&path).unwrap();
    let (inserting, reached) = oneshot::channel();
    let mut inserting = Some(inserting);
    let (release, gate) = mpsc::channel();
    // SQLite calls this from inside the insert, after the submit has passed its block check.
    ledger
        .lock()
        .busy_handler(Some(move |_| {
            inserting.take().is_some_and(|tx| tx.send(()).is_ok())
                && gate.recv_timeout(bound).is_ok()
        }))
        .unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![Arc::new(Idle)]).unwrap());
    let mut other = Connection::open(&path).unwrap();
    let tx = other
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let submit = tokio::spawn({
        let hub = Arc::clone(&hub);
        async move { hub.submit("idle", "x").await }
    });
    timeout(bound, reached).await.unwrap().unwrap();
    let held = matches!(
        hub.unrecorded_blocks.try_lock(),
        Err(TryLockError::WouldBlock)
    );
    tx.rollback().unwrap();
    release.send(()).unwrap();
    timeout(bound, submit).await.unwrap().unwrap().unwrap();
    assert!(
        held,
        "a block could be added while the task was being accepted"
    );
}
