//! SQLite ledger: tasks as a materialized view over an append-only event log,
//! with trigram full-text search so Korean substrings match.

mod approvals;
mod files;
mod idempotency;
pub(crate) use idempotency::check as check_idempotency_key;
mod inbox;
mod lost;
#[cfg(test)]
mod migration_tests;
pub mod overview;
mod progress;
mod requests;
pub(crate) use requests::Requests;
#[cfg(test)]
pub(crate) mod rollback;
mod rooms;
mod routes;
pub(crate) use routes::{BlockSignal, Markers, PendingBlock, display_text};
mod runs;
mod sources;
mod state;
mod tasks;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::RwLock;

use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, Value, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params, params_from_iter};

use crate::model::{
    ApprovalKind, ApprovalState, AskOptions, Event, EventKind, HistoryQuery, Submission, Task,
    TaskRef, TaskState, Transport,
};
use crate::provider::ProviderEvent;
use crate::relay::Language;
use crate::room::RoomRef;
use crate::run::RunStop;
use crate::{Error, Result};

/// Applied in order; `PRAGMA user_version` counts the ones already applied.
const MIGRATIONS: [&str; 8] = [
    SCHEMA_V1,
    SCHEMA_V2,
    inbox::SCHEMA,
    idempotency::SCHEMA,
    rooms::SCHEMA,
    sources::SCHEMA,
    runs::SCHEMA,
    requests::SCHEMA,
];

const SCHEMA_V1: &str = "
CREATE TABLE tasks (
    id TEXT PRIMARY KEY,
    agent TEXT NOT NULL,
    prompt TEXT NOT NULL,
    state TEXT NOT NULL,
    result TEXT,
    error TEXT,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE TABLE events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id TEXT NOT NULL REFERENCES tasks(id),
    kind TEXT NOT NULL,
    text TEXT NOT NULL,
    ts_ms INTEGER NOT NULL
);
CREATE INDEX events_by_task ON events(task_id, seq);
CREATE VIRTUAL TABLE events_fts USING fts5(
    text, content='events', content_rowid='seq', tokenize='trigram'
);
CREATE TRIGGER events_fts_insert AFTER INSERT ON events BEGIN
    INSERT INTO events_fts(rowid, text) VALUES (new.seq, new.text);
END;
";

const SCHEMA_V2: &str = "
CREATE TABLE approvals (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks(id),
    agent TEXT NOT NULL,
    key TEXT NOT NULL,
    kind TEXT NOT NULL,
    question TEXT NOT NULL,
    options TEXT NOT NULL,
    state TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    UNIQUE (agent, key)
);
CREATE INDEX approvals_by_task ON approvals(task_id, state);
CREATE TABLE provider_state (
    agent TEXT NOT NULL,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    updated_ms INTEGER NOT NULL,
    PRIMARY KEY (agent, key)
);
CREATE TABLE routes (
    agent TEXT NOT NULL,
    transport TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    reason TEXT NOT NULL,
    changed_ms INTEGER NOT NULL,
    PRIMARY KEY (agent, transport)
);
";

const TASK_COLUMNS: &str = "id, agent, prompt, state, result, error, created_ms, updated_ms";

