mod block;
mod outage;
mod requests;
mod rooms;
mod runs;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{OwnedRwLockReadGuard, RwLock, mpsc, watch};
use tokio::task::{JoinError, JoinHandle, JoinSet};
use tokio::time::{Instant, sleep_until, timeout_at};

use crate::inbox::{Action, ClaimRoute, Outcome};
use crate::ledger::overview::TaskOverview;
use crate::ledger::{BlockSignal, Ledger, PendingBlock, check_idempotency_key, now_ms};
use crate::model::{
    AgentInfo, Approval, ApprovalQuery, AskOptions, BlockSource, Delivery, Event, HistoryQuery,
    Route, RouteBlock, Submission, Task, TaskPage, TaskQuery, Transport,
};
use crate::provider::{
    EventSink, OutboundTask, Provider, ProviderError, ProviderEvent, QUEUE, Queued, StateStore,
    StateWrite,
};
use crate::text::ExternalText;
use crate::{Error, Result};

pub struct Hub {
    ledger: Arc<Ledger>,
    /// Read-locked by every admitted request until its write is done.
    admitted: Arc<RwLock<()>>,
    providers: Arc<BTreeMap<String, Arc<dyn Provider>>>,
    changed: Arc<watch::Sender<u64>>,
    #[cfg(test)]
    relayed: watch::Sender<u64>,
    /// Set once, to when the stop has to be over. Nothing is admitted from then on.
    stop: watch::Sender<Option<Instant>>,
    drivers: Mutex<JoinSet<()>>,
    /// Of the tasks that may still hold a block nobody stored.
    states: Mutex<Vec<StateStore>>,
    pub(crate) unrecorded_blocks: UnrecordedBlocks,
}

/// Blocks by agent and transport that the ledger refused to record. Their submissions are rejected
/// until a confirmed `enable_route` clears them. A restart keeps the ones a marker file holds.
/// Lock order: this map, then the ledger connection.
pub(crate) type UnrecordedBlocks = Arc<Mutex<block::MemoryRoutes>>;

