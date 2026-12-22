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
    fn signal<'a>(&'a self, key: &RouteKey, reason: &'a str) -> BlockSignal<'a> {
        BlockSignal {
            memory: self.active.get(key),
            cleared_ms: self.cleared.get(key).copied().unwrap_or_default(),
            reason,
        }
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
        }
    }

    pub(crate) async fn disable_route(&self, agent: String, reason: String) -> Result<Route> {
        let _admission = enter(&self.accepting)?;
        // Login can precede registration or target a different transport than the running daemon.
        let transport = Transport::Private;
        Self::validate_block(&agent, &reason)?;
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

    pub(super) async fn disable_route(&self, reason: String) {
        let (agent, transport) = (self.agent.clone(), self.transport);
        tracing::warn!(agent = %self.agent, %transport, reason = %crate::ledger::display_text(&reason), "kill switch disabled the route");
        let blocks = Arc::clone(&self.unrecorded_blocks);
        let key = (agent.to_string(), transport.as_str());
        let recorded = reason.clone();
        let cursor = Arc::clone(&self.block_cursor);
        let result = self
            .ledger
            .blocking(move |ledger| {
                // Serialize the fallback decision with other reports for this daemon.
                let mut blocks = lock(&blocks);
                let signal = blocks.signal(&key, &recorded);
                if let Err(err) = ledger.persist_block(&agent, transport, &signal) {
                    tracing::error!(agent = %agent, %err, "could not persist route block; blocking in memory");
                    let pending = signal.fallback(Some(ledger), &agent, transport);
                    blocks.active.insert(key, pending);
                } else {
                    blocks.active.remove(&key);
                    blocks.cleared.remove(&key);
                    if let Some((name, value)) = cursor.get()
                        && ledger.set_provider_state(&agent, name, value).is_err()
                    {
                        tracing::warn!(%agent, "block cursor was not persisted");
                    }
                }
                Ok(())
            })
            .await;
        if let Err(err) = result {
            tracing::error!(
                agent = %self.agent, %err,
                "could not record the route block; rejecting this agent's tasks until restart"
            );
            let mut blocks = lock(&self.unrecorded_blocks);
            let key = (self.agent.to_string(), transport.as_str());
            let pending = blocks
                .signal(&key, &reason)
                .fallback(None, &self.agent, transport);
            blocks.active.insert(key, pending);
        }
    }
}
