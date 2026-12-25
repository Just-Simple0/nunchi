//! What the pages read from the daemon.

use nunchi_core::Error;
use nunchi_core::ipc::{ApprovalPage, Client};
use nunchi_core::model::{Event, HistoryQuery, TaskPage, TaskQuery};

/// Why the daemon could not answer.
#[derive(Debug)]
pub(crate) enum Unavailable {
    NotRunning,
    /// An older build that does not know a request, or a field of one, the dashboard sends.
    Outdated,
    /// The two sides could not understand each other, as two different builds cannot.
    Mismatch(String),
    Other(String),
}

impl From<Error> for Unavailable {
    fn from(err: Error) -> Self {
        match err {
            Error::DaemonUnavailable(_) => Self::NotRunning,
            Error::DaemonOutdated => Self::Outdated,
            err @ (Error::Protocol(_) | Error::VersionMismatch { .. }) => {
                Self::Mismatch(err.to_string())
            }
            other => Self::Other(other.to_string()),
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
            result => return Ok(result?),
        }
    }
}

/// Approvals shown at once.
const MAX_APPROVALS: u32 = 200;

pub(crate) async fn approvals(
    client: &Client,
    all: bool,
    task_id: Option<&str>,
) -> Result<ApprovalPage, Unavailable> {
    Ok(client.approval_page(all, task_id, MAX_APPROVALS).await?)
}

pub(crate) async fn tasks(client: &Client, query: TaskQuery) -> Result<TaskPage, Unavailable> {
    Ok(client.tasks(query).await?)
}
