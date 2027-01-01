//! A refusal commits expiry just like a successful read.

use super::{Ledger, Route, create, idempotency, routes};
use crate::model::{AskOptions, Task, TaskState};
use crate::relay::{Asked, Language, request_message};
use crate::request::{
    AgentRequest, DAY_MS, EXPIRY_MS, MAX_ANSWER_UNITS, MAX_DAILY, MAX_PENDING, MAX_TEXT_CHARS,
    NewRequest, Refusal, RequestOutcome, RequestPage, RequestQuery, RequestState, RequestStatus,
    RequestView,
};
use crate::request::{AgentRequests, Decision, DecisionOutcome as D, RequestAction};
use crate::{Error, Result};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

pub(super) const SCHEMA: &str = "
CREATE TABLE agent_requests (
    id TEXT PRIMARY KEY NOT NULL,
    requester TEXT NOT NULL,
    recipient TEXT NOT NULL CHECK(recipient <> requester),
    text TEXT NOT NULL,
    nonce TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('pending','confirmed','declined','expired')),
    created_ms INTEGER NOT NULL,
    expires_ms INTEGER NOT NULL CHECK(expires_ms > created_ms),
    decided_ms INTEGER,
    task_id TEXT UNIQUE REFERENCES tasks(id),
    cleaned INTEGER NOT NULL CHECK(cleaned IN (0,1)),
    UNIQUE(requester, idempotency_key),
    CHECK((state='confirmed') = (task_id IS NOT NULL)),
    CHECK((state='pending') = (decided_ms IS NULL))
);
CREATE INDEX requests_by_sender ON agent_requests(requester, created_ms, id);
CREATE INDEX requests_due ON agent_requests(expires_ms) WHERE state='pending';
CREATE TABLE request_senders (
    agent TEXT PRIMARY KEY NOT NULL,
    allowed_ms INTEGER NOT NULL
);";

// Both inbox senders together can have six pending. Each full text costs at most 80 KB.
const OWNER_LIMIT: u16 = 10;
// More than the 30 requests a sender can file in one request's lifetime.
const REQUESTER_LIMIT: u16 = 40;

fn page<T>(mut requests: Vec<T>, limit: u16) -> RequestPage<T> {
    let more = requests.len() > usize::from(limit);
    requests.truncate(usize::from(limit));
    RequestPage { requests, more }
}

pub(super) fn expire(conn: &Connection, now: i64) -> Result<bool> {
    let expired = conn.execute(
        "UPDATE agent_requests SET state='expired', decided_ms=?1
         WHERE state='pending' AND expires_ms<=?1",
        [now],
    )?;
    Ok(expired > 0)
}

pub(crate) struct Requests<'a> {
    conn: &'a Connection,
    now: i64,
}

impl Ledger {
    fn request_transaction<T>(
        &self,
        now: i64,
        run: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        self.with_requests(|| now, |tx| run(tx.conn))
            .map(|(value, _)| value)
    }

