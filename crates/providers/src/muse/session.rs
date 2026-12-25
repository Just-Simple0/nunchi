//! Ported from oheasy `rust/src/muse_cli.rs` (session, connect) at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.

mod connection;
pub(super) use connection::check_route;

use std::sync::Arc;
use std::time::Duration;

use nunchi_core::model::BlockSource;
use nunchi_core::provider::{ProviderError, StateStore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use super::auth::{self, Access, Auth};
use super::{MuseError, Settings};
use crate::keychain::{SecretStore, StoreError, account};

#[derive(Serialize, Deserialize, PartialEq)]
struct Stored {
    cookie: String,
    user_agent: String,
    origin: String,
}

pub struct Session {
    home: std::path::PathBuf,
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
    pub async fn vm_state(
        &self,
        state: &StateStore,
        prefix: &str,
    ) -> Result<(String, Option<String>), ProviderError> {
        let vm = &self.access.vm;
        // ':' cannot occur in legacy VM ids, including hex-looking ones.
        let key = format!("{prefix}:sha256:{:x}", Sha256::digest(vm.as_bytes()));
        let mut value = state.get(&key).await?;
        if value.is_none() {
            value = state.get(&format!("{prefix}:{vm}")).await?;
            if let Some(old) = &value {
                state.set(&key, old).await?;
            }
        }
        Ok((key, value))
    }
}

/// Bound to a single turn, not the session cache. Dropped on cancellation too.
#[derive(Default)]
pub(super) struct TurnCredentials {
    vm: Option<String>,
    secrets: Vec<String>,
}

impl TurnCredentials {
    fn remember(&mut self, tokens: &Tokens) -> Result<(), nunchi_core::provider::ProviderError> {
        let vm = self.vm.get_or_insert_with(|| tokens.access.vm.clone());
        if *vm != tokens.access.vm {
            return Err(nunchi_core::provider::ProviderError::Failed(
                "Muse VM changed during the task".into(),
            ));
        }
        let [access, cookie] = tokens.auth.credentials(&tokens.access);
        let encoded = super::encode_segment(&tokens.hatch);
        for secret in [access, cookie, &tokens.hatch, &encoded] {
            if !self.secrets.iter().any(|s| s == secret) {
                self.secrets.push(secret.to_owned());
            }
        }
        // A rotated token may have the previous value as a prefix.
        self.secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Ok(())
    }

    pub fn redact(&self, text: &str) -> String {
        self.secrets.iter().fold(text.to_owned(), |value, secret| {
            if value.contains(secret) {
                value.replace(secret, "[masked]")
            } else {
                value
            }
        })
    }
}

impl Session {
    pub fn new(settings: Settings, store: Arc<dyn SecretStore>, home: &std::path::Path) -> Self {
        Self {
            home: home.to_owned(),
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
        if let Err(error) = auth.validate(None).await {
            if let Some(reason) = error.block_reason() {
                let source = nunchi_core::ipc::block_login(&self.home, "muse", &reason)
                    .await
                    .map_err(|_| {
                        MuseError::new(
                            "store",
                            &format!("{reason}; block was not recorded; stop the daemon"),
                        )
                    })?;
                if !matches!(source, BlockSource::Ledger | BlockSource::Marker) {
                    return Err(MuseError::new(
                        "store",
                        &format!("{reason}; Muse blocked in daemon memory only; not persisted"),
                    ));
                }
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

    #[cfg(test)]
    pub async fn begin(&mut self) -> Result<(), MuseError> {
        self.begin_for(None).await
    }

    async fn begin_for(
        &mut self,
        sink: Option<&nunchi_core::provider::EventSink>,
    ) -> Result<(), MuseError> {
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
            self.issue(stored, sink).await?;
        }
        Ok(())
    }

    async fn issue(
        &mut self,
        stored: Stored,
        sink: Option<&nunchi_core::provider::EventSink>,
    ) -> Result<(), MuseError> {
        self.cached = None;
        let auth = Auth::new(&self.settings.base, &stored.cookie, &stored.user_agent)?;
        let expires = Instant::now() + Duration::from_secs(900);
        let access = auth.validate(sink).await?;
        let hatch = auth.hatch(&access, sink).await?;
        self.cached = Some(Tokens {
            auth,
            access,
            hatch,
            expires,
            stored,
        });
        Ok(())
    }

    pub fn tokens(&self) -> Result<&Tokens, MuseError> {
        self.cached.as_ref().ok_or_else(MuseError::login)
    }

    pub fn invalidate(&mut self) {
        self.cached = None;
    }
}
