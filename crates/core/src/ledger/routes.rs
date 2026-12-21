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

const MAX_REASON_BYTES: usize = 512;

fn summary(text: &str) -> (&str, u64) {
    if let Some((visible, count)) = text.rsplit_once("; (+")
        && let Some(count) = count.strip_suffix(" more)").and_then(|n| n.parse().ok())
    {
        return (visible, count);
    }
    (text, 0)
}

fn combine(older: &str, newer: &str) -> String {
    let (visible, mut omitted) = summary(older);
    let (extra, overflow) = summary(newer);
    let mut reasons: Vec<_> = visible.split("; ").filter(|s| !s.is_empty()).collect();
    for reason in extra.split("; ").filter(|s| !s.is_empty()) {
        if reasons.contains(&reason) {
            continue;
        }
        if omitted == 0 {
            reasons.push(reason);
        } else {
            omitted = omitted.saturating_add(1);
        }
    }
    omitted = omitted.saturating_add(overflow);
    loop {
        let marker = if omitted == 0 {
            String::new()
        } else {
            format!("; (+{omitted} more)")
        };
        let mut text = reasons.join("; ");
        let limit = MAX_REASON_BYTES - marker.len();
        if text.len() <= limit || reasons.len() <= 1 {
            if text.len() > limit {
                let mut end = limit - '…'.len_utf8();
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
                text.push('…');
            }
            text.push_str(&marker);
            return text;
        }
        reasons.pop();
        omitted = omitted.saturating_add(1);
    }
}

/// The durable version included in the in-memory view is the only one that
/// confirming this view may clear. An unrelated disk block stays in force.
#[derive(Clone)]
pub(crate) struct PendingBlock {
    pub block: RouteBlock,
    pub covered: Option<i64>,
}

impl PendingBlock {
    pub fn signal(previous: Option<&Self>, reason: &str) -> Self {
        let mut next = previous.cloned().unwrap_or_else(|| Self {
            block: RouteBlock {
                reason: String::new(),
                changed_ms: 0,
                source: BlockSource::Memory,
            },
            covered: None,
        });
        // A provider signal is one item, never an already formatted list or count.
        let signal = reason.replace("; ", "； ");
        let combined = combine(&next.block.reason, &signal);
        if combined != next.block.reason || previous.is_none() {
            next.block.changed_ms = block_ms(next.block.changed_ms);
            next.block.reason = combined;
        }
        next
    }

    pub(crate) fn include(&mut self, stored: RouteBlock) {
        if self.covered == Some(stored.changed_ms) {
            return;
        }
        let combined = combine(&stored.reason, &self.block.reason);
        self.block.changed_ms = if combined == stored.reason {
            stored.changed_ms
        } else {
            block_ms(stored.changed_ms.max(self.block.changed_ms))
        };
        self.block.reason = combined;
        self.covered = Some(stored.changed_ms);
    }
}

impl Ledger {
    pub fn route_block(&self, agent: &str, transport: Transport) -> Result<Option<RouteBlock>> {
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
                pending.block.reason,
                pending.block.changed_ms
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
