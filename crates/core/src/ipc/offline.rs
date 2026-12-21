use super::{Client, Error, File, Path, Result, TryLockError};
use crate::{
    ledger::Ledger,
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

/// Holds the same exclusive lock as Server through the last SQLite operation.
pub struct OfflineLedger {
    ledger: Ledger,
    _lock: File,
}

impl OfflineLedger {
    pub fn try_open(home: &Path) -> Result<Option<Self>> {
        prepare_home(home)?;
        let Some(lock) = daemon_lock(&socket_path(home))? else {
            return Ok(None);
        };
        Ok(Some(Self {
            ledger: Ledger::open(&ledger_path(home))?,
            _lock: lock,
        }))
    }

    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }
}

/// A missing socket alone does not prove the daemon has stopped writing.
pub async fn block_login(home: &Path, agent: &str, reason: &str) -> Result<BlockSource> {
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
                Err(err) => return Err(err),
            }
            let (home, agent, reason) = (home.to_owned(), agent.to_owned(), reason.to_owned());
            let recorded = tokio::task::spawn_blocking(move || -> Result<bool> {
                let Some(offline) = OfflineLedger::try_open(&home)? else {
                    return Ok(false);
                };
                offline
                    .ledger
                    .disable_route(&agent, Transport::Private, &reason)?;
                Ok(true)
            })
            .await
            .map_err(|_| Error::ShuttingDown)??;
            if recorded {
                return Ok(BlockSource::Ledger);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), report)
        .await
        .map_err(|_| Error::Protocol("route block timed out".into()))?
}
