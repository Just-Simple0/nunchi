//! The task, lease, event and replay receipt always commit together. What expires commits first.
use super::{Ledger, TASK_COLUMNS, lost, now_ms, task_from_row};
use crate::Result;
use crate::inbox::{Action, Outcome, Policy, Preview};
use crate::model::{Task, TaskState};
use crate::provider::ProviderEvent;
use rusqlite::{Connection, OptionalExtension, params};

mod pickup;
#[cfg(test)]
mod tests;

const PARTIAL_HANDLING: &str = "it may have been partly handled — check before resubmitting";

pub(super) const SCHEMA: &str = "
CREATE TABLE inbox (
    task_id TEXT PRIMARY KEY NOT NULL REFERENCES tasks(id),
    deadline INTEGER,
    lease TEXT,
    max_claims INTEGER NOT NULL CHECK(max_claims > 0),
    claims INTEGER NOT NULL DEFAULT 0 CHECK(claims BETWEEN 0 AND max_claims)
);
CREATE INDEX inbox_due ON inbox(deadline) WHERE deadline IS NOT NULL;
CREATE INDEX tasks_queue ON tasks(agent,state,created_ms,id);
CREATE TABLE inbox_receipts (
    task_id TEXT NOT NULL REFERENCES inbox(task_id),
    key TEXT NOT NULL,
    state TEXT NOT NULL,
    generation INTEGER NOT NULL,
    lease TEXT NOT NULL,
    PRIMARY KEY(task_id,key)
);";

impl Ledger {
    pub(crate) fn sweep(&self) -> Result<bool> {
        self.expire(&self.lock(), now_ms())
    }

    pub(crate) fn inbox(
        &self,
        agent: &str,
        policy: Policy,
        action: Action,
    ) -> Result<(Outcome, bool)> {
        let conn = self.lock();
        let now = now_ms();
        let expired = self.expire(&conn, now);
        // Only a request that would have stored something loses it. If that cannot be read,
        // the task it names is taken for the caller's own.
        let loses = |conn: &Connection| match &action {
            Action::Claim(id) | Action::Reply { id, .. } => {
                let queue = Queue { conn, now, policy };
                let step = queue.step(agent, &action);
                let writes = !matches!(step, Ok(Step::Answer(_)));
                writes.then(|| id.clone())
            }
            Action::Count | Action::List | Action::Get(_) => None,
        };
        self.recording(&conn, loses, |tx| {
            let expired = expired?;
            let before = tx.total_changes();
            let queue = Queue {
                conn: tx,
                now,
                policy,
            };
            let outcome = queue.run(agent, &action)?;
            Ok((outcome, expired || tx.total_changes() != before))
        })
    }

    /// Expires what is due, each task on its own, and reports whether something was recorded.
    fn expire(&self, conn: &Connection, now: i64) -> Result<bool> {
        // Once a waiting task works again, its lease must still be there to use or to expire.
        let due = conn
            .prepare_cached(
                "SELECT id FROM inbox JOIN tasks ON id=task_id
                 WHERE deadline<=?1 AND state NOT IN (?2,?3)",
            )?
            .query_map(
                params![now, TaskState::InputRequired, TaskState::AwaitingApproval],
                |row| row.get(0),
            )?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        let mut changed = Ok(false);
        for id in due {
            let loses = |conn: &Connection| lost::is_open(conn, &id).then(|| id.clone());
            match self.recording(conn, loses, |tx| self.expire_one(tx, &id, now)) {
                Ok(expired) => changed = changed.map(|before| before || expired),
                Err(err) => {
                    // Each of the others would wait as long for whoever holds the ledger.
                    let busy = lost::is_busy(&err);
                    changed = changed.and(Err(err));
                    if busy {
                        break;
                    }
                }
            }
        }
        changed
    }

    fn expire_one(&self, conn: &Connection, id: &str, now: i64) -> Result<bool> {
        let (task, claims, max_claims) = conn.query_row(
            &format!(
                "SELECT {TASK_COLUMNS},claims,max_claims FROM inbox
                 JOIN tasks ON id=task_id WHERE id=?1"
            ),
            [id],
            |row| {
                Ok((
                    task_from_row(row)?,
                    row.get::<_, u32>(8)?,
                    row.get::<_, u32>(9)?,
                ))
            },
        )?;
        let (event, deadline) = match task.state {
            TaskState::Submitted if claims == 0 => {
                let reason = "expired: not picked up".into();
                (Some(ProviderEvent::Failed(reason)), None)
            }
            TaskState::Submitted => {
                let unit = if claims == 1 {
                    "delivery"
                } else {
                    "deliveries"
                };
                let reason = format!(
                    "expired: not picked up again after {claims} {unit}; {PARTIAL_HANDLING}"
                );
                (Some(ProviderEvent::Failed(reason)), None)
            }
            TaskState::Working if claims >= max_claims => (
                Some(ProviderEvent::Failed(format!(
                    "expired: lease expired {claims} times; {PARTIAL_HANDLING}"
                ))),
                None,
            ),
            TaskState::Working => (
                Some(ProviderEvent::LeaseExpired),
                Some(pickup::deadline(&self.pickup_limits, &task.agent, now)),
            ),
            TaskState::InputRequired | TaskState::AwaitingApproval => return Ok(false),
            // Nothing expires, but a deadline left due would be selected on every sweep.
            TaskState::Completed | TaskState::Failed => (None, None),
        };
        conn.execute(
            "UPDATE inbox SET deadline=?2,lease=NULL WHERE task_id=?1",
            params![task.id, deadline],
        )?;
        // Only an event changes what a waiting caller can see.
        let Some(event) = event else {
            return Ok(false);
        };
        Ledger::append(conn, task, &event, now)?;
        Ok(true)
    }
}

