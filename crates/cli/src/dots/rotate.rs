use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail, ensure};
use nunchi_providers::dots::{KeyKind, Settings, delete_key};
use nunchi_providers::keychain::SecretStore;
use rusqlite::{Connection, ErrorCode, OpenFlags};
use rustix::fs::{Mode, OFlags, open};

#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum KeyName {
    Owner,
    Api,
    Storage,
}

impl From<KeyName> for KeyKind {
    fn from(name: KeyName) -> Self {
        match name {
            KeyName::Owner => Self::Owner,
            KeyName::Api => Self::Api,
            KeyName::Storage => Self::Storage,
        }
    }
}

/// Tables the pinned dots-bridge `revoke` empties (auth.revoke_all, store.revoke_subscriptions).
const REVOKED_TABLES: [&str; 4] = [
    "oauth_pending",
    "oauth_codes",
    "oauth_grants",
    "subscriptions",
];

/// The caller must have run `prepare` for this home.
pub(in crate::dots) fn rotate_key(
    store: &dyn SecretStore,
    home: &Path,
    settings: &Settings,
    kind: KeyKind,
) -> anyhow::Result<(String, &'static str)> {
    let _lock = maintenance_lock(settings)?;
    let database = settings.directory.join("data/bridge.sqlite3");
    let next = match kind {
        KeyKind::Owner => {
            if present(&database)? {
                let left = remaining_grants(&database)?;
                ensure!(
                    left == 0,
                    "dots database still has {left} OAuth or subscription rows: \
                     run nunchi dots revoke and confirm it succeeded first"
                );
            }
            "next: start the bridge again with nunchi service install or nunchi dots serve \
             (creates a new key), reopen Funnel, \
             reconnect the plugin and ask the dot to subscribe again"
        }
        KeyKind::Api => {
            "next: start the bridge again with nunchi service install or nunchi dots serve \
             (creates a new key), then reopen Funnel; \
             the daemon reads the new key on its next task"
        }
        KeyKind::Storage => {
            for path in database_files(&database) {
                ensure!(
                    !present(&path)?,
                    "{} exists: after nunchi dots revoke succeeds, move the database and its \
                     -wal/-shm/-journal files to a private directory first (docs/providers/dots.md section 3)",
                    path.display()
                );
            }
            "next: start the bridge again with nunchi service install or nunchi dots serve \
             (creates a new key and database), reopen Funnel, \
             then connect from scratch (docs/providers/dots.md section 4)"
        }
    };
    Ok((delete_key(store, home, settings, kind)?, next))
}

/// Even a read-only SQLite connection must not overlap a running bridge.
pub(super) fn maintenance_lock(settings: &Settings) -> anyhow::Result<File> {
    bridge_lock(
        settings,
        "nunchi dots serve or another maintenance command is running for this home: \
         wait for maintenance to finish or close Funnel (`tailscale funnel reset`), \
         run `nunchi service uninstall` (launchd restarts a killed bridge) or press Ctrl-C \
         in its terminal, then retry",
    )
}

/// Takes the lock of this home's bridge, or fails with `busy`. The file is close-on-exec.
pub(in crate::dots) fn bridge_lock(
    settings: &Settings,
    busy: &'static str,
) -> anyhow::Result<File> {
    let path = settings
        .socket
        .parent()
        .context("dots socket has no directory")?
        .join("bridge.lock");
    // macOS flock needs no write access, including on the inherited descriptor.
    let flags = OFlags::RDONLY | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = open(&path, flags, Mode::RUSR | Mode::WUSR)
        .map(File::from)
        .with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => bail!(busy),
        Err(TryLockError::Error(err)) => Err(err).context("locking bridge.lock"),
    }
}

fn present(path: &Path) -> anyhow::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("checking {}", path.display())),
    }
}

fn database_files(database: &Path) -> Vec<PathBuf> {
    ["", "-wal", "-shm", "-journal"]
        .iter()
        .map(|suffix| {
            let mut name = database.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name)
        })
        .collect()
}

/// Fails if the bridge could not read its database either. Other errors are for it to report.
pub(in crate::dots) fn refuse_damaged(settings: &Settings) -> anyhow::Result<()> {
    let database = settings.directory.join("data/bridge.sqlite3");
    if present(&database)?
        && let Err(err) = remaining_grants(&database)
        && is_damaged(&err)
    {
        return Err(err);
    }
    Ok(())
}

fn is_damaged(err: &anyhow::Error) -> bool {
    err.downcast_ref::<rusqlite::Error>()
        .and_then(rusqlite::Error::sqlite_error_code)
        .is_some_and(|code| matches!(code, ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase))
}

pub(in crate::dots) fn remaining_grants(database: &Path) -> anyhow::Result<i64> {
    count_grants(database).map_err(|err| {
        if !is_damaged(&err) {
            return err;
        }
        err.context(format!(
            "{} is damaged, so its OAuth grants cannot be checked or revoked: close Funnel \
             (`tailscale funnel reset`), stop the bridge yourself with `nunchi service uninstall` \
             (launchd restarts a killed bridge) or Ctrl-C in its terminal, move the database and \
             its -wal/-shm/-journal files to a private directory, which ends every connection, \
             and never move them back (docs/providers/dots.md section 3)",
            database.display()
        ))
    })
}

/// A database without tables counts as empty. One with only some of the bridge's tables is an
/// error: rows may be somewhere this check does not look.
fn count_grants(database: &Path) -> anyhow::Result<i64> {
    // Read-write so a WAL database opens without its -shm; only SELECTs run.
    // prepare() already refused a symlinked database; NOFOLLOW would also reject /var on macOS.
    let db = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .with_context(|| format!("opening {}", database.display()))?;
    let tables = db
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT GLOB 'sqlite_*'",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    if tables.is_empty() {
        return Ok(0);
    }
    let missing: Vec<_> = REVOKED_TABLES
        .into_iter()
        .filter(|table| !tables.iter().any(|name| name == table))
        .collect();
    ensure!(
        missing.is_empty(),
        "dots database has no {} table: run nunchi dots revoke, which creates missing tables, \
         and confirm it succeeded first; if this repeats, the installed dots-bridge may differ \
         from the pinned version (docs/providers/dots.md section 3)",
        missing.join(", ")
    );
    let mut total = 0;
    for table in REVOKED_TABLES {
        total += db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get::<_, i64>(0)
        })?;
    }
    Ok(total)
}

#[cfg(test)]
mod tests;
