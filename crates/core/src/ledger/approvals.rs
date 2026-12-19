//! Approval requests an agent raised for a task; the user answers them in the agent's app.

use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::Ledger;
use crate::Result;
use crate::model::{Approval, ApprovalOutcome, ApprovalState, Task};
use crate::provider::ApprovalRequest;

const COLUMNS: &str =
    "id, task_id, agent, key, kind, question, options, state, created_ms, updated_ms";

impl Ledger {
    /// Pending approvals, or every approval when `pending_only` is false, oldest first.
    pub fn approvals(&self, pending_only: bool) -> Result<Vec<Approval>> {
        let state = pending_only.then_some(ApprovalState::Pending);
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM approvals WHERE ?1 IS NULL OR state = ?1
             ORDER BY created_ms, id"
        ))?;
        let approvals = stmt
            .query_map([state], approval_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(approvals)
    }
}

/// Records the request as pending for `task`, replacing an earlier one with the same key.
pub(super) fn upsert(
    conn: &Connection,
    task: &Task,
    request: &ApprovalRequest,
    now: i64,
) -> Result<()> {
    let options = serde_json::to_string(&request.options).expect("strings serialize to JSON");
    conn.execute(
        &format!(
            "INSERT INTO approvals ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
             ON CONFLICT (agent, key) DO UPDATE SET
                task_id = excluded.task_id, kind = excluded.kind, question = excluded.question,
                options = excluded.options, state = excluded.state, updated_ms = excluded.updated_ms"
        ),
        params![
            uuid::Uuid::now_v7().to_string(),
            task.id,
            task.agent,
            request.key,
            request.kind,
            request.question,
            options,
            ApprovalState::Pending,
            now
        ],
    )?;
    Ok(())
}

/// Closes the agent's request `key` and reports whether `task` waited on it
/// and has no pending approval left.
pub(super) fn resolve(
    conn: &Connection,
    task: &Task,
    key: &str,
    outcome: ApprovalOutcome,
    now: i64,
) -> Result<bool> {
    let owner: Option<String> = conn
        .query_row(
            "UPDATE approvals SET state = ?3, updated_ms = ?4
             WHERE agent = ?1 AND key = ?2 RETURNING task_id",
            params![task.agent, key, ApprovalState::from(outcome), now],
            |row| row.get(0),
        )
        .optional()?;
    if owner.as_deref() != Some(task.id.as_str()) {
        return Ok(false);
    }
    let pending: i64 = conn.query_row(
        "SELECT COUNT(*) FROM approvals WHERE task_id = ?1 AND state = ?2",
        params![task.id, ApprovalState::Pending],
        |row| row.get(0),
    )?;
    Ok(pending == 0)
}

fn approval_from_row(row: &Row<'_>) -> rusqlite::Result<Approval> {
    let options = row.get_ref(6)?.as_str()?;
    Ok(Approval {
        id: row.get(0)?,
        task_id: row.get(1)?,
        agent: row.get(2)?,
        key: row.get(3)?,
        kind: row.get(4)?,
        question: row.get(5)?,
        options: serde_json::from_str(options)
            .map_err(|err| rusqlite::Error::FromSqlConversionFailure(6, Type::Text, err.into()))?,
        state: row.get(7)?,
        created_ms: row.get(8)?,
        updated_ms: row.get(9)?,
    })
}
