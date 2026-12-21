//! Ported from oheasy `rust/src/muse_cli.rs` (session, connect) at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.

use std::sync::Arc;
use std::time::Duration;

use nunchi_core::provider::{EventSink, ProviderError, ProviderEvent};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::auth::{self, Access, Auth};
use super::gateway::{Endpoint, Gateway, Recovery};
use super::noise::ServerKey;
use super::route::PrivateRoute;
use super::rpc::Rpc;
use super::{MuseError, Settings};
use crate::keychain::{SecretStore, StoreError, account};

#[derive(Serialize, Deserialize, PartialEq)]
struct Stored {
    cookie: String,
    user_agent: String,
    origin: String,
}

pub struct Session {
    route: PrivateRoute,
    pub settings: Settings,
    store: Arc<dyn SecretStore>,
    cached: Option<Tokens>,
}

pub struct Tokens {
    pub auth: Auth,
    pub access: Access,
    hatch: String,
    expires: Instant,
    stored: Stored,
}

impl Tokens {
    pub fn redact(&self, text: &str) -> String {
        let text = self.auth.redact(&self.access, text);
        text.replace(&self.hatch, "[masked]")
            .replace(&super::encode_segment(&self.hatch), "[masked]")
    }
}

impl Session {
    pub fn new(settings: Settings, store: Arc<dyn SecretStore>, home: &std::path::Path) -> Self {
        Self {
            route: PrivateRoute::new(home),
            settings,
            store,
            cached: None,
        }
    }

    async fn secret<T: Send + 'static>(
        &self,
        op: impl FnOnce(&dyn SecretStore, &str) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, MuseError> {
        let name = account("muse-session", &self.settings.base, auth::BASE);
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || op(store.as_ref(), &name))
            .await
            .map_err(|_| MuseError::new("store", "Keychain task failed"))?
            .map_err(|e| MuseError::new("store", &e.to_string()))
    }

    fn origin(&self) -> String {
        self.settings.base.origin().ascii_serialization()
    }

    pub async fn save(&self, line: &str, ua: Option<String>) -> Result<(), MuseError> {
        let stored = Stored {
            cookie: auth::clean_cookie(line)?,
            user_agent: ua.unwrap_or_else(|| self.settings.user_agent.clone()),
            origin: self.origin(),
        };
        let auth = Auth::new(&self.settings.base, &stored.cookie, &stored.user_agent)?;
        if let Err(error) = auth.validate().await {
            if let Some(reason) = error.block_reason() {
                self.route.disable(reason).await?;
            }
            return Err(error);
        }
        let raw = serde_json::to_string(&stored)
            .map_err(|_| MuseError::new("store", "cannot encode session"))?;
        self.secret(move |store, name| store.set(name, &raw)).await
    }

    pub async fn logout(&self) -> Result<bool, MuseError> {
        self.secret(|store, name| store.delete(name)).await
    }

    async fn load(&self) -> Result<Stored, MuseError> {
        let raw = self
            .secret(|store, name| store.get(name))
            .await?
            .ok_or_else(MuseError::login)?;
        let stored: Stored = serde_json::from_str(&raw)
            .map_err(|_| MuseError::new("store", "unreadable session; run `nunchi login muse`"))?;
        if stored.origin != self.origin() {
            return Err(MuseError::new(
                "store",
                "different backend; run `nunchi login muse`",
            ));
        }
        Ok(stored)
    }

    pub async fn begin(&mut self) -> Result<(), MuseError> {
        self.route.check().await?;
        let stored = match self.load().await {
            Ok(stored) => stored,
            Err(error) => {
                self.cached = None;
                return Err(error);
            }
        };
        if !self
            .cached
            .as_ref()
            .is_some_and(|t| t.stored == stored && t.expires > Instant::now())
        {
            self.issue(stored).await?;
            self.route.check().await?;
        }
        Ok(())
    }

    async fn issue(&mut self, stored: Stored) -> Result<(), MuseError> {
        self.cached = None;
        let auth = Auth::new(&self.settings.base, &stored.cookie, &stored.user_agent)?;
        let expires = Instant::now() + Duration::from_secs(900);
        let access = auth.validate().await?;
        let hatch = auth.hatch(&access).await?;
        self.cached = Some(Tokens {
            auth,
            access,
            hatch,
            expires,
            stored,
        });
        Ok(())
    }

    pub async fn rpc(
        &mut self,
        sink: &EventSink,
        turn_vm: Option<&str>,
    ) -> Result<Rpc<'_>, ProviderError> {
        let mut refreshed = false;
        loop {
            self.begin().await?;
            let tokens = self.cached.as_ref().ok_or_else(MuseError::login)?;
            if turn_vm.is_some_and(|vm| vm != tokens.access.vm) {
                return Err(ProviderError::Failed(
                    "Muse VM changed during the task".into(),
                ));
            }
            match open(tokens, self, sink).await? {
                Ok(gateway) => {
                    return Ok(Rpc {
                        gateway,
                        tokens: self.cached.as_ref().ok_or_else(MuseError::login)?,
                        route_guard: &self.route,
                    });
                }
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
    sink: &EventSink,
) -> Result<Result<Gateway, MuseError>, ProviderError> {
    let vm = &tokens.access.vm;
    let key = format!("pin:{vm}");
    let stored = sink.state().get(&key).await?;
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
        session.route.check().await?;
        if session.load().await? != tokens.stored {
            return Err(MuseError::new("session_changed", "refresh required"));
        }
        match action {
            Recovery::Wake => tokens.auth.wake(&tokens.access).await,
            Recovery::Reconnect => Ok(()),
        }
    };
    let (gateway, remote) = match Gateway::open(endpoint, expected, recover).await {
        Ok(pair) => pair,
        Err(e) => return Ok(Err(e)),
    };
    if pin != Some(remote) {
        let hex: String = remote.iter().map(|b| format!("{b:02x}")).collect();
        sink.state().set(&key, &hex).await?;
        if let Some(old) = stored {
            sink.emit(ProviderEvent::Progress(format!(
                "서버 키 회전 {}→{}",
                &old[..16],
                &hex[..16]
            )))?;
        }
    }
    Ok(Ok(gateway))
}
