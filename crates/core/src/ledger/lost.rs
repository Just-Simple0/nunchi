//! Stops and steps the ledger could not confirm, lost adapter events, and unsent tasks.
//!
//! An adapter reports an event once. A lost one may have been the reason to stop, so its run
//! never passes a reply on again. [`Ledger::recording`] notes it before it lets go of the
//! connection, and [`Ledger::hand_over`] looks here while it holds the connection, so none
//! fits between.
//!
//! An event that never got as far as a write is noted without the connection: when the queue
//! is full, when its sender gave up waiting, or when the recorder died. That is early enough.
//! What the same sink reports afterwards is queued after the note, so the note is there before
//! the reply is stored, and only a stored reply is passed on. A reply that was queued before is
//! stored first, and after it the lost event would only have been logged: such a note comes
//! too late to matter, or ends a run that could have gone on. Two clones of a sink have no
//! order between them, so either one may count as the first.
//!
//! The inbox never records an approval or a choice. A failure before COMMIT rolls back
//! the whole request. A COMMIT error may leave a stored reply, so the ledger decides
//! what to pass on. The agent can repeat a keyed request with the same key. An expiry
//! that was not stored keeps its deadline and is retried by the next request or sweep.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, ErrorCode, TransactionBehavior, params};
use tokio::sync::Notify;

use super::{Ledger, inbox, load_task, now_ms};
use crate::model::TaskState;
use crate::provider::ProviderEvent;
use crate::run::RunStop;
use crate::{Error, Result};

#[derive(Default)]
pub(super) struct Lost {
    /// By the id of a task, or of a run that could not go on: why the task was not sent, if
    /// its failure still has to be stored. Lock order: the connection, then this.
    ids: Mutex<BTreeMap<String, Option<String>>>,
    /// Told of every new one.
    noted: Notify,
    #[cfg(test)]
    panic_once: std::sync::atomic::AtomicBool,
}

impl Lost {
    fn ids(&self) -> MutexGuard<'_, BTreeMap<String, Option<String>>> {
        self.ids.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn note(&self, id: &str, unsent: Option<String>) {
        let mut ids = self.ids();
        let known = ids.contains_key(id);
        if !known || unsent.is_some() {
            ids.insert(id.to_owned(), unsent);
        }
        if !known {
            self.noted.notify_one();
        }
    }
}

/// Whether an event of this task can still change something: after its end they are only
/// logged. When in doubt, it can.
fn is_open(conn: &Connection, task_id: &str) -> bool {
    !conn.is_autocommit()
        || load_task(conn, task_id).map_or(true, |task| {
            task.is_some_and(|task| !task.state.is_terminal())
        })
}

impl Ledger {
    /// Keep the SQLite error intact for callers with their own retry protocol.
    pub(super) fn commit_transaction(&self, tx: rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
        #[cfg(test)]
        let fail = self
            .report_commit_failure
            .swap(false, std::sync::atomic::Ordering::SeqCst);
        tx.commit()?;
        #[cfg(test)]
        if fail {
            return Err(rusqlite::Error::InvalidQuery);
        }
        Ok(())
    }

    /// The transaction borrows the locked connection. Record an undelivered push before
    /// another caller can see its row. For an inbox, the row itself is the delivery.
    pub(super) fn commit(
        &self,
        tx: rusqlite::Transaction<'_>,
        changed: bool,
        made: Option<(&str, super::Route)>,
    ) -> Result<()> {
        self.commit_transaction(tx).map_err(|err| {
            if !changed {
                return Error::Ledger(err);
            }
            if let Some((id, (_, None, _))) = made {
                #[cfg(test)]
                assert!(matches!(
                    self.conn.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                ));
                self.lost.note(
                    id,
                    Some("not sent: could not confirm the ledger commit".into()),
                );
            }
            Error::Commit(err)
        })
    }

    /// From here on the run with this id, or the run of the task with this id, makes no
    /// further task. [`Ledger::settle_lost`] stores that.
    pub(crate) fn lose(&self, id: &str) {
        self.lost.note(id, None);
    }

    /// Returns once something was lost, also if that was before the call.
    pub(crate) async fn lost(&self) {
        self.lost.noted.notified().await;
    }

