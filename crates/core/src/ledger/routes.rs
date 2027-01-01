//! Kill-switch state: which agent transports a block signal turned off.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{Ledger, now_ms};
use crate::Result;
use crate::model::{BlockSource, RouteBlock, Transport};

fn block_ms(after: i64) -> i64 {
    now_ms().max(after.saturating_add(1))
}

mod markers;
mod reasons;
#[cfg(test)]
mod tests;
pub(crate) use markers::Markers;
use reasons::Reasons;
pub(crate) use reasons::display_text;

#[derive(Clone)]
pub(crate) struct PendingBlock {
    reasons: Reasons,
    pub changed_ms: i64,
    // Only this exact disk version is covered by a confirmation of the memory view.
    pub covered: Option<i64>,
    /// Whether a marker file holds exactly this block.
    pub marked: bool,
}

pub(crate) struct BlockSignal<'a> {
    pub memory: Option<&'a PendingBlock>,
    pub cleared_ms: i64,
    /// `None` retries the block in `memory` as it is.
    pub reason: Option<&'a str>,
}

enum StoredRoute {
    Enabled(i64),
    Disabled(PendingBlock),
}

impl BlockSignal<'_> {
    fn resolve(&self, stored: Option<StoredRoute>) -> PendingBlock {
        let mut floor = self.cleared_ms;
        let mut block = self.memory.cloned();
        let mut changed = false;
        match stored {
            Some(StoredRoute::Enabled(ms)) => {
                floor = floor.max(ms);
                if let Some(memory) = &mut block {
                    memory.covered = None;
                }
            }
            Some(StoredRoute::Disabled(mut disk)) => {
                disk.covered = Some(disk.changed_ms);
                if let Some(memory) = &mut block {
                    if memory.covered != disk.covered {
                        floor = floor.max(disk.changed_ms);
                        changed = memory.reasons.extend(&disk.reasons);
                        memory.covered = disk.covered;
                    }
                } else {
                    block = Some(disk);
                }
            }
            None => {}
        }
        let mut block = block.unwrap_or_else(|| PendingBlock {
            reasons: Reasons::empty(),
            changed_ms: 0,
            covered: None,
            marked: false,
        });
        let added = self
            .reason
            .is_some_and(|reason| block.reasons.insert(reason));
        if added || changed || block.changed_ms <= floor {
            block.changed_ms = block_ms(floor.max(block.changed_ms));
        }
        block
    }

    pub fn fallback(&self, ledger: &Ledger, agent: &str, transport: Transport) -> PendingBlock {
        // BEGIN IMMEDIATE can fail even when the previous version is readable.
        match ledger
            .standalone()
            .and_then(|conn| stored_route(&conn, agent, transport))
        {
            Ok(row) => self.resolve(row),
            Err(err) => {
                tracing::error!(%agent, %transport, %err, "could not read previous route version");
                self.resolve(None)
            }
        }
    }
}

impl PendingBlock {
    pub fn matches(&self, transport: Transport, changed_ms: i64, confirm: &str) -> bool {
        self.changed_ms == changed_ms
            && self
                .reasons
                .confirmation(transport, self.reasons.render().1)
                == confirm
    }

    pub fn reason(&self) -> crate::text::ExternalText {
        self.reasons.render().0.into()
    }

    /// How this block shows while the ledger does not have it.
    pub fn unrecorded(&self, transport: Transport) -> RouteBlock {
        let source = if self.marked {
            BlockSource::Marker
        } else {
            BlockSource::Memory
        };
        self.render(source, transport)
    }

    fn render(&self, source: BlockSource, transport: Transport) -> RouteBlock {
        let (reason, omitted) = self.reasons.render();
        RouteBlock {
            reason: reason.into(),
            changed_ms: self.changed_ms,
            confirm: Some(self.reasons.confirmation(transport, omitted)),
            source,
        }
    }
}

