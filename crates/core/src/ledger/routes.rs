//! Kill-switch state: which agent transports a block signal turned off.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::sync::Mutex;

use super::{Ledger, now_ms};
use crate::Result;
use crate::model::{BlockSource, RouteBlock, Transport};

// Ledger and fallback blocks share confirmation IDs, even across a same-ms re-enable.
fn block_ms(after: i64) -> i64 {
    static LAST: Mutex<i64> = Mutex::new(0);
    let mut last = LAST.lock().unwrap_or_else(|err| err.into_inner());
    *last = now_ms().max(*last + 1).max(after.saturating_add(1));
    *last
}

mod reasons;
use reasons::Reasons;
pub(crate) use reasons::display_text;

#[derive(Clone)]
pub(crate) struct PendingBlock {
    reasons: Reasons,
    pub changed_ms: i64,
    // Only this exact disk version is covered by a confirmation of the memory view.
    pub covered: Option<i64>,
}

impl PendingBlock {
    pub fn signal(previous: Option<&Self>, reason: &str) -> Self {
        let Some(previous) = previous else {
            return Self {
                reasons: Reasons::single(reason),
                changed_ms: block_ms(0),
                covered: None,
            };
        };
        let mut next = previous.clone();
        if next.reasons.insert(reason) {
            next.changed_ms = block_ms(previous.changed_ms);
        }
        next
    }

    pub fn include(&mut self, mut stored: Self) {
        if self.covered == Some(stored.changed_ms) {
            return;
        }
        self.covered = Some(stored.changed_ms);
        self.changed_ms = if stored.reasons.extend(&self.reasons) {
            block_ms(stored.changed_ms.max(self.changed_ms))
        } else {
            stored.changed_ms
        };
        self.reasons = stored.reasons;
    }

    pub fn render(&self, source: BlockSource) -> RouteBlock {
        RouteBlock {
            reason: self.reasons.render(),
            changed_ms: self.changed_ms,
            source,
        }
    }
}

impl Ledger {
    pub fn route_block(&self, agent: &str, transport: Transport) -> Result<Option<RouteBlock>> {
        Ok(self
            .pending_block(agent, transport)?
            .map(|block| block.render(BlockSource::Ledger)))
    }

    pub(crate) fn pending_block(
        &self,
        agent: &str,
        transport: Transport,
    ) -> Result<Option<PendingBlock>> {
        stored_block(&self.lock(), agent, transport)
    }

    pub fn disable_route(&self, agent: &str, transport: Transport, reason: &str) -> Result<()> {
        self.persist_block(agent, transport, &mut PendingBlock::signal(None, reason))
    }

    pub(crate) fn persist_block(
        &self,
        agent: &str,
        transport: Transport,
        pending: &mut PendingBlock,
    ) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(stored) = stored_block(&tx, agent, transport)? {
            pending.include(stored);
        }
        tx.execute(
            "INSERT INTO routes (agent, transport, enabled, reason, changed_ms)
             VALUES (?1, ?2, 0, ?3, ?4)
             ON CONFLICT (agent, transport) DO UPDATE SET
                enabled = 0, reason = excluded.reason,
                changed_ms = CASE WHEN routes.enabled = 1
                    THEN MAX(routes.changed_ms + 1, excluded.changed_ms)
                    ELSE excluded.changed_ms END",
            params![
                agent,
                transport,
                serde_json::to_string(&pending.reasons).map_err(std::io::Error::other)?,
                pending.changed_ms
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Re-enables the route only if it is still the block the person confirmed,
    /// identified by its `changed_ms`. Returns whether it was re-enabled.
    pub fn enable_route(&self, agent: &str, transport: Transport, changed_ms: i64) -> Result<bool> {
        let updated = self.lock().execute(
            "UPDATE routes SET enabled = 1, changed_ms = MAX(changed_ms, ?4)
             WHERE agent = ?1 AND transport = ?2 AND enabled = 0 AND changed_ms = ?3",
            params![agent, transport, changed_ms, now_ms()],
        )?;
        Ok(updated == 1)
    }
}

pub(super) fn stored_block(
    conn: &Connection,
    agent: &str,
    transport: Transport,
) -> Result<Option<PendingBlock>> {
    Ok(conn
        .query_row(
            "SELECT reason, changed_ms FROM routes
             WHERE agent = ?1 AND transport = ?2 AND enabled = 0",
            params![agent, transport],
            |row| {
                Ok(PendingBlock {
                    reasons: Reasons::decode(&row.get::<_, String>(0)?),
                    changed_ms: row.get(1)?,
                    covered: None,
                })
            },
        )
        .optional()?)
}
