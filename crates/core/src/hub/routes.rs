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
        let transport = self.provider(&agent)?.capabilities().transport;
        if reason.trim().is_empty() || reason.len() > 80 || reason.chars().any(char::is_control) {
            return Err(Error::Protocol("invalid block reason".into()));
        }
        self.state(&agent, transport).disable_route(reason).await;
        Ok(self
            .effective_routes(vec![(agent, transport)])
            .await?
            .remove(0))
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

    /// Turns the agent's active route back on. `changed_ms` must match the block
    /// the person was shown, so a newer block is never cleared unseen. Returns the
    /// route's state afterwards, which stays disabled while another block remains.
    pub async fn enable_route(&self, agent: &str, changed_ms: i64) -> Result<Route> {
        let provider = self.provider(agent)?;
        let transport = provider.capabilities().transport;
        let cleared_in_memory = {
            let mut blocks = lock(&self.unrecorded_blocks);
            let confirmed = blocks
                .get(agent)
                .is_some_and(|block| block.changed_ms == changed_ms);
            if confirmed {
                blocks.remove(agent);
            }
            confirmed
        };
        if !cleared_in_memory {
            let id = agent.to_owned();
            let enabled = self
                .ledger
                .blocking(move |ledger| ledger.enable_route(&id, transport, changed_ms))
                .await?;
            if !enabled {
                return Err(Error::RouteNotConfirmed(agent.to_owned()));
            }
        }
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

    /// An in-memory block wins over the ledger; a ledger that cannot be read counts as blocked.
    async fn effective_routes(&self, current: Vec<(String, Transport)>) -> Result<Vec<Route>> {
        let unrecorded = lock(&self.unrecorded_blocks).clone();
        self.ledger
            .blocking(move |ledger| {
                Ok(current
                    .into_iter()
                    .map(|(agent, transport)| {
                        let disabled = unrecorded
                            .get(&agent)
                            .cloned()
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
}

fn stored_block(ledger: &Ledger, agent: &str, transport: Transport) -> Option<RouteBlock> {
    ledger.route_block(agent, transport).unwrap_or_else(|err| {
        tracing::error!(agent, %transport, %err, "could not read the route state");
        Some(RouteBlock {
            reason: format!("route state could not be read: {err}"),
            changed_ms: now_ms(),
            source: BlockSource::Unreadable,
        })
    })
}

impl StateStore {
    /// Recheck queued or in-flight work without opening a second ledger connection.
    pub async fn route_enabled(&self) -> Result<bool> {
        let agent = Arc::clone(&self.agent);
        let transport = self.transport;
        let blocks = Arc::clone(&self.unrecorded_blocks);
        self.ledger
            .blocking(move |ledger| {
                Ok(ledger.route_block(&agent, transport)?.is_none()
                    && !lock(&blocks).contains_key(agent.as_ref()))
            })
            .await
    }

    pub(super) async fn disable_route(&self, reason: String) {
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
            let block = RouteBlock {
                reason,
                changed_ms: now_ms(),
                source: BlockSource::Memory,
            };
            lock(&self.unrecorded_blocks).insert(self.agent.to_string(), block);
        }
    }
}