impl Ledger {
    pub fn route_block(&self, agent: &str, transport: Transport) -> Result<Option<RouteBlock>> {
        Ok(self
            .pending_block(agent, transport)?
            .map(|block| block.render(BlockSource::Ledger, transport)))
    }

    pub(crate) fn pending_block(
        &self,
        agent: &str,
        transport: Transport,
    ) -> Result<Option<PendingBlock>> {
        stored_block(&*self.standalone()?, agent, transport)
    }

    pub fn disable_route(&self, agent: &str, transport: Transport, reason: &str) -> Result<()> {
        let signal = BlockSignal {
            memory: None,
            cleared_ms: 0,
            reason: Some(reason),
        };
        self.persist_block(agent, transport, &signal)
    }

    pub(crate) fn persist_block(
        &self,
        agent: &str,
        transport: Transport,
        signal: &BlockSignal<'_>,
    ) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let pending = signal.resolve(stored_route(&tx, agent, transport)?);
        tx.execute(
            "INSERT INTO routes (agent, transport, enabled, reason, changed_ms)
             VALUES (?1, ?2, 0, ?3, ?4)
             ON CONFLICT (agent, transport) DO UPDATE SET
                enabled = 0, reason = excluded.reason, changed_ms = excluded.changed_ms",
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

    pub(crate) fn enable_confirmed(
        &self,
        agent: &str,
        transport: Transport,
        (disk_ms, confirmed_ms): (i64, i64),
    ) -> Result<bool> {
        let conn = self.standalone()?;
        enable_row(&conn, (agent, transport), (disk_ms, confirmed_ms))
    }

    /// Re-enable only the exact persisted block reviewed by the person.
    /// A running daemon must use Hub::enable_route to include in-memory blocks.
    pub fn enable_reviewed(
        &self,
        agent: &str,
        transport: Transport,
        (changed_ms, confirm): (i64, &str),
    ) -> Result<bool> {
        // Keep the identity check and update atomic even with another ledger writer.
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(block) = stored_block(&tx, agent, transport)? else {
            return Ok(false);
        };
        if !block.matches(transport, changed_ms, confirm) {
            return Ok(false);
        }
        let updated = enable_row(&tx, (agent, transport), (changed_ms, changed_ms))?;
        self.commit(tx, updated, None)?;
        Ok(updated)
    }
}

fn enable_row(
    conn: &Connection,
    (agent, transport): (&str, Transport),
    (disk_ms, confirmed_ms): (i64, i64),
) -> Result<bool> {
    let enabled_ms = block_ms(disk_ms.max(confirmed_ms));
    let updated = conn.execute(
        "UPDATE routes SET enabled = 1, changed_ms = ?4
         WHERE agent = ?1 AND transport = ?2 AND enabled = 0 AND changed_ms = ?3",
        params![agent, transport, disk_ms, enabled_ms],
    )?;
    Ok(updated == 1)
}

pub(super) fn stored_block(
    conn: &Connection,
    agent: &str,
    transport: Transport,
) -> Result<Option<PendingBlock>> {
    Ok(match stored_route(conn, agent, transport)? {
        Some(StoredRoute::Disabled(block)) => Some(block),
        Some(StoredRoute::Enabled(_)) | None => None,
    })
}

fn stored_route(
    conn: &Connection,
    agent: &str,
    transport: Transport,
) -> Result<Option<StoredRoute>> {
    Ok(conn
        .query_row(
            "SELECT reason, changed_ms, enabled FROM routes
             WHERE agent = ?1 AND transport = ?2",
            params![agent, transport],
            |row| {
                let changed_ms = row.get(1)?;
                if row.get::<_, bool>(2)? {
                    return Ok(StoredRoute::Enabled(changed_ms));
                }
                Ok(StoredRoute::Disabled(PendingBlock {
                    reasons: Reasons::decode(&row.get::<_, String>(0)?),
                    changed_ms,
                    covered: None,
                    marked: false,
                }))
            },
        )
        .optional()?)
}
