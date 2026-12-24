use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::{GeneralPurpose, URL_SAFE, URL_SAFE_NO_PAD};

use super::Settings;
use crate::keychain::{SecretStore, StoreError};

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("cannot resolve dots home: {0}")]
    Home(std::io::Error),
    #[error("cannot generate dots key")]
    Random,
    #[error("invalid stored dots keys")]
    Invalid,
    #[error("dots keys not found: run nunchi dots serve first")]
    Missing,
    #[error("no Keychain item {0} for this home")]
    NotFound(String),
    #[error("Keychain did not keep the new dots key")]
    NotPersisted,
    #[error("refusing symlinked dots socket or directory")]
    UnsafeSocket,
}

impl From<std::io::Error> for KeyError {
    fn from(err: std::io::Error) -> Self {
        Self::Home(err)
    }
}

/// Intentionally neither Debug nor serializable.
pub struct Keys {
    owner: String,
    api: String,
    storage: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    Owner,
    Api,
    Storage,
}

fn account(kind: KeyKind, suffix: &str) -> String {
    let name = match kind {
        KeyKind::Owner => "owner",
        KeyKind::Api => "api",
        KeyKind::Storage => "storage",
    };
    format!("dots-{name}-key{suffix}")
}

fn suffix(home: &Path, settings: &Settings) -> Result<String, KeyError> {
    let (_, mut suffix) = crate::keychain::account_home(home)?;
    if let Some(scope) = &settings.test_scope {
        suffix.push('@');
        suffix.push_str(scope);
    }
    Ok(suffix)
}

fn checked(value: String, encoding: &GeneralPurpose) -> Result<String, KeyError> {
    if !encoding.decode(&value).is_ok_and(|bytes| bytes.len() == 32) {
        return Err(KeyError::Invalid);
    }
    Ok(value)
}

impl Keys {
    pub fn load_or_create(
        store: &dyn SecretStore,
        home: &Path,
        settings: &Settings,
    ) -> Result<Self, KeyError> {
        let suffix = suffix(home, settings)?;
        let issue = |kind, encoding: &GeneralPurpose| {
            let account = account(kind, &suffix);
            if let Some(value) = store.get(&account)? {
                return checked(value, encoding);
            }
            let mut bytes = [0; 32];
            getrandom::fill(&mut bytes).map_err(|_| KeyError::Random)?;
            store.create(&account, &encoding.encode(bytes))?;
            // security -i can report success without persisting the item.
            checked(
                store.get(&account)?.ok_or(KeyError::NotPersisted)?,
                encoding,
            )
        };
        let owner = issue(KeyKind::Owner, &URL_SAFE_NO_PAD)?;
        let api = issue(KeyKind::Api, &URL_SAFE_NO_PAD)?;
        if owner == api {
            return Err(KeyError::Invalid);
        }
        Ok(Self {
            owner,
            api,
            storage: issue(KeyKind::Storage, &URL_SAFE)?,
        })
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn configure(&self, command: &mut std::process::Command) {
        command
            .env("DOTS_BRIDGE_OWNER_KEY", &self.owner)
            .env("DOTS_BRIDGE_API_KEY", &self.api)
            .env("DOTS_BRIDGE_STORAGE_KEY", &self.storage);
    }
}

/// The daemon never needs the owner or storage key.
pub(super) fn api_key(
    store: &dyn SecretStore,
    home: &Path,
    settings: &Settings,
) -> Result<String, KeyError> {
    // The sidecar may have been replaced since the daemon loaded config.toml.
    if home.join("dots").is_symlink() || settings.socket.is_symlink() {
        return Err(KeyError::UnsafeSocket);
    }
    let account = account(KeyKind::Api, &suffix(home, settings)?);
    checked(
        store.get(&account)?.ok_or(KeyError::Missing)?,
        &URL_SAFE_NO_PAD,
    )
}

/// Deletes only this home's item and returns its account name.
/// The caller must keep the sidecar stopped while the key is missing.
pub fn delete_key(
    store: &dyn SecretStore,
    home: &Path,
    settings: &Settings,
    kind: KeyKind,
) -> Result<String, KeyError> {
    let account = account(kind, &suffix(home, settings)?);
    if store.delete(&account)? {
        Ok(account)
    } else {
        Err(KeyError::NotFound(account))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keychain::MemoryStore;

    #[test]
    fn home_error_shows_its_cause_once() {
        let err = KeyError::from(std::io::Error::other("boom"));
        assert_eq!(err.to_string().matches("boom").count(), 1);
        assert!(std::error::Error::source(&err).is_none());
    }

    enum Fault {
        CreateError(MemoryStore),
        LostWrite,
    }

    impl SecretStore for Fault {
        fn get(&self, account: &str) -> Result<Option<String>, StoreError> {
            match self {
                Self::CreateError(store) => store.get(account),
                Self::LostWrite => Ok(None),
            }
        }

        fn create(&self, account: &str, value: &str) -> Result<(), StoreError> {
            match self {
                Self::CreateError(store) => {
                    // A competing insert makes create fail despite a readable value.
                    store.create(account, value)?;
                    store.create(account, value)
                }
                Self::LostWrite => Ok(()),
            }
        }

        fn set(&self, _: &str, _: &str) -> Result<(), StoreError> {
            panic!("must not overwrite keys")
        }

        fn delete(&self, _: &str) -> Result<bool, StoreError> {
            panic!("must not delete keys")
        }
    }

    #[test]
    fn failed_create_or_lost_write_never_returns_credentials() {
        let home = tempfile::tempdir().unwrap();
        let settings = super::super::tests::parse("");
        let load = |store: &Fault| Keys::load_or_create(store, home.path(), &settings);
        assert!(matches!(
            load(&Fault::CreateError(MemoryStore::default())),
            Err(KeyError::Store(_))
        ));
        assert!(matches!(
            load(&Fault::LostWrite),
            Err(KeyError::NotPersisted)
        ));
    }

    #[test]
    fn generated_keys_survive_restart_and_are_scoped_to_home() {
        let store = MemoryStore::default();
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let settings = super::super::tests::parse("");
        let load = |dir| Keys::load_or_create(&store, dir, &settings).unwrap();
        let keys = load(home.path());
        let again = load(home.path());
        let separate = load(other.path());
        assert!(keys.owner != keys.api);
        for (a, b, c, encoding, len) in [
            (keys.owner, again.owner, separate.owner, URL_SAFE_NO_PAD, 43),
            (keys.api, again.api, separate.api, URL_SAFE_NO_PAD, 43),
            (keys.storage, again.storage, separate.storage, URL_SAFE, 44),
        ] {
            assert!(a == b && a != c);
            assert_eq!(a.len(), len);
            assert_eq!(encoding.decode(&a).unwrap().len(), 32);
            assert!(!settings.bridge_config().contains(&a));
        }
    }
}
