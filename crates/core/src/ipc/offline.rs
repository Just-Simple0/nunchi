use super::{Client, Error, Path, Result};
use crate::{
    ledger::{Ledger, Markers},
    ledger_path,
    model::{BlockSource, Transport},
    prepare_home, socket_path,
};
use std::fs::{File, TryLockError};
use std::time::Duration;

/// The daemon lock, given back when dropped. Closing the file is not enough: a child process
/// being started holds a copy of every descriptor until it execs, close-on-exec ones included,
/// and the lock lasts as long as any copy does.
pub(super) struct HomeLock(File);

impl HomeLock {
    /// Leaves the lock to the kernel, which releases it when the process ends. For a stop that ran
    /// out of time: what is left of this daemon may still write to the ledger, and a new daemon
    /// must not start next to it.
    pub(super) fn keep_until_exit(self) {
        std::mem::forget(self);
    }
}

impl Drop for HomeLock {
    fn drop(&mut self) {
        if let Err(err) = self.0.unlock() {
            tracing::warn!(%err, "could not release the daemon lock");
        }
    }
}

pub(super) fn daemon_lock(socket: &Path) -> Result<Option<HomeLock>> {
    let lock = File::options()
        .create(true)
        .append(true)
        .open(socket.with_file_name("daemon.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(HomeLock(lock))),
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
        Ok(()) => {
            drop(HomeLock(lock));
            Ok(false)
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{hub::Hub, ipc::Server};
    use std::sync::Arc;

    /// The order inside the stop cannot be observed from outside, so this lets the two race. Without
    /// the right order about every second round fails.
    #[test]
    fn a_daemon_that_starts_while_the_old_one_ends_gets_a_working_socket() {
        let runtime = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
        };
        for _ in 0..200 {
            let home = tempfile::tempdir().unwrap();
            let socket = socket_path(home.path());
            let old = runtime();
            let server = old.block_on(Server::bind(&socket)).unwrap();
            let ledger = Ledger::open(&ledger_path(home.path())).unwrap();
            let hub = Arc::new(Hub::new(ledger, vec![]).unwrap());
            std::thread::scope(|scope| {
                let next = scope.spawn(|| {
                    runtime().block_on(async {
                        loop {
                            match Server::bind(&socket).await {
                                Err(Error::Config(text)) if text.contains("already running") => {}
                                started => break started.map(|_server| socket.exists()),
                            }
                        }
                    })
                });
                old.block_on(server.run(hub, async {})).unwrap();
                assert!(next.join().unwrap().unwrap(), "the new socket is gone");
            });
        }
    }

    #[tokio::test]
    async fn a_stopped_daemon_frees_its_lock_while_a_new_child_still_has_a_copy() {
        let home = tempfile::tempdir().unwrap();
        let socket = socket_path(home.path());
        let server = Server::bind(&socket).await.unwrap();
        let flags = rustix::io::fcntl_getfd(&server.lock.0).unwrap();
        assert!(flags.contains(rustix::io::FdFlags::CLOEXEC));
        // What a child being started has until it execs.
        let _copy = server.lock.0.try_clone().unwrap();
        let ledger = Ledger::open(&ledger_path(home.path())).unwrap();
        let hub = Arc::new(Hub::new(ledger, vec![]).unwrap());
        server.run(hub, async {}).await.unwrap();
        assert!(!daemon_lock_held(home.path()).unwrap());
        Server::bind(&socket).await.expect("the lock is still held");
    }
}