fn delivery_route(provider: &dyn Provider) -> crate::ledger::Route {
    (
        provider.capabilities().transport,
        provider.inbox(),
        provider.task_limit(),
    )
}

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
        requests::turn_off_without_inbox(&ledger, &by_id);
        let mut blocks = block::MemoryRoutes::default();
        for (id, provider) in &by_id {
            let transport = provider.capabilities().transport;
            if blocks.adopt(&ledger, id, transport) {
                blocks.save(&ledger, id, transport, None);
            }
        }
        let (changed, _) = watch::channel(0);
        Ok(Self {
            ledger: Arc::new(ledger),
            admitted: Arc::default(),
            providers: Arc::new(by_id),
            changed: Arc::new(changed),
            #[cfg(test)]
            relayed: watch::channel(0).0,
            stop: watch::Sender::new(None),
            drivers: Mutex::new(JoinSet::new()),
            states: Mutex::default(),
            unrecorded_blocks: Arc::new(Mutex::new(blocks)),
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
    /// Fails with [`Error::RouteDisabled`] while the kill switch holds the agent's route off,
    /// and with [`Error::TaskTooLong`] when the prompt exceeds the agent's task limit.
    pub async fn submit(&self, agent: &str, prompt: &str) -> Result<Task> {
        Ok(self.submit_once(agent, prompt, None).await?.task)
    }

    /// [`Hub::submit`] for a request the caller named with an idempotency `key`. When the agent
    /// already has a task with that key, whatever its state, returns it and sends nothing, also
    /// while the route is off. Fails with [`Error::IdempotencyKeyReused`] when that task has
    /// another prompt. A refused submission leaves the key unused.
    pub async fn submit_once(
        &self,
        agent: &str,
        prompt: &str,
        key: Option<&str>,
    ) -> Result<Submission> {
        let options = AskOptions {
            idempotency_key: key,
            ..Default::default()
        };
        self.submit_with(agent, prompt, options).await
    }

    /// [`Hub::submit_once`] that can also send the task from a room. An unknown or archived
    /// room and an agent that is not in it are refused before anything is stored or sent, and
    /// a key belongs to one room as it does to one prompt. The same goes for the task whose
    /// reply is passed on: it has to be completed and in the same room.
    pub async fn submit_with(
        &self,
        agent: &str,
        prompt: &str,
        options: AskOptions<'_>,
    ) -> Result<Submission> {
        options
            .idempotency_key
            .map(check_idempotency_key)
            .transpose()?;
        let admission = self.enter()?;
        let provider = self.provider(agent)?;
        let route = delivery_route(provider.as_ref());
        let transport = route.0;
        let blocks = Arc::clone(&self.unrecorded_blocks);
        let (id, text) = (agent.to_owned(), prompt.to_owned());
        let key = options.idempotency_key.map(str::to_owned);
        let room = options.room_id.map(str::to_owned);
        let source = options.source_task_id.map(str::to_owned);
        let run = options.run.cloned();
        let submission = self
            .ledger
            .blocking(move |ledger| {
                // Shutdown waits for this guard, so it must live until the insert finishes.
                let _admission = admission;
                let options = AskOptions {
                    idempotency_key: key.as_deref(),
                    room_id: room.as_deref(),
                    source_task_id: source.as_deref(),
                    run: run.as_ref(),
                };
                // Held until the insert finishes, so no block can land after this check.
                let mut blocks = lock(&blocks);
                if let Some(pending) = blocks.active.get(&(id.clone(), transport.as_str())) {
                    let reason = pending.reason();
                    blocks.save(ledger, &id, transport, None);
                    if let Some(task) = ledger.keyed_task(&id, &text, options)? {
                        return Ok(Submission {
                            task,
                            existing: true,
                        });
                    }
                    return Err(Error::RouteDisabled {
                        agent: id,
                        transport,
                        reason,
                    });
                }
                ledger.submit_once(&id, route, &text, options)
            })
            .await?;
        if submission.existing {
            return Ok(submission);
        }
        notify(&self.changed);
        self.dispatch(&submission.task).await;
        Ok(submission)
    }

    /// Hands a stored task to its agent. A task that cannot be handed over fails, instead of
    /// staying open until the next start.
    async fn dispatch(&self, task: &Task) {
        let sent = catch_unwind(AssertUnwindSafe(|| self.start_sending(task)));
        let reason = match sent {
            Ok(Ok(())) => return,
            Ok(Err(err)) => format!("not sent: {err}"),
            Err(_) => "not sent: agent adapter panicked".to_owned(),
        };
        tracing::error!(task_id = %task.id, agent = %task.agent, reason, "could not send a stored task");
        // Once the hub stops, that marks the task.
        let Ok(admission) = self.enter() else {
            return;
        };
        let id = task.id.clone();
        let failed = self
            .ledger
            .blocking(move |ledger| {
                let _admission = admission;
                ledger.fail_unsent(&id, &reason)
            })
            .await;
        if let Err(err) = failed {
            tracing::error!(task_id = %task.id, %err, "could not record that a task was not sent; trying again");
        }
        notify(&self.changed);
    }

    /// Hands a stored task to its agent's adapter in the background, unless the agent picks its
    /// tasks up itself.
    fn start_sending(&self, task: &Task) -> Result<()> {
        let provider = self.provider(&task.agent)?;
        if provider.inbox().is_some() {
            return Ok(());
        }
        // A blocked insert can finish while shutdown is waiting for admission.
        let Ok(_dispatch) = self.enter() else {
            return Ok(());
        };
        let (sender, events) = mpsc::channel(QUEUE);
        let outbound = OutboundTask {
            id: task.id.clone(),
            prompt: task.prompt.clone(),
        };
        let state = self.state(&task.agent, provider.capabilities().transport);
        let recorder = Recorder {
            ledger: self.ledger.clone(),
            changed: self.changed.clone(),
            task_id: task.id.clone(),
            state: state.clone(),
        };
        let sink = EventSink::new(sender, state.clone(), &task.id);
        {
            let mut states = lock(&self.states);
            states.retain(StateStore::may_hold_block);
            states.push(state.clone());
        }
        let mut drivers = self.drivers.lock().unwrap_or_else(|err| err.into_inner());
        while let Some(result) = drivers.try_join_next() {
            report_driver(result);
        }
        let worker = tokio::spawn(async move {
            let outcome = provider.send(outbound, sink).await;
            if let Err(
                ProviderError::Blocked { reason } | ProviderError::BlockedWithNote { reason, .. },
            ) = &outcome
            {
                state.block_found(reason.raw());
            }
            outcome
        });
        drivers.spawn(drive(recorder, worker, events));
        Ok(())
    }

    /// Gives up at `deadline` if the ledger or an adapter does not finish. An adapter that holds the
    /// thread driving the timers can still delay that; the daemon then ends the process.
    pub(crate) async fn close(&self, deadline: Instant) {
        self.stop.send_replace(Some(deadline));
        if timeout_at(deadline, self.admitted.write()).await.is_err() {
            tracing::error!("stopping while a request still waits for the ledger");
        }
        // Each driver joins its send task until the deadline; aborting the driver would detach it.
        let mut drivers =
            std::mem::take(&mut *self.drivers.lock().unwrap_or_else(|err| err.into_inner()));
        while let Ok(Some(result)) = timeout_at(deadline, drivers.join_next()).await {
            report_driver(result);
        }
        if !drivers.is_empty() {
            // Each still logs its task, unless an adapter holds the thread it would run on.
            tracing::error!(tasks = drivers.len(), "no time left to finish every task");
            drivers.detach_all();
        }
        self.mark_found_blocks();
    }

    /// Leaves every reported block that is not stored yet in a marker file. Needs no runtime, so
    /// it also works while adapters hold all its threads.
    pub fn mark_found_blocks(&self) {
        for state in lock(&self.states).iter() {
            state.mark_found_block();
        }
    }

    fn enter(&self) -> Result<OwnedRwLockReadGuard<()>> {
        let guard = Arc::clone(&self.admitted)
            .try_read_owned()
            .map_err(|_| Error::ShuttingDown)?;
        // Looked at with the guard held: a stop that begins later waits for the guard.
        if self.stop.borrow().is_some() {
            return Err(Error::ShuttingDown);
        }
        Ok(guard)
    }

    /// Waits for the ledger calls that cancelled requests and adapters left running, then marks
    /// the unfinished tasks as failed. Returns false when `deadline` passes first: such a call may
    /// still run, and the next start marks the tasks.
    pub(crate) async fn fail_interrupted_tasks(&self, deadline: Instant) -> Result<bool> {
        let failing = async {
            self.ledger.idle().await;
            self.ledger
                .blocking(move |ledger| {
                    // It may have waited for a free thread until after the deadline.
                    if Instant::now() >= deadline {
                        return Ok(false);
                    }
                    ledger.fail_interrupted_tasks()?;
                    Ok(true)
                })
                .await
        };
        let failed = timeout_at(deadline, failing).await.unwrap_or(Ok(false))?;
        if failed {
            notify(&self.changed);
        } else {
            tracing::error!(
                "no time left to mark the unfinished tasks as failed; the next start does it"
            );
        }
        Ok(failed)
    }

    pub async fn task(&self, id: &str) -> Result<Task> {
        let id = id.to_owned();
        self.ledger
            .blocking(move |ledger| ledger.task(&id)?.ok_or(Error::TaskNotFound(id.into())))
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
        let provider = self.provider(&agent)?;
        let Some(policy) = provider.inbox() else {
            return Ok(Outcome::Missing);
        };
        if let Action::Request(request) = action {
            let providers = Arc::clone(&self.providers);
            return self
                .request_write(move |tx| {
                    tx.inbox(&agent, request, |to| providers.contains_key(to))
                        .map(Outcome::Request)
                })
                .await;
        }
        let admission = self.enter()?;
        let changed = self.changed.clone();
        let transport = provider.capabilities().transport;
        let blocks = Arc::clone(&self.unrecorded_blocks);
        self.ledger
            .blocking(move |ledger| {
                let _admission = admission;
                // As for submission, hold the memory block lock through the claim commit.
                let pending = matches!(action, Action::Claim(_)).then(|| lock(&blocks));
                let route = if pending.as_ref().is_some_and(|routes| {
                    routes
                        .active
                        .contains_key(&(agent.clone(), transport.as_str()))
                }) {
                    ClaimRoute::BlockedInMemory
                } else {
                    ClaimRoute::CheckLedger(transport)
                };
                // A failed claim or reply may have committed. Replaying its receipt
                // changes nothing, so wake waiters now. The relay never calls inbox.
                let wake_on_error = matches!(action, Action::Claim(_) | Action::Reply { .. });
                let result = ledger.inbox_on((&agent, route), policy, action);
                if result
                    .as_ref()
                    .map_or(wake_on_error, |(_, updated)| *updated)
                {
                    notify(&changed);
                }
                result.map(|(outcome, _)| outcome)
            })
            .await
    }

    pub(crate) async fn sweep_inboxes(&self) {
        let mut sweeping = outage::Outage::of("expiring inbox tasks");
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Ok(admission) = self.enter() else {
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
                Ok(changed) => {
                    sweeping.worked();
                    if changed {
                        notify(&self.changed);
                    }
                }
                Err(err) => sweeping.failed(&err),
            }
        }
    }

    pub async fn history(&self, query: &HistoryQuery) -> Result<Vec<Event>> {
        let query = query.clone();
        self.ledger
            .blocking(move |ledger| ledger.history(&query))
            .await
    }

    pub async fn tasks(&self, query: TaskQuery) -> Result<TaskPage> {
        self.ledger
            .blocking(move |ledger| ledger.tasks(&query))
            .await
    }

    pub async fn task_overview(&self) -> Result<TaskOverview> {
        // Capture capabilities before taking the ledger lock. No adapter runs in the read.
        let inbound: BTreeSet<_> = self
            .providers
            .iter()
            .filter(|(_, provider)| provider.capabilities().delivery == Delivery::Inbound)
            .map(|(id, _)| id.clone())
            .collect();
        self.ledger
            .blocking(move |ledger| ledger.task_overview(|id| inbound.contains(id)))
            .await
    }

    pub async fn approvals(&self, pending_only: bool) -> Result<Vec<Approval>> {
        self.approvals_matching(ApprovalQuery {
            all: !pending_only,
            ..Default::default()
        })
        .await
    }

    pub async fn approvals_matching(&self, query: ApprovalQuery) -> Result<Vec<Approval>> {
        self.ledger
            .blocking(move |ledger| ledger.approvals_matching(&query))
            .await
    }

    /// Each registered agent's active route and its effective kill-switch state.
    pub async fn routes(&self) -> Result<Vec<Route>> {
        let current = self
            .providers
            .iter()
            .map(|(id, provider)| (id.clone(), provider.capabilities().transport))
            .collect();
        self.effective_routes(current).await
    }

    /// A restart can reuse a lost memory block's timestamp. Check the identity
    /// returned before the person confirmed, never one fetched on their behalf.
    /// The route stays blocked when its marker file cannot be removed.
    pub async fn enable_route(
        &self,
        agent: &str,
        changed_ms: i64,
        confirm: Option<String>,
    ) -> Result<Route> {
        let provider = self.provider(agent)?;
        let confirm = confirm.ok_or_else(|| Error::RouteNotConfirmed(agent.to_owned()))?;
        let transport = provider.capabilities().transport;
        let key = (agent.to_owned(), transport.as_str());
        let blocks = Arc::clone(&self.unrecorded_blocks);
        self.ledger
            .blocking(move |ledger| {
                let mut blocks = lock(&blocks);
                if let Some(pending) = blocks.active.get_mut(&key) {
                    if !pending.matches(transport, changed_ms, &confirm) {
                        return Err(Error::RouteNotConfirmed(key.0));
                    }
                    if let Some(version) = pending.covered {
                        if !ledger.enable_confirmed(&key.0, transport, (version, changed_ms))? {
                            return Err(Error::RouteNotConfirmed(key.0));
                        }
                        // The row is enabled now, so a retry has only the marker left to clear.
                        pending.covered = None;
                    }
                    ledger.markers.remove(&key.0, transport)?;
                    blocks.cleared.insert(key.clone(), changed_ms);
                    blocks.active.remove(&key);
                } else {
                    let confirmed = ledger
                        .pending_block(&key.0, transport)?
                        .is_some_and(|block| block.matches(transport, changed_ms, &confirm));
                    if !confirmed {
                        return Err(Error::RouteNotConfirmed(key.0));
                    }
                    // A marker that outlived its recording would block the route again at the
                    // next start. The row keeps the route blocked if this fails.
                    ledger.markers.remove(&key.0, transport)?;
                    if !ledger.enable_reviewed(&key.0, transport, (changed_ms, &confirm))? {
                        return Err(Error::RouteNotConfirmed(key.0));
                    }
                }
                Ok(())
            })
            .await?;
        tracing::warn!(agent, %transport, "route block cleared after confirmation");
        let route = self
            .effective_routes(vec![(agent.to_owned(), transport)])
            .await?
            .remove(0);
        if route.disabled.is_none() {
            provider.route_enabled();
        }
        Ok(route)
    }

    /// An unrecorded block wins over the ledger; a ledger that cannot be read counts as blocked.
    async fn effective_routes(&self, current: Vec<(String, Transport)>) -> Result<Vec<Route>> {
        let blocks = Arc::clone(&self.unrecorded_blocks);
        self.ledger
            .blocking(move |ledger| {
                let unrecorded = lock(&blocks);
                Ok(current
                    .into_iter()
                    .map(|(agent, transport)| {
                        let disabled = unrecorded
                            .active
                            .get(&(agent.clone(), transport.as_str()))
                            .map(|pending| pending.unrecorded(transport))
                            .or_else(|| stored_block(ledger, &agent, transport));
                        Route {
                            agent,
                            transport,
                            disabled,
                        }
                    })
                    .collect())
            })
            .await
    }

    fn provider(&self, agent: &str) -> Result<Arc<dyn Provider>> {
        self.providers
            .get(agent)
            .cloned()
            .ok_or_else(|| Error::UnknownProvider(agent.into()))
    }
}

