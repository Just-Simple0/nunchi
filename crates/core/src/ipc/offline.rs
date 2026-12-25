use super::{Client, Error, File, Path, Result, TryLockError};
use crate::{
    ledger::{Ledger, Markers},
    ledger_path,
    model::{BlockSource, Transport},
    prepare_home, socket_path,
};
use std::time::Duration;

pub(super) fn daemon_lock(socket: &Path) -> Result<Option<File>> {
    let lock = File::options()
        .create(true)
        .append(true)
        .open(socket.with_file_name("daemon.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(err)) => Err(err.into()),
    }
}

/// Whether some daemon holds this home's lock. Unlike starting one, this creates nothing.
pub fn daemon_lock_held(home: &Path) -> Result<bool> {
    let lock = match File::open(socket_path(home).with_file_name("daemon.lock")) {
        Ok(lock) => lock,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    match lock.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(err)) => Err(err.into()),
    }
}

/// A missing socket alone does not prove the daemon has stopped writing.
pub async fn block_login(home: &Path, agent: &str, reason: &str) -> Result<BlockSource> {
    crate::hub::Hub::validate_block(agent, reason)?;
    let client = Client::new(socket_path(home));
    let report = async {
        loop {
            match client.disable_route(agent, reason).await {
                Ok(route) => {
                    return route
                        .disabled
                        .map(|b| b.source)
                        .ok_or_else(|| Error::Protocol("route was not disabled".into()));
                }
                Err(Error::DaemonUnavailable(_)) => {}
                // A connected peer can be stopping or predate DisableRoute.
                // Retry IPC, never open a second writer on that evidence.
                Err(
                    Error::Remote(_)
                    | Error::Protocol(_)
                    | Error::VersionMismatch { .. }
                    | Error::DaemonOutdated
                    | Error::Io(_)
                    | Error::Connect(_),
                ) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
                Err(err) => return Err(err),
            }
            let (home, agent, reason) = (home.to_owned(), agent.to_owned(), reason.to_owned());
            let recorded = tokio::task::spawn_blocking(move || -> Result<Option<BlockSource>> {
                prepare_home(&home)?;
                let Some(_lock) = daemon_lock(&socket_path(&home))? else {
                    return Ok(None);
                };
                let path = ledger_path(&home);
                let recorded = Ledger::open(&path)
                    .and_then(|ledger| ledger.disable_route(&agent, Transport::Private, &reason));
                if let Err(err) = recorded {
                    tracing::error!(agent, %err, "the ledger refused the route block; keeping it in a marker file");
                    Markers::beside(&path).add(&agent, Transport::Private, &reason)?;
                    return Ok(Some(BlockSource::Marker));
                }
                Ok(Some(BlockSource::Ledger))
            })
            .await
            .map_err(|_| Error::ShuttingDown)??;
            if let Some(source) = recorded {
                return Ok(source);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), report)
        .await
        .map_err(|_| Error::Protocol("route block timed out".into()))?
}
