//! The caller's own key for a request, so that asking again never makes a second task.

use rusqlite::{Connection, OptionalExtension, params};

use super::{Ledger, load_current};
use crate::model::{AskOptions, Task};
use crate::{Error, Result};

/// Only adds: existing rows stay as they are, without a key.
pub(super) const SCHEMA: &str = "
ALTER TABLE tasks ADD COLUMN idempotency_key TEXT;
CREATE UNIQUE INDEX tasks_idempotency ON tasks(agent, idempotency_key)
    WHERE idempotency_key IS NOT NULL;
";

const MAX_CHARS: usize = 128;

/// Visible ASCII only, so equal-looking keys are equal.
pub(crate) fn check(key: &str) -> Result<()> {
    if (1..=MAX_CHARS).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic()) {
        return Ok(());
    }
    Err(Error::InvalidIdempotencyKey)
}

/// The agent's task with this key; an error when it was made for another prompt, room or source.
/// `None` also when the request has no key.
pub(super) fn find(
    conn: &Connection,
    agent: &str,
    prompt: &str,
    options: AskOptions<'_>,
) -> Result<Option<Task>> {
    let Some(key) = options.idempotency_key else {
        return Ok(None);
    };
    let id: Option<String> = conn
        .query_row(
            "SELECT id FROM tasks WHERE agent = ?1 AND idempotency_key = ?2",
            params![agent, key],
            |row| row.get(0),
        )
        .optional()?;
    let Some(id) = id else { return Ok(None) };
    let Some(task) = load_current(conn, &id)? else {
        return Ok(None);
    };
    let differs = if task.prompt != prompt {
        "prompt"
    } else if task.room.as_ref().map(|room| room.id.as_str()) != options.room_id {
        "room"
    } else if task.source.as_ref().map(|source| source.id.as_str()) != options.source_task_id {
        "source"
    } else {
        return Ok(Some(task));
    };
    Err(Error::IdempotencyKeyReused {
        agent: agent.to_owned(),
        task_id: id,
        differs,
    })
}

pub(super) fn assign(conn: &Connection, task_id: &str, key: &str) -> Result<()> {
    conn.execute(
        "UPDATE tasks SET idempotency_key = ?2 WHERE id = ?1",
        params![task_id, key],
    )?;
    Ok(())
}

impl Ledger {
    pub(crate) fn keyed_task(
        &self,
        agent: &str,
        prompt: &str,
        options: AskOptions<'_>,
    ) -> Result<Option<Task>> {
        find(&*self.standalone()?, agent, prompt, options)
    }
}