fn stored_block(ledger: &Ledger, agent: &str, transport: Transport) -> Option<RouteBlock> {
    ledger.route_block(agent, transport).unwrap_or_else(|err| {
        tracing::error!(agent, %transport, %err, "could not read the route state");
        Some(RouteBlock {
            reason: format!("route state could not be read: {err}").into(),
            changed_ms: now_ms(),
            confirm: None,
            source: BlockSource::Unreadable,
        })
    })
}

fn report_driver(result: Result<(), JoinError>) {
    if let Err(err) = result {
        tracing::error!(%err, "agent event recorder failed");
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

struct Recorder {
    ledger: Arc<Ledger>,
    changed: Arc<watch::Sender<u64>>,
    task_id: String,
    state: StateStore,
}

impl Drop for Recorder {
    /// Whatever the agent still reports is lost with it.
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.ledger.lose(&self.task_id);
        }
    }
}

impl Recorder {
    async fn record(&self, Queued { event, write }: Queued) {
        let (task_id, agent) = (self.task_id.clone(), Arc::clone(&self.state.agent));
        let (state, done) = match write {
            Some(StateWrite { key, value, done }) => (Some((key, value)), Some(done)),
            None => (None, None),
        };
        let recorded = self
            .ledger
            .blocking(move |ledger| {
                let state = state
                    .as_ref()
                    .map(|(key, value)| (&*agent, &**key, &**value));
                ledger.record_with_state(&task_id, &event, state)
            })
            .await;
        match &recorded {
            Ok(_) => notify(&self.changed),
            Err(err) => {
                tracing::error!(task_id = %self.task_id, %err, "could not record agent event")
            }
        }
        if let Some(done) = done {
            // A cancelled adapter no longer listens.
            let _ = done.send(recorded.map(|_| ()));
        }
    }