/// The search for an earlier reply can read all events of a task, so it is made only for the
/// few rows whose answer depends on it.
fn select_events(query: &HistoryQuery) -> String {
    let hidden = EventKind::hidden_kinds()
        .into_iter()
        .map(|kind| format!("'{}'", kind.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
    let visible = format!("{} OR e.kind NOT IN ({hidden})", query.include_details);
    let rows = if query.search.is_some() {
        &visible
    } else {
        "1"
    };
    format!(
        "
SELECT e.seq, e.task_id, t.agent, e.kind, CASE WHEN {visible} THEN e.text END,
    e.ts_ms, r.id, r.name, s.id, s.agent,
    CASE WHEN e.kind = 'reply' AND t.state = 'completed' THEN NOT EXISTS (
        SELECT 1 FROM events WHERE task_id = e.task_id AND kind = 'reply' AND seq < e.seq)
    ELSE 0 END,
    coalesce(t.run_step, 0) > 0, r.archived_ms IS NOT NULL
FROM events e JOIN tasks t ON t.id = e.task_id
LEFT JOIN rooms r ON r.id = t.room_id
LEFT JOIN tasks s ON s.id = t.source_task_id WHERE ({rows})"
    )
}

/// The trigram tokenizer cannot match queries shorter than three characters.
const MIN_FTS_CHARS: usize = 3;

/// Delivery rules captured before starting a transaction.
pub(crate) type Route = (
    Transport,
    Option<crate::inbox::Policy>,
    Option<crate::provider::TaskLimit>,
);

pub struct Ledger {
    conn: Mutex<Connection>,
    rollback_failed: AtomicBool,
    pickup_limits: BTreeMap<String, u32>,
    pub(crate) markers: Markers,
    lost: lost::Lost,
    #[cfg(test)]
    pub(crate) report_commit_failure: AtomicBool,
    /// Read-locked by every [`Ledger::blocking`] call until it ends.
    calls: Arc<RwLock<()>>,
}

impl Ledger {
    pub fn open(path: &Path) -> Result<Self> {
        if path != Path::new(":memory:") {
            files::make_private(path)?;
        }
        let conn = Connection::open(path)?;
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        migrate(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            rollback_failed: AtomicBool::new(false),
            pickup_limits: BTreeMap::new(),
            markers: Markers::beside(path),
            lost: lost::Lost::default(),
            #[cfg(test)]
            report_commit_failure: Default::default(),
            calls: Arc::default(),
        })
    }

    pub fn create_task(&self, agent: &str, prompt: &str) -> Result<Task> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let task = insert_task(&tx, agent, prompt)?;
        tx.commit()?;
        Ok(task)
    }

    /// Creates the task unless the kill switch holds the agent's `transport` off. The check
    /// and the insert share one write transaction, taken before the check so no other
    /// writer can commit a block in between.
    pub fn create_task_on(&self, agent: &str, transport: Transport, prompt: &str) -> Result<Task> {
        self.submit(agent, (transport, None, None), prompt)
    }

    pub(crate) fn submit(&self, agent: &str, route: Route, prompt: &str) -> Result<Task> {
        Ok(self
            .submit_once(agent, route, prompt, AskOptions::default())?
            .task)
    }

    /// An idempotency key the agent already has a task for returns that task and creates
    /// nothing, also while the route is off.
    pub(crate) fn submit_once(
        &self,
        agent: &str,
        route: Route,
        prompt: &str,
        options: AskOptions<'_>,
    ) -> Result<Submission> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(task) = idempotency::find(&tx, agent, prompt, options)? {
            return Ok(Submission {
                task,
                existing: true,
            });
        }
        if let Some(room_id) = options.room_id
            && runs::is_active(&tx, room_id)?
        {
            return Err(Error::RunActive);
        }
        let task = create(&tx, agent, route, prompt, options)?;
        if let Some(run) = options.run {
            runs::start(&tx, &task, run)?;
        }
        self.commit(tx, true, Some((&task.id, route)))?;
        Ok(Submission {
            task,
            existing: false,
        })
    }

    /// Appends the event and applies it to the task. Excess progress is replaced by
    /// a single notice per task. A task in a terminal state keeps its
    /// state and approvals; the event is only logged. The transition to a terminal state
    /// closes the task's still-pending approvals.
    pub fn record(&self, task_id: &str, event: &ProviderEvent) -> Result<Task> {
        self.record_with_state(task_id, event, None)
    }

    /// [`Ledger::record`] that also stores the provider state `(agent, key, value)` in the same
    /// transaction.
    pub(crate) fn record_with_state(
        &self,
        task_id: &str,
        event: &ProviderEvent,
        write: Option<(&str, &str, &str)>,
    ) -> Result<Task> {
        self.recording(task_id, None, |tx| {
            let current =
                load_task(tx, task_id)?.ok_or_else(|| Error::TaskNotFound(task_id.into()))?;
            let task = Self::append(tx, current, event, now_ms())?;
            if let Some((agent, key, value)) = write {
                state::put(tx, agent, key, value)?;
            }
            Ok(task)
        })
    }

    fn append(tx: &Connection, current: Task, event: &ProviderEvent, now: i64) -> Result<Task> {
        if !insert_event(tx, &current.id, event, now)? {
            progress::note(tx, &current.id, progress::Note::Omission, now)?;
        }
        Self::apply_event(tx, current, event, now)
    }

    fn apply_event(
        tx: &Connection,
        current: Task,
        event: &ProviderEvent,
        now: i64,
    ) -> Result<Task> {
        let task = if current.state.is_terminal() {
            current
        } else {
            let resumes = match event {
                ProviderEvent::Approval(request) => {
                    approvals::upsert(tx, &current, request, now)?;
                    false
                }
                ProviderEvent::ApprovalResolved { key, outcome } => {
                    approvals::resolve(tx, &current, key, *outcome, now)?
                }
                ProviderEvent::Delivered
                | ProviderEvent::LeaseExpired
                | ProviderEvent::Progress(_)
                | ProviderEvent::Note(_)
                | ProviderEvent::Reply(_)
                | ProviderEvent::Failed(_) => false,
            };
            let next = apply(current, event, now, resumes);
            if next.state.is_terminal() {
                approvals::close_pending(tx, &next.id, now)?;
            }
            runs::settle(tx, &next)?;
            tx.execute(
                "UPDATE tasks SET state = ?2, result = ?3, error = ?4, updated_ms = ?5 WHERE id = ?1",
                params![next.id, next.state, next.result, next.error, next.updated_ms],
            )?;
            next
        };
        Ok(task)
    }

    pub fn task(&self, id: &str) -> Result<Option<Task>> {
        load_current(&*self.standalone()?, id)
    }

    /// Runs `call` on the blocking pool so SQLite never stalls the async runtime.
    pub(crate) async fn blocking<T, F>(self: &Arc<Self>, call: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Ledger) -> Result<T> + Send + 'static,
    {
        let ledger = Arc::clone(self);
        let running = Arc::clone(&self.calls).read_owned().await;
        let call = move || {
            // Cancelling the caller does not stop this, so the call itself says when it is over.
            let _running = running;
            call(&ledger)
        };
        match tokio::task::spawn_blocking(call).await {
            Ok(result) => result,
            Err(err) if err.is_panic() => std::panic::resume_unwind(err.into_panic()),
            Err(_) => Err(Error::ShuttingDown),
        }
    }

    /// Waits until no [`Ledger::blocking`] call runs, also one whose caller was cancelled.
    pub(crate) async fn idle(&self) {
        drop(self.calls.write().await);
    }

    pub(crate) fn fail_interrupted_tasks(&self) -> Result<()> {
        // First, so that the failures below are not taken for the reason.
        self.end_interrupted_runs()?;
        let ids = {
            let conn = self.standalone()?;
            let mut stmt = conn.prepare(
                "SELECT id FROM tasks WHERE state NOT IN (?1, ?2)
                AND NOT EXISTS (SELECT 1 FROM inbox WHERE task_id=tasks.id)",
            )?;
            stmt.query_map([TaskState::Completed, TaskState::Failed], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let failure = ProviderEvent::Failed(
            "the daemon stopped before the agent finished; not re-sent".into(),
        );
        for id in ids {
            self.record(&id, &failure)?;
        }
        Ok(())
    }

    /// The newest matching events, oldest first.
    pub fn history(&self, query: &HistoryQuery) -> Result<Vec<Event>> {
        let mut sql = select_events(query);
        let mut args: Vec<Value> = Vec::new();
        if let Some(agent) = &query.agent {
            sql.push_str(" AND t.agent = ?");
            args.push(agent.clone().into());
        }
        if let Some(task_id) = &query.task_id {
            sql.push_str(" AND e.task_id = ?");
            args.push(task_id.clone().into());
        }
        if let Some(room_id) = &query.room_id {
            sql.push_str(" AND t.room_id = ?");
            args.push(room_id.clone().into());
        }
        for kind in &query.exclude_kinds {
            sql.push_str(" AND e.kind <> ?");
            args.push(kind.as_str().to_owned().into());
        }
        if let Some(search) = query
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if search.contains('\0') {
                return Err(Error::Protocol("search must not contain NUL".into()));
            }
            if search.chars().count() >= MIN_FTS_CHARS {
                sql.push_str(
                    " AND e.seq IN (SELECT rowid FROM events_fts WHERE events_fts MATCH ?)",
                );
                args.push(fts_phrase(search).into());
            } else {
                sql.push_str(" AND e.text LIKE ? ESCAPE '\\'");
                args.push(like_pattern(search).into());
            }
        }
        sql.push_str(" ORDER BY e.seq DESC LIMIT ?");
        args.push(i64::from(query.limit.clamp(1, 1000)).into());

        let conn = self.standalone()?;
        let mut stmt = conn.prepare(&sql)?;
        let mut remaining = crate::MAX_REPLY_BYTES;
        let mut events = Vec::new();
        for row in stmt.query_map(params_from_iter(args.iter()), event_from_row)? {
            let event = row?;
            remaining = remaining
                .checked_sub(event.text.as_ref().map_or(0, |text| text.raw().len()))
                .ok_or(Error::HistoryTooLarge)?;
            events.push(event);
        }
        events.reverse();
        Ok(events)
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // BEGIN itself fails if the previous transaction is still open.
        self.lock_with_status().0
    }

    /// Operations without their own BEGIN must not use an uncommitted view.
    fn standalone(&self) -> Result<MutexGuard<'_, Connection>> {
        let (conn, recovered) = self.lock_with_status();
        recovered?;
        Ok(conn)
    }

    fn lock_with_status(&self) -> (MutexGuard<'_, Connection>, rusqlite::Result<()>) {
        let conn = self.conn.lock().unwrap_or_else(|err| err.into_inner());
        // No transaction spans guards. Drop may have tried and failed to roll back.
        let recovered = if conn.is_autocommit() {
            Ok(())
        } else {
            conn.execute_batch("ROLLBACK")
        };
        if let Err(err) = &recovered {
            if !self.rollback_failed.swap(true, Ordering::SeqCst) {
                tracing::error!(%err, "could not roll back the previous ledger transaction");
            }
        } else {
            self.rollback_failed.store(false, Ordering::SeqCst);
        }
        (conn, recovered)
    }
}

