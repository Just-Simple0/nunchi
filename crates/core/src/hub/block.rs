use super::*;

impl Hub {
    pub(super) fn state(&self, agent: &str, transport: Transport) -> StateStore {
        StateStore {
            agent: agent.into(),
            transport,
            ledger: Arc::clone(&self.ledger),
            unrecorded_blocks: Arc::clone(&self.unrecorded_blocks),
        }
    }

    pub(crate) async fn disable_route(&self, agent: String, reason: String) -> Result<Route> {
        let _admission = enter(&self.accepting)?;
        // Login can precede registration or target a different transport than the running daemon.
        let transport = Transport::Private;
        if reason.trim().is_empty() || reason.len() > 80 || reason.chars().any(char::is_control) {
            return Err(Error::Protocol("invalid block reason".into()));
        }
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
                Ok(
                    !pending.contains_key(&(agent.to_string(), transport.as_str()))
                        && ledger.pending_block(&agent, transport)?.is_none(),
                )
            })
            .await
    }

    pub(super) async fn disable_route(&self, reason: String) {
        let (agent, transport) = (self.agent.clone(), self.transport);
        tracing::warn!(agent = %self.agent, %transport, reason = %crate::ledger::display_text(&reason), "kill switch disabled the route");
        let blocks = Arc::clone(&self.unrecorded_blocks);
        let key = (agent.to_string(), transport.as_str());
        let recorded = reason.clone();
        let result = self
            .ledger
            .blocking(move |ledger| {
                // Serialize the fallback decision with other reports for this daemon.
                let mut blocks = lock(&blocks);
                let mut pending=PendingBlock::signal(blocks.get(&key),&recorded);
                if let Err(err) = ledger.persist_block(&agent, transport, &mut pending) {
                    tracing::error!(agent = %agent, %err, "could not persist route block; blocking in memory");
                    // BEGIN IMMEDIATE can fail before reading a still-readable disk block.
                    if let Ok(Some(stored))=ledger.pending_block(&agent,transport) {
                        pending.include(stored);
                    }
                    blocks.insert(key,pending);
                } else {
                    blocks.remove(&key);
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
            let pending = PendingBlock::signal(blocks.get(&key), &reason);
            blocks.insert(key, pending);
        }
    }
}