    async fn record_outcome(&self, outcome: SendOutcome) {
        let reason = match outcome {
            Ok(Ok(())) => return,
            Ok(Err(ProviderError::Failed(text))) => text,
            Ok(Err(ProviderError::Blocked { reason })) => self.block(reason, None).await,
            Ok(Err(ProviderError::BlockedWithNote { reason, note })) => {
                self.block(reason, Some(note)).await
            }
            Ok(Err(ProviderError::State(err))) => {
                format!("provider state: {}", err.for_delivery().raw()).into()
            }
            Ok(Err(err @ ProviderError::SinkClosed)) => err.to_string().into(),
            Err(err) if err.is_panic() => "agent adapter panicked".into(),
            Err(_) => "agent adapter was cancelled".into(),
        };
        self.record(ProviderEvent::Failed(reason).into()).await;
    }

    async fn block(&self, reason: ExternalText, note: Option<&str>) -> ExternalText {
        let display = self.state.disable_route(reason).await;
        crate::provider::blocked(display.raw(), note).into()
    }

    /// Records what was queued before the channel closed; later emits get `SinkClosed`.
    async fn drain(&self, events: &mut mpsc::Receiver<Queued>) {
        events.close();
        while let Ok(event) = events.try_recv() {
            self.record(event).await;
        }
    }

