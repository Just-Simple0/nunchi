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
    Home(#[from] std::io::Error),
    #[error("cannot generate dots key")]
    Random,
    #[error("invalid stored dots keys")]
    Invalid,
    #[error("dots keys not found: run nunchi dots serve first")]
    Missing,
    #[error("Keychain did not keep the new dots key")]
    NotPersisted,
}

/// Intentionally neither Debug nor serializable.
pub struct Keys {
    owner: String,
    api: String,
    storage: String,
}

fn suffix(home: &Path, settings: &Settings) -> Result<String, KeyError> {
    let (_, mut suffix) = crate::keychain::account_home(home)?;
    if settings.testing {
        suffix.push_str(&crate::keychain::account("", &settings.base, ""));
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
        let issue = |name: &str, encoding: &GeneralPurpose| {
            let account = format!("dots-{name}-key{suffix}");
            if let Some(value) = store.get(&account)? {
                return checked(value, encoding);
            }
            let mut bytes = [0; 32];
            getrandom::fill(&mut bytes).map_err(|_| KeyError::Random)?;
            let created = store.create(&account, &encoding.encode(bytes));
            // security -i may report success for a failed insert, or another
            // launcher may have won the race. Use only the persisted value.
            match store.get(&account)? {
                Some(value) => checked(value, encoding),
                None => {
                    created?;
                    Err(KeyError::NotPersisted)
                }
            }
        };
        let owner = issue("owner", &URL_SAFE_NO_PAD)?;
        let api = issue("api", &URL_SAFE_NO_PAD)?;
        if owner == api {
            return Err(KeyError::Invalid);
        }
        Ok(Self {
            owner,
            api,
            storage: issue("storage", &URL_SAFE)?,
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
    let account = format!("dots-api-key{}", suffix(home, settings)?);
    checked(
        store.get(&account)?.ok_or(KeyError::Missing)?,
        &URL_SAFE_NO_PAD,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keychain::MemoryStore;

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
