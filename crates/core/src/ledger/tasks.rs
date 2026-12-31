//! Task listing for clients that show many tasks at once.

use rusqlite::params_from_iter;
use rusqlite::types::Value;

use super::Ledger;
use crate::Result;
use crate::model::{TaskPage, TaskQuery, TaskState, TaskSummary};

const MAX_PAGE: u32 = 200;
const PREVIEW_CHARS: u32 = 200;

impl Ledger {
    /// Tasks newest first. The cursor is the last row's id, and rows are ordered by creation
    /// time then id, so tasks created meanwhile never shift or repeat a later page.
    pub fn tasks(&self, query: &TaskQuery) -> Result<TaskPage> {
        let mut sql = format!(
            "SELECT id, agent, substr(prompt, 1, {PREVIEW_CHARS}), state, created_ms, updated_ms,
                state = ?1 AND EXISTS(SELECT 1 FROM inbox WHERE task_id = tasks.id AND claims > 0)
             FROM tasks WHERE 1 = 1"
        );
        let mut args: Vec<Value> = vec![TaskState::Failed.as_str().to_owned().into()];
        if let Some(agent) = &query.agent {
            sql.push_str(" AND agent = ?");
            args.push(agent.clone().into());
        }
        if let Some(room_id) = &query.room_id {
            sql.push_str(" AND room_id = ?");
            args.push(room_id.clone().into());
        }
        if !query.states.is_empty() {
            sql.push_str(" AND state IN (");
            for (index, state) in query.states.iter().enumerate() {
                sql.push_str(if index == 0 { "?" } else { ", ?" });
                args.push(state.as_str().to_owned().into());
            }
            sql.push(')');
        }
        if let Some(before) = &query.before {
            sql.push_str(" AND (created_ms, id) < (SELECT created_ms, id FROM tasks WHERE id = ?)");
            args.push(before.clone().into());
        }
        let limit = query.limit.clamp(1, MAX_PAGE);
        sql.push_str(" ORDER BY created_ms DESC, id DESC LIMIT ?");
        // One row past the page tells whether an older page exists.
        args.push((i64::from(limit) + 1).into());

        let conn = self.standalone()?;
        let mut stmt = conn.prepare(&sql)?;
        let mut tasks = stmt
            .query_map(params_from_iter(args.iter()), |row| {
                Ok(TaskSummary {
                    id: row.get(0)?,
                    agent: row.get(1)?,
                    preview: row.get(2)?,
                    state: row.get(3)?,
                    created_ms: row.get(4)?,
                    updated_ms: row.get(5)?,
                    maybe_handled: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let limit = limit as usize;
        let more = tasks.len() > limit;
        tasks.truncate(limit);
        let next = tasks.last().filter(|_| more).map(|task| task.id.clone());
        Ok(TaskPage { tasks, next })
    }
}

#[cfg(test)]
mod tests;
