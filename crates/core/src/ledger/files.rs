//! Keeps the ledger's files readable by the user alone, whatever the mode of their directory.

use std::fs::{File, Permissions};
use std::io::{Error, ErrorKind, Result};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const PRIVATE: u32 = 0o600;

/// Call before SQLite opens `path`. SQLite gives the `-wal` and `-shm` files it creates the
/// mode of the main file, so only those left by an earlier run need tightening.
pub(super) fn make_private(path: &Path) -> Result<()> {
    // An existing file is never opened here: closing it would drop the POSIX locks that
    // SQLite connections of this process hold on it.
    match File::options()
        .write(true)
        .create_new(true)
        .mode(PRIVATE)
        .open(path)
    {
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::AlreadyExists => tighten(path)?,
        Err(err) => return Err(err),
    }
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match tighten(&PathBuf::from(sidecar)) {
            // SQLite removes these files when the last connection closes.
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            result => result?,
        }
    }
    Ok(())
}

/// Refuses a symlink instead of changing the mode of whatever it points to.
fn tighten(path: &Path) -> Result<()> {
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!("ledger file {} is not a regular file", path.display()),
        ));
    }
    std::fs::set_permissions(path, Permissions::from_mode(PRIVATE)).map_err(|err| {
        Error::new(
            err.kind(),
            format!("cannot make ledger file {} private: {err}", path.display()),
        )
    })
}