    /// Waits until the hub stops and returns when that has to be over.
    async fn stopped(&self) -> Instant {
        let mut stop = self.state.stop.clone();
        let deadline = stop.wait_for(Option::is_some).await;
        deadline
            .ok()
            .and_then(|at| *at)
            .unwrap_or_else(Instant::now)
    }

    /// Waits for the adapter to end. A block it reported counts however it ended, also when
    /// the stop cancelled it.
    async fn join(&self, worker: &mut Worker) -> SendOutcome {
        let outcome = worker.await;
        match self.state.found_block() {
            Some(reason) if !is_block(&outcome) => Ok(Err(ProviderError::Blocked { reason })),
            _ => outcome,
        }
    }

    /// Records events until the adapter and every sink it kept are done, or the hub stops.
    async fn follow(&self, mut worker: Worker, events: &mut mpsc::Receiver<Queued>) {
        let mut open = true;
        let outcome = loop {
            tokio::select! {
                biased;
                _ = self.stopped() => {
                    let outcome = self.join(&mut worker).await;
                    self.drain(events).await;
                    if is_block(&outcome) {
                        // A block signal must turn the route off even while shutting down.
                        self.record_outcome(outcome).await;
                    } else if let Err(err) = outcome
                        && err.is_panic()
                    {
                        tracing::error!(%err, "agent adapter panicked");
                    }
                    return;
                }
                outcome = self.join(&mut worker) => break outcome,
                event = events.recv(), if open => match event {
                    Some(event) => self.record(event).await,
                    None => open = false,
                }
            }
        };
        // Events queued by now come before the outcome. Later ones remain history even when a
        // terminal event already won.
        for _ in 0..events.len() {
            if let Ok(event) = events.try_recv() {
                self.record(event).await;
            }
        }
        self.record_outcome(outcome).await;
        loop {
            tokio::select! {
                biased;
                _ = self.stopped() => return self.drain(events).await,
                event = events.recv() => match event {
                    Some(event) => self.record(event).await,
                    None => return,
                }
            }
        }
    }
}