fn migrate(conn: &Connection) -> Result<()> {
    let version: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let applied = usize::try_from(version).unwrap_or(usize::MAX);
    if applied > MIGRATIONS.len() {
        return Err(Error::Config(format!(
            "ledger schema version {version} is newer than this build supports ({})",
            MIGRATIONS.len()
        )));
    }
    for (index, schema) in MIGRATIONS.iter().enumerate().skip(applied) {
        let target = index + 1;
        conn.execute_batch(&format!(
            "BEGIN; {schema} PRAGMA user_version = {target}; COMMIT;"
        ))?;
    }
    Ok(())
}

/// `resumes` is true when an approval this task waited on closed and none is left pending.
fn apply(mut task: Task, event: &ProviderEvent, now: i64, resumes: bool) -> Task {
    match event {
        ProviderEvent::LeaseExpired => task.state = TaskState::Submitted,
        ProviderEvent::Delivered | ProviderEvent::Progress(_) | ProviderEvent::Note(_) => {
            if task.state == TaskState::Submitted {
                task.state = TaskState::Working;
            }
        }
        ProviderEvent::Approval(request) => task.state = request.kind.waiting_state(),
        ProviderEvent::ApprovalResolved { .. } => {
            if resumes && task.state.is_waiting_for_user() {
                task.state = TaskState::Working;
            }
        }
        ProviderEvent::Reply(text) => {
            task.state = TaskState::Completed;
            task.result = Some(text.clone());
        }
        ProviderEvent::Failed(reason) => {
            task.state = TaskState::Failed;
            task.error = Some(reason.clone());
        }
    }
    task.updated_ms = now;
    task
}

