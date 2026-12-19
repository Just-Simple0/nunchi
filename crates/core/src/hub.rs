use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;

use crate::ledger::Ledger;
use crate::model::{AgentInfo, Event, HistoryQuery, Task};
use crate::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use crate::{Error, Result};

pub struct Hub {
    ledger: Arc<Ledger>,
    providers: BTreeMap<String, Arc<dyn Provider>>,
    changed: Arc<watch::Sender<u64>>,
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
        let (changed, _) = watch::channel(0);
        Ok(Self {
            ledger: Arc::new(ledger),
            providers: by_id,
            changed: Arc::new(changed),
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
    /// Must be called inside a Tokio runtime.
    pub fn submit(&self, agent: &str, prompt: &str) -> Result<Task> {
        let provider = self
            .providers
            .get(agent)
            .cloned()
            .ok_or_else(|| Error::UnknownProvider(agent.to_owned()))?;
        let task = self.ledger.create_task(agent, prompt)?;
        notify(&self.changed);

        let (sender, events) = mpsc::unbounded_channel();
        let outbound = OutboundTask {
            id: task.id.clone(),
            prompt: task.prompt.clone(),
        };
        let worker =
            tokio::spawn(async move { provider.send(outbound, EventSink::new(sender)).await });
        let recorder = Recorder {
            ledger: self.ledger.clone(),
            changed: self.changed.clone(),
            task_id: task.id.clone(),
        };
        tokio::spawn(drive(recorder, worker, events));
        Ok(task)
    }

    pub fn task(&self, id: &str) -> Result<Task> {
        self.ledger
            .task(id)?
            .ok_or_else(|| Error::TaskNotFound(id.to_owned()))
    }

    /// Returns once the task is completed or failed, or with its current state when `timeout` passes.
    pub async fn wait(&self, id: &str, timeout: Duration) -> Result<Task> {
        let deadline = Instant::now() + timeout;
        let mut changes = self.changed.subscribe();
        loop {
            let task = self.task(id)?;
            if task.state.is_terminal() {
                return Ok(task);
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Ok(Ok(())) => continue,
                Ok(Err(_)) | Err(_) => return self.task(id),
            }
        }
    }

    pub fn history(&self, query: &HistoryQuery) -> Result<Vec<Event>> {
        self.ledger.history(query)
    }
}

struct Recorder {
    ledger: Arc<Ledger>,
    changed: Arc<watch::Sender<u64>>,
    task_id: String,
}

impl Recorder {
    fn record(&self, event: &ProviderEvent) {
        match self.ledger.record(&self.task_id, event) {
            Ok(_) => notify(&self.changed),
            Err(err) => {
                tracing::error!(task_id = %self.task_id, %err, "could not record agent event")
            }
        }
    }

    fn record_outcome(&self, outcome: Result<Result<(), ProviderError>, JoinError>) {
        let reason = match outcome {
            Ok(Ok(())) => return,
            Ok(Err(err)) => err.to_string(),
            Err(err) if err.is_panic() => "agent adapter panicked".to_owned(),
            Err(_) => "agent adapter was cancelled".to_owned(),
        };
        self.record(&ProviderEvent::Failed(reason));
    }
}

/// Records adapter events in the order they were sent, then the adapter's outcome.
async fn drive(
    recorder: Recorder,
    mut worker: JoinHandle<Result<(), ProviderError>>,
    mut events: mpsc::UnboundedReceiver<ProviderEvent>,
) {
    loop {
        tokio::select! {
            biased;
            event = events.recv() => match event {
                Some(event) => recorder.record(&event),
                None => {
                    recorder.record_outcome((&mut worker).await);
                    return;
                }
            },
            outcome = &mut worker => {
                while let Ok(event) = events.try_recv() {
                    recorder.record(&event);
                }
                recorder.record_outcome(outcome);
                // Adapters for polling or push agents keep a sink to report late replies.
                while let Some(event) = events.recv().await {
                    recorder.record(&event);
                }
                return;
            }
        }
    }
}

fn notify(changed: &watch::Sender<u64>) {
    changed.send_modify(|generation| *generation = generation.wrapping_add(1));
}
