//! nunchi core: the task ledger, the agent adapter contract, the hub service
//! and the daemon IPC that the CLI and MCP clients talk to.

pub mod error;
pub mod hub;
pub mod ipc;
pub mod ledger;
pub mod model;
pub mod provider;

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub use error::{Error, Result};

const MAX_REPLY_BYTES: usize = 16 << 20;

/// Directory holding the ledger and the daemon socket: `$NUNCHI_HOME`, else `~/.nunchi`.
pub fn home_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("NUNCHI_HOME") {
        return Ok(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME").ok_or_else(|| Error::Config("HOME is not set".into()))?;
    Ok(PathBuf::from(home).join(".nunchi"))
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
