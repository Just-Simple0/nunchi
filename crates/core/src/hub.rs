use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{OwnedRwLockReadGuard, RwLock, mpsc, watch};
use tokio::task::{JoinError, JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::ledger::Ledger;
use crate::model::{AgentInfo, Approval, Event, HistoryQuery, Route, Task, Transport};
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

/// Block reasons by agent whose `disable_route` the ledger refused. Their submissions are
/// rejected until the daemon restarts, since the ledger holds no block to re-enable.
type UnrecordedBlocks = Arc<Mutex<BTreeMap<String, String>>>;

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
            })
            .collect()
    }

    /// Records the task and hands it to the agent's adapter in the background.
    /// Fails with [`Error::RouteDisabled`] while the kill switch holds the agent's route off.
    pub async fn submit(&self, agent: &str, prompt: &str) -> Result<Task> {
        let admission = enter(&self.accepting)?;
        let provider = self.provider(agent)?;
        let transport = provider.capabilities().transport;
        let unrecorded = lock(&self.unrecorded_blocks).get(agent).cloned();
        if let Some(reason) = unrecorded {
            return Err(Error::RouteDisabled {
                agent: agent.to_owned(),
                transport,
                reason,
            });
        }
        let (id, text) = (agent.to_owned(), prompt.to_owned());
        let task = self
            .ledger
            .blocking(move |ledger| {
                // Shutdown waits for this guard, so it must live until the insert finishes.
                let _admission = admission;
                if let Some(block) = ledger.route_block(&id, transport)? {
                    return Err(Error::RouteDisabled {
                        agent: id,
                        transport,
                        reason: block.reason,
                    });
                }
                ledger.create_task(&id, &text)
            })
            .await?;
        notify(&self.changed);

        // A blocked insert can finish while shutdown is waiting for admission.
        let Ok(_dispatch) = enter(&self.accepting) else {
            return Ok(task);
        };
        let (sender, events) = mpsc::unbounded_channel();
        let outbound = OutboundTask {
            id: task.id.clone(),
            prompt: task.prompt.clone(),
        };
        let recorder = Recorder {
            ledger: self.ledger.clone(),
            changed: self.changed.clone(),
            task_id: task.id.clone(),
            agent: task.agent.clone(),
            transport,
            shutdown: self.shutdown.subscribe(),
            unrecorded_blocks: Arc::clone(&self.unrecorded_blocks),
        };
        let sink = EventSink::new(sender, StateStore::new(self.ledger.clone(), agent));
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

    /// Each registered agent's active route and its kill-switch state.
    pub async fn routes(&self) -> Result<Vec<Route>> {
        let current: Vec<(String, Transport)> = self
            .providers
            .iter()
            .map(|(id, provider)| (id.clone(), provider.capabilities().transport))
            .collect();
        self.ledger
            .blocking(move |ledger| {
                current
                    .into_iter()
                    .map(|(agent, transport)| {
                        let disabled = ledger.route_block(&agent, transport)?;
                        Ok(Route {
                            agent,
                            transport,
                            disabled,
                        })
                    })
                    .collect()
            })
            .await
    }

    /// Turns the agent's active route back on. `changed_ms` must match the block
    /// the person was shown, so a newer block is never cleared unseen.
    pub async fn enable_route(&self, agent: &str, changed_ms: i64) -> Result<Route> {
        let provider = self.provider(agent)?;
        let transport = provider.capabilities().transport;
        let id = agent.to_owned();
        let enabled = self
            .ledger
            .blocking(move |ledger| ledger.enable_route(&id, transport, changed_ms))
            .await?;
        if !enabled {
            return Err(Error::RouteNotConfirmed(agent.to_owned()));
        }
        provider.route_enabled();
        tracing::warn!(agent, %transport, "route re-enabled after confirmation");
        Ok(Route {
            agent: agent.to_owned(),
            transport,
            disabled: None,
        })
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

struct Recorder {
    ledger: Arc<Ledger>,
    changed: Arc<watch::Sender<u64>>,
    task_id: String,
    agent: String,
    transport: Transport,
    shutdown: watch::Receiver<()>,
    unrecorded_blocks: UnrecordedBlocks,
}

impl Recorder {
    async fn record(&self, event: ProviderEvent) {
        let task_id = self.task_id.clone();
        match self
            .ledger
            .blocking(move |ledger| ledger.record(&task_id, &event))
            .await
        {
            Ok(_) => notify(&self.changed),
            Err(err) => {
                tracing::error!(task_id = %self.task_id, %err, "could not record agent event")
            }
        }
    }

    async fn record_outcome(&self, outcome: Result<Result<(), ProviderError>, JoinError>) {
        let reason = match outcome {
            Ok(Ok(())) => return,
            Ok(Err(err)) => {
                if let ProviderError::Blocked { reason } = &err {
                    self.disable_route(reason.clone()).await;
                }
                err.to_string()
            }
            Err(err) if err.is_panic() => "agent adapter panicked".to_owned(),
            Err(_) => "agent adapter was cancelled".to_owned(),
        };
        self.record(ProviderEvent::Failed(reason)).await;
    }

    async fn disable_route(&self, reason: String) {
        let (agent, transport) = (self.agent.clone(), self.transport);
        tracing::warn!(agent = %self.agent, %transport, %reason, "kill switch disabled the route");
        let recorded = reason.clone();
        if let Err(err) = self
            .ledger
            .blocking(move |ledger| ledger.disable_route(&agent, transport, &recorded))
            .await
        {
            tracing::error!(
                agent = %self.agent, %err,
                "could not record the route block; rejecting this agent's tasks until restart"
            );
            lock(&self.unrecorded_blocks).insert(self.agent.clone(), reason);
        }
    }

    /// Records what was queued before the channel closed; later emits get `SinkClosed`.
    async fn drain(&self, events: &mut mpsc::UnboundedReceiver<ProviderEvent>) {
        events.close();
        while let Ok(event) = events.try_recv() {
            self.record(event).await;
        }
    }
}

/// Drain events queued at worker completion before recording its outcome.
/// Later emissions remain history even when a terminal event already won.
async fn drive(
    mut recorder: Recorder,
    mut worker: JoinHandle<Result<(), ProviderError>>,
    mut events: mpsc::UnboundedReceiver<ProviderEvent>,
) {
    let mut open = true;
    let outcome = loop {
        tokio::select! {
            biased;
            _ = recorder.shutdown.changed() => {
                worker.abort();
                let outcome = worker.await;
                recorder.drain(&mut events).await;
                match outcome {
                    // A block signal must turn the route off even while shutting down.
                    Ok(Err(ProviderError::Blocked { .. })) => recorder.record_outcome(outcome).await,
                    Err(err) if err.is_panic() => tracing::error!(%err, "agent adapter panicked"),
                    _ => {}
                }
                return;
            }
            outcome = &mut worker => break outcome,
            event = events.recv(), if open => match event {
                Some(event) => recorder.record(event).await,
                None => open = false,
            }
        }
    };
    for _ in 0..events.len() {
        if let Ok(event) = events.try_recv() {
            recorder.record(event).await;
        }
    }
    recorder.record_outcome(outcome).await;
    loop {
        tokio::select! {
            biased;
            _ = recorder.shutdown.changed() => return recorder.drain(&mut events).await,
            event = events.recv() => match event {
                Some(event) => recorder.record(event).await,
                None => return,
            }
        }
    }
}

fn notify(changed: &watch::Sender<u64>) {
    changed.send_modify(|generation| *generation = generation.wrapping_add(1));
}
