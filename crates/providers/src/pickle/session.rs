//! Pickle login sessions. The long-lived `login_session_token` lives only in the secret
//! store and rotates on every refresh: the old token dies once the new one is issued, so
//! the new token is written and read back before it is used, and refreshes from the CLI
//! and the daemon are serialised with an flock on `$NUNCHI_HOME/pickle-session.lock`.
//! The short-lived JWT stays in memory.
//!
//! A stored session belongs to one backend origin. The production backend uses the
//! keychain account `pickle-session`; a loopback test backend gets its own account
//! (`pickle-session@127.0.0.1:18765`), so a test run never touches the real session.
//! The origin is also stored in the value, and a session from another origin is refused
//! before its token is sent anywhere.
//!
//! Refresh flow ported from oheasy `rust/src/api.rs` (`jwt`, `issued`, `revoke`) at
//! commit 90356628 (MIT License, Copyright (c) 2026 fivetaku); see THIRD_PARTY_NOTICES.md.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::api::{Api, ApiError};
use super::keychain::SecretStore;
use super::settings::PRODUCTION;

const ACCOUNT: &str = "pickle-session";
const JWT_LIFETIME: Duration = Duration::from_secs(300);
const REFRESH_MARGIN: Duration = Duration::from_secs(60);
/// Further tries of a read after transient failures.
const RETRIES: u32 = 3;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct StoredSession {
    login_session_token: String,
    user_id: Option<String>,
    origin: String,
}

pub(crate) enum Logout {
    NoSession,
    Revoked,
    /// The local item is deleted, but the backend did not confirm the revoke.
    RevokeFailed(ApiError),
}

pub(crate) struct Session {
    api: Api,
    store: Arc<dyn SecretStore>,
    lock_path: PathBuf,
    origin: String,
    account: String,
    jwt: tokio::sync::Mutex<Option<(String, Instant)>>,
}

pub(crate) fn lock_path(home: &Path) -> PathBuf {
    home.join("pickle-session.lock")
}

impl Session {
    pub(crate) fn new(api: Api, store: Arc<dyn SecretStore>, home: &Path) -> Self {
        let origin = api.base().origin().ascii_serialization();
        let account = super::keychain::account(ACCOUNT, api.base(), PRODUCTION);
        Self {
            api,
            store,
            lock_path: lock_path(home),
            origin,
            account,
            jwt: tokio::sync::Mutex::new(None),
        }
    }

    pub(crate) fn api(&self) -> &Api {
        &self.api
    }

    /// The keychain account holding this backend's session.
    pub(crate) fn account(&self) -> &str {
        &self.account
    }

    /// A JWT valid for at least another minute, refreshing (and rotating the stored
    /// token) when needed. The stored token is re-read on every refresh, so a session
    /// from a new `nunchi login` takes effect without restarting the daemon.
    pub(crate) async fn jwt(&self) -> Result<String, ApiError> {
        let mut cached = self.jwt.lock().await;
        if let Some((jwt, expires)) = cached.as_ref()
            && Instant::now() + REFRESH_MARGIN < *expires
        {
            return Ok(jwt.clone());
        }
        *cached = None;
        let _lock = self.file_lock().await?;
        let stored = self.load().await?.ok_or(ApiError::LoginRequired)?;
        let request = self
            .api
            .request(Method::POST, "/api/login-sessions/refresh", None)
            .header("X-Pickle-Login-Session-Rotation", "1")
            .json(&json!({ "login_session_token": stored.login_session_token }));
        // The classification stands: only `session_not_found` means a new login is needed.
        let response = self.api.send(request).await?;
        let jwt = response
            .get("login_session_jwt")
            .and_then(Value::as_str)
            .ok_or(ApiError::Malformed("refresh returned no JWT"))?
            .to_owned();
        if let Some(token) = response.get("login_session_token").and_then(Value::as_str) {
            self.save(StoredSession {
                login_session_token: token.to_owned(),
                user_id: stored.user_id,
                origin: stored.origin,
            })
            .await?;
        }
        *cached = Some((jwt.clone(), Instant::now() + JWT_LIFETIME));
        Ok(jwt)
    }

