//! The task, lease, event and replay receipt always commit together.
use super::{Ledger, TASK_COLUMNS, now_ms, task_from_row};
use crate::Result;
use crate::inbox::{Action, ClaimRoute, Outcome, Policy, Preview};
use crate::model::TaskState;
use crate::provider::ProviderEvent;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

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
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_ms();
        let requests_changed = super::requests::expire(&tx, now)?;
        let changed = self.expire(&tx, now)?;
        tx.commit()?;
        Ok(changed || requests_changed)
    }

    #[cfg(test)]
    pub(crate) fn inbox(
        &self,
        agent: &str,
        policy: Policy,
        action: Action,
    ) -> Result<(Outcome, bool)> {
        let route = ClaimRoute::CheckLedger(crate::model::Transport::Official);
        self.inbox_on((agent, route), policy, action)
    }

    pub(crate) fn inbox_on(
        &self,
        (agent, route): (&str, ClaimRoute),
        policy: Policy,
        action: Action,
    ) -> Result<(Outcome, bool)> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_ms();
        let expired = self.expire(&tx, now)?;
        let before = tx.total_changes();
        let result = Queue {
            conn: &tx,
            route,
            now,
            policy,
        }
        .run(agent, action)?;
        let changed = expired || tx.total_changes() != before;
        self.commit_transaction(tx)?;
        Ok((result, changed))
    }

    fn expire(&self, conn: &Connection, now: i64) -> Result<bool> {
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_COLUMNS},claims,max_claims FROM inbox
             JOIN tasks ON id=task_id WHERE deadline<=?1"
        ))?;
        let due = stmt
            .query_map([now], |row| {
                Ok((
                    task_from_row(row)?,
                    row.get::<_, u32>(8)?,
                    row.get::<_, u32>(9)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut changed = false;
        for (task, claims, max_claims) in due {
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
                // Once the task works again, its lease must still be there to use or to expire.
                TaskState::InputRequired | TaskState::AwaitingApproval => continue,
                // Nothing expires, but a deadline left due would be selected on every sweep.
                TaskState::Completed | TaskState::Failed => (None, None),
            };
            conn.execute(
                "UPDATE inbox SET deadline=?2,lease=NULL WHERE task_id=?1",
                params![task.id, deadline],
            )?;
            // Only an event changes what a waiting caller can see.
            if let Some(event) = event {
                Ledger::append(conn, task, &event, now)?;
                changed = true;
            }
        }
        Ok(changed)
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
    route: ClaimRoute,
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

impl Queue<'_> {
    fn run(&self, agent: &str, action: Action) -> Result<Outcome> {
        let conn = self.conn;
        let id = match &action {
            Action::Request(_) => {
                return Err(crate::Error::Protocol("not a pickup operation".into()));
            }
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
                    r.get::<_, u32>(9)?,
                ))
            })
            .optional()?;
        let Some((task, current, claims)) = row else {
            return Ok(Outcome::Missing);
        };
        let deadline = self.now + i64::from(self.policy.lease_secs) * 1000;
        match action {
            Action::Get(id) => Ok(Outcome::Task {
                requester: conn
                    .query_row(
                        "SELECT requester FROM agent_requests WHERE task_id=?1",
                        [&id],
                        |r| r.get(0),
                    )
                    .optional()?,
                id,
                text: task.prompt,
                state: task.state,
                claims,
            }),
            Action::Claim(id) => {
                if task.state.is_terminal() {
                    return Ok(Outcome::Missing);
                }
                if task.state != TaskState::Submitted {
                    return Ok(Outcome::Conflict);
                }
                let ClaimRoute::CheckLedger(transport) = self.route else {
                    return Ok(Outcome::RouteOff);
                };
                if super::routes::stored_block(conn, agent, transport)?.is_some() {
                    return Ok(Outcome::RouteOff);
                }
                let lease = uuid::Uuid::now_v7().to_string();
                let claims = conn.query_row(
                    "UPDATE inbox SET deadline=?2,lease=?3,claims=claims+1 WHERE task_id=?1 RETURNING claims",
                    params![id, deadline, lease],
                    |row| row.get(0),
                )?;
                Ledger::append(conn, task, &ProviderEvent::Delivered, self.now)?;
                Ok(Outcome::Claimed {
                    lease_expires_at: deadline,
                    lease,
                    claims,
                })
            }
            Action::Reply { id, lease, answer } => {
                let key = answer.idempotency_key;
                if let Some((state, saved_lease)) = conn
                    .query_row(
                        "SELECT state,lease FROM inbox_receipts WHERE task_id=?1 AND key=?2",
                        params![id, key],
                        |r| Ok((r.get::<_, TaskState>(0)?, r.get::<_, String>(1)?)),
                    )
                    .optional()?
                {
                    return Ok(if !same_holder(lease.as_deref(), &saved_lease, claims) {
                        Outcome::Conflict
                    } else if answer.is_final != (state == TaskState::Completed) {
                        Outcome::KeyReused
                    } else {
                        Outcome::Replied {
                            state,
                            replayed: true,
                        }
                    });
                }
                if answer.text.len() > self.policy.max_reply_bytes {
                    return Ok(Outcome::TooLarge);
                }
                if key.trim().is_empty() || key.len() > 256 {
                    return Ok(Outcome::InvalidKey);
                }
                let Some(current) = current.as_deref() else {
                    return Ok(Outcome::Conflict);
                };
                if task.state != TaskState::Working
                    || !same_holder(lease.as_deref(), current, claims)
                {
                    return Ok(Outcome::Conflict);
                }
                let event = if answer.is_final {
                    ProviderEvent::Reply(answer.text)
                } else {
                    // events_by_task bounds the scan; octet_length reads the stored byte
                    // length without loading the text, including bytes after a NUL.
                    let over_limit: bool = conn.query_row(
                        "SELECT count(*) >= 2048 OR coalesce(sum(bytes), 0) + ?2 > 8 * 1024 * 1024
                         FROM (SELECT octet_length(text) AS bytes FROM events
                               WHERE task_id=?1 AND kind='progress' LIMIT 2048)",
                        params![
                            id,
                            i64::try_from(answer.text.len()).map_err(std::io::Error::other)?
                        ],
                        |row| row.get(0),
                    )?;
                    if over_limit {
                        return Ok(Outcome::ProgressLimit);
                    }
                    ProviderEvent::Progress(answer.text)
                };
                let next = Ledger::append(conn, task, &event, self.now)?;
                conn.execute(
                    "UPDATE inbox SET deadline=?2,lease=?3 WHERE task_id=?1",
                    params![
                        id,
                        (!answer.is_final).then_some(deadline),
                        (!answer.is_final).then_some(current)
                    ],
                )?;
                conn.execute(
                    "INSERT INTO inbox_receipts(task_id,key,state,generation,lease) VALUES(?1,?2,?3,?4,?5)",
                    params![id, key, next.state, claims, current],
                )?;
                Ok(Outcome::Replied {
                    state: next.state,
                    replayed: false,
                })
            }
            Action::List | Action::Count | Action::Request(_) => unreachable!("handled above"),
        }
    }
}
