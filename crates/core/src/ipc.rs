//! Daemon IPC: one newline-delimited JSON request and one reply per Unix-socket connection.
mod client;
mod offline;
mod server;
pub use client::Client;
use offline::daemon_lock;
pub use offline::{OfflineLedger, block_login};
pub use server::Server;
use std::fs::{File, Permissions, TryLockError};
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

use crate::hub::Hub;
use crate::inbox::{Action, Outcome};
use crate::model::{AgentInfo, Approval, Event, HistoryQuery, Route, Task};
use crate::{Error, MAX_REPLY_BYTES, Result};

pub const PROTOCOL_VERSION: u32 = 3;
/// Longest single `wait`, so a client cannot hold a connection open forever.
pub const MAX_WAIT: Duration = Duration::from_secs(600);
pub(crate) const MAX_REQUEST_BYTES: usize = 1 << 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Agents {},
    Ask {
        agent: String,
        prompt: String,
    },
    Status {
        task_id: String,
    },
    Wait {
        task_id: String,
        timeout_ms: u64,
    },
    History(HistoryQuery),
    Inbox {
        agent: String,
        action: Action,
    },
    /// Lists approvals; there is deliberately no request that answers one.
    Approvals {
        all: bool,
    },
    Routes {},
    DisableRoute {
        agent: String,
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Reply {
    Agents(Vec<AgentInfo>),
    Task(Task),
    History(Vec<Event>),
    Inbox(Outcome),
    Approvals(Vec<Approval>),
    Routes(Vec<Route>),
    Route(Route),
    Error(String),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope<T> {
    v: u32,
    body: T,
}

async fn dispatch(hub: &Hub, request: Request) -> Reply {
    let reply = match request {
        Request::Agents {} => Ok(Reply::Agents(hub.agents())),
        Request::Ask { agent, prompt } => hub.submit(&agent, &prompt).await.map(Reply::Task),
        Request::Status { task_id } => hub.task(&task_id).await.map(Reply::Task),
        Request::Wait {
            task_id,
            timeout_ms,
        } => {
            let timeout = Duration::from_millis(timeout_ms).min(MAX_WAIT);
            hub.wait(&task_id, timeout).await.map(Reply::Task)
        }
        Request::History(query) => hub.history(&query).await.map(Reply::History),
        Request::Inbox { agent, action } => hub.inbox(agent, action).await.map(Reply::Inbox),
        Request::Approvals { all } => hub.approvals(!all).await.map(Reply::Approvals),
        Request::Routes {} => hub.routes().await.map(Reply::Routes),
        Request::DisableRoute { agent, reason } => {
            hub.disable_route(agent, reason).await.map(Reply::Route)
        }
    };
    reply.unwrap_or_else(|err| Reply::Error(err.to_string()))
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
