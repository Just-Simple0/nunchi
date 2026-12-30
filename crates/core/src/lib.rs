//! nunchi core: the task ledger, the agent adapter contract, the hub service
//! and the daemon IPC that the CLI and MCP clients talk to.

pub mod config;
pub mod error;
pub mod hub;
pub mod inbox;
pub mod ipc;
pub mod ledger;
pub mod model;
pub mod provider;
pub mod relay;
pub mod request;
pub mod room;
pub mod run;
pub mod text;

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub use error::{Error, Result};

const MAX_REPLY_BYTES: usize = 16 << 20;

/// Directory holding the ledger and the daemon socket: `$NUNCHI_HOME`, else `~/.nunchi`.
pub fn home_dir() -> Result<PathBuf> {
    resolve_home(
        std::env::var_os("NUNCHI_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

fn resolve_home(override_dir: Option<PathBuf>, home: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = override_dir.filter(|dir| !dir.as_os_str().is_empty()) {
        if !dir.is_absolute() {
            return Err(Error::Config("NUNCHI_HOME must be an absolute path".into()));
        }
        return Ok(dir);
    }
    let home = home.ok_or_else(|| Error::Config("HOME is not set".into()))?;
    if !home.is_absolute() {
        return Err(Error::Config(
            "HOME must be a non-empty absolute path".into(),
        ));
    }
    Ok(home.join(".nunchi"))
}

pub fn prepare_home(home: &Path) -> Result<()> {
    std::fs::create_dir_all(home)?;
    std::fs::set_permissions(home, Permissions::from_mode(0o700))?;
    Ok(())
}

pub fn socket_path(home: &Path) -> PathBuf {
    home.join("nunchi.sock")
}

pub fn ledger_path(home: &Path) -> PathBuf {
    home.join("ledger.db")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_override_uses_home_and_absolute_override_takes_priority() {
        for dir in [None, Some(PathBuf::new())] {
            assert_eq!(
                resolve_home(dir, Some("/user".into())).unwrap(),
                Path::new("/user/.nunchi")
            );
        }
        assert_eq!(
            resolve_home(Some("/custom".into()), None).unwrap(),
            Path::new("/custom")
        );
    }

    #[test]
    fn invalid_home_never_resolves_under_working_directory() {
        for (dir, home) in [
            (None, None),
            (None, Some(PathBuf::new())),
            (Some(PathBuf::new()), Some("relative".into())),
            (Some("relative".into()), Some("/user".into())),
        ] {
            assert!(matches!(resolve_home(dir, home), Err(Error::Config(_))));
        }
    }
}
