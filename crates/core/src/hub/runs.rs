//! Passing replies on where the user left that to the daemon.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::{Hub, lock, notify};
use crate::ledger::Route;
use crate::room::Room;
use crate::run::RunStop;
use crate::{Error, Result};

impl Hub {
    /// Passes on every reply that is due, whenever something was recorded, until the hub stops.
    pub(crate) async fn run_relays(self: Arc<Self>) {
        let mut changes = self.changed.subscribe();
        // Runs that failed to go on and could not be ended yet: they only get ended.
        let mut unclear = BTreeSet::new();
        loop {
            match self.ledger.blocking(|ledger| ledger.due_runs()).await {
                Ok(due) => {
                    unclear.retain(|id| due.contains(id));
                    for id in due {
                        if !unclear.contains(&id) {
                            // On its own, so that a panic ends this run and not the others.
                            let (hub, run) = (Arc::clone(&self), id.clone());
                            let handed = tokio::spawn(async move { hub.hand_over(&run).await });
                            match handed.await {
                                Ok(Ok(())) => continue,
                                Ok(Err(Error::ShuttingDown)) => return,
                                Ok(Err(err)) => {
                                    tracing::error!(run = %id, %err, "could not pass a reply on; stopping the run");
                                }
                                Err(err) => {
                                    tracing::error!(run = %id, %err, "passing a reply on failed; stopping the run");
                                }
                            }
                        }
                        match self.stop_run(id.clone(), RunStop::Unknown).await {
                            Ok(_) => {}
                            Err(Error::ShuttingDown) => return,
                            Err(err) => {
                                tracing::error!(run = %id, %err, "could not stop the run either");
                                unclear.insert(id);
                            }
                        }
                    }
                }
                Err(err) => tracing::error!(%err, "could not look for replies to pass on"),
            }
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    async fn hand_over(&self, run_id: &str) -> Result<()> {
        let admission = self.enter()?;
        // Asked before the ledger is locked: no adapter runs in the transaction.
        let routes: BTreeMap<String, Route> = self
            .providers
            .iter()
            .map(|(id, provider)| {
                let route = (provider.capabilities().transport, provider.inbox());
                (id.clone(), route)
            })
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
            self.dispatch(&task)?;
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
mod tests;
