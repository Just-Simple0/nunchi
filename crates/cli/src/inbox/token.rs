use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, ensure};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use nunchi_providers::inbox::{FrontEnd, front_end};
use nunchi_providers::keychain::{Keychain, SecretStore, account_home};
use subtle::ConstantTimeEq;

pub(crate) struct Token {
    pub agent: String,
    store: Arc<dyn SecretStore>,
    suffix: String,
    lock: Option<PathBuf>,
}

pub(crate) struct Credentials {
    pub bearer: String,
    pub bootstrap: Option<Bootstrap>,
}

pub(crate) struct Bootstrap {
    expires: u64,
    code: String,
}

impl Bootstrap {
    pub fn matches(&self, candidate: &str) -> bool {
        let matches = bool::from(self.code.as_bytes().ct_eq(candidate.as_bytes()));
        matches
            && SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .is_ok_and(|now| now.as_secs() < self.expires)
    }
}

fn random() -> anyhow::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|err| anyhow::anyhow!("no randomness: {err}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

impl Token {
    pub fn new(agent: String, store: Arc<dyn SecretStore>) -> anyhow::Result<Self> {
        ensure!(
            !agent.is_empty()
                && agent.len() <= 255
                && agent
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)),
            "invalid agent id"
        );
        Ok(Self {
            agent,
            store,
            suffix: String::new(),
            lock: None,
        })
    }

    pub fn for_home(agent: String, home: &Path) -> anyhow::Result<Self> {
        // Refuse a bad agent id before touching the home.
        Self::new(agent.clone(), Arc::new(Keychain))?;
        nunchi_core::prepare_home(home)?;
        Self::in_home(agent, home, Arc::new(Keychain))
    }

    /// The token of an existing home, which is left as it is.
    pub fn in_home(
        agent: String,
        home: &Path,
        store: Arc<dyn SecretStore>,
    ) -> anyhow::Result<Self> {
        let mut token = Self::new(agent, store)?;
        let (home, suffix) = account_home(home)?;
        token.suffix = suffix;
        token.lock = Some(home.join("inbox.lock"));
        Ok(token)
    }

    // Serialize rotation and consumption across processes. No secrets in the lock file.
    fn exclusive(&self) -> anyhow::Result<Option<File>> {
        let Some(path) = &self.lock else {
            return Ok(None);
        };
        let file = File::options().create(true).append(true).open(path)?;
        file.lock()?;
        Ok(Some(file))
    }

    fn account(&self) -> String {
        format!("inbox-{}{}", self.agent, self.suffix)
    }

    fn bootstrap_account(&self) -> String {
        format!("bootstrap-{}", self.account())
    }

    pub fn issue(&self, rotate: bool, bootstrap: bool) -> anyhow::Result<String> {
        ensure!(
            !(bootstrap && matches!(front_end(&self.agent), Some(FrontEnd::Mcp { .. }))),
            "unsupported: agent `{}` connects over MCP, which has no bootstrap path; run this without --bootstrap",
            self.agent
        );
        let _lock = self.exclusive()?;
        if rotate {
            self.store.delete(&self.bootstrap_account())?;
        }
        if !bootstrap {
            return self.issue_token(rotate);
        }
        if rotate || self.store.get(&self.account())?.is_none() {
            self.issue_token(rotate)?;
        } else {
            self.load()?;
        }
        let code = random()?;
        let expires = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 600;
        let item = format!("{expires}:{code}");
        let account = self.bootstrap_account();
        self.store.set(&account, &item)?;
        ensure!(
            self.store.get(&account)?.as_ref() == Some(&item),
            "Keychain did not keep the bootstrap code"
        );
        Ok(format!("/v1/bootstrap/{code}"))
    }

    pub fn credentials(&self) -> anyhow::Result<Credentials> {
        Ok(Credentials {
            bearer: self.load()?,
            bootstrap: self.bootstrap_record()?,
        })
    }

    fn bootstrap_record(&self) -> anyhow::Result<Option<Bootstrap>> {
        let Some(item) = self.store.get(&self.bootstrap_account())? else {
            return Ok(None);
        };
        let (expiry, code) = item.split_once(':').context("invalid bootstrap record")?;
        Ok(Some(Bootstrap {
            expires: expiry.parse().context("invalid bootstrap expiry")?,
            code: code.to_owned(),
        }))
    }

    pub fn consume(&self, candidate: &str) -> anyhow::Result<Option<String>> {
        let _lock = self.exclusive()?;
        if !self
            .bootstrap_record()?
            .is_some_and(|record| record.matches(candidate))
        {
            return Ok(None);
        }
        let value = self.load()?;
        Ok(self
            .store
            .delete(&self.bootstrap_account())?
            .then_some(value))
    }

    fn issue_token(&self, rotate: bool) -> anyhow::Result<String> {
        let account = self.account();
        ensure!(
            rotate || self.store.get(&account)?.is_none(),
            "inbox token already exists; use --rotate to replace it"
        );
        let value = random()?;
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

    mod locking;

    #[test]
    fn inbox_accounts_hash_the_canonical_home_not_its_alias() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let alias = dir.path().join("alias");
        std::fs::create_dir(&home).unwrap();
        std::os::unix::fs::symlink(&home, &alias).unwrap();
        let token = Token::for_home("alpha".into(), &alias).unwrap();
        let canonical = home.canonicalize().unwrap();
        let digest = Sha256::digest(canonical.as_os_str().as_encoded_bytes());
        assert_eq!(token.account(), format!("inbox-alpha@{digest:x}"));
        assert_eq!(
            token.bootstrap_account(),
            format!("bootstrap-inbox-alpha@{digest:x}")
        );
    }

    #[test]
    fn token_home_is_private_on_creation_and_reuse() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let mode = || home.metadata().unwrap().permissions().mode() & 0o777;
        Token::for_home("alpha".into(), &home).unwrap();
        assert_eq!(mode(), 0o700);
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        Token::for_home("alpha".into(), &home).unwrap();
        assert_eq!(mode(), 0o700);
    }

    #[test]
    fn expired_code_is_not_consumed_and_rotation_revokes_it() {
        let store = Arc::new(MemoryStore::default());
        let token = Token::new("alpha".into(), store.clone()).unwrap();
        let path = token.issue(false, true).unwrap();
        let code = path.strip_prefix("/v1/bootstrap/").unwrap();
        let account = token.bootstrap_account();
        store.set(&account, &format!("0:{code}")).unwrap();
        assert!(token.consume(code).unwrap().is_none());
        assert!(store.get(&account).unwrap().is_some());
        token.issue(true, false).unwrap();
        assert!(store.get(&account).unwrap().is_none());
    }

    #[test]
    fn bootstrap_for_an_mcp_agent_is_unsupported_and_leaves_secrets_untouched() {
        let store = Arc::new(MemoryStore::default());
        let token = Token::new("duet".into(), store.clone()).unwrap();
        let refuse = || {
            for rotate in [false, true] {
                let err = token.issue(rotate, true).unwrap_err();
                assert!(err.to_string().contains("unsupported"));
            }
        };
        refuse();
        assert!(store.get(&token.account()).unwrap().is_none());
        assert!(store.get(&token.bootstrap_account()).unwrap().is_none());

        let first = token.issue(false, false).unwrap();
        store.set(&token.bootstrap_account(), "0:old").unwrap();
        refuse();
        assert!(store.get(&token.account()).unwrap().as_ref() == Some(&first));
        let record = store.get(&token.bootstrap_account()).unwrap();
        assert_eq!(record.as_deref(), Some("0:old"));
        assert!(token.issue(true, false).unwrap() != first);
    }

    #[test]
    fn pickle_still_gets_a_bootstrap_path_for_its_token() {
        let store = Arc::new(MemoryStore::default());
        let token = Token::new("pickle".into(), store).unwrap();
        for rotate in [false, true] {
            let path = token.issue(rotate, true).unwrap();
            let code = path.strip_prefix("/v1/bootstrap/").unwrap();
            let bearer = token.load().unwrap();
            assert!(token.consume(code).unwrap() == Some(bearer));
        }
    }

    #[test]
    fn only_explicit_rotation_replaces_the_stored_token() {
        let store = Arc::new(MemoryStore::default());
        let token = Token::new("alpha".into(), store.clone()).unwrap();
        assert!(token.load().is_err());
        let first = token.issue(false, false).unwrap();
        assert_eq!(URL_SAFE_NO_PAD.decode(&first).unwrap().len(), 32);
        let err = token.issue(false, false).unwrap_err();
        assert!(err.to_string().contains("--rotate"));
        assert!(store.get("inbox-alpha").unwrap().as_ref() == Some(&first));

        let second = token.issue(true, false).unwrap();
        assert!(first != second);
        assert!(store.get("inbox-alpha").unwrap().as_ref() == Some(&second));
    }
}
