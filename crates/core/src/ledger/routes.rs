//! Kill-switch state: which agent transports a block signal turned off.

use rusqlite::{Connection, OptionalExtension, params};
use std::sync::Mutex;

use super::{Ledger, now_ms};
use crate::Result;
use crate::model::{BlockSource, RouteBlock, Transport};

// Ledger and fallback blocks share confirmation IDs, even across a same-ms re-enable.
pub(crate) fn block_ms() -> i64 {
    static LAST: Mutex<i64> = Mutex::new(0);
    let mut last = LAST.lock().unwrap_or_else(|err| err.into_inner());
    *last = now_ms().max(*last + 1);
    *last
}

impl Ledger {
    pub fn route_block(&self, agent: &str, transport: Transport) -> Result<Option<RouteBlock>> {
        stored_block(&self.lock(), agent, transport)
    }

    pub fn disable_route(&self, agent: &str, transport: Transport, reason: &str) -> Result<()> {
        self.lock().execute(
            "INSERT INTO routes (agent, transport, enabled, reason, changed_ms)
             SELECT ?1, ?2, 0, ?3, ?4
             WHERE NOT EXISTS (
                SELECT 1 FROM routes WHERE agent = ?1 AND transport = ?2 AND enabled = 0
             )
             ON CONFLICT (agent, transport) DO UPDATE SET
                enabled = 0, reason = excluded.reason,
                changed_ms = MAX(routes.changed_ms + 1, excluded.changed_ms)",
            params![agent, transport, reason, block_ms()],
        )?;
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
) -> Result<Option<RouteBlock>> {
    Ok(conn
        .query_row(
            "SELECT reason, changed_ms FROM routes
             WHERE agent = ?1 AND transport = ?2 AND enabled = 0",
            params![agent, transport],
            |row| {
                Ok(RouteBlock {
                    reason: row.get(0)?,
                    changed_ms: row.get(1)?,
                    source: BlockSource::Ledger,
                })
            },
        )
        .optional()?)
}
