//! Where login secrets live. On macOS the login keychain, through Apple-signed
//! `/usr/bin/security` so an unsigned dev build does not trigger a new access prompt on
//! every rebuild. Values go base64-encoded over stdin (`security -i`), never in argv.
//! There is deliberately no file fallback: a store that cannot write is an error.
//!
//! The `security -i` usage is ported from oheasy `rust/src/store.rs` at commit 90356628
//! (MIT License, Copyright (c) 2026 fivetaku); see THIRD_PARTY_NOTICES.md.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sha2::{Digest, Sha256};

/// Return the canonical home and its stable Keychain account suffix together
/// so callers can use the same directory for their process locks.
pub fn account_home(home: &Path) -> std::io::Result<(PathBuf, String)> {
    let home = home.canonicalize()?;
    let default = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".nunchi"))
        .and_then(|d| d.canonicalize().ok());
    let suffix = home_suffix(&home, default.as_deref());
    Ok((home, suffix))
}

fn home_suffix(home: &Path, default: Option<&Path>) -> String {
    if default == Some(home) {
        String::new()
    } else {
        format!("@{:x}", Sha256::digest(home.as_os_str().as_encoded_bytes()))
    }
}

#[test]
fn home_suffix_preserves_existing_inbox_accounts() {
    let default = Path::new("/user/.nunchi");
    assert_eq!(home_suffix(default, Some(default)), "");
    for known_default in [Some(default), None] {
        assert_eq!(
            home_suffix(Path::new("/custom"), known_default),
            "@335933e86f5c1d0e5c215f9399d23d30cf190d0d48dccfad9db4fc992d47b554"
        );
    }
}

pub(crate) fn account(name: &str, base: &reqwest::Url, production: &str) -> String {
    if base.as_str().trim_end_matches('/') == production {
        return name.to_owned();
    }
    let host = base.host_str().unwrap_or_default().trim_matches(['[', ']']);
    let port = base.port_or_known_default().unwrap_or_default();
    format!("{name}@{host}:{port}")
}

#[derive(Debug, thiserror::Error)]
#[error("secret store: {0}")]
pub struct StoreError(String);

/// Secret strings keyed by account name; implementations block, so call them off the
/// async runtime.
pub trait SecretStore: Send + Sync + 'static {
    fn get(&self, account: &str) -> Result<Option<String>, StoreError>;
    /// Inserts without overwriting another process's concurrent first issue.
    fn create(&self, account: &str, value: &str) -> Result<(), StoreError>;
    fn set(&self, account: &str, value: &str) -> Result<(), StoreError>;
    /// Returns whether an item existed.
    fn delete(&self, account: &str) -> Result<bool, StoreError>;
}

/// The macOS login keychain, items under service `nunchi`.
pub struct Keychain;

/// Keeps secrets in process memory; for tests.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, String>>);

