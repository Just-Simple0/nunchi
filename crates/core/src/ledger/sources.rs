//! Which task's reply another task passes on.

use rusqlite::{Connection, OptionalExtension, Row, params};

use super::load_current;
use crate::model::{MAX_PASSED_TO, Task, TaskRef, TaskState};
use crate::{Error, Result};

/// Only adds: existing tasks stay as they are, without a source.
pub(super) const SCHEMA: &str = "
ALTER TABLE tasks ADD COLUMN source_task_id TEXT REFERENCES tasks(id);
CREATE INDEX tasks_by_source ON tasks(source_task_id, created_ms, id)
    WHERE source_task_id IS NOT NULL;
";

/// Names the task whose reply a new task passes on, unless that has no final reply or is in
/// another room than the new task. Runs once the new task has its own room.
pub(super) fn assign(conn: &Connection, task: &mut Task, source_id: &str) -> Result<()> {
    let source = load_current(conn, source_id)?
        .ok_or_else(|| Error::SourceNotFound(source_id.to_owned()))?;
    if source.state != TaskState::Completed || source.result.is_none() {
        return Err(Error::SourceNotCompleted);
    }
    let room = |task: &Task| task.room.as_ref().map(|room| room.id.clone());
    if room(&source) != room(task) {
        return Err(Error::SourceInOtherRoom);
    }
    conn.execute(
        "UPDATE tasks SET source_task_id = ?2 WHERE id = ?1",
        params![task.id, source.id],
    )?;
    task.source = Some(TaskRef {
        id: source.id,
        agent: source.agent,
    });
    Ok(())
}

pub(super) fn of_task(conn: &Connection, task_id: &str) -> Result<Option<TaskRef>> {
    Ok(conn
        .query_row(
            "SELECT source.id, source.agent FROM tasks
             JOIN tasks source ON source.id = tasks.source_task_id WHERE tasks.id = ?1",
            [task_id],
            task_ref,
        )
        .optional()?)
}

/// See [`Task::passed_to`].
pub(super) fn passed_to(conn: &Connection, task_id: &str) -> Result<Vec<TaskRef>> {
    let mut tasks = conn
        .prepare_cached(
            "SELECT id, agent FROM tasks WHERE source_task_id = ?1
             ORDER BY created_ms DESC, id DESC LIMIT ?2",
        )?
        .query_map(
            params![task_id, const { MAX_PASSED_TO as u32 + 1 }],
            task_ref,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    tasks.reverse();
    Ok(tasks)
}

fn task_ref(row: &Row<'_>) -> rusqlite::Result<TaskRef> {
    Ok(TaskRef {
        id: row.get(0)?,
        agent: row.get(1)?,
    })
}

#[cfg(test)]
mod tests;
