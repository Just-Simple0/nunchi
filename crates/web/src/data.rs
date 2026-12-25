//! What the pages read from the daemon.

use nunchi_core::Error;
use nunchi_core::ipc::{Client, UNKNOWN_FIELD_PREFIX, UNKNOWN_REQUEST_PREFIX};
use nunchi_core::model::{
    Approval, ApprovalQuery, ApprovalState, Event, HistoryQuery, TaskPage, TaskQuery,
};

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
            Error::Remote(message)
                if [UNKNOWN_REQUEST_PREFIX, UNKNOWN_FIELD_PREFIX]
                    .iter()
                    .any(|prefix| message.starts_with(prefix)) =>
            {
                Self::Outdated
            }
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

pub(crate) struct Approvals {
    /// Pending ones first, the newest of each first.
    pub list: Vec<Approval>,
    /// Some were left out: pending ones are kept first, then the newest.
    pub partial: bool,
}

/// Every approval ever asked for is kept, so a page of them is bounded, and asked for again
/// with fewer when very long ones do not fit in one reply.
pub(crate) async fn approvals(
    client: &Client,
    all: bool,
    task_id: Option<&str>,
) -> Result<Approvals, Unavailable> {
    let too_large = Error::ReplyTooLarge.to_string();
    let mut shown = MAX_APPROVALS;
    loop {
        // One more than is shown tells whether any were left out.
        let query = ApprovalQuery {
            all,
            task_id: task_id.map(str::to_owned),
            limit: Some(shown + 1),
        };
        match client.approvals_matching(query).await {
            Err(Error::Remote(message)) if message == too_large && shown > 1 => shown /= 2,
            result => {
                let mut list = result?;
                list.reverse();
                list.sort_by_key(|approval| approval.state != ApprovalState::Pending);
                let partial = list.len() > shown as usize;
                list.truncate(shown as usize);
                return Ok(Approvals { list, partial });
            }
        }
    }
}

pub(crate) async fn tasks(client: &Client, query: TaskQuery) -> Result<TaskPage, Unavailable> {
    Ok(client.tasks(query).await?)
}
