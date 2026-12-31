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
                    text: &text,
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
                text: &row.text,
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
        (*text, view.truncated) = requester_answer(conn, text)?;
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
    let answer: Option<String> = match state {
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
mod tests {
    use super::*;
    use crate::request::{Refusal::*, RequestOutcome::*, RequestStatus::*};
    use std::path::Path;

    fn ledger() -> Ledger {
        let db = Ledger::open(Path::new(":memory:")).unwrap();
        db.lock()
            .execute_batch("INSERT INTO request_senders VALUES ('a',0),('c',0)")
            .unwrap();
        db
    }

    fn new(key: &str) -> NewRequest<'_> {
        NewRequest {
            requester: "a",
            recipient: "b",
            text: "한글",
            idempotency_key: key,
        }
    }

    fn file(db: &Ledger, req: NewRequest<'_>, now: i64) -> RequestOutcome {
        db.file(req, |id| matches!(id, "a" | "b" | "c"), now)
            .unwrap()
    }

    fn one(out: RequestOutcome) -> RequestView {
        let Request(view) = out else {
            panic!("expected a request")
        };
        view
    }

    #[test]
    fn bad_keys_empty_text_and_invalid_recipients_are_refusals() {
        let db = ledger();
        for key in ["", "a b", "키", "\n", &"a".repeat(129)] {
            assert!(matches!(file(&db, new(key), 0), Refused(InvalidKey)));
        }
        for text in ["", "\u{200b}\u{2066}", " \t\n\u{200b}"] {
            assert!(matches!(
                file(&db, NewRequest { text, ..new("1") }, 0),
                Refused(Empty)
            ));
        }
        for recipient in ["a", "unknown"] {
            assert!(matches!(
                file(
                    &db,
                    NewRequest {
                        recipient,
                        ..new("1")
                    },
                    0
                ),
                Refused(InvalidRecipient)
            ));
        }
        one(file(&db, new(&"x".repeat(128)), 0));
    }

    #[test]
    fn invisible_only_requests_leave_all_slots_for_visible_scripts_and_emoji() {
        let db = ledger();
        for (i, text) in ["\u{fe0f}", "\u{2800}", " \t\u{2800}\n\u{fe0f} "]
            .into_iter()
            .enumerate()
        {
            assert!(matches!(
                file(
                    &db,
                    NewRequest {
                        text,
                        ..new(&i.to_string())
                    },
                    0
                ),
                Refused(Empty)
            ));
        }
        assert!(
            matches!(db.list("a",0).unwrap(), List(page) if page.requests.is_empty() && !page.more)
        );
        for (key, text) in [("4", "❤️"), ("5", "👩‍🔬"), ("6", "한글 नमस्ते مرحبا 𐀀")]
        {
            one(file(&db, NewRequest { text, ..new(key) }, 0));
        }
    }

    #[test]
    fn cleaned_records_only_non_line_changes_on_first_filing() {
        for (original, replay, cleaned) in [
            ("a\r\nb", "a\nb", false),
            ("a\rb", "ab", false),
            ("a\u{2028}b\u{2029}", "a\nb\n", false),
            ("a\tb", "a\t\u{200b}b", false),
            ("a\r\n\u{202e}b", "a\nb", true),
            ("a\u{200b}b", "ab", true),
            ("a\u{2013}b", "a-b", true),
        ] {
            let db = ledger();
            let mut id = None;
            for text in [original, replay] {
                let view = one(file(&db, NewRequest { text, ..new("1") }, 0));
                assert_eq!(&view.id, id.get_or_insert_with(|| view.id.clone()));
                assert!(serde_json::to_value(view).unwrap().get("cleaned").is_none());
                let owner = db.agent_requests(&RequestQuery::default(), 0).unwrap();
                assert_eq!(owner.requests.len(), 1);
                let row = &owner.requests[0];
                assert!(row.text == crate::text::sanitize(original));
                assert_eq!(serde_json::to_value(row).unwrap()["cleaned"], cleaned);
            }
        }
    }

    #[test]
    fn sanitized_scalars_are_counted_without_cutting_or_trimming() {
        let db = ledger();
        let exact = format!(" {} ", "🌊".repeat(19_998));
        let send = |text: &str| file(&db, NewRequest { text, ..new("1") }, 0);
        assert!(matches!(send(&format!("{exact}가")), Refused(TooLong)));
        let view = one(send(&format!("\u{200b}{exact}")));
        let owner = db
            .agent_requests(&RequestQuery::default(), 0)
            .unwrap()
            .requests
            .pop()
            .unwrap();
        assert!(owner.text == exact && owner.id == view.id && !owner.nonce.is_empty());
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains(&owner.nonce) && !json.contains("idempotency_key"));
        assert!(view.next.is_some());
    }

    #[test]
    fn replay_precedes_pending_limit_switch_and_recipient_checks() {
        let db = ledger();
        let first = one(file(&db, new("1"), 0));
        for key in ["2", "3"] {
            one(file(&db, new(key), 0));
        }
        assert!(matches!(file(&db, new("4"), 0), Refused(TooManyOpen)));
        assert_eq!(one(file(&db, new("1"), 0)).id, first.id);
        one(file(
            &db,
            NewRequest {
                requester: "c",
                ..new("1")
            },
            0,
        ));
        db.lock()
            .execute_batch(
                "UPDATE agent_requests SET state='declined', decided_ms=1 WHERE requester='a';
                 DELETE FROM request_senders",
            )
            .unwrap();
        let replay = one(db
            .file(
                NewRequest {
                    text: "한\u{200b}글",
                    ..new("1")
                },
                |_| false,
                1,
            )
            .unwrap());
        assert_eq!((replay.id, replay.state), (first.id, Declined));
        for req in [
            NewRequest {
                text: "",
                ..new("1")
            },
            NewRequest {
                recipient: "unknown",
                ..new("1")
            },
        ] {
            assert!(matches!(file(&db, req, 1), Refused(KeyReused)));
        }
        assert!(matches!(
            file(
                &db,
                NewRequest {
                    text: "",
                    ..new("4")
                },
                1
            ),
            Refused(Off)
        ));
        assert!(db.history(&Default::default()).unwrap().is_empty());
    }

    #[test]
    fn decided_requests_count_until_exactly_one_day() {
        let db = ledger();
        for i in 0..10 {
            one(file(&db, new(&i.to_string()), i));
            db.lock()
                .execute(
                    "UPDATE agent_requests SET state='declined', decided_ms=?1 WHERE state='pending'",
                    [i],
                )
                .unwrap();
        }
        assert!(matches!(
            file(&db, new("next"), 86_399_999),
            Refused(DailyLimit)
        ));
        one(file(&db, new("0"), 86_399_999));
        one(file(&db, new("next"), 86_400_000));
        assert!(matches!(
            file(&db, new("more"), 86_400_000),
            Refused(DailyLimit)
        ));
    }

    #[test]
    fn confirmed_requests_count_toward_the_daily_limit() {
        let db = ledger();
        db.lock().execute_batch(
            "INSERT INTO tasks(id,agent,prompt,state,created_ms,updated_ms)
             VALUES ('task','b','x','submitted',0,0);
             INSERT INTO agent_requests VALUES ('first','a','b','x','n','first','confirmed',0,259200000,0,'task',0);"
        ).unwrap();
        for i in 1..10 {
            db.lock().execute(
                "INSERT INTO agent_requests VALUES (?1,'a','b','x','n',?1,'declined',?2,?3,?2,NULL,0)",
                params![i.to_string(),i,i+EXPIRY_MS],
            ).unwrap();
        }
        assert!(matches!(file(&db, new("next"), 10), Refused(DailyLimit)));
    }

    #[test]
    fn owner_id_selects_only_the_requested_row() {
        let db = ledger();
        let id = one(file(&db, new("1"), 0)).id;
        one(file(&db, new("2"), 1));
        let query = RequestQuery {
            id: Some(id.clone()),
            state: None,
        };
        let page = db.agent_requests(&query, 2).unwrap();
        assert!(!page.more);
        let rows = page.requests;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, id);
    }

    #[test]
    fn owner_page_keeps_the_last_decision_even_when_filed_first() {
        let db = ledger();
        let first = one(file(&db, new("first"), 0)).id;
        for now in 1..=10 {
            let key = now.to_string();
            let req = NewRequest {
                requester: "c",
                ..new(&key)
            };
            let id = one(file(&db, req, now)).id;
            db.with_requests(|| now, |tx| tx.decline(&id)).unwrap();
        }
        let query = RequestQuery::default();
        let before = db.agent_requests(&query, 11).unwrap();
        let row = &before.requests[0];
        assert_eq!(row.id, first);
        let shown = request_message(
            Language::Ko,
            Asked {
                requester: &row.requester,
                recipient: &row.recipient,
                text: &row.text,
                nonce: &row.nonce,
            },
        );
        let route = (crate::model::Transport::Local, None, None);
        let ((decision, _), _) = db
            .with_requests(|| 12, |tx| tx.confirm(row, route, (Language::Ko, &shown)))
            .unwrap();
        assert!(matches!(decision, D::Delivered(_)));
        let after = db.agent_requests(&query, 13).unwrap();
        assert!(after.more);
        assert_eq!(after.requests[0].id, first);
        assert!(
            after
                .requests
                .iter()
                .filter_map(|r| r.decided_ms)
                .eq([12, 10, 9, 8, 7, 6, 5, 4, 3, 2])
        );
    }

    #[test]
    fn owner_page_keeps_all_pending_before_newest_decisions() {
        let db = ledger();
        let mut waiting = Vec::new();
        for requester in ["a", "c"] {
            for i in 0..3 {
                waiting.push(
                    one(file(
                        &db,
                        NewRequest {
                            requester,
                            ..new(&i.to_string())
                        },
                        i,
                    ))
                    .id,
                );
            }
        }
        for i in 3..10 {
            db.lock().execute(
                "INSERT INTO agent_requests VALUES (?1,'c','b','x','n',?1,'declined',?2,?3,?2,NULL,0)",
                params![i.to_string(),i,i+EXPIRY_MS],
            ).unwrap();
        }
        let page = db.agent_requests(&RequestQuery::default(), 10).unwrap();
        assert!(page.more);
        let rows = page.requests;
        assert_eq!(rows.len(), 10);
        assert!(rows[..6].iter().all(|r| waiting.contains(&r.id)));
        assert!(rows[6..].iter().map(|r| r.created_ms).eq([9, 8, 7, 6]));
    }

    #[test]
    fn requester_page_keeps_the_newest_forty_including_old_pending() {
        let db = ledger();
        let mut ids = Vec::new();
        for i in 0..41 {
            let now = (i / 10) * DAY_MS + i;
            let id = one(file(&db, new(&i.to_string()), now)).id;
            if i != 20 {
                db.lock().execute("UPDATE agent_requests SET state='declined',decided_ms=created_ms WHERE id=?1",[&id]).unwrap();
            }
            ids.push(id);
        }
        let List(page) = db.list("a", 4 * DAY_MS + 41).unwrap() else {
            panic!()
        };
        assert!(page.more);
        let rows = page.requests;
        assert_eq!(rows.len(), 40);
        assert!(rows.iter().map(|r| &r.id).eq(ids.iter().rev().take(40)));
        assert_eq!(rows[20].state, Pending);
    }

    #[test]
    fn full_owner_page_of_four_byte_scalars_fits_the_ipc_reply() {
        let db = ledger();
        let body = "🌊".repeat(20_000);
        for i in 0..10 {
            let task = db.create_task("b", "x").unwrap();
            db.lock()
                .execute(
                    "INSERT INTO agent_requests VALUES (?1,?2,?3,?4,?5,?6,'confirmed',?7,?8,?7,?9,0)",
                    params![
                        uuid::Uuid::now_v7().to_string(),
                        "a".repeat(128),
                        "b".repeat(128),
                        body,
                        uuid::Uuid::new_v4().simple().to_string(),
                        i.to_string(),
                        i64::MAX - EXPIRY_MS,
                        i64::MAX,
                        task.id
                    ],
                )
                .unwrap();
        }
        let page = db
            .agent_requests(&RequestQuery::default(), i64::MAX)
            .unwrap();
        assert_eq!(page.requests.len(), 10);
        assert!(!page.more);
        let bytes = serde_json::to_vec(&page).unwrap().len();
        println!("owner page bytes: {bytes}");
        assert!(bytes < crate::MAX_REPLY_BYTES);
    }

    #[test]
    fn each_operation_expires_at_the_deadline_even_on_refusal() {
        let due = 259_200_000;
        for op in 0..5 {
            let db = ledger();
            let id = one(file(&db, new("1"), 0)).id;
            assert_eq!(one(db.get("a", &id, due - 1).unwrap()).state, Pending);
            match op {
                0 => assert_eq!(one(db.get("a", &id, due).unwrap()).state, Expired),
                1 => assert_eq!(one(file(&db, new("1"), due)).state, Expired),
                2 => assert!(
                    matches!(db.list("a",due).unwrap(),List(page) if page.requests[0].state==Expired)
                ),
                3 => assert_eq!(
                    db.agent_requests(&RequestQuery::default(), due)
                        .unwrap()
                        .requests[0]
                        .state,
                    RequestState::Expired
                ),
                _ => assert!(matches!(file(&db, new(""), due), Refused(InvalidKey))),
            }
            let decided: i64 = db
                .lock()
                .query_row("SELECT decided_ms FROM agent_requests", [], |r| r.get(0))
                .unwrap();
            assert_eq!(decided, due);
            assert_eq!(one(db.get("a", &id, due + 1).unwrap()).state, Expired);
        }
    }

    #[test]
    fn sweep_expires_overdue_rows_without_creating_tasks_or_events() {
        let db = ledger();
        one(file(&db, new("1"), 0));
        assert!(db.sweep().unwrap());
        assert!(!db.sweep().unwrap());
        let counts: (u32, u32, u32) = db
            .lock()
            .query_row(
                "SELECT (SELECT count(*) FROM tasks), (SELECT count(*) FROM events),
                    (SELECT count(*) FROM agent_requests WHERE state='expired')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(counts, (0, 0, 1));
    }

    #[test]
    fn dropped_write_keeps_neither_expiry_nor_new_request() {
        let db = ledger();
        one(file(&db, new("1"), 0));
        let result = db.request_transaction(300_000_000, |tx| {
            one(store(tx, new("2"), |_| true, 300_000_000)?);
            Err::<(), _>(crate::Error::ShuttingDown)
        });
        assert!(matches!(result, Err(crate::Error::ShuttingDown)));
        assert!(
            matches!(db.list("a",1).unwrap(),List(page) if page.requests.len()==1 && page.requests[0].state==Pending)
        );
    }

    #[test]
    fn task_states_hide_provider_errors_and_waiting_details() {
        let db = ledger();
        let id = one(file(&db, new("1"), 0)).id;
        let task = db.create_task("b", "x").unwrap();
        db.lock()
            .execute(
                "UPDATE agent_requests SET state='confirmed', decided_ms=1, task_id=?1",
                [task.id],
            )
            .unwrap();
        for (state, expected) in [
            ("submitted", Submitted),
            ("working", Working),
            ("input_required", Working),
            ("awaiting_approval", Working),
            ("auth_required", Working),
            ("failed", Failed),
            ("completed", Completed),
        ] {
            db.lock()
                .execute(
                    "UPDATE tasks SET state=?1,error='private',result='done'",
                    [state],
                )
                .unwrap();
            let view = one(db.get("a", &id, 2).unwrap());
            assert_eq!(view.state, expected);
            assert!(
                view.answer.as_deref()
                    == match state {
                        "completed" => Some("done"),
                        "failed" => Some("The task failed."),
                        _ => None,
                    }
            );
        }
    }

    #[test]
    fn quoted_windows_merge_across_senders_before_the_cut() {
        let left = format!("a{}", "b".repeat(31));
        let right = format!("{}c", "b".repeat(31));
        let prefix = "한".repeat(99_969);
        for reversed in [false, true] {
            let db = ledger();
            let task = db.create_task("b", "x").unwrap();
            let other = db.create_task("b", "y").unwrap();
            let mut rows = [("a", &left, &task.id), ("c", &right, &other.id)];
            if reversed {
                rows.reverse();
            }
            for (requester, nonce, task_id) in rows {
                let req = NewRequest {
                    requester,
                    ..new("1")
                };
                let id = one(file(&db, req, 0)).id;
                db.lock().execute(
                    "UPDATE agent_requests SET state='confirmed', decided_ms=1, nonce=?2, task_id=?3 WHERE id=?1",
                    params![id, nonce, task_id],
                ).unwrap();
            }
            let id = one(file(&db, new("1"), 2)).id;
            for overlap in [1, 31, 0] {
                let raw = format!("{prefix}{left}{}🌊끝", &right[overlap..]);
                db.lock()
                    .execute(
                        "UPDATE tasks SET state='completed',result=?1 WHERE id=?2",
                        (&raw, &task.id),
                    )
                    .unwrap();
                let expected = format!("{prefix}[…]🌊끝");
                for out in [db.get("a", &id, 2).unwrap(), file(&db, new("1"), 2)] {
                    let view = one(out);
                    assert!(
                        view.answer.as_ref() == Some(&expected) && !view.truncated,
                        "overlap={overlap}, reversed={reversed}"
                    );
                }
                assert!(db.task(&task.id).unwrap().unwrap().result == Some(raw));
            }
        }
    }

    #[test]
    fn quoted_windows_preserve_near_matches_and_surrounding_unicode() {
        let db = ledger();
        let id = one(file(&db, new("1"), 0)).id;
        let task = db.create_task("b", "x").unwrap();
        let nonce = "abcdef01".repeat(4);
        db.lock()
            .execute(
                "UPDATE agent_requests SET state='confirmed', decided_ms=1, nonce=?1, task_id=?2",
                (&nonce, &task.id),
            )
            .unwrap();
        let near = format!(
            "{} {} {}",
            "0".repeat(64),
            nonce.to_uppercase(),
            &nonce[..31]
        );
        for (raw, expected, truncated) in [
            (format!("한{near}🌊"), format!("한{near}🌊"), false),
            (format!("한00{nonce}ff🌊"), "한00[…]ff🌊".into(), false),
            (
                format!("{}{nonce}", "x".repeat(99_998)),
                format!("{}[…", "x".repeat(99_998)),
                true,
            ),
        ] {
            db.lock()
                .execute("UPDATE tasks SET state='completed',result=?1", [&raw])
                .unwrap();
            let view = one(db.get("a", &id, 2).unwrap());
            assert!(view.answer == Some(expected));
            assert_eq!(view.truncated, truncated);
        }
    }

    #[test]
    fn reflected_nonce_is_removed_before_cutting_get_and_replay_only() {
        let db = ledger();
        let id = one(file(&db, new("1"), 0)).id;
        let nonce: String = db
            .lock()
            .query_row("SELECT nonce FROM agent_requests WHERE id=?1", [&id], |r| {
                r.get(0)
            })
            .unwrap();
        let task = db.create_task("b", "x").unwrap();
        db.lock()
            .execute(
                "UPDATE agent_requests SET state='confirmed', decided_ms=1, task_id=?1",
                [&task.id],
            )
            .unwrap();
        let prefix = "가".repeat(99_997);
        let near = &nonce[..nonce.len() - 1];
        for (raw, expected, cut) in [
            (
                format!("{nonce} {near} {nonce}"),
                format!("[…] {near} […]"),
                false,
            ),
            (format!("{prefix}{nonce}"), format!("{prefix}[…]"), false),
            (format!("{prefix}{nonce}끝"), format!("{prefix}[…]"), true),
        ] {
            db.lock()
                .execute("UPDATE tasks SET state='completed',result=?1", [&raw])
                .unwrap();
            for out in [db.get("a", &id, 2).unwrap(), file(&db, new("1"), 2)] {
                let view = one(out);
                assert!(view.answer.as_ref() == Some(&expected));
                assert_eq!(view.truncated, cut);
            }
            assert!(db.task(&task.id).unwrap().unwrap().result == Some(raw));
        }
    }

    #[test]
    fn answers_stop_before_a_scalar_that_exceeds_the_escaped_utf16_budget() {
        let db = ledger();
        let id = one(file(&db, new("1"), 0)).id;
        let task = db.create_task("b", "x").unwrap();
        db.lock()
            .execute(
                "UPDATE agent_requests SET state='confirmed', decided_ms=1, task_id=?1",
                [task.id],
            )
            .unwrap();
        for (tail, keep) in [
            ("🌊", "🌊"),
            ("🌊가", "🌊"),
            ("가🌊", "가"),
            ("가\"", "가"),
            ("가\n", "가"),
        ] {
            let prefix = format!("\"\n{}", "한".repeat(99_994));
            db.lock()
                .execute(
                    "UPDATE tasks SET state='completed',result=?1",
                    [format!("{prefix}{tail}")],
                )
                .unwrap();
            let view = one(db.get("a", &id, 2).unwrap());
            assert_eq!(view.truncated, tail != keep);
            assert!(view.answer.unwrap() == format!("{prefix}{keep}"));
        }
    }
}