    /// An authenticated call; a 401 drops the cached JWT so the next call refreshes. Only a
    /// GET is tried again: a POST whose answer was lost may have been carried out.
    pub(crate) async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ApiError> {
        let mut retries = if method == Method::GET { RETRIES } else { 0 };
        loop {
            let jwt = self.jwt().await?;
            let mut request = self.api.request(method.clone(), path, Some(&jwt));
            if let Some(body) = body {
                request = request.json(body);
            }
            match self.api.send(request).await {
                Err(err) if retries > 0 && err.is_transient() => {
                    retries -= 1;
                    tokio::time::sleep(self.api.retry_pause()).await;
                }
                Err(ApiError::LoginRequired) => {
                    *self.jwt.lock().await = None;
                    return Err(ApiError::LoginRequired);
                }
                result => return result,
            }
        }
    }

    pub(crate) async fn issue(&self, response: &Value) -> Result<(), ApiError> {
        if response.get("status").and_then(Value::as_str) != Some("issued") {
            return Err(ApiError::Malformed("login was not issued"));
        }
        let token = response
            .get("login_session_token")
            .and_then(Value::as_str)
            .ok_or(ApiError::Malformed("login returned no session token"))?;
        let user_id = match response.get("user_id") {
            Some(Value::String(id)) => Some(id.clone()),
            Some(Value::Number(id)) => Some(id.to_string()),
            _ => None,
        };
        let _lock = self.file_lock().await?;
        self.save(StoredSession {
            login_session_token: token.to_owned(),
            user_id,
            origin: self.origin.clone(),
        })
        .await
    }

    /// Revokes the stored session on the backend, then deletes it from the store. A
    /// session that is unreadable or belongs to another origin is deleted unsent.
    pub(crate) async fn logout(&self) -> Result<Logout, ApiError> {
        let _lock = self.file_lock().await?;
        let revoked = match self.load().await {
            Ok(None) => return Ok(Logout::NoSession),
            Ok(Some(stored)) => {
                let request = self
                    .api
                    .request(Method::POST, "/api/login-sessions/revoke", None)
                    .json(&json!({ "login_session_token": stored.login_session_token }));
                self.api.send(request).await
            }
            Err(err) => Err(err),
        };
        let account = self.account.clone();
        self.blocking(move |store| store.delete(&account)).await?;
        Ok(match revoked {
            Ok(_) => Logout::Revoked,
            Err(err) => Logout::RevokeFailed(err),
        })
    }

    async fn load(&self) -> Result<Option<StoredSession>, ApiError> {
        let account = self.account.clone();
        let Some(raw) = self.blocking(move |store| store.get(&account)).await? else {
            return Ok(None);
        };
        let stored: StoredSession = serde_json::from_str(&raw).map_err(|_| {
            ApiError::Session("the stored Pickle session is unreadable; log in again".into())
        })?;
        if stored.origin != self.origin {
            return Err(ApiError::Session(
                "the stored Pickle session belongs to a different backend; it was not sent. \
                 Log in again"
                    .into(),
            ));
        }
        Ok(Some(stored))
    }

    async fn save(&self, session: StoredSession) -> Result<(), ApiError> {
        let raw = serde_json::to_string(&session).expect("session serialises");
        let (written, account) = (raw.clone(), self.account.clone());
        self.blocking(move |store| store.set(&account, &written))
            .await?;
        let account = self.account.clone();
        let read_back = self.blocking(move |store| store.get(&account)).await?;
        if read_back.as_deref() == Some(raw.as_str()) {
            Ok(())
        } else {
            Err(ApiError::Session(
                "the secret store did not keep the rotated Pickle session; log in again".into(),
            ))
        }
    }

    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn SecretStore) -> Result<T, super::keychain::StoreError> + Send + 'static,
    ) -> Result<T, ApiError> {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || work(store.as_ref()))
            .await
            .map_err(|_| ApiError::Session("secret store task failed".into()))?
            .map_err(|err| ApiError::Session(err.to_string()))
    }

    async fn file_lock(&self) -> Result<File, ApiError> {
        let path = self.lock_path.clone();
        tokio::task::spawn_blocking(move || {
            use std::os::unix::fs::OpenOptionsExt;
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&path)?;
            file.lock()?;
            Ok::<_, std::io::Error>(file)
        })
        .await
        .map_err(|_| ApiError::Session("session lock task failed".into()))?
        .map_err(|err| ApiError::Session(format!("locking the Pickle session: {err}")))
    }
}
