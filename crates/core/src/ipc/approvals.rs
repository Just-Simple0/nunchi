use super::{Client, Reply, Request, unexpected};
use crate::model::{Approval, ApprovalKind, ApprovalQuery, ApprovalState};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalSummary {
    pub id: String,
    pub task_id: String,
    pub agent: String,
    pub kind: ApprovalKind,
    pub state: ApprovalState,
    pub option_count: usize,
    pub created_ms: i64,
    pub updated_ms: i64,
}

impl From<Approval> for ApprovalSummary {
    fn from(row: Approval) -> Self {
        Self {
            id: row.id,
            task_id: row.task_id,
            agent: row.agent,
            kind: row.kind,
            state: row.state,
            option_count: row.options.len(),
            created_ms: row.created_ms,
            updated_ms: row.updated_ms,
        }
    }
}

pub struct ApprovalPage<T = ApprovalSummary> {
    /// Pending ones first, the newest of each first.
    pub list: Vec<T>,
    pub partial: bool,
}

impl<T> ApprovalPage<T> {
    fn newest(mut list: Vec<T>, shown: u32, state: impl Fn(&T) -> ApprovalState) -> Self {
        list.reverse();
        list.sort_by_key(|row| state(row) != ApprovalState::Pending);
        let partial = list.len() > shown as usize;
        list.truncate(shown as usize);
        Self { list, partial }
    }
}

impl Client {
    pub async fn approvals(&self, all: bool) -> Result<Vec<ApprovalSummary>> {
        self.summaries(all, None).await
    }

    async fn summaries(&self, all: bool, limit: Option<u32>) -> Result<Vec<ApprovalSummary>> {
        let query = ApprovalQuery {
            all,
            limit,
            ..Default::default()
        };
        match self.call(&Request::Approvals(query)).await? {
            Reply::ApprovalSummaries(rows) => Ok(rows),
            Reply::Approvals(_) => Err(Error::DaemonOutdated),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn approval_page(&self, all: bool, shown: u32) -> Result<ApprovalPage> {
        let rows = self.summaries(all, Some(shown + 1)).await?;
        Ok(ApprovalPage::newest(rows, shown, |row| row.state))
    }

    /// Only the dashboard's approval inbox and task page display the questions.
    pub async fn approval_details(
        &self,
        all: bool,
        task_id: Option<&str>,
        mut shown: u32,
    ) -> Result<ApprovalPage<Approval>> {
        let too_large = Error::ReplyTooLarge.to_string();
        let mut asked = shown + 1;
        loop {
            let query = ApprovalQuery {
                all,
                include_details: true,
                task_id: task_id.map(str::to_owned),
                limit: Some(asked),
            };
            match self.call(&Request::Approvals(query)).await {
                Err(Error::Remote(message)) if message == too_large && asked > 1 => {
                    // Two very long ones may not fit where one does; then there are more.
                    shown = (shown / 2).max(1);
                    asked = if asked > 2 { shown + 1 } else { 1 };
                }
                Ok(Reply::Approvals(rows)) => {
                    let mut page = ApprovalPage::newest(rows, shown, |row| row.state);
                    page.partial |= asked == shown;
                    return Ok(page);
                }
                Ok(Reply::ApprovalSummaries(_)) => return Err(Error::DaemonOutdated),
                Ok(other) => return Err(unexpected(&other)),
                Err(err) => return Err(err),
            }
        }
    }
}
