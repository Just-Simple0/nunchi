//! The task, lease, event and replay receipt always commit together.
use super::{Ledger, TASK_COLUMNS, now_ms, task_from_row};
use crate::Result;
use crate::inbox::{Action, Outcome, Policy, Preview};
use crate::model::TaskState;
use crate::provider::ProviderEvent;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

#[cfg(test)]
mod tests;

pub(super) const SCHEMA: &str = "
CREATE TABLE inbox (
    task_id TEXT PRIMARY KEY NOT NULL REFERENCES tasks(id),
    deadline INTEGER,
    lease TEXT,
    claims INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX inbox_due ON inbox(deadline) WHERE deadline IS NOT NULL;
CREATE INDEX tasks_queue ON tasks(agent,state,created_ms,id);
CREATE TABLE inbox_receipts (
    task_id TEXT NOT NULL REFERENCES inbox(task_id),
    key TEXT NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY(task_id,key)
);";

impl Ledger {
    pub(crate) fn sweep(&self) -> Result<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = expire(&tx, now_ms())?;
        tx.commit()?;
        Ok(changed)
    }

    pub(crate) fn inbox(
        &self,
        agent: &str,
        policy: Policy,
        action: Action,
    ) -> Result<(Outcome, bool)> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_ms();
        let expired = expire(&tx, now)?;
        let before = tx.total_changes();
        let result = Queue {
            conn: &tx,
            now,
            policy,
        }
        .run(agent, action)?;
        let changed = expired || tx.total_changes() != before;
        tx.commit()?;
        Ok((result, changed))
    }
}

fn expire(conn: &Connection, now: i64) -> Result<bool> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {TASK_COLUMNS} FROM inbox JOIN tasks ON id=task_id WHERE deadline<=?1"
    ))?;
    let due = stmt
        .query_map([now], task_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let changed = !due.is_empty();
    for task in due {
        conn.execute(
            "UPDATE inbox SET deadline=NULL,lease=NULL WHERE task_id=?1",
            [&task.id],
        )?;
        let event = match task.state {
            TaskState::Submitted => ProviderEvent::Failed("expired: not picked up".into()),
            TaskState::Working => ProviderEvent::LeaseExpired,
            TaskState::InputRequired
            | TaskState::AwaitingApproval
            | TaskState::Completed
            | TaskState::Failed => continue,
        };
        Ledger::append(conn, task, &event, now)?;
    }
    Ok(changed)
}

struct Queue<'a> {
    conn: &'a Connection,
    now: i64,
    policy: Policy,
}

impl Queue<'_> {
    fn run(&self, agent: &str, action: Action) -> Result<Outcome> {
        let conn = self.conn;
        let id = match &action {
            Action::Count => {
                let count = conn.query_row(
                    "SELECT count(*) FROM tasks JOIN inbox ON id=task_id
                     WHERE agent=?1 AND state='submitted'",
                    [agent],
                    |r| r.get(0),
                )?;
                return Ok(Outcome::Count(count));
            }
            Action::List => {
                // At most 6 JSON bytes per scalar, plus < 128 bytes per UUID and metadata.
                let mut stmt = conn.prepare(
                    "SELECT id,created_ms,substr(prompt,1,64) FROM tasks JOIN inbox ON id=task_id
                     WHERE agent=?1 AND state='submitted' ORDER BY created_ms,id LIMIT 31",
                )?;
                let rows = stmt.query_map([agent], |r| {
                    Ok(Preview {
                        id: r.get(0)?,
                        created_at: r.get(1)?,
                        preview: r.get(2)?,
                    })
                })?;
                return Ok(Outcome::List(rows.collect::<rusqlite::Result<_>>()?));
            }
            Action::Get(id) | Action::Claim(id) | Action::Reply { id, .. } => id,
        };
        let sql = format!(
            "SELECT {TASK_COLUMNS},lease,claims FROM tasks
            JOIN inbox ON id=task_id WHERE id=?1 AND agent=?2"
        );
        let row = conn
            .query_row(&sql, params![id, agent], |r| {
                Ok((
                    task_from_row(r)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, i64>(9)?,
                ))
            })
            .optional()?;
        let Some((task, current, claims)) = row else {
            return Ok(Outcome::Missing);
        };
        let deadline = self.now + i64::from(self.policy.lease_secs) * 1000;
        match action {
            Action::Get(id) => Ok(Outcome::Task {
                id,
                text: task.prompt,
                state: task.state,
            }),
            Action::Claim(id) => {
                if task.state.is_terminal() {
                    return Ok(Outcome::Missing);
                }
                if task.state != TaskState::Submitted {
                    return Ok(Outcome::Conflict);
                }
                let lease = uuid::Uuid::now_v7().to_string();
                conn.execute(
                    "UPDATE inbox SET deadline=?2,lease=?3,claims=claims+1 WHERE task_id=?1",
                    params![id, deadline, lease],
                )?;
                Ledger::append(conn, task, &ProviderEvent::Delivered, self.now)?;
                Ok(Outcome::Claimed {
                    lease_expires_at: deadline,
                    lease,
                })
            }
            Action::Reply { id, lease, answer } => {
                let key = answer.idempotency_key;
                if let Some(state) = conn
                    .query_row(
                        "SELECT state FROM inbox_receipts WHERE task_id=?1 AND key=?2",
                        params![id, key],
                        |r| r.get(0),
                    )
                    .optional()?
                {
                    return Ok(Outcome::Replied(state));
                }
                if answer.text.len() > self.policy.max_reply_bytes {
                    return Ok(Outcome::TooLarge);
                }
                if key.trim().is_empty() || key.len() > 256 {
                    return Ok(Outcome::InvalidKey);
                }
                // A headerless first holder can never write into a later generation.
                if task.state != TaskState::Working
                    || current.is_none()
                    || (lease != current && (lease.is_some() || claims != 1))
                {
                    return Ok(Outcome::Conflict);
                }
                let event = if answer.is_final {
                    ProviderEvent::Reply(answer.text)
                } else {
                    ProviderEvent::Progress(answer.text)
                };
                let next = Ledger::append(conn, task, &event, self.now)?;
                conn.execute(
                    "UPDATE inbox SET deadline=?2,lease=?3 WHERE task_id=?1",
                    params![
                        id,
                        (!answer.is_final).then_some(deadline),
                        current.filter(|_| !answer.is_final)
                    ],
                )?;
                conn.execute(
                    "INSERT INTO inbox_receipts VALUES(?1,?2,?3)",
                    params![id, key, next.state],
                )?;
                Ok(Outcome::Replied(next.state))
            }
            Action::List | Action::Count => unreachable!("queue-wide operations returned above"),
        }
    }
}
