use std::collections::BTreeMap;

use rusqlite::{TransactionBehavior, params};

use super::Ledger;
use crate::Result;
use crate::inbox::DEFAULT_EXPIRE_SECS;

impl Ledger {
    pub(crate) fn with_pickup_limits(mut self, limits: BTreeMap<String, u32>) -> Result<Self> {
        self.pickup_limits = limits;
        // Earlier v3 builds discarded the deadline when returning a task to the queue.
        let tx = self
            .conn
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let missing = tx
            .prepare(
                "SELECT id, agent, updated_ms FROM tasks JOIN inbox ON id=task_id
                 WHERE state='submitted' AND claims>0 AND deadline IS NULL",
            )?
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, agent, since) in missing {
            tx.execute(
                "UPDATE inbox SET deadline=?2 WHERE task_id=?1",
                params![id, deadline(&self.pickup_limits, &agent, since)],
            )?;
        }
        tx.commit()?;
        Ok(self)
    }
}

pub(super) fn deadline(limits: &BTreeMap<String, u32>, agent: &str, since: i64) -> i64 {
    let seconds = limits.get(agent).copied().unwrap_or(DEFAULT_EXPIRE_SECS);
    since.saturating_add(i64::from(seconds) * 1000)
}
