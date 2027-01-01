use crate::pickle::{Seen, still_working};
use nunchi_core::provider::{EventSink, ProviderError, ProviderEvent};

const MAX_EVENT: usize = 256 * 1024;
const MAX_REPLY: usize = 1024 * 1024;
const MAX_ITEMS: usize = 1024;

pub struct TaskEvents<'a> {
    pub hub: &'a EventSink,
}

impl<'a> TaskEvents<'a> {
    pub fn new(hub: &'a EventSink) -> Self {
        Self { hub }
    }

    pub fn emit(&self, event: ProviderEvent) -> Result<(), ProviderError> {
        Self::check_size(&event)?;
        self.hub.emit(event)
    }

    pub async fn emit_with_state(
        &self,
        event: ProviderEvent,
        key: &str,
        value: &str,
    ) -> Result<(), ProviderError> {
        Self::check_size(&event)?;
        self.hub.emit_with_state(event, key, value).await
    }

    fn check_size(event: &ProviderEvent) -> Result<(), ProviderError> {
        let size = match event {
            ProviderEvent::Progress(text)
            | ProviderEvent::Reply(text)
            | ProviderEvent::Failed(text) => text.len(),
            ProviderEvent::Approval(card) => {
                card.options.iter().fold(card.question.len(), |n, option| {
                    n.saturating_add(option.len())
                })
            }
            ProviderEvent::ApprovalResolved { key, outcome } => {
                key.len()
                    + 1
                    + nunchi_core::model::ApprovalState::from(*outcome)
                        .as_str()
                        .len()
            }
            ProviderEvent::Delivered | ProviderEvent::LeaseExpired => return Ok(()),
        };
        if size > MAX_EVENT {
            return Err(ProviderError::Failed("Muse event exceeds 256 KiB".into()));
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct ReplyBudget {
    bytes: usize,
    replies: Vec<Seen>,
    files: Vec<String>,
}

impl ReplyBudget {
    pub fn append(
        &mut self,
        answer: String,
        files: impl Iterator<Item = String>,
    ) -> Result<(), ProviderError> {
        if !answer.is_empty() {
            self.reserve(&answer, 2)?;
            self.replies.push(Seen::Reply(answer));
        }
        for file in files {
            self.reserve(&file, if self.files.is_empty() { 2 } else { 1 })?;
            self.files.push(file);
        }
        Ok(())
    }

    fn reserve(&mut self, text: &str, separator: usize) -> Result<(), ProviderError> {
        let items = self.files.len() + self.replies.len();
        let bytes = self
            .bytes
            .saturating_add(text.len())
            .saturating_add(if items == 0 { 0 } else { separator });
        if bytes > MAX_REPLY || items >= MAX_ITEMS {
            return Err(ProviderError::Failed("Muse reply budget exceeded".into()));
        }
        self.bytes = bytes;
        Ok(())
    }

    pub fn reply(&self) -> Option<String> {
        if self.files.is_empty() && still_working(&self.replies) {
            return None;
        }
        let mut parts: Vec<_> = self
            .replies
            .iter()
            .filter_map(|seen| match seen {
                Seen::Reply(s) => Some(s.as_str()),
                Seen::Progress | Seen::Card => None,
            })
            .collect();
        let files = self.files.join("\n");
        if !files.is_empty() {
            parts.push(&files);
        }
        Some(parts.join("\n\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nunchi_core::{model::ApprovalKind, provider::ApprovalRequest};

    #[test]
    fn approval_labels_count_towards_the_single_event_limit() {
        let card = |bytes| {
            ProviderEvent::Approval(ApprovalRequest {
                key: "ask".into(),
                kind: ApprovalKind::Card,
                question: "?".into(),
                options: vec!["b".repeat(bytes)],
            })
        };
        TaskEvents::check_size(&card(256 * 1024 - 1)).unwrap();
        let error = TaskEvents::check_size(&card(256 * 1024)).unwrap_err();
        assert_eq!(error.to_string(), "Muse event exceeds 256 KiB");
    }
}