type SendOutcome = Result<Result<(), ProviderError>, JoinError>;
type Worker = JoinHandle<Result<(), ProviderError>>;

fn is_block(outcome: &SendOutcome) -> bool {
    matches!(
        outcome,
        Ok(Err(
            ProviderError::Blocked { .. } | ProviderError::BlockedWithNote { .. }
        ))
    )
}

/// Follows one task until it is done or the stop runs out of time. An adapter that never awaits
/// cannot be cancelled, and a busy ledger can hold up each event.
async fn drive(recorder: Recorder, worker: Worker, mut events: mpsc::Receiver<Queued>) {
    let send = worker.abort_handle();
    let out_of_time = async {
        let deadline = recorder.stopped().await;
        send.abort();
        sleep_until(deadline).await;
    };
    tokio::select! {
        biased;
        () = recorder.follow(worker, &mut events) => return,
        () = out_of_time => {}
    }
    tracing::error!(
        task_id = %recorder.task_id,
        agent = %recorder.state.agent,
        unrecorded_events = events.len(),
        "no time left to finish this task; if it is still open, the next start marks it as failed \
         and does not send it again"
    );
}

fn notify(changed: &watch::Sender<u64>) {
    changed.send_modify(|generation| *generation = generation.wrapping_add(1));
}
