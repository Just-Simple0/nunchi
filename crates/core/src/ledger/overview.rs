//! The three bounded task groups as of one ledger snapshot.
use crate::text::ExternalText;
use rusqlite::Transaction;
use serde::{Deserialize, Serialize};

use super::Ledger;
use crate::Result;
use crate::model::{TaskState, TaskSummary};

const SHOWN: u16 = 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskOverview {
    pub waiting: TaskGroup<ActiveTask>,
    pub open: TaskGroup<ActiveTask>,
    pub finished: TaskGroup<TaskSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskGroup<T> {
    pub tasks: Vec<T>,
    pub more: bool,
}

impl<T> TaskGroup<T> {
    fn bounded(mut tasks: Vec<T>) -> Self {
        let more = tasks.len() > usize::from(SHOWN);
        tasks.truncate(usize::from(SHOWN));
        Self { tasks, more }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveTask {
    pub id: String,
    pub agent: String,
    pub preview: ExternalText,
    pub state: TaskState,
    pub last_event_ms: i64,
    pub progress: Option<ProgressPreview>,
    pub inbound: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressPreview {
    pub text: ExternalText,
    pub ts_ms: i64,
}

impl Ledger {
    /// The connection mutex alone cannot exclude a writer on another connection.
    /// The first SELECT pins the WAL snapshot until all three groups have been read.
    pub(crate) fn task_overview(&self, inbound: impl Fn(&str) -> bool) -> Result<TaskOverview> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let waiting = active(
            &tx,
            [TaskState::InputRequired, TaskState::AwaitingApproval],
            &inbound,
        )?;
        let open = active(&tx, [TaskState::Submitted, TaskState::Working], &inbound)?;
        let finished = finished(&tx)?;
        tx.commit()?;
        Ok(TaskOverview {
            waiting,
            open,
            finished,
        })
    }
}

fn active(
    tx: &Transaction<'_>,
    states: [TaskState; 2],
    inbound: &impl Fn(&str) -> bool,
) -> Result<TaskGroup<ActiveTask>> {
    // Look up events only for the bounded page. Only progress may contribute text.
    let mut stmt = tx.prepare(
        "SELECT page.id, page.agent, page.preview, page.state,
                (SELECT ts_ms FROM events WHERE task_id = page.id ORDER BY seq DESC LIMIT 1),
                substr(progress.text, 1, 200), progress.ts_ms
         FROM (SELECT id, agent, substr(prompt, 1, 200) AS preview, state, updated_ms FROM tasks
               WHERE state IN (?1, ?2) ORDER BY updated_ms DESC, id DESC LIMIT ?3) AS page
         LEFT JOIN events AS progress ON progress.seq = (
            SELECT seq FROM events WHERE task_id = page.id AND kind = 'progress'
            ORDER BY seq DESC LIMIT 1
         ) ORDER BY page.updated_ms DESC, page.id DESC",
    )?;
    let tasks = stmt
        .query_map((states[0], states[1], SHOWN + 1), |row| {
            let agent: String = row.get(1)?;
            let progress = match row.get(5)? {
                Some(text) => Some(ProgressPreview {
                    text,
                    ts_ms: row.get(6)?,
                }),
                None => None,
            };
            Ok(ActiveTask {
                id: row.get(0)?,
                inbound: inbound(&agent),
                agent,
                preview: row.get(2)?,
                state: row.get(3)?,
                last_event_ms: row.get(4)?,
                progress,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(TaskGroup::bounded(tasks))
}

fn finished(tx: &Transaction<'_>) -> Result<TaskGroup<TaskSummary>> {
    // Terminal tasks retain their end time even when late events arrive.
    // Rank only keys: preview extraction and claim checks belong to the short list.
    let mut stmt = tx.prepare(
        "SELECT id, agent, substr(prompt, 1, 200), state, created_ms, updated_ms,
                state = ?1 AND EXISTS(SELECT 1 FROM inbox WHERE task_id = tasks.id AND claims > 0)
         FROM tasks WHERE rowid IN (
             SELECT rowid FROM tasks WHERE state IN (?1, ?2)
             ORDER BY updated_ms DESC, id DESC LIMIT ?3
         ) ORDER BY updated_ms DESC, id DESC",
    )?;
    let params = (TaskState::Failed, TaskState::Completed, SHOWN + 1);
    let tasks = stmt
        .query_map(params, |row| {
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
        .collect::<rusqlite::Result<_>>()?;
    Ok(TaskGroup::bounded(tasks))
}
