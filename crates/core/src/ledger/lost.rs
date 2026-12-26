//! What the ledger could not take: events, whose run must not go on without them, and failures
//! of tasks that were never sent.
//!
//! A lost event may have been the reason to stop, so its run never passes a reply on again.
//! Every write of an event goes through [`Ledger::recording`], which notes a lost one before it
//! lets go of the connection. [`Ledger::hand_over`] looks here while it holds the connection,
//! so none fits between.
//!
//! An event that never got as far as a write is noted without the connection: when the queue
//! is full, when its sender gave up waiting, or when the recorder died. That is early enough.
//! What its agent reports afterwards is queued after the note, so the note is there before the
//! reply is stored, and only a stored reply is passed on. A reply that was queued before is
//! stored first, and after it the lost event would only have been logged: such a note comes
//! too late to matter, or ends a run that could have gone on.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, ErrorCode, Transaction, TransactionBehavior, params};

use super::{Ledger, load_task, now_ms};
use crate::model::TaskState;
use crate::provider::ProviderEvent;
use crate::run::RunStop;
use crate::{Error, Result};

/// By the id of a task, or of a run that could not go on: why the task was not sent, if its
/// failure still has to be stored. Lock order: the connection, then this.
#[derive(Default)]
pub(super) struct Lost(Mutex<BTreeMap<String, Option<String>>>);

impl Lost {
    fn ids(&self) -> MutexGuard<'_, BTreeMap<String, Option<String>>> {
        self.0.lock().unwrap_or_else(|err| err.into_inner())
    }
}

/// Whether an event of this task can still change something. When in doubt, it can.
pub(super) fn is_open(conn: &Connection, task_id: &str) -> bool {
    load_task(conn, task_id).map_or(true, |task| {
        task.is_some_and(|task| !task.state.is_terminal())
    })
}

impl Ledger {
    /// From here on the run with this id, or the run of the task with this id, makes no
    /// further task. [`Ledger::settle_lost`] stores that.
    pub(crate) fn lose(&self, id: &str) {
        self.lost.ids().entry(id.to_owned()).or_default();
    }

    /// Makes one write in a transaction of its own. When it fails or panics, `loses` names the
    /// task that lost an event by it, going by what is stored then.
    pub(super) fn recording<T>(
        &self,
        conn: &Connection,
        loses: impl FnOnce(&Connection) -> Option<String>,
        write: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let done = catch_unwind(AssertUnwindSafe(|| {
            // Taking the write lock first waits for another connection's write. Only a read
            // that turned into a write would be refused instead.
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let written = write(&tx)?;
            tx.commit()?;
            Ok(written)
        }));
        if !matches!(done, Ok(Ok(_)))
            && let Some(id) = loses(conn)
        {
            self.lose(&id);
        }
        done.unwrap_or_else(|panic| resume_unwind(panic))
    }

    /// Fails a task that certainly was not sent. If that cannot be stored,
    /// [`Ledger::settle_lost`] tries again. One that its agent fetched meanwhile goes on.
    pub(crate) fn fail_unsent(&self, task_id: &str, reason: &str) -> Result<()> {
        let conn = self.lock();
        let loses = |conn: &Connection| is_open(conn, task_id).then(|| task_id.to_owned());
        let failed = self.recording(&conn, loses, |tx| {
            if let Some(task) = load_task(tx, task_id)?
                && task.state == TaskState::Submitted
            {
                let failure = ProviderEvent::Failed(reason.to_owned());
                Self::append(tx, task, &failure, now_ms())?;
            }
            Ok(())
        });
        if failed.is_err() {
            let reason = Some(reason.to_owned());
            self.lost.ids().insert(task_id.to_owned(), reason);
        }
        failed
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

    /// Stores what is noted here, each on its own: what fails stays for the next try and keeps
    /// nothing else back. Reports whether something was stored, and the first error. A restart
    /// settles all of it anyway.
    pub(crate) fn settle_lost(&self) -> (bool, Result<()>) {
        let noted = self.lost.ids().clone();
        let (mut stored, mut first) = (false, Ok(()));
        for (id, unsent) in noted {
            let failed = unsent
                .as_ref()
                .map_or(Ok(()), |why| self.fail_unsent(&id, why));
            stored |= unsent.is_some() && failed.is_ok();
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
        let ended = self.lock().execute(
            "UPDATE runs SET stop = ?2 WHERE stop IS NULL
                 AND id IN (?1, (SELECT run_id FROM tasks WHERE id = ?1))",
            params![id, RunStop::Unknown],
        )?;
        Ok(ended > 0)
    }
}

pub(super) fn is_busy(err: &Error) -> bool {
    matches!(err, Error::Ledger(err) if err.sqlite_error_code() == Some(ErrorCode::DatabaseBusy))
}

#[cfg(test)]
mod tests;
