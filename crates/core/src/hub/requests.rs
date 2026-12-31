use super::{Hub, Ledger, Provider, lock, notify, now_ms};
use crate::ledger::Requests;
use crate::request::{AgentRequests, Decision, DecisionOutcome, RequestQuery};
use crate::{Error, Result};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Turns off every requester that has no inbox in this configuration, so that one that comes
/// back needs a new decision. A failure must not keep the daemon from serving; the next start
/// tries again.
pub(super) fn turn_off_without_inbox(
    ledger: &Ledger,
    providers: &BTreeMap<String, Arc<dyn Provider>>,
) {
    let has_inbox = |id: &str| providers.get(id).is_some_and(|p| p.inbox().is_some());
    let done = ledger.with_requests(now_ms, |tx| tx.turn_off_except(has_inbox));
    if let Err(err) = done {
        tracing::error!(%err, "could not turn off requests from agents without an inbox");
    }
}

impl Hub {
    pub(super) async fn request_write<T: Send + 'static>(
        &self,
        run: impl FnOnce(Requests<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let admission = self.enter()?;
        let changed = Arc::clone(&self.changed);
        self.ledger
            .blocking(move |ledger| {
                let _admission = admission;
                let (result, updated) = ledger.with_requests(now_ms, run)?;
                if updated {
                    notify(&changed)
                }
                Ok(result)
            })
            .await
    }

    pub async fn agent_requests(&self, query: RequestQuery) -> Result<AgentRequests> {
        let requesters = self
            .providers
            .iter()
            .filter(|(_, p)| p.inbox().is_some())
            .map(|(id, _)| (id.clone(), false))
            .collect();
        self.request_write(move |tx| tx.owner(&query, requesters))
            .await
    }

    pub async fn set_requester(&self, agent: String, allowed: bool) -> Result<()> {
        if allowed && self.provider(&agent)?.inbox().is_none() {
            return Err(Error::Config("requests require an inbox".into()));
        }
        self.request_write(move |tx| tx.set_requester(&agent, allowed))
            .await
    }

    pub async fn decide_request(&self, id: String, decision: Decision) -> Result<DecisionOutcome> {
        if matches!(decision, Decision::Decline) {
            return self
                .request_write(move |tx| {
                    tx.decide(&id, &decision, |_, _| None)
                        .map(|(result, _)| result)
                })
                .await;
        }
        let admission = self.enter()?;
        let lookup = id.clone();
        let recipient = self
            .ledger
            .blocking(move |ledger| ledger.request_recipient(&lookup))
            .await?;
        let route = recipient
            .as_ref()
            .and_then(|agent| self.providers.get(agent))
            .map(|p| (p.capabilities().transport, p.inbox()));
        let providers = Arc::clone(&self.providers);
        let blocks = Arc::clone(&self.unrecorded_blocks);
        let changed = Arc::clone(&self.changed);
        let (result, made) = self
            .ledger
            .blocking(move |ledger: &Ledger| {
                let _admission = admission;
                let blocks = lock(&blocks);
                let (result, updated) = ledger.with_request_task(
                    now_ms,
                    |tx| {
                        tx.decide(&id, &decision, |from, to| {
                            if !providers.contains_key(from) || recipient.as_deref() != Some(to) {
                                return None;
                            }
                            let target = route?;
                            let off = blocks
                                .active
                                .contains_key(&(to.to_owned(), target.0.as_str()));
                            Some((target, off))
                        })
                    },
                    |(_, made)| Some((&made.as_ref()?.id, route?)),
                )?;
                drop(blocks);
                if updated {
                    notify(&changed)
                }
                Ok(result)
            })
            .await?;
        if let Some(task) = made {
            self.dispatch(&task).await;
        }
        Ok(result)
    }
}
