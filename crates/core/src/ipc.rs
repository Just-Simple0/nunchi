//! Daemon IPC: one newline-delimited JSON request and one reply per Unix-socket connection.

use std::fs::Permissions;
use std::future::Future;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::hub::Hub;
use crate::model::{AgentInfo, Event, HistoryQuery, Task};
use crate::{Error, Result};

pub const PROTOCOL_VERSION: u32 = 1;
/// Longest single `wait`, so a client cannot hold a connection open forever.
pub const MAX_WAIT: Duration = Duration::from_secs(600);
const MAX_REQUEST_BYTES: u64 = 1 << 20;
const MAX_REPLY_BYTES: u64 = 16 << 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Agents,
    Ask { agent: String, prompt: String },
    Status { task_id: String },
    Wait { task_id: String, timeout_ms: u64 },
    History(HistoryQuery),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Reply {
    Agents(Vec<AgentInfo>),
    Task(Task),
    History(Vec<Event>),
    Error(String),
}

#[derive(Serialize, Deserialize)]
struct Envelope<T> {
    v: u32,
    body: T,
}

pub struct Server {
    listener: UnixListener,
    path: PathBuf,
    socket: std::fs::Metadata,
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
        })
    }

    pub async fn run(self, hub: Arc<Hub>, shutdown: impl Future<Output = ()>) -> Result<()> {
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let hub = hub.clone();
                        tokio::spawn(async move {
                            if let Err(err) = handle(&hub, stream).await {
                                tracing::warn!(%err, "ipc connection failed");
                            }
                        });
                    }
                    Err(err) => tracing::warn!(%err, "could not accept ipc connection"),
                },
            }
        }
        match remove_same_socket(&self.path, &self.socket) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
            _ => Ok(()),
        }
    }
}

async fn handle(hub: &Hub, stream: UnixStream) -> Result<()> {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    if BufReader::new(read.take(MAX_REQUEST_BYTES))
        .read_line(&mut line)
        .await?
        == 0
    {
        return Ok(());
    }
    let reply = match serde_json::from_str::<Envelope<Request>>(&line) {
        Ok(envelope) if envelope.v == PROTOCOL_VERSION => dispatch(hub, envelope.body).await,
        Ok(envelope) => Reply::Error(format!(
            "unsupported protocol version {} (daemon speaks {PROTOCOL_VERSION})",
            envelope.v
        )),
        Err(err) => Reply::Error(format!("malformed request: {err}")),
    };
    write_line(
        &mut write,
        &Envelope {
            v: PROTOCOL_VERSION,
            body: reply,
        },
    )
    .await?;
    write.shutdown().await?;
    Ok(())
}

async fn dispatch(hub: &Hub, request: Request) -> Reply {
    let reply = match request {
        Request::Agents => Ok(Reply::Agents(hub.agents())),
        Request::Ask { agent, prompt } => hub.submit(&agent, &prompt).map(Reply::Task),
        Request::Status { task_id } => hub.task(&task_id).map(Reply::Task),
        Request::Wait {
            task_id,
            timeout_ms,
        } => {
            let timeout = Duration::from_millis(timeout_ms).min(MAX_WAIT);
            hub.wait(&task_id, timeout).await.map(Reply::Task)
        }
        Request::History(query) => hub.history(&query).map(Reply::History),
    };
    reply.unwrap_or_else(|err| Reply::Error(err.to_string()))
}

#[derive(Debug, Clone)]
pub struct Client {
    socket: PathBuf,
}

impl Client {
    pub fn new(socket: PathBuf) -> Self {
        Self { socket }
    }

    pub async fn agents(&self) -> Result<Vec<AgentInfo>> {
        match self.call(&Request::Agents).await? {
            Reply::Agents(agents) => Ok(agents),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn ask(&self, agent: &str, prompt: &str) -> Result<Task> {
        self.task_reply(&Request::Ask {
            agent: agent.to_owned(),
            prompt: prompt.to_owned(),
        })
        .await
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

    pub async fn history(&self, query: HistoryQuery) -> Result<Vec<Event>> {
        match self.call(&Request::History(query)).await? {
            Reply::History(events) => Ok(events),
            other => Err(unexpected(&other)),
        }
    }

    async fn task_reply(&self, request: &Request) -> Result<Task> {
        match self.call(request).await? {
            Reply::Task(task) => Ok(task),
            other => Err(unexpected(&other)),
        }
    }

    async fn call(&self, request: &Request) -> Result<Reply> {
        let stream = UnixStream::connect(&self.socket)
            .await
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
                    Error::DaemonUnavailable(self.socket.display().to_string())
                }
                _ => err.into(),
            })?;
        let (read, mut write) = stream.into_split();
        write_line(
            &mut write,
            &Envelope {
                v: PROTOCOL_VERSION,
                body: request,
            },
        )
        .await?;

        let mut line = String::new();
        BufReader::new(read.take(MAX_REPLY_BYTES))
            .read_line(&mut line)
            .await?;
        let envelope: Envelope<Reply> = serde_json::from_str(&line).map_err(protocol_error)?;
        if envelope.v != PROTOCOL_VERSION {
            return Err(Error::Protocol(format!(
                "daemon speaks protocol {}, this client speaks {PROTOCOL_VERSION}",
                envelope.v
            )));
        }
        match envelope.body {
            Reply::Error(message) => Err(Error::Remote(message)),
            reply => Ok(reply),
        }
    }
}

async fn write_line<T: Serialize>(
    write: &mut tokio::net::unix::OwnedWriteHalf,
    value: &T,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(value).map_err(protocol_error)?;
    bytes.push(b'\n');
    write.write_all(&bytes).await?;
    Ok(())
}

fn protocol_error(err: serde_json::Error) -> Error {
    Error::Protocol(err.to_string())
}

fn unexpected(reply: &Reply) -> Error {
    Error::Protocol(format!("unexpected reply: {reply:?}"))
}
