//! Events that could not be stored, and the runs that must not go on without them.
//!
//! A lost event may have been the reason to stop, so its run never passes a reply on again. A
//! write that fails is noted here before it lets go of the connection, and
//! [`Ledger::hand_over`] looks here while it holds the connection. No hand-over fits between.

use std::collections::BTreeSet;
use std::sync::Mutex;

use rusqlite::{Connection, TransactionBehavior, params};

use super::Ledger;
use crate::Result;
use crate::run::RunStop;

/// Lock order: the connection, then this.
#[derive(Default)]
pub(super) struct Lost(Mutex<Ids>);

#[derive(Default)]
struct Ids {
    /// Tasks with an event in the write that goes on now.
    storing: Vec<String>,
    /// Tasks that lost an event, and runs that could not go on, until their run is ended.
    lost: BTreeSet<String>,
}

impl Lost {
    fn ids(&self) -> std::sync::MutexGuard<'_, Ids> {
        self.0.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Call with the connection locked, before the transaction begins.
    pub(super) fn storing(&self) -> Storing<'_> {
        self.ids().storing.clear();
        Storing(self)
    }

    /// The write that goes on now has an event of this task.
    pub(super) fn event_of(&self, task_id: &str) {
        self.ids().storing.push(task_id.to_owned());
    }
}

/// Counts the events of a write as lost unless it says that they are stored: also after a
/// panic, and when the transaction could not begin or commit.
pub(super) struct Storing<'a>(&'a Lost);

impl Storing<'_> {
    pub(super) fn stored(self) {
        self.0.ids().storing.clear();
    }
}

impl Drop for Storing<'_> {
    fn drop(&mut self) {
        let mut ids = self.0.ids();
        let failed = std::mem::take(&mut ids.storing);
        ids.lost.extend(failed);
    }
}

impl Ledger {
    /// From here on the run with this id, or the run of the task with this id, makes no
    /// further task. [`Ledger::end_lost_runs`] stores that.
    pub(crate) fn lose(&self, id: &str) {
        self.lost.ids().lost.insert(id.to_owned());
    }

    pub(super) fn is_lost(&self, conn: &Connection, run_id: &str) -> Result<bool> {
        let ids = self.lost.ids();
        if ids.lost.contains(run_id) {
            return Ok(true);
        }
        let mut tasks = conn.prepare_cached("SELECT id FROM tasks WHERE run_id = ?1")?;
        let mut rows = tasks.query([run_id])?;
        while let Some(row) = rows.next()? {
            if ids.lost.contains(&row.get::<_, String>(0)?) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Ends every run that lost an event and reports whether there was one. On an error they
    /// all stay noted for the next try. A restart ends every run anyway.
    pub(crate) fn end_lost_runs(&self) -> Result<bool> {
        let mut conn = self.lock();
        let ids = self.lost.ids().lost.clone();
        if ids.is_empty() {
            return Ok(false);
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut ended = 0;
        for id in &ids {
            ended += tx.execute(
                "UPDATE runs SET stop = ?2 WHERE stop IS NULL
                     AND id IN (?1, (SELECT run_id FROM tasks WHERE id = ?1))",
                params![id, RunStop::Unknown],
            )?;
        }
        tx.commit()?;
        self.lost.ids().lost.retain(|id| !ids.contains(id));
        Ok(ended > 0)
    }
}

#[cfg(test)]
mod tests;
