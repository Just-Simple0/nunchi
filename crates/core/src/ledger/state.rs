//! Per-agent key-value values adapters keep across restarts, such as polling cursors.

use rusqlite::{Connection, OptionalExtension, params};

use super::{Ledger, now_ms};
use crate::Result;

impl Ledger {
    pub fn provider_state(&self, agent: &str, key: &str) -> Result<Option<String>> {
        Ok(self
            .standalone()?
            .query_row(
                "SELECT value FROM provider_state WHERE agent = ?1 AND key = ?2",
                params![agent, key],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set_provider_state(&self, agent: &str, key: &str, value: &str) -> Result<()> {
        put(&*self.standalone()?, agent, key, value)
    }
}

pub(super) fn put(conn: &Connection, agent: &str, key: &str, value: &str) -> Result<()> {
    if agent == super::progress::OWNER {
        return Err(crate::Error::Config("reserved ledger namespace".into()));
    }
    conn.execute(
        "INSERT INTO provider_state (agent, key, value, updated_ms) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (agent, key) DO UPDATE SET
            value = excluded.value, updated_ms = excluded.updated_ms",
        params![agent, key, value, now_ms()],
    )?;
    Ok(())
}
