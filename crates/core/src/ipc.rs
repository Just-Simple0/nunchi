//! Daemon IPC: one newline-delimited JSON request and one reply per Unix-socket connection.

mod offline;

use crate::text::ExternalText;
use offline::{HomeLock, daemon_lock};
pub use offline::{block_login, daemon_lock_held};
use std::fs::Permissions;
use std::future::Future;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};

use crate::hub::Hub;
use crate::inbox::{Action, Outcome};
use crate::ledger::overview::TaskOverview;
use crate::model::{
    AgentInfo, Approval, ApprovalQuery, ApprovalState, AskOptions, Event, HistoryQuery, Route,
    Submission, Task, TaskPage, TaskQuery,
};
use crate::request::{AgentRequests, Decision, DecisionOutcome, RequestQuery};
use crate::room::{NewRoom, Room, RoomChange, RoomPage, RoomQuery};
use crate::run::{RunStop, StartRun};
use crate::{Error, MAX_REPLY_BYTES, Result};

pub const PROTOCOL_VERSION: u32 = 3;
/// Longest single `wait`, so a client cannot hold a connection open forever.
pub const MAX_WAIT: Duration = Duration::from_secs(600);
/// Longest that [`Server::run`] takes to end after the shutdown signal. launchd kills the daemon
/// after 40 seconds, and one write to a busy ledger alone can take 5. When it passes, the daemon
/// lock stays held until the process ends.
pub const STOP_LIMIT: Duration = Duration::from_secs(15);
pub(crate) const MAX_REQUEST_BYTES: usize = 1 << 20;
/// Starts of the errors a daemon answers when it does not know the request, or a field of
/// one it does, as an older build does for a newer one.
const UNKNOWN_PREFIXES: [&str; 2] = [
    "malformed request: unknown variant",
    "malformed request: unknown field",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Agents {},
    Ask {
        agent: String,
        prompt: ExternalText,
        /// Added after protocol 3 shipped: an older daemon refuses a request that has it, like
        /// `Tasks` below, so a key is never ignored.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idempotency_key: Option<String>,
        /// Added later still, and refused by an older daemon in the same way.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        room_id: Option<String>,
        /// Added after `room_id`, likewise.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_task_id: Option<String>,
        /// Added after `source_task_id`, likewise. Only the dashboard sends it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run: Option<StartRun>,
    },
    Status {
        task_id: String,
    },
    Wait {
        task_id: String,
        timeout_ms: u64,
    },
    History(HistoryQuery),
    /// Added after protocol 3 shipped: an older daemon refuses it, which the client reports
    /// as [`Error::DaemonOutdated`], and keeps serving the other requests.
    Tasks(TaskQuery),
    /// All three task groups in one read. Older v3 daemons reject this variant.
    TaskOverview {},
    AgentRequests(RequestQuery),
    DecideRequest {
        id: String,
        decision: Decision,
    },
    SetRequester {
        agent: String,
        allowed: bool,
    },
    /// The three room requests were added like `Tasks`.
    Rooms(RoomQuery),
    CreateRoom(NewRoom),
    ChangeRoom(RoomChange),
    /// Added like the room requests. Only the dashboard sends it.
    StopRun {
        run_id: String,
    },
    Inbox {
        agent: String,
        action: Action,
    },
    /// Lists approvals; there is deliberately no request that answers one.
    Approvals(ApprovalQuery),
    Routes {},
    DisableRoute {
        agent: String,
        reason: ExternalText,
    },
    /// Re-enables a route the kill switch turned off. Only the CLI's interactive
    /// confirmation sends this; MCP must never expose it.
    EnableRoute {
        agent: String,
        changed_ms: i64,
        #[serde(default)]
        confirm: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Reply {
    Agents(Vec<AgentInfo>),
    Task(Task),
    /// The task an `Ask` with an already used idempotency key returns; that request sent nothing.
    Existing(Task),
    History(Vec<Event>),
    Tasks(TaskPage),
    TaskOverview(TaskOverview),
    AgentRequests(AgentRequests),
    Decided(DecisionOutcome),
    RequesterSet,
    Rooms(RoomPage),
    Room(Room),
    Inbox(Outcome),
    Approvals(Vec<Approval>),
    Routes(Vec<Route>),
    Route(Route),
    Error(ExternalText),
}

impl Reply {
    fn name(&self) -> &'static str {
        match self {
            Self::Agents(_) => "agents",
            Self::Task(_) => "task",
            Self::Existing(_) => "existing",
            Self::History(_) => "history",
            Self::Tasks(_) => "tasks",
            Self::TaskOverview(_) => "task_overview",
            Self::AgentRequests(_) => "agent_requests",
            Self::Decided(_) => "decided",
            Self::RequesterSet => "requester_set",
            Self::Rooms(_) => "rooms",
            Self::Room(_) => "room",
            Self::Inbox(_) => "inbox",
            Self::Approvals(_) => "approvals",
            Self::Routes(_) => "routes",
            Self::Route(_) => "route",
            Self::Error(_) => "error",
        }
    }
}

pub struct ApprovalPage {
    /// Pending ones first, the newest of each first.
    pub list: Vec<Approval>,
    /// Some were left out: pending ones are kept first, then the newest.
    pub partial: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope<T> {
    v: u32,
    body: T,
}

pub struct Server {
    listener: UnixListener,
    path: PathBuf,
    socket: std::fs::Metadata,
    lock: HomeLock,
}

fn remove_same_socket(path: &Path, original: &std::fs::Metadata) -> std::io::Result<()> {
    let current = std::fs::symlink_metadata(path)?;
    if current.file_type().is_socket()
        && current.dev() == original.dev()
        && current.ino() == original.ino()
    {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

impl Server {
    pub async fn bind(path: &Path) -> Result<Self> {
        let lock = daemon_lock(path)?.ok_or(Error::DaemonRunning)?;
        if let Ok(existing) = std::fs::symlink_metadata(path) {
            if !existing.file_type().is_socket() {
                return Err(Error::Config(format!("not a socket: {}", path.display())));
            }
            match UnixStream::connect(path).await {
                Ok(_) => {
                    return Err(Error::Config(format!(
                        "a daemon is already listening on {}",
                        path.display()
                    )));
                }
                Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
                    remove_same_socket(path, &existing)?;
                }
                Err(err) => return Err(err.into()),
            }
        }
        let listener = UnixListener::bind(path)?;
        let socket = std::fs::symlink_metadata(path)?;
        std::fs::set_permissions(path, Permissions::from_mode(0o600))?;
        Ok(Self {
            listener,
            path: path.to_owned(),
            socket,
            lock,
        })
    }

    pub async fn run(self, hub: Arc<Hub>, shutdown: impl Future<Output = ()>) -> Result<()> {
        tokio::pin!(shutdown);
        let mut handlers = JoinSet::new();
        let relays = Arc::clone(&hub);
        // On its own, so that nothing that goes wrong there ends the daemon.
        handlers.spawn(relays.run_relays());
        let sweep = hub.sweep_inboxes();
        tokio::pin!(sweep);
        loop {
            tokio::select! {
                biased;
                () = &mut shutdown => break,
                () = &mut sweep => break,
                finished = handlers.join_next(), if !handlers.is_empty() => {
                    if let Some(Err(err)) = finished {
                        tracing::warn!(%err, "ipc handler failed");
                    }
                }
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let hub = hub.clone();
                        handlers.spawn(async move {
                            if let Err(err) = handle(&hub, stream).await {
                                tracing::warn!(%err, "ipc connection failed");
                            }
                        });
                    }
                    Err(err) => tracing::warn!(%err, "could not accept ipc connection"),
                },
            }
        }
        self.stop(&hub, handlers, Instant::now() + STOP_LIMIT).await
    }

    pub(crate) async fn stop(
        self,
        hub: &Hub,
        mut handlers: JoinSet<()>,
        deadline: Instant,
    ) -> Result<()> {
        drop(self.listener);
        hub.close(deadline).await;
        if timeout_at(deadline, handlers.shutdown()).await.is_err() {
            tracing::error!("no time left to end every ipc request");
        }
        let reconciled = hub.fail_interrupted_tasks(deadline).await;
        // Before the lock is released: a new daemon puts its own socket there.
        let removed = remove_same_socket(&self.path, &self.socket);
        // Whatever did not end above used up the time, so the reconciliation is done only after
        // a clean stop.
        if let Ok(true) = reconciled {
            drop(self.lock);
        } else {
            tracing::error!(
                "the stop is not clean; keeping the daemon lock until the process ends"
            );
            self.lock.keep_until_exit();
        }
        match removed {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
            _ => {}
        }
        reconciled.map(|_| ())
    }
}

async fn handle(hub: &Hub, stream: UnixStream) -> Result<()> {
    let (mut read, mut write) = stream.into_split();
    let mut line = Vec::new();
    if BufReader::new((&mut read).take(const { MAX_REQUEST_BYTES as u64 }))
        .read_until(b'\n', &mut line)
        .await?
        == 0
    {
        return Ok(());
    }
    let reply = if !line.ends_with(b"\n") {
        Reply::Error(if line.len() == MAX_REQUEST_BYTES {
            format!("request exceeds {MAX_REQUEST_BYTES} bytes").into()
        } else {
            "request must end with a newline".into()
        })
    } else {
        match serde_json::from_slice::<Envelope<&RawValue>>(&line) {
            Ok(envelope) if envelope.v != PROTOCOL_VERSION => Reply::Error(
                format!(
                    "unsupported protocol version {} (daemon speaks {PROTOCOL_VERSION})",
                    envelope.v
                )
                .into(),
            ),
            Ok(envelope) => match serde_json::from_str(envelope.body.get()) {
                Ok(request) => dispatch(hub, request).await,
                Err(err) => Reply::Error(format!("malformed request: {err}").into()),
            },
            Err(err) => Reply::Error(format!("malformed request: {err}").into()),
        }
    };
    let mut bytes = encode_line(&reply)?;
    if bytes.len() > MAX_REPLY_BYTES {
        let message = match reply {
            Reply::History(_) => Error::HistoryTooLarge.to_string(),
            Reply::Task(_)
            | Reply::Existing(_)
            | Reply::Tasks(_)
            | Reply::TaskOverview(_)
            | Reply::AgentRequests(_)
            | Reply::Decided(_)
            | Reply::RequesterSet
            | Reply::Rooms(_)
            | Reply::Room(_)
            | Reply::Inbox(_)
            | Reply::Agents(_)
            | Reply::Approvals(_)
            | Reply::Routes(_)
            | Reply::Route(_)
            | Reply::Error(_) => Error::ReplyTooLarge.to_string(),
        };
        bytes = encode_line(&Reply::Error(message.into()))?;
    }
    write.write_all(&bytes).await?;
    write.shutdown().await?;
    if !line.ends_with(b"\n") && line.len() == MAX_REQUEST_BYTES {
        // Let a peer finish writing its frame without a broken pipe masking the error.
        let mut discard = [0; 8192];
        loop {
            let n = read.read(&mut discard).await?;
            if n == 0 || discard[..n].contains(&b'\n') {
                break;
            }
        }
    }
    Ok(())
}

async fn dispatch(hub: &Hub, request: Request) -> Reply {
    let reply = match request {
        Request::Agents {} => Ok(Reply::Agents(hub.agents())),
        Request::Ask {
            agent,
            prompt,
            idempotency_key,
            room_id,
            source_task_id,
            run,
        } => {
            let options = AskOptions {
                idempotency_key: idempotency_key.as_deref(),
                room_id: room_id.as_deref(),
                source_task_id: source_task_id.as_deref(),
                run: run.as_ref(),
            };
            hub.submit_with(&agent, prompt.raw(), options)
                .await
                .map(|submission| match submission.existing {
                    true => Reply::Existing(submission.task),
                    false => Reply::Task(submission.task),
                })
        }
        Request::Status { task_id } => hub.task(&task_id).await.map(Reply::Task),
        Request::Wait {
            task_id,
            timeout_ms,
        } => {
            let timeout = Duration::from_millis(timeout_ms).min(MAX_WAIT);
            hub.wait(&task_id, timeout).await.map(Reply::Task)
        }
        Request::History(query) => hub.history(&query).await.map(Reply::History),
        Request::Tasks(query) => hub.tasks(query).await.map(Reply::Tasks),
        Request::TaskOverview {} => hub.task_overview().await.map(Reply::TaskOverview),
        Request::AgentRequests(query) => hub.agent_requests(query).await.map(Reply::AgentRequests),
        Request::DecideRequest { id, decision } => {
            hub.decide_request(id, decision).await.map(Reply::Decided)
        }
        Request::SetRequester { agent, allowed } => hub
            .set_requester(agent, allowed)
            .await
            .map(|()| Reply::RequesterSet),
        Request::Rooms(query) => hub.rooms(query).await.map(Reply::Rooms),
        Request::CreateRoom(new) => hub.create_room(new).await.map(Reply::Room),
        Request::ChangeRoom(change) => hub.change_room(change).await.map(Reply::Room),
        Request::StopRun { run_id } => hub
            .stop_run(run_id, RunStop::Pressed)
            .await
            .map(Reply::Room),
        Request::Inbox { agent, action } => hub.inbox(agent, action).await.map(Reply::Inbox),
        Request::Approvals(query) => hub.approvals_matching(query).await.map(Reply::Approvals),
        Request::Routes {} => hub.routes().await.map(Reply::Routes),
        Request::DisableRoute { agent, reason } => {
            hub.disable_route(agent, reason).await.map(Reply::Route)
        }
        Request::EnableRoute {
            agent,
            changed_ms,
            confirm,
        } => hub
            .enable_route(&agent, changed_ms, confirm)
            .await
            .map(Reply::Route),
    };
    reply.unwrap_or_else(|err| Reply::Error(err.for_delivery()))
}

#[derive(Debug, Clone)]
pub struct Client {
    socket: PathBuf,
}

impl Client {
    pub fn new(socket: PathBuf) -> Self {
        Self { socket }
    }

    /// The process listening on the daemon socket, or `None` where the OS does not say.
    pub async fn daemon_pid(&self) -> Result<Option<i32>> {
        Ok(self.connect().await?.peer_cred()?.pid())
    }

    pub async fn agents(&self) -> Result<Vec<AgentInfo>> {
        match self.call(&Request::Agents {}).await? {
            Reply::Agents(agents) => Ok(agents),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn ask(&self, agent: &str, prompt: &str) -> Result<Task> {
        Ok(self.ask_once(agent, prompt, None).await?.task)
    }

    /// See [`Hub::submit_once`].
    pub async fn ask_once(
        &self,
        agent: &str,
        prompt: &str,
        key: Option<&str>,
    ) -> Result<Submission> {
        let options = AskOptions {
            idempotency_key: key,
            ..Default::default()
        };
        self.ask_with(agent, prompt, options).await
    }

    /// See [`Hub::submit_with`].
    pub async fn ask_with(
        &self,
        agent: &str,
        prompt: &str,
        options: AskOptions<'_>,
    ) -> Result<Submission> {
        let request = Request::Ask {
            agent: agent.to_owned(),
            prompt: prompt.into(),
            idempotency_key: options.idempotency_key.map(str::to_owned),
            room_id: options.room_id.map(str::to_owned),
            source_task_id: options.source_task_id.map(str::to_owned),
            run: options.run.cloned(),
        };
        let (task, existing) = match self.call(&request).await? {
            Reply::Task(task) => (task, false),
            Reply::Existing(task) => (task, true),
            other => return Err(unexpected(&other)),
        };
        Ok(Submission { task, existing })
    }

    pub async fn status(&self, task_id: &str) -> Result<Task> {
        self.task_reply(&Request::Status {
            task_id: task_id.to_owned(),
        })
        .await
    }

    pub async fn wait(&self, task_id: &str, timeout: Duration) -> Result<Task> {
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        self.task_reply(&Request::Wait {
            task_id: task_id.to_owned(),
            timeout_ms,
        })
        .await
    }

    pub async fn agent_requests(&self, query: RequestQuery) -> Result<AgentRequests> {
        match self.call(&Request::AgentRequests(query)).await? {
            Reply::AgentRequests(page) => Ok(page),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn decide_request(&self, id: &str, decision: Decision) -> Result<DecisionOutcome> {
        match self
            .call(&Request::DecideRequest {
                id: id.to_owned(),
                decision,
            })
            .await?
        {
            Reply::Decided(result) => Ok(result),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn set_requester(&self, agent: &str, allowed: bool) -> Result<()> {
        match self
            .call(&Request::SetRequester {
                agent: agent.to_owned(),
                allowed,
            })
            .await?
        {
            Reply::RequesterSet => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn inbox(&self, agent: &str, action: Action) -> Result<Outcome> {
        let request = Request::Inbox {
            agent: agent.to_owned(),
            action,
        };
        match self.call(&request).await? {
            Reply::Inbox(result) => Ok(result),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn history(&self, query: HistoryQuery) -> Result<Vec<Event>> {
        match self.call(&Request::History(query)).await? {
            Reply::History(events) => Ok(events),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn tasks(&self, query: TaskQuery) -> Result<TaskPage> {
        match self.call(&Request::Tasks(query)).await? {
            Reply::Tasks(page) => Ok(page),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn task_overview(&self) -> Result<TaskOverview> {
        match self.call(&Request::TaskOverview {}).await? {
            Reply::TaskOverview(overview) => Ok(overview),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn rooms(&self, query: RoomQuery) -> Result<RoomPage> {
        match self.call(&Request::Rooms(query)).await? {
            Reply::Rooms(page) => Ok(page),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn create_room(&self, new: NewRoom) -> Result<Room> {
        self.room_reply(&Request::CreateRoom(new)).await
    }

    pub async fn change_room(&self, change: RoomChange) -> Result<Room> {
        self.room_reply(&Request::ChangeRoom(change)).await
    }

    /// The room of the run, once no further task of the run can be made.
    pub async fn stop_run(&self, run_id: &str) -> Result<Room> {
        let run_id = run_id.to_owned();
        self.room_reply(&Request::StopRun { run_id }).await
    }

    pub async fn approvals(&self, all: bool) -> Result<Vec<Approval>> {
        self.approvals_matching(ApprovalQuery {
            all,
            ..Default::default()
        })
        .await
    }

    /// At most `shown` approvals. Every approval ever asked for is kept, so a page of them is
    /// asked for again with fewer when very long ones do not fit in one reply.
    pub async fn approval_page(
        &self,
        all: bool,
        task_id: Option<&str>,
        mut shown: u32,
    ) -> Result<ApprovalPage> {
        let too_large = Error::ReplyTooLarge.to_string();
        // One more than is shown tells whether any were left out.
        let mut asked = shown + 1;
        loop {
            let query = ApprovalQuery {
                all,
                task_id: task_id.map(str::to_owned),
                limit: Some(asked),
            };
            match self.approvals_matching(query).await {
                Err(Error::Remote(message)) if message == too_large && asked > 1 => {
                    // Two very long ones may not fit where one does; then there are more.
                    shown = (shown / 2).max(1);
                    asked = if asked > 2 { shown + 1 } else { 1 };
                }
                result => {
                    let mut list = result?;
                    list.reverse();
                    list.sort_by_key(|approval| approval.state != ApprovalState::Pending);
                    let partial = list.len() > shown as usize || asked == shown;
                    list.truncate(shown as usize);
                    return Ok(ApprovalPage { list, partial });
                }
            }
        }
    }

    pub async fn approvals_matching(&self, query: ApprovalQuery) -> Result<Vec<Approval>> {
        match self.call(&Request::Approvals(query)).await? {
            Reply::Approvals(approvals) => Ok(approvals),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn routes(&self) -> Result<Vec<Route>> {
        match self.call(&Request::Routes {}).await? {
            Reply::Routes(routes) => Ok(routes),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn disable_route(&self, agent: &str, reason: &str) -> Result<Route> {
        let request = Request::DisableRoute {
            agent: agent.to_owned(),
            reason: reason.into(),
        };
        match self.call(&request).await? {
            Reply::Route(route) => Ok(route),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn enable_route(
        &self,
        agent: &str,
        changed_ms: i64,
        confirm: Option<String>,
    ) -> Result<Route> {
        let request = Request::EnableRoute {
            agent: agent.to_owned(),
            changed_ms,
            confirm,
        };
        match self.call(&request).await? {
            Reply::Route(route) => Ok(route),
            other => Err(unexpected(&other)),
        }
    }

    async fn room_reply(&self, request: &Request) -> Result<Room> {
        match self.call(request).await? {
            Reply::Room(room) => Ok(room),
            other => Err(unexpected(&other)),
        }
    }

    async fn task_reply(&self, request: &Request) -> Result<Task> {
        match self.call(request).await? {
            Reply::Task(task) => Ok(task),
            other => Err(unexpected(&other)),
        }
    }

    async fn connect(&self) -> Result<UnixStream> {
        UnixStream::connect(&self.socket)
            .await
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
                    Error::DaemonUnavailable(self.socket.display().to_string())
                }
                _ => Error::Connect(err),
            })
    }

    async fn call(&self, request: &Request) -> Result<Reply> {
        let bytes = encode_line(request)?;
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err(Error::RequestTooLarge(MAX_REQUEST_BYTES));
        }
        let (read, mut write) = self.connect().await?.into_split();
        write.write_all(&bytes).await?;

        let mut line = String::new();
        BufReader::new(read.take(const { MAX_REPLY_BYTES as u64 }))
            .read_line(&mut line)
            .await?;
        // Every reply ends its line; without that the connection closed early, which says
        // nothing about the protocol the daemon speaks.
        if !line.ends_with('\n') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the daemon closed the connection before a complete reply",
            )
            .into());
        }
        let envelope: Envelope<&RawValue> = serde_json::from_str(&line).map_err(protocol_error)?;
        if envelope.v != PROTOCOL_VERSION {
            return Err(Error::VersionMismatch {
                daemon: envelope.v,
                client: PROTOCOL_VERSION,
            });
        }
        match serde_json::from_str(envelope.body.get()).map_err(protocol_error)? {
            Reply::Error(message)
                if UNKNOWN_PREFIXES
                    .iter()
                    .any(|prefix| message.raw().starts_with(prefix)) =>
            {
                Err(Error::DaemonOutdated)
            }
            Reply::Error(message) => Err(Error::Remote(message)),
            reply => Ok(reply),
        }
    }
}

fn encode_line<T: Serialize>(body: &T) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&Envelope {
        v: PROTOCOL_VERSION,
        body,
    })
    .map_err(protocol_error)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn protocol_error(err: serde_json::Error) -> Error {
    Error::Protocol(err.to_string())
}

fn unexpected(reply: &Reply) -> Error {
    // Only the name: a reply can hold approval keys and one-time codes.
    Error::Protocol(format!("unexpected reply: {}", reply.name()))
}
