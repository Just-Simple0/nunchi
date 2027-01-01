use super::*;

type RouteKey = (String, &'static str);

impl Hub {
    pub(crate) fn validate_block(agent: &str, reason: &str) -> Result<()> {
        if !(1..=64).contains(&agent.len())
            || !agent
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(Error::Protocol("invalid agent id".into()));
        }
        if reason.trim().is_empty() || reason.len() > 80 || reason.chars().any(char::is_control) {
            return Err(Error::Protocol("invalid block reason".into()));
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct MemoryRoutes {
    pub(super) active: BTreeMap<RouteKey, PendingBlock>,
    // A memory-only confirmation leaves no newer row to fence the next block.
    pub(super) cleared: BTreeMap<RouteKey, i64>,
}

impl MemoryRoutes {
    /// Takes over the block a marker file holds and reports whether the route has an
    /// unrecorded block.
    pub(super) fn adopt(&mut self, ledger: &Ledger, agent: &str, transport: Transport) -> bool {
        let key = (agent.to_owned(), transport.as_str());
        if !self.active.contains_key(&key)
            && let Some(block) = ledger.markers.load(agent, transport)
        {
            self.active.insert(key.clone(), block);
        }
        self.active.contains_key(&key)
    }

    /// Records the route's block, joined by `reason`, in the ledger and reports whether that
    /// worked. A refused block stays in force here and in a marker file for the next start.
    pub(super) fn save(
        &mut self,
        ledger: &Ledger,
        agent: &str,
        transport: Transport,
        reason: Option<&str>,
    ) -> bool {
        let key = (agent.to_owned(), transport.as_str());
        let signal = BlockSignal {
            memory: self.active.get(&key),
            cleared_ms: self.cleared.get(&key).copied().unwrap_or_default(),
            reason,
        };
        if let Err(err) = ledger.persist_block(agent, transport, &signal) {
            tracing::error!(agent, %transport, %err, "the ledger refused the route block; keeping it in a marker file");
            let mut pending = signal.fallback(ledger, agent, transport);
            let written = ledger.markers.write(agent, transport, &pending);
            if let Err(err) = &written {
                tracing::error!(agent, %transport, %err, "could not write the marker file either; a restart loses this route block");
            }
            pending.marked = written.is_ok();
            self.active.insert(key, pending);
            return false;
        }
        self.active.remove(&key);
        self.cleared.remove(&key);
        if let Err(err) = ledger.markers.remove(agent, transport) {
            tracing::warn!(agent, %transport, %err, "the route block is recorded but its marker file remains");
        }
        true
    }
}

impl Hub {
    pub(super) fn state(&self, agent: &str, transport: Transport) -> StateStore {
        StateStore {
            agent: agent.into(),
            transport,
            ledger: Arc::clone(&self.ledger),
            unrecorded_blocks: Arc::clone(&self.unrecorded_blocks),
            block_cursor: Default::default(),
            found_block: Default::default(),
            stop: self.stop.subscribe(),
        }
    }

    pub(crate) async fn disable_route(&self, agent: String, reason: ExternalText) -> Result<Route> {
        let _admission = self.enter()?;
        // Login can precede registration or target a different transport than the running daemon.
        let transport = Transport::Private;
        Self::validate_block(&agent, reason.raw())?;
        self.state(&agent, transport).disable_route(reason).await;
        Ok(self
            .effective_routes(vec![(agent, transport)])
            .await?
            .remove(0))
    }
}

impl StateStore {
    /// Recheck queued or in-flight work without opening a second ledger connection.
    pub async fn route_enabled(&self) -> Result<bool> {
        let agent = Arc::clone(&self.agent);
        let transport = self.transport;
        let blocks = Arc::clone(&self.unrecorded_blocks);
        self.ledger
            .blocking(move |ledger| {
                let pending = lock(&blocks);
                Ok(!pending
                    .active
                    .contains_key(&(agent.to_string(), transport.as_str()))
                    && ledger.pending_block(&agent, transport)?.is_none())
            })
            .await
    }

    pub(super) fn found_block(&self) -> Option<ExternalText> {
        lock(&self.found_block).clone()
    }

    /// Whether the task still runs, or ended without its block being stored.
    pub(super) fn may_hold_block(&self) -> bool {
        Arc::strong_count(&self.found_block) > 1 || self.found_block().is_some()
    }

    /// Keeps a block the ledger did not take before the stop ran out of time. The next start
    /// reads the marker file.
    pub(crate) fn mark_found_block(&self) {
        // Held while writing: `record_block` also takes it before anyone can enable the route, so
        // no marker appears for a block a person has cleared.
        let mut found = lock(&self.found_block);
        let Some(reason) = &*found else {
            return;
        };
        match self
            .ledger
            .markers
            .add(&self.agent, self.transport, reason.raw())
        {
            Ok(()) => *found = None,
            Err(err) => {
                tracing::error!(agent = %self.agent, transport = %self.transport, %err, "could not write the marker file; a restart loses this route block")
            }
        }
    }

    pub(super) async fn disable_route(&self, reason: ExternalText) -> ExternalText {
        let bounded = ExternalText::from(crate::ledger::display_text(reason.raw()));
        tracing::warn!(agent = %self.agent, transport = %self.transport, reason = %bounded.shown(), "kill switch disabled the route");
        let (state, recorded) = (self.clone(), reason.clone());
        let result = self
            .ledger
            .blocking(move |_| {
                state.record_block(recorded.raw());
                Ok(())
            })
            .await;
        if let Err(err) = result {
            // The runtime is stopping and dropped the call, but the next start needs the block.
            tracing::error!(agent = %self.agent, %err, "recording the route block on the stopping runtime");
            self.record_block(reason.raw());
        }
        bounded
    }

    pub(super) fn record_block(&self, reason: &str) {
        let mut blocks = lock(&self.unrecorded_blocks);
        blocks.adopt(&self.ledger, &self.agent, self.transport);
        let stored = blocks.save(&self.ledger, &self.agent, self.transport, Some(reason));
        // From here on `blocks` or the ledger answers for it.
        *lock(&self.found_block) = None;
        if stored
            && let Some((name, value)) = self.block_cursor.get()
            && self
                .ledger
                .set_provider_state(&self.agent, name, value)
                .is_err()
        {
            tracing::warn!(agent = %self.agent, "block cursor was not persisted");
        }
    }
}
