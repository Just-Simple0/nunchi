//! What tests of several modules need to not depend on the machine or on each other.

use nunchi_providers::keychain::{SecretStore, StoreError};

/// A Keychain that must not be used.
pub(crate) struct Untouchable;

impl SecretStore for Untouchable {
    fn get(&self, account: &str) -> Result<Option<String>, StoreError> {
        panic!("read {account}");
    }
    fn create(&self, account: &str, _: &str) -> Result<(), StoreError> {
        panic!("created {account}");
    }
    fn set(&self, account: &str, _: &str) -> Result<(), StoreError> {
        panic!("replaced {account}");
    }
    fn delete(&self, account: &str) -> Result<bool, StoreError> {
        panic!("deleted {account}");
    }
}

/// Re-runs the calling test alone in a child and returns true in the parent.
/// macOS posix_spawn copies every descriptor, close-on-exec ones included, into the new child
/// until it execs, so a sibling test spawning a process can keep a just-dropped lock file
/// locked and fail the next try_lock. The child runs no other test and spawns nothing.
pub(crate) fn rerun_alone() -> bool {
    const SENTINEL: &str = "NUNCHI_TEST_ALONE";
    if std::env::var_os(SENTINEL).is_some() {
        return false;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .env(SENTINEL, "1")
        .args(["--exact", std::thread::current().name().unwrap()])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && stdout.contains(" 1 passed"),
        "{stdout}"
    );
    true
}

/// Keeps the clock still until dropped, while sockets go on working. After a minute it moves
/// again, so that a test nobody answers fails instead of hanging.
pub(crate) struct Frozen(#[expect(dead_code)] std::sync::mpsc::Sender<()>);

pub(crate) fn freeze() -> Frozen {
    tokio::time::pause();
    // Tokio moves a paused clock on by itself only while no blocking task runs.
    let (held, dropped) = std::sync::mpsc::channel();
    tokio::task::spawn_blocking(move || dropped.recv_timeout(std::time::Duration::from_secs(60)));
    Frozen(held)
}

impl Drop for Frozen {
    fn drop(&mut self) {
        tokio::time::resume();
    }
}
