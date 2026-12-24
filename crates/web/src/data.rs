//! What the pages read from the daemon.

use nunchi_core::Error;
use nunchi_core::ipc::{Client, UNKNOWN_REQUEST_PREFIX};
use nunchi_core::model::{Event, HistoryQuery, TaskPage, TaskQuery};

/// Why the daemon could not answer.
#[derive(Debug)]
pub(crate) enum Unavailable {
    NotRunning,
    /// An older build that does not know a request the dashboard sends.
    Outdated,
    Other(String),
}

impl From<Error> for Unavailable {
    fn from(err: Error) -> Self {
        match err {
            Error::DaemonUnavailable(_) => Self::NotRunning,
            Error::Remote(message) if message.starts_with(UNKNOWN_REQUEST_PREFIX) => Self::Outdated,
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

pub(crate) async fn tasks(client: &Client, query: TaskQuery) -> Result<TaskPage, Unavailable> {
    Ok(client.tasks(query).await?)
}

/// Whether the ledger has this task. The daemon reports errors as text only, so a missing
/// task is told apart from a failed read by looking through the task list.
pub(crate) async fn task_listed(client: &Client, id: &str) -> Result<bool, Unavailable> {
    let mut query = TaskQuery {
        limit: 200,
        ..Default::default()
    };
    loop {
        let page = tasks(client, query.clone()).await?;
        if page.tasks.iter().any(|task| task.id == id) {
            return Ok(true);
        }
        match page.next {
            Some(next) => query.before = Some(next),
            None => return Ok(false),
        }
    }
}