/// Stores a new task with all that belongs to it, unless its route, room or source refuses it.
fn create(
    tx: &Connection,
    agent: &str,
    (transport, policy, limit): Route,
    prompt: &str,
    options: AskOptions<'_>,
) -> Result<Task> {
    if let Some(block) = routes::stored_block(tx, agent, transport)? {
        return Err(Error::RouteDisabled {
            agent: agent.to_owned(),
            transport,
            reason: block.reason(),
        });
    }
    if let Some(policy) = policy {
        policy.check_task(agent, prompt)?;
    }
    if let Some(limit) = limit {
        limit.check(agent, prompt)?;
    }
    let mut task = insert_task(tx, agent, prompt)?;
    if let Some(room_id) = options.room_id {
        rooms::assign(tx, &mut task, room_id)?;
    }
    if let Some(source_id) = options.source_task_id {
        sources::assign(tx, &mut task, source_id)?;
    }
    if let Some(key) = options.idempotency_key {
        idempotency::assign(tx, &task.id, key)?;
    }
    if let Some(policy) = policy {
        tx.execute(
            "INSERT INTO inbox(task_id,deadline,max_claims) VALUES(?1,?2,?3)",
            params![
                task.id,
                task.created_ms + i64::from(policy.expire_secs) * 1000,
                policy.max_claims
            ],
        )?;
    }
    Ok(task)
}

fn insert_task(conn: &Connection, agent: &str, prompt: &str) -> Result<Task> {
    let now = now_ms();
    let task = Task {
        id: uuid::Uuid::now_v7().to_string(),
        agent: agent.to_owned(),
        prompt: prompt.into(),
        state: TaskState::Submitted,
        result: None,
        error: None,
        created_ms: now,
        updated_ms: now,
        maybe_handled: false,
        room: None,
        source: None,
        passed_to: Vec::new(),
    };
    conn.execute(
        &format!("INSERT INTO tasks ({TASK_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"),
        params![
            task.id,
            task.agent,
            task.prompt,
            task.state,
            task.result,
            task.error,
            task.created_ms,
            task.updated_ms
        ],
    )?;
    write_event(
        conn,
        &task.id,
        EventKind::Submitted,
        prompt,
        task.created_ms,
    )?;
    Ok(task)
}

/// Returns false only for a progress report that exceeds this task's budget.
fn insert_event(
    conn: &Connection,
    task_id: &str,
    event: &ProviderEvent,
    ts_ms: i64,
) -> Result<bool> {
    match event {
        ProviderEvent::Progress(text) if !progress::fits(conn, task_id, text.raw())? => {
            return Ok(false);
        }
        ProviderEvent::Note(text) => {
            progress::note(conn, task_id, progress::Note::Adapter(text), ts_ms)?;
        }
        ProviderEvent::Delivered
        | ProviderEvent::LeaseExpired
        | ProviderEvent::Progress(_)
        | ProviderEvent::Approval(_)
        | ProviderEvent::ApprovalResolved { .. }
        | ProviderEvent::Reply(_)
        | ProviderEvent::Failed(_) => {
            write_event(conn, task_id, event.kind(), &event.text(), ts_ms)?;
        }
    }
    Ok(true)
}

