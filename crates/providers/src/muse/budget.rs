use crate::pickle::{Seen, still_working};
pub(super) use crate::task_events::TaskEvents;
use nunchi_core::provider::ProviderError;

const MAX_REPLY: usize = 1024 * 1024;
const MAX_ITEMS: usize = 1024;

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
