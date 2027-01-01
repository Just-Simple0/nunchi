//! Passing replies on where the user left that to the daemon.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::time::{Instant, sleep_until};

use super::outage::Outage;
use super::{Hub, lock, notify};
use crate::ledger::Route;
use crate::room::Room;
use crate::run::RunStop;
use crate::{Error, Result};

/// Between two tries of what the ledger refuses.
const RETRY: Duration = Duration::from_secs(1);

impl Hub {
    /// Passes on every reply that is due, whenever something was recorded or lost, until the
    /// hub stops. A run that cannot go on is ended instead, like one that lost an event. While
    /// that cannot be stored, it is tried once in a while, whatever else is recorded.
    pub(crate) async fn run_relays(self: Arc<Self>) {
        let mut changes = self.changed.subscribe();
        let mut looking = Outage::of("looking for replies to pass on");
        let mut settling = Outage::of("storing that a run stopped or a task was not sent");
        let mut settle_at = None;
        loop {
            // News arriving during this pass belongs to the next one.
            #[cfg(test)]
            let generation = *changes.borrow();
            let mut look_at = None;
            let due = match self.ledger.blocking(|ledger| ledger.due_runs()).await {
                Ok(due) => {
                    looking.worked();
                    due
                }
                Err(err) => {
                    looking.failed(&err);
                    look_at = Some(Instant::now() + RETRY);
                    Vec::new()
                }
            };
            for id in due {
                // On its own, so that a panic ends this run and not the others.
                let (hub, run) = (Arc::clone(&self), id.clone());
                let handed = tokio::spawn(async move { hub.hand_over(&run).await });
                match handed.await {
                    Ok(Ok(())) => continue,
                    Ok(Err(Error::ShuttingDown)) => return,
                    Ok(Err(err @ Error::Commit(_))) => {
                        // The ledger already decided whether the run can continue.
                        tracing::error!(run = %id, %err, "could not confirm hand-over; not retrying");
                        continue;
                    }
                    Ok(Err(err)) => {
                        tracing::error!(run = %id, %err, "could not pass a reply on; stopping the run");
                    }
                    Err(err) => {
                        tracing::error!(run = %id, %err, "passing a reply on failed; stopping the run");
                    }
                }
                self.ledger.lose(&id);
            }
            if settle_at.is_none_or(|at| at <= Instant::now()) {
                let hub = Arc::clone(&self);
                let settled = tokio::spawn(async move { hub.settle_lost().await });
                settle_at = match settled.await {
                    Ok(Ok(())) => {
                        settling.worked();
                        None
                    }
                    Ok(Err(Error::ShuttingDown)) => return,
                    Ok(Err(err)) => {
                        settling.failed(&err);
                        Some(Instant::now() + RETRY)
                    }
                    Err(err) => {
                        settling.failed(&err);
                        Some(Instant::now() + RETRY)
                    }
                };
            }
            let retry = async {
                match settle_at.into_iter().chain(look_at).min() {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            #[cfg(test)]
            self.relayed.send_replace(generation);
            tokio::select! {
                changed = changes.changed() => if changed.is_err() { return },
                () = self.ledger.lost() => {}
                () = retry => {}
            }
        }
    }

    async fn settle_lost(&self) -> Result<()> {
        let admission = self.enter()?;
        let (stored, settled) = self
            .ledger
            .blocking(move |ledger| {
                let _admission = admission;
                Ok(ledger.settle_lost())
            })
            .await?;
        if stored {
            notify(&self.changed);
        }
        settled
    }

    async fn hand_over(&self, run_id: &str) -> Result<()> {
        let admission = self.enter()?;
        let id = run_id.to_owned();
        let next = self
            .ledger
            .blocking(move |ledger| ledger.next_receiver(&id))
            .await?;
        // Asked before the ledger is locked: no adapter runs in the transaction. Nobody else is
        // asked, so a broken adapter ends only the runs that need it.
        let routes: BTreeMap<String, Route> = next
            .and_then(|id| self.providers.get_key_value(&id))
            .map(|(id, provider)| {
                let route = super::delivery_route(provider.as_ref());
                (id.clone(), route)
            })
            .into_iter()
            .collect();
        let blocks = Arc::clone(&self.unrecorded_blocks);
        let id = run_id.to_owned();
        let made = self
            .ledger
            .blocking(move |ledger| {
                let _admission = admission;
                // Held until the next task is stored, so no block can land after this check.
                let blocks = lock(&blocks);
                ledger.hand_over(&id, &routes, |agent, transport| {
                    let key = (agent.to_owned(), transport.as_str());
                    blocks.active.contains_key(&key)
                })
            })
            .await?;
        notify(&self.changed);
        if let Some(task) = made {
            self.dispatch(&task).await;
        }
        Ok(())
    }

    /// Once this has returned, no further task of the run is made. One already handed over
    /// goes on.
    pub(crate) async fn stop_run(&self, run_id: String, why: RunStop) -> Result<Room> {
        let admission = self.enter()?;
        let room = self
            .ledger
            .blocking(move |ledger| {
                let _admission = admission;
                ledger.stop_run(&run_id, why)
            })
            .await?;
        notify(&self.changed);
        Ok(room)
    }
}

#[cfg(test)]
pub(super) mod tests;