fn write_event(
    conn: &Connection,
    task_id: &str,
    kind: EventKind,
    text: &str,
    ts_ms: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO events (task_id, kind, text, ts_ms) VALUES (?1, ?2, ?3, ?4)",
        params![task_id, kind, text, ts_ms],
    )?;
    Ok(())
}

fn load_task(conn: &Connection, id: &str) -> Result<Option<Task>> {
    Ok(conn
        .query_row(
            &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1"),
            [id],
            task_from_row,
        )
        .optional()?)
}

/// [`load_task`] with what other tables and tasks say about it filled in.
fn load_current(conn: &Connection, id: &str) -> Result<Option<Task>> {
    let Some(mut task) = load_task(conn, id)? else {
        return Ok(None);
    };
    task.maybe_handled = task.state == TaskState::Failed && inbox::was_claimed(conn, id)?;
    task.room = rooms::of_task(conn, id)?;
    task.source = sources::of_task(conn, id)?;
    task.passed_to = sources::passed_to(conn, id)?;
    Ok(Some(task))
}

/// Reads `TASK_COLUMNS`; `load_current` fills in the fields that are not among them.
fn task_from_row(row: &Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        agent: row.get(1)?,
        prompt: row.get(2)?,
        state: row.get(3)?,
        result: row.get(4)?,
        error: row.get(5)?,
        created_ms: row.get(6)?,
        updated_ms: row.get(7)?,
        maybe_handled: false,
        room: None,
        source: None,
        passed_to: Vec::new(),
    })
}

fn event_from_row(row: &Row<'_>) -> rusqlite::Result<Event> {
    let room = match row.get(6)? {
        Some(id) => Some(RoomRef {
            id,
            name: row.get(7)?,
            archived: row.get(12)?,
        }),
        None => None,
    };
    let source = match row.get(8)? {
        Some(id) => Some(TaskRef {
            id,
            agent: row.get(9)?,
        }),
        None => None,
    };
    Ok(Event {
        seq: row.get(0)?,
        task_id: row.get(1)?,
        agent: row.get(2)?,
        kind: row.get(3)?,
        text: row.get(4)?,
        ts_ms: row.get(5)?,
        room,
        source,
        is_result: row.get(10)?,
        automatic: row.get(11)?,
    })
}

/// Quotes user input as one FTS5 phrase so its punctuation is not query syntax.
fn fts_phrase(search: &str) -> String {
    format!("\"{}\"", search.replace('"', "\"\""))
}

fn like_pattern(search: &str) -> String {
    let escaped = search
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

pub(crate) fn now_ms() -> i64 {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is before 1970");
    i64::try_from(since_epoch.as_millis()).expect("timestamp fits in i64")
}

impl FromSql for crate::text::ExternalText {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        String::column_result(value).map(Self::from)
    }
}

impl ToSql for crate::text::ExternalText {
    fn to_sql(&self, target: Assign<'_>) -> rusqlite::Result<()> {
        self.raw().to_sql(target)
    }
}

macro_rules! sql_text_enum {
    ($ty:ty) => {
        impl ToSql for $ty {
            fn to_sql(&self, target: Assign<'_>) -> rusqlite::Result<()> {
                self.as_str().to_sql(target)
            }
        }

        impl FromSql for $ty {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                let text = value.as_str()?;
                <$ty>::parse(text).ok_or_else(|| {
                    FromSqlError::Other(format!("unknown {} `{text}`", stringify!($ty)).into())
                })
            }
        }
    };
}