    /// Stores an event of this task in a transaction of its own. When that fails or panics,
    /// the event is lost. `unsent` is why the task was not sent, if the event says that.
    pub(super) fn recording<T>(
        &self,
        task_id: &str,
        unsent: Option<&str>,
        write: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let mut conn = self.lock();
        let done = catch_unwind(AssertUnwindSafe(|| {
            // Taking the write lock first waits for another connection's write. Only a read
            // that turned into a write would be refused instead.
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let written = write(&tx)?;
            tx.commit()?;
            Ok(written)
        }));
        if !matches!(done, Ok(Ok(_))) && is_open(&conn, task_id) {
            self.lost.note(task_id, unsent.map(str::to_owned));
        }
        done.unwrap_or_else(|panic| resume_unwind(panic))
    }

    /// Fails a task that certainly was not sent. If that cannot be stored,
    /// [`Ledger::settle_lost`] tries again. One that its agent has fetched meanwhile is left to
    /// the rules of the inbox.
    pub(crate) fn fail_unsent(&self, task_id: &str, reason: &str) -> Result<bool> {
        self.recording(task_id, Some(reason), |tx| {
            if let Some(task) = load_task(tx, task_id)?
                && task.state == TaskState::Submitted
                && !inbox::was_claimed(tx, task_id)?
            {
                let failure = ProviderEvent::Failed(reason.to_owned());
                Self::append(tx, task, &failure, now_ms())?;
                return Ok(true);
            }
            Ok(false)
        })
    }

    pub(super) fn is_lost(&self, conn: &Connection, run_id: &str) -> Result<bool> {
        let ids = self.lost.ids();
        if ids.is_empty() || ids.contains_key(run_id) {
            return Ok(!ids.is_empty());
        }
        let mut tasks = conn.prepare_cached("SELECT id FROM tasks WHERE run_id = ?1")?;
        let mut rows = tasks.query([run_id])?;
        while let Some(row) = rows.next()? {
            if ids.contains_key(&row.get::<_, String>(0)?) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[cfg(test)]
    pub(crate) fn panic_on_next_settlement(&self) {
        self.lost
            .panic_once
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Stores what is noted here, each on its own: what fails stays for the next try and keeps
    /// nothing else back. Reports whether something was stored, and the first error. A restart
    /// settles all of it anyway.
    pub(crate) fn settle_lost(&self) -> (bool, Result<()>) {
        let noted = self.lost.ids().clone();
        #[cfg(test)]
        if !noted.is_empty()
            && self
                .lost
                .panic_once
                .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            panic!("settlement interrupted");
        }
        let (mut stored, mut first) = (false, Ok(()));
        for (id, unsent) in noted {
            let failed = unsent
                .as_ref()
                .map_or(Ok(false), |why| self.fail_unsent(&id, why));
            stored |= matches!(failed, Ok(true));
            // Also when the failure was not stored: the run must not wait for that.
            let ended = self.end_lost(&id);
            stored |= matches!(ended, Ok(true));
            match failed.and(ended.map(drop)) {
                Ok(()) => {
                    let mut ids = self.lost.ids();
                    // Unless there is something new to store for it.
                    if ids.get(&id) == Some(&unsent) {
                        ids.remove(&id);
                    }
                }
                Err(err) => {
                    // Each of the others would wait as long for whoever holds the ledger.
                    let busy = is_busy(&err);
                    first = first.and(Err(err));
                    if busy {
                        break;
                    }
                }
            }
        }
        (stored, first)
    }

    fn end_lost(&self, id: &str) -> Result<bool> {
        // Even a zero-row update must not clear a note based on an uncommitted stop.
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ended = tx.execute(
            "UPDATE runs SET stop = ?2 WHERE stop IS NULL
                 AND id IN (?1, (SELECT run_id FROM tasks WHERE id = ?1))",
            params![id, RunStop::Unknown],
        )?;
        tx.commit()?;
        Ok(ended > 0)
    }
}

fn is_busy(err: &Error) -> bool {
    matches!(err, Error::Ledger(err) if err.sqlite_error_code() == Some(ErrorCode::DatabaseBusy))
}

#[cfg(test)]
mod tests;
