//! Ported from oheasy `rust/src/muse_cli.rs` (connect) at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.

use super::super::{
    budget::TaskEvents,
    gateway::{Endpoint, Gateway, Recovery},
    noise::ServerKey,
    rpc::Rpc,
};
use super::{MuseError, Session, Tokens};
use nunchi_core::provider::{EventSink, ProviderError, ProviderEvent};

impl Session {
    pub(in crate::muse) async fn authorize(
        &self,
        tokens: &Tokens,
        sink: &EventSink,
    ) -> Result<(), MuseError> {
        if self.load().await? != tokens.stored {
            return Err(MuseError::new("session_changed", "refresh required"));
        }
        check_route(sink).await
    }

    pub async fn rpc<'a, 'task: 'a>(
        &'a mut self,
        events: &mut TaskEvents<'task>,
        credentials: &'a mut super::TurnCredentials,
    ) -> Result<Rpc<'a>, ProviderError> {
        let gateway = self.connect(events, credentials).await?;
        Ok(Rpc {
            gateway,
            credentials,
            session: self,
            sink: events.hub,
        })
    }

    async fn connect(
        &mut self,
        events: &mut TaskEvents<'_>,
        credentials: &mut super::TurnCredentials,
    ) -> Result<Gateway, ProviderError> {
        let sink = events.hub;
        let mut refreshed = false;
        loop {
            check_route(sink).await?;
            self.begin_for(Some(sink)).await?;
            let tokens = self.tokens()?;
            credentials.remember(tokens)?;
            match open(tokens, self, events).await? {
                Ok(gateway) => return Ok(gateway),
                Err(e) if matches!(e.kind, "unauthorized" | "refused" | "session_changed") => {
                    self.cached = None;
                    if refreshed {
                        return Err(MuseError::login().into());
                    }
                    refreshed = true;
                }
                Err(e) => {
                    self.cached = None;
                    return Err(e.into());
                }
            }
        }
    }
}

impl Rpc<'_> {
    /// Opens a new connection if a failed request closed the last one.
    pub async fn reconnect(&mut self, events: &mut TaskEvents<'_>) -> Result<(), ProviderError> {
        if !self.gateway.is_open() {
            self.gateway = self.session.connect(events, self.credentials).await?;
        }
        Ok(())
    }
}

pub(in crate::muse) async fn check_route(sink: &EventSink) -> Result<(), MuseError> {
    if !sink
        .state()
        .route_enabled()
        .await
        .map_err(|_| MuseError::new("store", "cannot read route"))?
    {
        return Err(MuseError::new("route", "private route disabled"));
    }
    Ok(())
}

fn parse_pin(text: &str) -> Result<ServerKey, ProviderError> {
    let invalid = || ProviderError::Blocked {
        reason: "invalid_pin".into(),
    };
    if text.len() != 64 || !text.is_ascii() {
        return Err(invalid());
    }
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).map_err(|_| invalid())?;
    }
    Ok(key)
}

async fn open(
    tokens: &Tokens,
    session: &Session,
    events: &mut TaskEvents<'_>,
) -> Result<Result<Gateway, MuseError>, ProviderError> {
    let sink = events.hub;
    let vm = &tokens.access.vm;
    let (key, stored) = tokens.vm_state(sink.state(), "pin").await?;
    let pin = stored.as_deref().map(parse_pin).transpose()?;
    let endpoint = Endpoint {
        base: &session.settings.gateway,
        vm_id: vm,
        hatch_token: &tokens.hatch,
        user_agent: &tokens.auth.user_agent,
    };
    let expected = if session.settings.strict_pin {
        pin
    } else {
        None
    };
    let recover = |action| async move {
        session.authorize(tokens, sink).await?;
        match action {
            Recovery::Wake => tokens.auth.wake(&tokens.access, sink).await,
            Recovery::Reconnect => Ok(()),
        }
    };
    if let Err(error) = session.authorize(tokens, sink).await {
        return Ok(Err(error));
    }
    let (gateway, remote) = match Gateway::open(endpoint, expected, recover).await {
        Ok(pair) => pair,
        Err(e) => return Ok(Err(e)),
    };
    if pin != Some(remote) {
        let hex: String = remote.iter().map(|b| format!("{b:02x}")).collect();
        match stored {
            Some(old) => {
                let rotation = format!("서버 키 회전 {}→{}", &old[..16], &hex[..16]);
                events
                    .emit_with_state(ProviderEvent::Progress(rotation), &key, &hex)
                    .await?;
            }
            None => sink.state().set(&key, &hex).await?,
        }
    }
    Ok(Ok(gateway))
}