    /// Sample the clock after acquiring the write lock, even if another writer held it.
    pub(crate) fn with_requests<T>(
        &self,
        clock: impl FnOnce() -> i64,
        run: impl FnOnce(Requests<'_>) -> Result<T>,
    ) -> Result<(T, bool)> {
        self.with_request_task(clock, run, |_| None)
    }

    pub(crate) fn with_request_task<T>(
        &self,
        clock: impl FnOnce() -> i64,
        run: impl FnOnce(Requests<'_>) -> Result<T>,
        made: impl FnOnce(&T) -> Option<(&str, Route)>,
    ) -> Result<(T, bool)> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = clock();
        let before = tx.total_changes();
        expire(&tx, now)?;
        let result = run(Requests { conn: &tx, now })?;
        let changed = tx.total_changes() != before;
        self.commit(tx, changed, made(&result))?;
        Ok((result, changed))
    }

    /// Only a hint for looking up capabilities. The decision reloads the row under lock.
    pub(crate) fn request_recipient(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT recipient FROM agent_requests WHERE id=?1 AND state='pending'",
                [id],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// File for an authenticated requester. Only a new request needs a registered recipient.
    pub fn file(
        &self,
        req: NewRequest<'_>,
        registered: impl FnOnce(&str) -> bool,
        now: i64,
    ) -> Result<RequestOutcome> {
        self.request_transaction(now, |conn| store(conn, req, registered, now))
    }

    /// Statuses only; answers are read one at a time with `get`.
    pub fn list(&self, requester: &str, now: i64) -> Result<RequestOutcome> {
        self.request_transaction(now, |conn| list(conn, requester))
    }

    /// A foreign id and an absent id have the same result.
    pub fn get(&self, requester: &str, id: &str, now: i64) -> Result<RequestOutcome> {
        self.request_transaction(now, |conn| lookup(conn, requester, id))
    }

    /// Owner only: the full sanitized text and its stable framing nonce.
    pub fn agent_requests(
        &self,
        query: &RequestQuery,
        now: i64,
    ) -> Result<RequestPage<AgentRequest>> {
        self.request_transaction(now, |conn| owner_page(conn, query))
    }
}

fn list(conn: &Connection, requester: &str) -> Result<RequestOutcome> {
    let mut stmt = conn.prepare(
        "SELECT r.id, recipient, r.created_ms, expires_ms, r.state, t.state, NULL
         FROM agent_requests r LEFT JOIN tasks t ON t.id=r.task_id
         WHERE requester=?1 ORDER BY r.created_ms DESC, r.id DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map((requester, REQUESTER_LIMIT + 1), answer_for)?;
    let requests = rows.collect::<rusqlite::Result<_>>()?;
    Ok(RequestOutcome::List(page(requests, REQUESTER_LIMIT)))
}

fn owner_page(conn: &Connection, query: &RequestQuery) -> Result<RequestPage<AgentRequest>> {
    let mut stmt = conn.prepare(
        "SELECT id, requester, recipient, text, nonce, state, created_ms, expires_ms, decided_ms, task_id, cleaned
         FROM agent_requests WHERE (?1 IS NULL OR id=?1) AND (?2 IS NULL OR state=?2)
         ORDER BY (state='pending') DESC, COALESCE(decided_ms, created_ms) DESC, id DESC LIMIT ?3"
    )?;
    let rows = stmt.query_map(params![query.id, query.state, OWNER_LIMIT + 1], owner_row)?;
    Ok(page(rows.collect::<rusqlite::Result<_>>()?, OWNER_LIMIT))
}

fn owner_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AgentRequest> {
    Ok(AgentRequest {
        id: r.get(0)?,
        requester: r.get(1)?,
        recipient: r.get(2)?,
        text: r.get(3)?,
        nonce: r.get(4)?,
        state: r.get(5)?,
        created_ms: r.get(6)?,
        expires_ms: r.get(7)?,
        decided_ms: r.get(8)?,
        task_id: r.get(9)?,
        cleaned: r.get(10)?,
    })
}

impl Requests<'_> {
    pub(crate) fn inbox(
        &self,
        agent: &str,
        action: RequestAction,
        registered: impl FnOnce(&str) -> bool,
    ) -> Result<RequestOutcome> {
        match action {
            RequestAction::File {
                to,
                text,
                idempotency_key,
            } => store(
                self.conn,
                NewRequest {
                    requester: agent,
                    recipient: &to,
                    text: text.raw(),
                    idempotency_key: &idempotency_key,
                },
                registered,
                self.now,
            ),
            RequestAction::List => list(self.conn, agent),
            RequestAction::Get(id) => lookup(self.conn, agent, &id),
        }
    }

    pub(crate) fn owner(
        &self,
        query: &RequestQuery,
        mut requesters: std::collections::BTreeMap<String, bool>,
    ) -> Result<AgentRequests> {
        let mut stmt = self.conn.prepare("SELECT agent FROM request_senders")?;
        for agent in stmt.query_map([], |row| row.get::<_, String>(0))? {
            if let Some(on) = requesters.get_mut(&agent?) {
                *on = true;
            }
        }
        Ok(AgentRequests {
            page: owner_page(self.conn, query)?,
            requesters,
        })
    }

    pub(crate) fn set_requester(&self, agent: &str, allowed: bool) -> Result<()> {
        if allowed {
            self.conn.execute(
                "INSERT INTO request_senders VALUES(?1,?2) ON CONFLICT(agent) DO NOTHING",
                (agent, self.now),
            )?;
        } else {
            self.conn
                .execute("DELETE FROM request_senders WHERE agent=?1", [agent])?;
            self.conn.execute(
                "UPDATE agent_requests SET state='declined',decided_ms=?2
                 WHERE requester=?1 AND state='pending'",
                (agent, self.now),
            )?;
        }
        Ok(())
    }

    /// Turns off every requester that `keep` does not name, as the owner's switch does.
    pub(crate) fn turn_off_except(&self, keep: impl Fn(&str) -> bool) -> Result<()> {
        let mut stmt = self.conn.prepare("SELECT agent FROM request_senders")?;
        let on = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for agent in on.collect::<rusqlite::Result<Vec<_>>>()? {
            if !keep(&agent) {
                self.set_requester(&agent, false)?;
            }
        }
        Ok(())
    }

    /// Only the transaction that created the task returns it for dispatch.
    pub(crate) fn decide(
        &self,
        id: &str,
        decision: &Decision,
        route: impl FnOnce(&str, &str) -> Option<(Route, bool)>,
    ) -> Result<(D, Option<Task>)> {
        let Some(row) = self.conn.query_row(
            "SELECT id, requester, recipient, text, nonce, state, created_ms, expires_ms, decided_ms, task_id, cleaned
             FROM agent_requests WHERE id=?1",[id],owner_row).optional()? else {
            return Ok((D::Unknown, None));
        };
        let result = match row.state {
            RequestState::Confirmed => {
                D::Delivered(row.task_id.ok_or(rusqlite::Error::InvalidQuery)?)
            }
            RequestState::Expired => D::Expired,
            RequestState::Declined => D::Declined,
            RequestState::Pending => match decision {
                Decision::Decline => self.decline(id)?,
                Decision::Confirm { language, shown } => {
                    let Some((target, blocked)) = route(&row.requester, &row.recipient) else {
                        return Ok((D::Unregistered, None));
                    };
                    if blocked
                        || routes::stored_block(self.conn, &row.recipient, target.0)?.is_some()
                    {
                        return Ok((D::RouteOff, None));
                    }
                    return self.confirm(&row, target, (*language, shown));
                }
            },
        };
        Ok((result, None))
    }

    fn decline(&self, id: &str) -> Result<D> {
        self.conn.query_row(
            "UPDATE agent_requests SET state='declined',decided_ms=?2 WHERE id=?1 AND state='pending' RETURNING id",
            (id, self.now),
            |_|Ok(()),
        )?;
        Ok(D::Declined)
    }

    fn confirm(
        &self,
        row: &AgentRequest,
        route: Route,
        (language, shown): (Language, &str),
    ) -> Result<(D, Option<Task>)> {
        let prompt = request_message(
            language,
            Asked {
                requester: &row.requester,
                recipient: &row.recipient,
                text: row.text.raw(),
                nonce: &row.nonce,
            },
        );
        if prompt != shown {
            return Ok((D::TextDiffers, None));
        }
        let task = match create(
            self.conn,
            &row.recipient,
            route,
            &prompt,
            AskOptions::default(),
        ) {
            Ok(task) => task,
            Err(Error::TaskTooLong { .. }) => return Ok((D::TooLong, None)),
            Err(err) => return Err(err),
        };
        self.conn.query_row(
            "UPDATE agent_requests SET state='confirmed',decided_ms=?2,task_id=?3
             WHERE id=?1 AND state='pending' RETURNING id",
            params![row.id, self.now, task.id],
            |_| Ok(()),
        )?;
        Ok((D::Delivered(task.id.clone()), Some(task)))
    }
}

fn lookup(conn: &Connection, requester: &str, id: &str) -> Result<RequestOutcome> {
    let Some(mut view) = conn
        .query_row(
            "SELECT r.id, recipient, r.created_ms, expires_ms, r.state, t.state, t.result
             FROM agent_requests r LEFT JOIN tasks t ON t.id=r.task_id
             WHERE requester=?1 AND r.id=?2",
            [requester, id],
            answer_for,
        )
        .optional()?
    else {
        return Ok(RequestOutcome::Refused(Refusal::Missing));
    };
    if let (RequestStatus::Completed, Some(text)) = (view.state, &mut view.answer) {
        let (answer, truncated) = requester_answer(conn, text.raw())?;
        *text = answer.into();
        view.truncated = truncated;
    }
    Ok(RequestOutcome::Request(view))
}

/// A recipient may quote what it was sent. Test windows in the original, even inside
/// a match: overlapping or touching quotes extend the same marker before the cut.
fn requester_answer(conn: &Connection, text: &str) -> Result<(String, bool)> {
    use std::collections::HashSet;

    const WIDTH: usize = 32;
    let mut issued = None;
    let mut hex_end = 0;
    let mut hidden_end = None;
    let mut answer = String::with_capacity(text.len().min(MAX_ANSWER_UNITS));
    let mut units = 0;
    for (i, ch) in text.char_indices() {
        if i >= hex_end {
            hex_end = i + text[i..]
                .bytes()
                .take_while(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                .count();
        }
        let matched = if i + WIDTH <= hex_end {
            let nonces = match &issued {
                Some(set) => set,
                None => {
                    let mut stmt =
                        conn.prepare("SELECT nonce FROM agent_requests WHERE state='confirmed'")?;
                    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
                    issued.insert(rows.collect::<rusqlite::Result<HashSet<_>>>()?)
                }
            };
            nonces.contains(&text[i..i + WIDTH])
        } else {
            false
        };
        let mut buf = [0; 4];
        let piece = if matched {
            if hidden_end.replace(i + WIDTH).is_some_and(|end| i <= end) {
                continue;
            }
            "[…]"
        } else if hidden_end.is_some_and(|end| i < end) {
            continue;
        } else {
            ch.encode_utf8(&mut buf)
        };
        for scalar in piece.chars() {
            units += crate::inbox::escaped_len(scalar.encode_utf8(&mut [0; 4]));
            if units > MAX_ANSWER_UNITS {
                return Ok((answer, true));
            }
            answer.push(scalar);
        }
    }
    Ok((answer, false))
}

fn store(
    conn: &Connection,
    req: NewRequest<'_>,
    registered: impl FnOnce(&str) -> bool,
    now: i64,
) -> Result<RequestOutcome> {
    use RequestOutcome::Refused;
    let NewRequest {
        requester,
        recipient,
        text,
        idempotency_key: key,
    } = req;
    let text = crate::text::sanitize(text);
    let existing = conn.query_row(
        "SELECT id, recipient=?3 AND text=?4 FROM agent_requests WHERE requester=?1 AND idempotency_key=?2",
        params![requester, key, recipient, text],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
    ).optional()?;
    if let Some((id, same)) = existing {
        return if same {
            lookup(conn, requester, &id)
        } else {
            Ok(Refused(Refusal::KeyReused))
        };
    }
    let allowed: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM request_senders WHERE agent=?1)",
        [requester],
        |r| r.get(0),
    )?;
    if !allowed {
        return Ok(Refused(Refusal::Off));
    }
    if idempotency::check(key).is_err() {
        return Ok(Refused(Refusal::InvalidKey));
    }
    if text
        .chars()
        .all(|ch| ch.is_whitespace() || ch == '\u{fe0f}' || crate::text::is_hidden_in_name(ch))
    {
        return Ok(Refused(Refusal::Empty));
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Ok(Refused(Refusal::TooLong));
    }
    if requester == recipient || !registered(recipient) {
        return Ok(Refused(Refusal::InvalidRecipient));
    }
    let (pending, daily): (u32, u32) = conn.query_row(
        "SELECT (SELECT count(*) FROM agent_requests WHERE requester=?1 AND state='pending'),
                (SELECT count(*) FROM agent_requests WHERE requester=?1 AND created_ms>?2)",
        params![requester, now.saturating_sub(DAY_MS)],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if pending >= MAX_PENDING {
        return Ok(Refused(Refusal::TooManyOpen));
    }
    if daily >= MAX_DAILY {
        return Ok(Refused(Refusal::DailyLimit));
    }
    // Compare against just the line-ending changes made by text::sanitize.
    let lines = req.text.chars().filter_map(|ch| match ch {
        '\r' => None,
        '\u{2028}' | '\u{2029}' => Some('\n'),
        _ => Some(ch),
    });
    let cleaned = lines.ne(text.chars());
    let nonce =
        crate::relay::request_nonce(&text, || Ok(uuid::Uuid::new_v4().simple().to_string()))?;
    let id = uuid::Uuid::now_v7().to_string();
    let view = conn.query_row(
        "INSERT INTO agent_requests(id,requester,recipient,text,nonce,idempotency_key,state,created_ms,expires_ms,cleaned)
         VALUES (?1,?2,?3,?4,?5,?6,'pending',?7,?8,?9)
         RETURNING id, recipient, created_ms, expires_ms, state, NULL, NULL",
        params![id, requester, recipient, text, nonce, key, now, now.saturating_add(EXPIRY_MS), cleaned],
        answer_for,
    )?;
    Ok(RequestOutcome::Request(view))
}

/// Map a row already expired by the surrounding transaction. Never select `tasks.error`.
fn answer_for(row: &rusqlite::Row<'_>) -> rusqlite::Result<RequestView> {
    use RequestStatus as Status;
    let state = match row.get(4)? {
        RequestState::Pending => Status::Pending,
        RequestState::Declined => Status::Declined,
        RequestState::Expired => Status::Expired,
        // Some inboxes distinguish this wait; it is not a separate core task state.
        RequestState::Confirmed
            if row.get_ref(5)? == rusqlite::types::ValueRef::Text(b"auth_required") =>
        {
            Status::Working
        }
        RequestState::Confirmed => match row.get(5)? {
            TaskState::Submitted => Status::Submitted,
            TaskState::InputRequired | TaskState::AwaitingApproval | TaskState::Working => {
                Status::Working
            }
            TaskState::Completed => Status::Completed,
            TaskState::Failed => Status::Failed,
        },
    };
    let answer = match state {
        Status::Completed => row.get(6)?,
        Status::Failed => Some("The task failed.".into()),
        Status::Pending
        | Status::Declined
        | Status::Expired
        | Status::Submitted
        | Status::Working => None,
    };
    const NEXT: &str = "The owner must confirm delivery in the nunchi dashboard. \
                        Tell your user that a request is waiting.";
    Ok(RequestView {
        id: row.get(0)?,
        recipient: row.get(1)?,
        created_ms: row.get(2)?,
        expires_ms: row.get(3)?,
        state,
        answer,
        truncated: false,
        next: (state == Status::Pending).then(|| NEXT.into()),
    })
}

#[cfg(test)]
mod tests;
