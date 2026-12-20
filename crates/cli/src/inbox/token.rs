use std::sync::Arc;

use anyhow::{Context, ensure};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use nunchi_providers::keychain::SecretStore;
use subtle::ConstantTimeEq;

pub(super) struct Token {
    pub agent: String,
    store: Arc<dyn SecretStore>,
}

impl Token {
    pub fn new(agent: String, store: Arc<dyn SecretStore>) -> anyhow::Result<Self> {
        ensure!(!agent.is_empty() && agent.len() <= 255, "invalid agent id");
        Ok(Self { agent, store })
    }

    fn account(&self) -> String {
        format!("inbox-{}", self.agent)
    }

    pub fn issue(&self, rotate: bool) -> anyhow::Result<String> {
        let account = self.account();
        ensure!(
            rotate || self.store.get(&account)?.is_none(),
            "inbox token already exists; use --rotate to replace it"
        );
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|err| anyhow::anyhow!("no randomness: {err}"))?;
        let value = URL_SAFE_NO_PAD.encode(bytes);
        if rotate {
            self.store.set(&account, &value)?;
        } else {
            self.store
                .create(&account, &value)
                .context("cannot create inbox token; use --rotate if it already exists")?;
        }
        // Interactive `security` can exit successfully even if a command failed.
        ensure!(
            self.matches(&value)?,
            "Keychain did not keep the new inbox token; check before using --rotate"
        );
        Ok(value)
    }

    pub fn load(&self) -> anyhow::Result<String> {
        let value = self
            .store
            .get(&self.account())?
            .with_context(|| format!("no inbox token; run `nunchi inbox token {}`", self.agent))?;
        ensure!(
            URL_SAFE_NO_PAD.decode(&value).is_ok_and(|v| v.len() == 32),
            "invalid stored inbox token; use --rotate"
        );
        Ok(value)
    }

    pub fn matches(&self, candidate: &str) -> anyhow::Result<bool> {
        Ok(bool::from(
            self.load()?.as_bytes().ct_eq(candidate.as_bytes()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nunchi_providers::keychain::MemoryStore;

    #[test]
    fn only_explicit_rotation_replaces_the_stored_token() {
        let store = Arc::new(MemoryStore::default());
        let token = Token::new("alpha".into(), store.clone()).unwrap();
        assert!(token.load().is_err());
        let first = token.issue(false).unwrap();
        assert_eq!(URL_SAFE_NO_PAD.decode(&first).unwrap().len(), 32);
        let err = token.issue(false).unwrap_err();
        assert!(err.to_string().contains("--rotate"));
        assert!(store.get("inbox-alpha").unwrap().as_ref() == Some(&first));

        let second = token.issue(true).unwrap();
        assert!(first != second);
        assert!(store.get("inbox-alpha").unwrap().as_ref() == Some(&second));
    }
}