sql_text_enum!(TaskState);
sql_text_enum!(EventKind);
sql_text_enum!(ApprovalKind);
sql_text_enum!(ApprovalState);
sql_text_enum!(Transport);
sql_text_enum!(RunStop);
sql_text_enum!(Language);
sql_text_enum!(crate::request::RequestState);

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    use crate::hub::Hub;
    use crate::ipc::{Client, Server};
    use crate::model::{Capabilities, Delivery, Transport};
    use crate::provider::{EventSink, OutboundTask, Provider, ProviderError};
    use tokio::io::AsyncReadExt;
    use tokio::net::UnixStream;
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    struct PendingAgent;

    #[async_trait::async_trait]
    impl Provider for PendingAgent {
        fn id(&self) -> &str {
            "pending"
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities {
                delivery: Delivery::Inbound,
                transport: Transport::Local,
                wakeable: false,
                files: false,
                approvals: false,
            }
        }

        async fn send(&self, _: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
            sink.emit(ProviderEvent::Delivered)
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_fences_blocked_ask_before_first_restart() {
        let (ledger, dir) = ledger();
        let socket = crate::socket_path(dir.path());
        let path = crate::ledger_path(dir.path());
        let server = Server::bind(&socket).await.unwrap();
        let (blocked, busy) = oneshot::channel();
        let mut blocked = Some(blocked);
        let (release, gate) = std::sync::mpsc::channel();
        // Only ends a test that hangs.
        let bound = Duration::from_secs(60);
        ledger
            .lock()
            .busy_handler(Some(move |_| {
                blocked.take().is_some_and(|signal| signal.send(()).is_ok())
                    && gate.recv_timeout(bound).is_ok()
            }))
            .unwrap();
        let hub = Arc::new(Hub::new(ledger, vec![Arc::new(PendingAgent)]).unwrap());
        let mut blocker = Connection::open(&path).unwrap();
        let tx = blocker
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        let (stop, shutdown) = oneshot::channel();
        let running = server.run(Arc::clone(&hub), async { shutdown.await.unwrap() });
        tokio::pin!(running);
        let mut idle = UnixStream::connect(&socket).await.unwrap();
        let client = Client::new(socket.clone());
        let request = tokio::spawn(async move { client.ask("pending", "during-stop").await });

        tokio::select! {
            result = &mut running => panic!("server exited before shutdown: {result:?}"),
            signal = timeout(bound, busy) => signal.unwrap().unwrap(),
        }
        stop.send(()).unwrap();
        // Poll shutdown through the admission barrier while SQLite still owns the write lock.
        tokio::select! {
            biased;
            result = &mut running => panic!("released ownership during insert: {result:?}"),
            () = std::future::ready(()) => {}
        }
        assert!(matches!(
            Server::bind(&socket).await,
            Err(Error::DaemonRunning)
        ));
        tx.rollback().unwrap();
        release.send(()).unwrap();
        timeout(bound, running).await.unwrap().unwrap();
        assert_eq!(
            timeout(bound, idle.read(&mut [0])).await.unwrap().unwrap(),
            0
        );
        assert!(matches!(
            hub.submit("pending", "late").await,
            Err(Error::ShuttingDown)
        ));
        let events = hub
            .history(&HistoryQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].text, Some("during-stop".into()));
        assert_eq!(events[1].kind, EventKind::Failed);
        let id = &events[0].task_id;
        match timeout(bound, request).await.unwrap().unwrap() {
            Ok(accepted) => assert_eq!(&accepted.id, id),
            Err(Error::Io(_) | Error::Protocol(_)) => {}
            Err(err) => panic!("unexpected submission error: {err}"),
        }

        let restarted = Server::bind(&socket).await.unwrap();
        let next = Arc::new(Hub::new(Ledger::open(&path).unwrap(), vec![]).unwrap());
        let task = next.task(id).await.unwrap();
        assert_eq!(task.state, TaskState::Failed);
        assert_eq!(
            task.error.as_ref().map(|text| text.raw()),
            Some("the daemon stopped before the agent finished; not re-sent")
        );
        assert_eq!(
            next.history(&HistoryQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap(),
            events
        );
        restarted.run(next, async {}).await.unwrap();
    }

    async fn assert_locked(socket: &Path) {
        let refused = Server::bind(socket).await.err();
        let refused = refused.expect("the lock was released").to_string();
        assert!(refused.contains("a daemon is already running"), "{refused}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_that_leaves_the_reconciliation_running_keeps_the_daemon_lock() {
        let (ledger, dir) = ledger();
        let (socket, path) = (dir.path().join("nunchi.sock"), dir.path().join("ledger.db"));
        let server = Server::bind(&socket).await.unwrap();
        let (blocked, busy) = oneshot::channel();
        let mut blocked = Some(blocked);
        let (release, gate) = std::sync::mpsc::channel();
        ledger
            .lock()
            .busy_handler(Some(move |_| {
                blocked.take().is_some_and(|signal| signal.send(()).is_ok())
                    // Only ends a test that hangs.
                    && gate.recv_timeout(Duration::from_secs(60)).is_ok()
            }))
            .unwrap();
        let hub = Arc::new(Hub::new(ledger, vec![]).unwrap());
        Ledger::open(&path).unwrap().create_task("a", "x").unwrap();
        let other = Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let time_runs_out = async {
            busy.await.unwrap();
            tokio::time::advance(crate::ipc::STOP_LIMIT).await;
        };
        let (stopped, ()) = tokio::join!(server.run(hub, async {}), time_runs_out);
        stopped.unwrap();
        assert_locked(&socket).await;
        other.execute_batch("COMMIT").unwrap();
        release.send(()).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_waits_for_a_ledger_call_whose_caller_is_gone_or_keeps_the_daemon_lock() {
        let (ledger, dir) = ledger();
        let ledger = Arc::new(ledger);
        let counted = ledger.blocking(|ledger| Ok(ledger.calls.try_write().is_err()));
        assert!(counted.await.unwrap(), "the call does not show as running");
        let ledger = Arc::into_inner(ledger).unwrap();
        // Stands for such a call. One on a real thread would keep the paused clock from moving.
        let _call = Arc::clone(&ledger.calls).read_owned().await;
        let socket = dir.path().join("nunchi.sock");
        let server = Server::bind(&socket).await.unwrap();
        let hub = Arc::new(Hub::new(ledger, vec![]).unwrap());
        server.run(hub, async {}).await.unwrap();
        assert_locked(&socket).await;
    }

    #[test]
    fn a_reconciliation_that_gets_its_thread_after_the_deadline_does_nothing() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let (ledger, dir) = ledger();
            let hub = Hub::new(ledger, vec![]).unwrap();
            let other = Ledger::open(&dir.path().join("ledger.db")).unwrap();
            let id = other.create_task("a", "x").unwrap().id;
            let (release, gate) = std::sync::mpsc::channel::<()>();
            tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(60)));
            let limit = Duration::from_secs(1);
            let deadline = tokio::time::Instant::now() + limit;
            let (failed, ()) = tokio::join!(
                hub.fail_interrupted_tasks(deadline),
                tokio::time::advance(limit)
            );
            assert!(!failed.unwrap());
            release.send(()).unwrap();
            // Uses the same thread, so the late call is over by then.
            assert_eq!(hub.task(&id).await.unwrap().state, TaskState::Submitted);
        });
    }

    fn ledger() -> (Ledger, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (Ledger::open(&dir.path().join("ledger.db")).unwrap(), dir)
    }

    fn search(ledger: &Ledger, text: &str) -> Vec<Event> {
        ledger
            .history(&HistoryQuery {
                search: Some(text.into()),
                limit: 50,
                ..Default::default()
            })
            .unwrap()
    }

    #[test]
    fn event_is_recorded_after_another_connection_finishes_writing() {
        let (ledger, dir) = ledger();
        let id = ledger.create_task("pickle", "x").unwrap().id;
        let other = Connection::open(dir.path().join("ledger.db")).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        // The other writer commits only once the event is blocked on its lock.
        ledger
            .lock()
            .busy_handler(Some(move |_| other.execute_batch("COMMIT").is_ok()))
            .unwrap();
        let task = ledger.record(&id, &ProviderEvent::Reply("ok".into()));
        assert_eq!(
            task.unwrap().result.as_ref().map(|text| text.raw()),
            Some("ok")
        );
    }

    #[test]
    fn search_matches_korean_substrings_and_short_queries() {
        let (ledger, _dir) = ledger();
        ledger
            .create_task("pickle", "피클한테 토요일 저녁 예약 부탁해")
            .unwrap();

        assert_eq!(search(&ledger, "저녁 예약").len(), 1);
        assert_eq!(
            search(&ledger, "예약").len(),
            1,
            "two-character queries fall back to LIKE"
        );
        assert!(search(&ledger, "점심 예약").is_empty());
        assert!(search(&ledger, "100%").is_empty());
        ledger.create_task("pickle", "50%").unwrap();
        ledger.create_task("pickle", "a_b").unwrap();
        for (needle, expected) in [("%", "50%"), ("_", "a_b")] {
            let matches = search(&ledger, needle);
            assert_eq!(matches.len(), 1);
            assert_eq!(matches[0].text.as_ref().unwrap().raw(), expected);
        }
    }

    #[test]
    fn nul_search_is_rejected_before_sql() {
        let (ledger, _dir) = ledger();
        for needle in ["\0", "a\0b"] {
            let err = ledger
                .history(&HistoryQuery {
                    search: Some(needle.into()),
                    ..Default::default()
                })
                .unwrap_err();
            assert!(matches!(err, Error::Protocol(message) if message.contains("NUL")));
        }
    }

    #[test]
    fn history_stops_at_text_limit_before_decoding_older_rows() {
        let (ledger, _dir) = ledger();
        let task = ledger.create_task("echo", "start").unwrap();
        // A malformed older row would mask the size error if the query kept decoding.
        ledger
            .lock()
            .execute(
                "INSERT INTO events(task_id, kind, text, ts_ms) VALUES (?1, 'invalid', '', 0)",
                [&task.id],
            )
            .unwrap();
        // Final replies can still exceed the history limit together.
        let other = ledger.create_task("echo", "next").unwrap();
        let reply = ProviderEvent::Reply("\0".repeat((8 << 20) + 1).into());
        ledger.record(&task.id, &reply).unwrap();
        ledger.record(&other.id, &reply).unwrap();
        let err = ledger
            .history(&HistoryQuery {
                limit: 4,
                ..Default::default()
            })
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "history reply exceeds 16777216 bytes; narrow the history query: lower the limit or add a search term"
        );
    }

    #[test]
    fn hidden_history_text_neither_loads_nor_spends_the_reply_budget() {
        let (ledger, _dir) = ledger();
        let id = ledger.create_task("echo", "x").unwrap().id;
        write_event(&ledger.lock(), &id, EventKind::Approval, "private", 1).unwrap();
        let public = HistoryQuery {
            limit: 2,
            ..Default::default()
        };
        let full = HistoryQuery {
            include_details: true,
            ..public.clone()
        };
        let before = ledger.history(&public).unwrap();
        assert_eq!(before.len(), 2);
        // Hold all metadata fixed. The submission spends one byte.
        let sql = "UPDATE events SET text = CAST(zeroblob(?) AS TEXT) WHERE kind = 'approval'";
        let max = i64::try_from(crate::MAX_REPLY_BYTES).unwrap();
        let resize = |bytes: i64| ledger.lock().execute(sql, [bytes]).unwrap();
        resize(max);
        assert_eq!(ledger.history(&public).unwrap(), before);
        assert!(matches!(ledger.history(&full), Err(Error::HistoryTooLarge)));
        resize(max - 1);
        assert_eq!(ledger.history(&public).unwrap(), before);
        assert_eq!(ledger.history(&full).unwrap().len(), 2);
        assert!(!serde_json::to_string(&before).unwrap().contains("private"));
    }

    #[test]
    fn excluded_kinds_never_match_a_search_or_fill_the_limit() {
        let (ledger, _dir) = ledger();
        let task = ledger.create_task("echo", "start").unwrap();
        for step in 0..2 {
            let progress = ProviderEvent::Progress(format!("code 987654 step {step}").into());
            ledger.record(&task.id, &progress).unwrap();
        }
        for n in 0..3 {
            let approval = ProviderEvent::Approval(crate::provider::ApprovalRequest {
                key: format!("otp-{n}"),
                kind: ApprovalKind::Otp,
                question: "enter 987654".into(),
                options: Vec::new(),
            });
            ledger.record(&task.id, &approval).unwrap();
        }
        for term in ["987654", "98"] {
            let query = |include_details| HistoryQuery {
                search: Some(term.into()),
                limit: 2,
                include_details,
                ..Default::default()
            };
            let unfiltered = ledger.history(&query(true)).unwrap();
            assert_eq!(unfiltered.len(), 2);
            assert!(
                unfiltered.iter().all(|e| e.kind == EventKind::Approval),
                "{term}"
            );
            let kept = ledger.history(&query(false)).unwrap();
            let texts: Vec<_> = kept.into_iter().map(|e| e.text.unwrap()).collect();
            assert_eq!(
                texts,
                ["code 987654 step 0", "code 987654 step 1"],
                "{term}"
            );
        }
    }

    #[test]
    fn history_filters_by_agent_and_keeps_chronological_order() {
        let (ledger, _dir) = ledger();
        let pickle = ledger.create_task("pickle", "first").unwrap();
        ledger.create_task("muse", "other").unwrap();
        ledger
            .record(&pickle.id, &ProviderEvent::Reply("second".into()))
            .unwrap();

        let events = ledger
            .history(&HistoryQuery {
                agent: Some("pickle".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        let texts: Vec<_> = events.into_iter().map(|e| e.text.unwrap()).collect();
        assert_eq!(texts, ["first", "second"]);
    }

    #[test]
    fn terminal_state_is_sticky_but_late_events_are_logged() {
        let (ledger, _dir) = ledger();
        let task = ledger.create_task("pickle", "book a table").unwrap();
        ledger
            .record(&task.id, &ProviderEvent::Reply("booked".into()))
            .unwrap();
        let after = ledger
            .record(&task.id, &ProviderEvent::Failed("late error".into()))
            .unwrap();

        assert_eq!(after.state, TaskState::Completed);
        assert_eq!(after.result.as_ref().map(|text| text.raw()), Some("booked"));
        assert_eq!(after.error, None);
        let kinds: Vec<_> = ledger
            .history(&HistoryQuery {
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .map(|e| e.kind)
            .collect();
        assert_eq!(
            kinds,
            [EventKind::Submitted, EventKind::Reply, EventKind::Failed]
        );
    }

    #[test]
    fn a_late_reply_does_not_replace_the_result() {
        let (ledger, _dir) = ledger();
        let task = ledger.create_task("pickle", "book a table").unwrap();
        for reply in ["booked", "booked elsewhere"] {
            let reply = ProviderEvent::Reply(reply.into());
            ledger.record(&task.id, &reply).unwrap();
        }
        let stored = ledger.task(&task.id).unwrap().unwrap();
        assert_eq!(
            stored.result.as_ref().map(|text| text.raw()),
            Some("booked")
        );
    }

    #[test]
    fn reopening_keeps_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.db");
        let id = Ledger::open(&path)
            .unwrap()
            .create_task("echo", "hi")
            .unwrap()
            .id;

        let reopened = Ledger::open(&path).unwrap();
        assert_eq!(reopened.task(&id).unwrap().unwrap().prompt, "hi");
    }

    #[test]
    fn recording_for_an_unknown_task_fails() {
        let (ledger, _dir) = ledger();
        let err = ledger
            .record("missing", &ProviderEvent::Delivered)
            .unwrap_err();
        assert!(matches!(err, Error::TaskNotFound(id) if id == "missing"));
    }
}
