//! Private adapters can extend a turn while cards are open. Bound the records
//! that must be delivered intact, independently of the ledger's progress limit.
use nunchi_core::model::ApprovalState;
use nunchi_core::provider::{EventSink, ProviderError, ProviderEvent};

#[derive(Clone, Copy)]
pub(crate) enum Adapter {
    Muse,
    Pickle,
}

pub(crate) struct TaskEvents<'a> {
    pub hub: &'a EventSink,
    adapter: Adapter,
    budget: Budget,
}

impl<'a> TaskEvents<'a> {
    pub fn new(hub: &'a EventSink, adapter: Adapter) -> Self {
        Self {
            hub,
            adapter,
            budget: Budget::default(),
        }
    }

    pub fn emit(&mut self, event: ProviderEvent) -> Result<(), ProviderError> {
        self.budget.reserve(self.adapter, &event)?;
        self.hub.emit(event)
    }

    pub async fn emit_with_state(
        &mut self,
        event: ProviderEvent,
        key: &str,
        value: &str,
    ) -> Result<(), ProviderError> {
        self.budget.reserve(self.adapter, &event)?;
        self.hub.emit_with_state(event, key, value).await
    }
}

#[derive(Default)]
struct Budget {
    bytes: usize,
    count: usize,
}

impl Budget {
    fn reserve(&mut self, adapter: Adapter, event: &ProviderEvent) -> Result<(), ProviderError> {
        let (size, counted) = match event {
            ProviderEvent::Progress(text)
            | ProviderEvent::Reply(text)
            | ProviderEvent::Failed(text) => (text.raw().len(), false),
            ProviderEvent::Note(text) => (text.len(), true),
            ProviderEvent::Approval(card) => {
                let base = card.key.len().saturating_add(card.question.raw().len());
                let bytes = card
                    .options
                    .iter()
                    .fold(base, |n, option| n.saturating_add(option.raw().len()));
                (bytes, true)
            }
            ProviderEvent::ApprovalResolved { key, outcome } => (
                key.len() + 1 + ApprovalState::from(*outcome).as_str().len(),
                true,
            ),
            ProviderEvent::Delivered | ProviderEvent::LeaseExpired => return Ok(()),
        };
        if matches!(adapter, Adapter::Muse) && size > 256 * 1024 {
            return Err(ProviderError::Failed("Muse event exceeds 256 KiB".into()));
        }
        if !counted {
            return Ok(());
        }
        let bytes = self.bytes.saturating_add(size);
        if bytes > 8 * 1024 * 1024 || self.count >= 2048 {
            let reason = match adapter {
                Adapter::Muse => "Muse event budget exceeded",
                Adapter::Pickle => "Pickle event budget exceeded",
            };
            return Err(ProviderError::Failed(reason.into()));
        }
        self.bytes = bytes;
        self.count += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nunchi_core::{model::ApprovalKind, provider::ApprovalRequest};

    fn card(bytes: usize) -> ProviderEvent {
        ProviderEvent::Approval(ApprovalRequest {
            key: "ask".into(),
            kind: ApprovalKind::Card,
            question: "?".into(),
            options: vec!["b".repeat(bytes).into()],
        })
    }

    #[test]
    fn details_long_key_counts_towards_the_single_event_limit() {
        let mut budget = Budget::default();
        let request = |size| {
            ProviderEvent::Approval(ApprovalRequest {
                key: "k".repeat(size),
                kind: ApprovalKind::Card,
                question: "?".into(),
                options: vec!["a".into()],
            })
        };
        budget
            .reserve(Adapter::Muse, &request(256 * 1024 - 2))
            .unwrap();
        let error = budget
            .reserve(Adapter::Muse, &request(256 * 1024 - 1))
            .unwrap_err();
        assert_eq!(error.to_string(), "Muse event exceeds 256 KiB");
    }

    #[test]
    fn approval_labels_count_towards_the_single_event_limit() {
        let mut budget = Budget::default();
        budget
            .reserve(Adapter::Muse, &card(256 * 1024 - 4))
            .unwrap();
        let error = budget
            .reserve(Adapter::Muse, &card(256 * 1024 - 3))
            .unwrap_err();
        assert_eq!(error.to_string(), "Muse event exceeds 256 KiB");
    }

    #[test]
    fn approvals_and_notes_share_eight_mib_but_progress_does_not() {
        for adapter in [Adapter::Muse, Adapter::Pickle] {
            let mut budget = Budget::default();
            let note = ProviderEvent::Note("a".repeat(256 * 1024));
            for _ in 0..31 {
                budget.reserve(adapter, &note).unwrap();
            }
            budget
                .reserve(adapter, &ProviderEvent::Progress("x".into()))
                .unwrap();
            budget.reserve(adapter, &card(256 * 1024 - 4)).unwrap();
            assert!(
                budget
                    .reserve(adapter, &ProviderEvent::Note("x".into()))
                    .is_err()
            );
        }
    }
}
