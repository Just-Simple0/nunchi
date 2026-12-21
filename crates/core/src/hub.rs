mod driver;
mod routes;
use driver::{Recorder, drive};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{OwnedRwLockReadGuard, RwLock, mpsc, watch};
use tokio::task::{JoinError, JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::inbox::{Action, Outcome};
use crate::ledger::{Ledger, now_ms};
use crate::model::{
    AgentInfo, Approval, BlockSource, Event, HistoryQuery, Route, RouteBlock, Task, Transport,
};
use crate::provider::{
    EventSink, OutboundTask, Provider, ProviderError, ProviderEvent, StateStore,
};
use crate::{Error, Result};

pub struct Hub {
    ledger: Arc<Ledger>,
    accepting: Arc<RwLock<bool>>,
    providers: BTreeMap<String, Arc<dyn Provider>>,
    changed: Arc<watch::Sender<u64>>,
    shutdown: watch::Sender<()>,
    drivers: Mutex<JoinSet<()>>,
    unrecorded_blocks: UnrecordedBlocks,
}

/// Blocks by agent whose `disable_route` the ledger refused. Their submissions are rejected
/// until a confirmed `enable_route` clears them or the daemon restarts.
pub(crate) type UnrecordedBlocks = Arc<Mutex<BTreeMap<String, RouteBlock>>>;

impl Hub {
    pub fn new(ledger: Ledger, providers: Vec<Arc<dyn Provider>>) -> Result<Self> {
        let mut by_id = BTreeMap::new();
        for provider in providers {
            let id = provider.id().to_owned();
            if by_id.insert(id.clone(), provider).is_some() {
                return Err(Error::Config(format!("agent `{id}` is registered twice")));
            }
        }
        ledger.fail_interrupted_tasks()?;
        let pickup_limits = by_id
            .iter()
            .filter_map(|(id, provider)| {
                provider
                    .inbox()
                    .map(|policy| (id.clone(), policy.expire_secs))
            })
            .collect();
        let ledger = ledger.with_pickup_limits(pickup_limits)?;
        ledger.sweep()?;
        let (changed, _) = watch::channel(0);
        Ok(Self {
            ledger: Arc::new(ledger),
            accepting: Arc::new(RwLock::new(true)),
            providers: by_id,
            changed: Arc::new(changed),
            shutdown: watch::Sender::new(()),
            drivers: Mutex::new(JoinSet::new()),
            unrecorded_blocks: UnrecordedBlocks::default(),
        })
    }

    pub fn agents(&self) -> Vec<AgentInfo> {
        self.providers
            .values()
            .map(|provider| AgentInfo {
                id: provider.id().to_owned(),
                capabilities: provider.capabilities(),
                check_in: provider.check_in(),
            })
            .collect()
    }

    /// Records the task and hands it to the agent's adapter in the background.
    /// Fails with [`Error::RouteDisabled`] while the kill switch holds the agent's route off.
    pub async fn submit(&self, agent: &str, prompt: &str) -> Result<Task> {
        let admission = enter(&self.accepting)?;
        let provider = self.provider(agent)?;
        let transport = provider.capabilities().transport;
        let inbox = provider.inbox();
        let unrecorded = lock(&self.unrecorded_blocks).get(agent).cloned();
        if let Some(block) = unrecorded {
            return Err(Error::RouteDisabled {
                agent: agent.to_owned(),
                transport,
                reason: block.reason,
            });
        }
        let (id, text) = (agent.to_owned(), prompt.to_owned());
        let task = self
            .ledger
            .blocking(move |ledger| {
                // Shutdown waits for this guard, so it must live until the insert finishes.
                let _admission = admission;
                ledger.submit(&id, (transport, inbox), &text)
            })
            .await?;
        notify(&self.changed);
        if inbox.is_some() {
            return Ok(task);
        }

        // A blocked insert can finish while shutdown is waiting for admission.
        let Ok(_dispatch) = enter(&self.accepting) else {
            return Ok(task);
        };
        let (sender, events) = mpsc::unbounded_channel();
        let outbound = OutboundTask {
            id: task.id.clone(),
            prompt: task.prompt.clone(),
        };
        let state = self.state(agent, transport);
        let recorder = Recorder {
            ledger: self.ledger.clone(),
            changed: self.changed.clone(),
            task_id: task.id.clone(),
            state: state.clone(),
            shutdown: self.shutdown.subscribe(),
        };
        let sink = EventSink::new(sender, state);
        let mut drivers = self.drivers.lock().unwrap_or_else(|err| err.into_inner());
        while let Some(result) = drivers.try_join_next() {
            report_driver(result);
        }
        let worker = tokio::spawn(async move { provider.send(outbound, sink).await });
        drivers.spawn(drive(recorder, worker, events));
        Ok(task)
    }

    pub(crate) async fn close(&self) {
        *self.accepting.write().await = false;
        // Each driver must join its send task; aborting the driver would detach it.
        self.shutdown.send_replace(());
        let mut drivers =
            std::mem::take(&mut *self.drivers.lock().unwrap_or_else(|err| err.into_inner()));
        while let Some(result) = drivers.join_next().await {
            report_driver(result);
        }
    }

    pub(crate) async fn fail_interrupted_tasks(&self) -> Result<()> {
        self.ledger
            .blocking(|ledger| ledger.fail_interrupted_tasks())
            .await?;
        notify(&self.changed);
        Ok(())
    }

    pub async fn task(&self, id: &str) -> Result<Task> {
        let id = id.to_owned();
        self.ledger
            .blocking(move |ledger| ledger.task(&id)?.ok_or(Error::TaskNotFound(id)))
            .await
    }

    /// Returns once the task is completed or failed, or with its current state when `timeout` passes.
    pub async fn wait(&self, id: &str, timeout: Duration) -> Result<Task> {
        let deadline = Instant::now() + timeout;
        let mut changes = self.changed.subscribe();
        loop {
            let task = self.task(id).await?;
            if task.state.is_terminal() {
                return Ok(task);
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Ok(Ok(())) => continue,
                Ok(Err(_)) | Err(_) => return self.task(id).await,
            }
        }
    }

    pub(crate) async fn inbox(&self, agent: String, action: Action) -> Result<Outcome> {
        let admission = enter(&self.accepting)?;
        let Some(policy) = self.provider(&agent)?.inbox() else {
            return Ok(Outcome::Missing);
        };
        let changed = self.changed.clone();
        self.ledger
            .blocking(move |ledger| {
                let _admission = admission;
                let (result, updated) = ledger.inbox(&agent, policy, action)?;
                if updated {
                    notify(&changed);
                }
                Ok(result)
            })
            .await
    }

    pub(crate) async fn sweep_inboxes(&self) {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Ok(admission) = enter(&self.accepting) else {
                return;
            };
            let result = self
                .ledger
                .blocking(move |ledger| {
                    let _admission = admission;
                    ledger.sweep()
                })
                .await;
            match result {
                Ok(true) => notify(&self.changed),
                Ok(false) => {}
                Err(err) => tracing::error!(%err,"inbox sweep failed"),
            }
        }
    }

    pub async fn history(&self, query: &HistoryQuery) -> Result<Vec<Event>> {
        let query = query.clone();
        self.ledger
            .blocking(move |ledger| ledger.history(&query))
            .await
    }

    pub async fn approvals(&self, pending_only: bool) -> Result<Vec<Approval>> {
        self.ledger
            .blocking(move |ledger| ledger.approvals(pending_only))
            .await
    }

    fn provider(&self, agent: &str) -> Result<Arc<dyn Provider>> {
        self.providers
            .get(agent)
            .cloned()
            .ok_or_else(|| Error::UnknownProvider(agent.to_owned()))
    }
}

fn report_driver(result: Result<(), JoinError>) {
    if let Err(err) = result {
        tracing::error!(%err, "agent event recorder failed");
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

fn enter(accepting: &Arc<RwLock<bool>>) -> Result<OwnedRwLockReadGuard<bool>> {
    let guard = Arc::clone(accepting)
        .try_read_owned()
        .map_err(|_| Error::ShuttingDown)?;
    if !*guard {
        return Err(Error::ShuttingDown);
    }
    Ok(guard)
}

fn notify(changed: &watch::Sender<u64>) {
    changed.send_modify(|generation| *generation = generation.wrapping_add(1));
}
