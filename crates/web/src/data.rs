//! What the pages read from the daemon.

use nunchi_core::Error;
use nunchi_core::inbox::{Action, Outcome};
use nunchi_core::ipc::{ApprovalPage, Client};
use nunchi_core::model::{
    AgentInfo, Approval, Event, HistoryQuery, Task, TaskPage, TaskQuery, TaskState, Transport,
};
use nunchi_core::room::{Room, RoomPage, RoomQuery};
use nunchi_core::text::ExternalText;

/// Only a known local route for every recipient warrants the local-only notice.
pub(crate) fn all_local<'a>(
    agents: &[AgentInfo],
    recipients: impl IntoIterator<Item = &'a String>,
) -> bool {
    recipients.into_iter().all(|id| {
        agents
            .iter()
            .any(|agent| agent.id == *id && agent.capabilities.transport == Transport::Local)
    })
}

/// Why the daemon could not answer.
#[derive(Debug)]
pub(crate) enum Unavailable {
    NotRunning,
    /// An older build that does not know a request, or a field of one, the dashboard sends.
    Outdated,
    /// The two sides could not understand each other, as two different builds cannot.
    Mismatch(ExternalText),
    Other(ExternalText),
}

impl From<Error> for Unavailable {
    fn from(err: Error) -> Self {
        match err {
            Error::DaemonUnavailable(_) => Self::NotRunning,
            Error::DaemonOutdated => Self::Outdated,
            err @ (Error::Protocol(_) | Error::VersionMismatch { .. }) => {
                Self::Mismatch(err.to_string().into())
            }
            Error::Remote(message) => Self::Other(message),
            other => Self::Other(other.to_string().into()),
        }
    }
}

/// The newest events. A daemon reply is size-limited, so a page of very long messages is
/// asked for again with fewer of them.
pub(crate) async fn history(
    client: &Client,
    mut query: HistoryQuery,
) -> Result<Vec<Event>, Unavailable> {
    let too_large = Error::HistoryTooLarge.to_string();
    loop {
        match client.history(query.clone()).await {
            Err(Error::Remote(message)) if message == too_large && query.limit > 1 => {
                query.limit /= 2;
            }
            // Chat and search omit approval rows; the task timeline requests their text.
            result => {
                return result?
                    .into_iter()
                    .map(|mut event| {
                        let text = event.text.take().ok_or(Unavailable::Outdated)?;
                        Ok(event.map_text(|_| text))
                    })
                    .collect();
            }
        }
    }
}

/// Approvals shown at once.
const MAX_APPROVALS: u32 = 200;

pub(crate) async fn pending(client: &Client) -> Result<ApprovalPage, Unavailable> {
    Ok(client.approval_page(false, MAX_APPROVALS).await?)
}

pub(crate) async fn approvals(
    client: &Client,
    all: bool,
    task_id: Option<&str>,
) -> Result<ApprovalPage<Approval>, Unavailable> {
    Ok(client.approval_details(all, task_id, MAX_APPROVALS).await?)
}

pub(crate) async fn rooms(client: &Client, query: RoomQuery) -> Result<RoomPage, Unavailable> {
    Ok(client.rooms(query).await?)
}

/// One room, archived or not; `None` when there is none with this id.
pub(crate) async fn room(client: &Client, id: &str) -> Result<Option<Room>, Unavailable> {
    let query = RoomQuery {
        room_id: Some(id.to_owned()),
        ..Default::default()
    };
    Ok(rooms(client, query).await?.rooms.pop())
}

/// One task, or `None` when there is none with this id.
pub(crate) async fn task(client: &Client, id: &str) -> Result<Option<Task>, Unavailable> {
    // The daemon reports errors as text, so its own wording of this one is compared whole.
    let not_found = Error::TaskNotFound(id.to_owned()).to_string();
    match client.status(id).await {
        Err(Error::Remote(message)) if message == not_found => Ok(None),
        found => Ok(Some(found?)),
    }
}

pub(crate) async fn tasks(client: &Client, query: TaskQuery) -> Result<TaskPage, Unavailable> {
    Ok(client.tasks(query).await?)
}

pub(crate) enum RequestWork {
    Found,
    None,
    Unknown,
}

/// Only inbox metadata establishes provenance. Bound the work on each detail refresh.
pub(crate) async fn working_on_request(
    client: &Client,
    agent: &str,
) -> Result<RequestWork, Unavailable> {
    let query = TaskQuery {
        agent: Some(agent.to_owned()),
        states: vec![TaskState::Working],
        limit: 20,
        ..Default::default()
    };
    let page = tasks(client, query).await?;
    for task in page.tasks {
        if matches!(
            client.inbox(agent, Action::Get(task.id)).await?,
            Outcome::Task {
                requester: Some(_),
                state: TaskState::Working,
                ..
            }
        ) {
            return Ok(RequestWork::Found);
        }
    }
    Ok(if page.next.is_some() {
        RequestWork::Unknown
    } else {
        RequestWork::None
    })
}
