//! Approval requests an agent raised for a task; the user answers them in the agent's app.

use rusqlite::types::{Type, Value};
use rusqlite::{Connection, Row, params, params_from_iter};

use super::Ledger;
use crate::Result;
use crate::model::{Approval, ApprovalOutcome, ApprovalQuery, ApprovalState, Task};
use crate::provider::ApprovalRequest;

const COLUMNS: &str =
    "id, task_id, agent, key, kind, question, options, state, created_ms, updated_ms";

impl Ledger {
    /// Pending approvals, or every approval when `pending_only` is false, oldest first.
    pub fn approvals(&self, pending_only: bool) -> Result<Vec<Approval>> {
        self.approvals_matching(&ApprovalQuery {
            all: !pending_only,
            ..Default::default()
        })
    }

    pub fn approvals_matching(&self, query: &ApprovalQuery) -> Result<Vec<Approval>> {
        let (sql, args) = matching(query);
        let conn = self.lock();
        let mut stmt = conn.prepare(&sql)?;
        let approvals = stmt
            .query_map(params_from_iter(args), approval_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(approvals)
    }
}

/// The tasks that have not ended, found through `tasks_queue(agent, state)` one agent at a
/// time. Only they can have a pending approval, and the dashboard counts those every few
/// seconds, so that must not read every approval or task there ever was.
const OPEN_TASKS: &str = "
    WITH RECURSIVE owners(agent) AS (
        SELECT min(agent) FROM tasks
        UNION ALL
        SELECT (SELECT min(agent) FROM tasks WHERE agent > owners.agent)
        FROM owners WHERE owners.agent IS NOT NULL
    )
    SELECT tasks.id FROM owners CROSS JOIN tasks ON tasks.agent = owners.agent
    WHERE tasks.state IN ('submitted', 'working', 'input_required', 'awaiting_approval')";

fn matching(query: &ApprovalQuery) -> (String, Vec<Value>) {
    let mut sql = format!("SELECT {COLUMNS} FROM approvals WHERE 1 = 1");
    let mut args: Vec<Value> = Vec::new();
    let pending = || Value::from(ApprovalState::Pending.as_str().to_owned());
    if !query.all {
        sql.push_str(" AND state = ?");
        args.push(pending());
        if query.task_id.is_none() {
            sql.push_str(&format!(" AND task_id IN ({OPEN_TASKS})"));
        }
    }
    if let Some(task_id) = &query.task_id {
        sql.push_str(" AND task_id = ?");
        args.push(task_id.clone().into());
    }
    if let Some(limit) = query.limit {
        sql = format!(
            "SELECT {COLUMNS} FROM ({sql} ORDER BY state = ? DESC, created_ms DESC, id DESC LIMIT ?)"
        );
        args.push(pending());
        args.push(i64::from(limit.clamp(1, 1000)).into());
    }
    sql.push_str(" ORDER BY created_ms, id");
    (sql, args)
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

/// Closes the agent's request `key` only while it is `task`'s pending request, and reports
/// whether `task` has no pending approval left. A row another task owns, or one that is
/// already closed, is left untouched.
pub(super) fn resolve(
    conn: &Connection,
    task: &Task,
    key: &str,
    outcome: ApprovalOutcome,
    now: i64,
) -> Result<bool> {
    let closed = conn.execute(
        "UPDATE approvals SET state = ?4, updated_ms = ?5
         WHERE agent = ?1 AND key = ?2 AND task_id = ?3 AND state = ?6",
        params![
            task.agent,
            key,
            task.id,
            ApprovalState::from(outcome),
            now,
            ApprovalState::Pending
        ],
    )?;
    if closed == 0 {
        return Ok(false);
    }
    let pending: i64 = conn.query_row(
        "SELECT COUNT(*) FROM approvals WHERE task_id = ?1 AND state = ?2",
        params![task.id, ApprovalState::Pending],
        |row| row.get(0),
    )?;
    Ok(pending == 0)
}

/// Moves `task_id`'s pending approvals to `closed` once the task ended, so none stays answerable.
pub(super) fn close_pending(conn: &Connection, task_id: &str, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE approvals SET state = ?2, updated_ms = ?3 WHERE task_id = ?1 AND state = ?4",
        params![task_id, ApprovalState::Closed, now, ApprovalState::Pending],
    )?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counting_the_waiting_ones_reads_no_table_from_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(&dir.path().join("ledger.db")).unwrap();
        let (sql, args) = matching(&ApprovalQuery {
            limit: Some(201),
            ..Default::default()
        });
        let conn = ledger.lock();
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let steps = stmt
            .query_map(params_from_iter(args), |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        let plan = steps.join("\n");
        assert!(plan.contains("approvals_by_task"), "{plan}");
        assert!(plan.contains("tasks_queue"), "{plan}");
        for full in ["SCAN approvals", "SCAN tasks"] {
            assert!(steps.iter().all(|step| step.trim() != full), "{plan}");
        }
    }
}