pub(super) fn was_claimed(conn: &Connection, task_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM inbox WHERE task_id=?1 AND claims>0)",
        [task_id],
        |row| row.get(0),
    )?)
}

struct Queue<'a> {
    conn: &'a Connection,
    now: i64,
    policy: Policy,
}

/// Without a lease the holder is only known while the task has been claimed once,
/// which also means every receipt it has is from that first claim.
fn same_holder(header: Option<&str>, lease: &str, claims: u32) -> bool {
    match header {
        Some(id) => id == lease,
        None => claims == 1,
    }
}

/// What a request comes to, before anything is written.
enum Step {
    /// This, and nothing is stored.
    Answer(Outcome),
    Claim(Task),
    Reply {
        task: Task,
        lease: String,
        claims: u32,
    },
}

impl Queue<'_> {
    fn step(&self, agent: &str, action: &Action) -> Result<Step> {
        let conn = self.conn;
        let answer = |outcome| Ok(Step::Answer(outcome));
        let id = match action {
            Action::Count => {
                let count = conn.query_row(
                    "SELECT count(*) FROM tasks JOIN inbox ON id=task_id
                     WHERE agent=?1 AND state='submitted'",
                    [agent],
                    |r| r.get(0),
                )?;
                return answer(Outcome::Count(count));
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
                return answer(Outcome::List(rows.collect::<rusqlite::Result<_>>()?));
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
                    r.get::<_, u32>(9)?,
                ))
            })
            .optional()?;
        let Some((task, current, claims)) = row else {
            return answer(Outcome::Missing);
        };
        match action {
            Action::Get(_) => answer(Outcome::Task {
                id: task.id,
                text: task.prompt,
                state: task.state,
                claims,
            }),
            Action::Claim(_) if task.state.is_terminal() => answer(Outcome::Missing),
            Action::Claim(_) if task.state != TaskState::Submitted => answer(Outcome::Conflict),
            Action::Claim(_) => Ok(Step::Claim(task)),
            Action::Reply {
                lease,
                answer: given,
                ..
            } => {
                let key = &given.idempotency_key;
                if let Some((state, saved_lease)) = conn
                    .query_row(
                        "SELECT state,lease FROM inbox_receipts WHERE task_id=?1 AND key=?2",
                        params![id, key],
                        |r| Ok((r.get::<_, TaskState>(0)?, r.get::<_, String>(1)?)),
                    )
                    .optional()?
                {
                    return answer(if !same_holder(lease.as_deref(), &saved_lease, claims) {
                        Outcome::Conflict
                    } else if given.is_final != (state == TaskState::Completed) {
                        Outcome::KeyReused
                    } else {
                        Outcome::Replied {
                            state,
                            replayed: true,
                        }
                    });
                }
                if given.text.len() > self.policy.max_reply_bytes {
                    return answer(Outcome::TooLarge);
                }
                if key.trim().is_empty() || key.len() > 256 {
                    return answer(Outcome::InvalidKey);
                }
                match current {
                    Some(current)
                        if task.state == TaskState::Working
                            && same_holder(lease.as_deref(), &current, claims) =>
                    {
                        Ok(Step::Reply {
                            task,
                            lease: current,
                            claims,
                        })
                    }
                    _ => answer(Outcome::Conflict),
                }
            }
            Action::List | Action::Count => unreachable!("queue-wide operations returned above"),
        }
    }

    fn run(&self, agent: &str, action: &Action) -> Result<Outcome> {
        let conn = self.conn;
        let deadline = self.now + i64::from(self.policy.lease_secs) * 1000;
        match (self.step(agent, action)?, action) {
            (Step::Answer(outcome), _) => Ok(outcome),
            (Step::Claim(task), _) => {
                let lease = uuid::Uuid::now_v7().to_string();
                let claims = conn.query_row(
                    "UPDATE inbox SET deadline=?2,lease=?3,claims=claims+1 WHERE task_id=?1 RETURNING claims",
                    params![task.id, deadline, lease],
                    |row| row.get(0),
                )?;
                Ledger::append(conn, task, &ProviderEvent::Delivered, self.now)?;
                Ok(Outcome::Claimed {
                    lease_expires_at: deadline,
                    lease,
                    claims,
                })
            }
            (
                Step::Reply {
                    task,
                    lease,
                    claims,
                },
                Action::Reply { id, answer, .. },
            ) => {
                let text = answer.text.clone();
                let event = if answer.is_final {
                    ProviderEvent::Reply(text)
                } else {
                    ProviderEvent::Progress(text)
                };
                let next = Ledger::append(conn, task, &event, self.now)?;
                conn.execute(
                    "UPDATE inbox SET deadline=?2,lease=?3 WHERE task_id=?1",
                    params![
                        id,
                        (!answer.is_final).then_some(deadline),
                        (!answer.is_final).then_some(&lease)
                    ],
                )?;
                conn.execute(
                    "INSERT INTO inbox_receipts(task_id,key,state,generation,lease) VALUES(?1,?2,?3,?4,?5)",
                    params![id, answer.idempotency_key, next.state, claims, lease],
                )?;
                Ok(Outcome::Replied {
                    state: next.state,
                    replayed: false,
                })
            }
            (Step::Reply { .. }, _) => unreachable!("only a reply gets here"),
        }
    }
}
