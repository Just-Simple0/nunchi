//! Ported from oheasy `rust/src/muse_cli.rs` (rpc) at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.

use std::time::Duration;

use serde_json::Value;
use tokio::time::{sleep, timeout};

use super::gateway::Gateway;
use super::session::Tokens;
use super::{MuseError, Route, refusal};

pub struct Rpc<'a> {
    pub(super) credentials: &'a super::session::TurnCredentials,
    pub(super) session: &'a super::session::Session,
    pub(super) sink: &'a nunchi_core::provider::EventSink,
    pub(super) gateway: Gateway,
    pub(super) tokens: &'a Tokens,
}

impl Rpc<'_> {
    pub fn text(&self, raw: &str) -> String {
        // Entity decoding and control removal can reconstruct a secret
        // that was not contiguous in the original RPC string.
        self.credentials.redact(&crate::pickle::untrusted(raw))
    }

    pub async fn call(
        &mut self,
        route: Route,
        query: &str,
        body: &[u8],
    ) -> Result<Value, MuseError> {
        let path = format!("{}{query}", route.path);
        self.gateway.written = false;
        timeout(Duration::from_secs(40), async {
            let mut woke = false;
            loop {
                if route.verb == "POST" || woke {
                    self.session.authorize(self.tokens, self.sink).await?;
                } else {
                    super::session::check_route(self.sink).await?;
                }
                let (status, _, bytes) = self
                    .gateway
                    .request(
                        route.service,
                        route.verb,
                        &path,
                        &[],
                        body,
                        Duration::from_secs(40),
                    )
                    .await?;
                let status =
                    u16::try_from(status).map_err(|_| MuseError::new("protocol", "bad status"))?;
                let mut value = match refusal::response(status, &bytes) {
                    Ok(value) => value,
                    Err(error)
                        if route.verb == "GET"
                            && error.kind == "vm_unavailable"
                            && matches!(status, 502 | 503) =>
                    {
                        if !woke {
                            self.session.authorize(self.tokens, self.sink).await?;
                            self.tokens
                                .auth
                                .wake(&self.tokens.access, self.sink)
                                .await?;
                            woke = true;
                        }
                        sleep(Duration::from_secs(3)).await;
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                if status != 200 {
                    return Err(MuseError::new("protocol", "unexpected RPC status"));
                }
                self.redact(&mut value);
                return Ok(value);
            }
        })
        .await
        .map_err(|_| MuseError::new("timeout", "RPC timeout"))?
    }

    fn redact(&self, value: &mut Value) {
        match value {
            Value::String(s) => *s = self.credentials.redact(s),
            Value::Array(items) => items.iter_mut().for_each(|v| self.redact(v)),
            Value::Object(map) => map.values_mut().for_each(|v| self.redact(v)),
            Value::Null | Value::Number(_) | Value::Bool(_) => {}
        }
    }
}