impl SecretStore for MemoryStore {
    fn create(&self, account: &str, value: &str) -> Result<(), StoreError> {
        match self.lock().entry(account.to_owned()) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(value.to_owned());
                Ok(())
            }
            std::collections::hash_map::Entry::Occupied(_) => Err(StoreError("item exists".into())),
        }
    }

    fn get(&self, account: &str) -> Result<Option<String>, StoreError> {
        Ok(self.lock().get(account).cloned())
    }

    fn set(&self, account: &str, value: &str) -> Result<(), StoreError> {
        self.lock().insert(account.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<bool, StoreError> {
        Ok(self.lock().remove(account).is_some())
    }
}

impl MemoryStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.0.lock().unwrap_or_else(|err| err.into_inner())
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    use super::{Keychain, SecretStore, StoreError};

    const SERVICE: &str = "nunchi";
    const NOT_FOUND: i32 = 44;
    /// `security -i` reads one command per line of about 4 KiB at most.
    const MAX_ENCODED: usize = 3000;
    const TIMEOUT: Duration = Duration::from_secs(60);

    impl SecretStore for Keychain {
        fn get(&self, account: &str) -> Result<Option<String>, StoreError> {
            let args = [
                "find-generic-password",
                "-s",
                SERVICE,
                "-a",
                checked(account)?,
                "-w",
            ];
            let (code, out) = security(&args, None)?;
            match code {
                0 => {
                    let bytes = STANDARD
                        .decode(out.trim())
                        .map_err(|_| StoreError("keychain item is not base64".into()))?;
                    String::from_utf8(bytes)
                        .map(Some)
                        .map_err(|_| StoreError("keychain item is not UTF-8".into()))
                }
                NOT_FOUND => Ok(None),
                code => Err(StoreError(format!("security find exited with {code}"))),
            }
        }

        fn create(&self, account: &str, value: &str) -> Result<(), StoreError> {
            add(account, value, false)
        }

        fn set(&self, account: &str, value: &str) -> Result<(), StoreError> {
            add(account, value, true)
        }

        fn delete(&self, account: &str) -> Result<bool, StoreError> {
            let args = [
                "delete-generic-password",
                "-s",
                SERVICE,
                "-a",
                checked(account)?,
            ];
            match security(&args, None)? {
                (0, _) => Ok(true),
                (NOT_FOUND, _) => Ok(false),
                (code, _) => Err(StoreError(format!("security delete exited with {code}"))),
            }
        }
    }

    fn add(account: &str, value: &str, update: bool) -> Result<(), StoreError> {
        let encoded = STANDARD.encode(value);
        if encoded.len() > MAX_ENCODED {
            return Err(StoreError("value too long for the keychain item".into()));
        }
        let flag = if update { "-U " } else { "" };
        let line = format!(
            "add-generic-password {flag}-s {SERVICE} -a {} -w {encoded}\n",
            checked(account)?
        );
        match security(&["-i"], Some(&line))? {
            (0, _) => Ok(()),
            (code, _) => Err(StoreError(format!("security add exited with {code}"))),
        }
    }

    /// Account names go into a `security -i` command line, so only characters that need
    /// no quoting are allowed (`pickle-session@127.0.0.1:18765`).
    fn checked(account: &str) -> Result<&str, StoreError> {
        let valid = !account.is_empty()
            && account
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || "-_@.:".contains(ch));
        valid
            .then_some(account)
            .ok_or_else(|| StoreError("invalid account name".into()))
    }

    #[test]
    fn account_rejects_command_separators_and_quoting() {
        for invalid in [
            "", "a b", "a\nb", "a\tb", "a\"b", "a'b", "a\\b", "a;b", "한글",
        ] {
            assert!(checked(invalid).is_err());
        }
        assert!(checked("pickle-session@127.0.0.1:18765").is_ok());
    }

    /// Runs `security` and returns its exit code and stdout. stderr is discarded because
    /// it may echo the command line.
    fn security(args: &[&str], stdin: Option<&str>) -> Result<(i32, String), StoreError> {
        let mut child = Command::new("/usr/bin/security")
            .args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| StoreError(format!("cannot run /usr/bin/security: {err}")))?;
        if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
            pipe.write_all(input.as_bytes())
                .map_err(|err| StoreError(format!("writing to security: {err}")))?;
        }
        let mut stdout = child.stdout.take().expect("piped stdout");
        let reader = std::thread::spawn(move || {
            let mut out = String::new();
            stdout.read_to_string(&mut out).map(|_| out)
        });
        let deadline = Instant::now() + TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Ok(None) => {
                    // Best effort: the error below is what the caller acts on.
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(StoreError(
                        "keychain did not answer; if a keychain prompt is open, choose \
                         \"Always Allow\""
                            .into(),
                    ));
                }
                Err(err) => return Err(StoreError(format!("waiting for security: {err}"))),
            }
        };
        let out = reader
            .join()
            .map_err(|_| StoreError("security output reader panicked".into()))?
            .map_err(|err| StoreError(format!("reading security output: {err}")))?;
        Ok((status.code().unwrap_or(-1), out))
    }
}

#[cfg(not(target_os = "macos"))]
impl SecretStore for Keychain {
    fn create(&self, _: &str, _: &str) -> Result<(), StoreError> {
        Err(unsupported())
    }

    fn get(&self, _: &str) -> Result<Option<String>, StoreError> {
        Err(unsupported())
    }

    fn set(&self, _: &str, _: &str) -> Result<(), StoreError> {
        Err(unsupported())
    }

    fn delete(&self, _: &str) -> Result<bool, StoreError> {
        Err(unsupported())
    }
}

#[cfg(not(target_os = "macos"))]
fn unsupported() -> StoreError {
    StoreError("unsupported: no OS keychain on this platform".into())
}
