use super::*;

pub(super) struct Recorder {
    pub(super) ledger: Arc<Ledger>,
    pub(super) changed: Arc<watch::Sender<u64>>,
    pub(super) task_id: String,
    pub(super) state: StateStore,
    pub(super) shutdown: watch::Receiver<()>,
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
                    self.state.disable_route(reason.clone()).await;
                }
                err.to_string()
            }
            Err(err) if err.is_panic() => "agent adapter panicked".to_owned(),
            Err(_) => "agent adapter was cancelled".to_owned(),
        };
        self.record(ProviderEvent::Failed(reason)).await;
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
pub(super) async fn drive(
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
