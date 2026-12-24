//! Runs the real binary with `--launchd` outside launchd: it must fail, and say why in its log.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn failed_run(home: &Path, args: &[&str]) {
    let status = Command::new(env!("CARGO_BIN_EXE_nunchi"))
        .args(args)
        .env("NUNCHI_HOME", home)
        .output()
        .unwrap()
        .status;
    assert_eq!(status.code(), Some(1));
}

fn log(home: &Path, name: &str) -> String {
    let path = home.join("logs").join(name);
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn daemon_startup_error_reaches_its_log() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[agents.nobody]\ntransport='private'",
    )
    .unwrap();
    failed_run(home.path(), &["daemon", "--launchd"]);
    assert!(log(home.path(), "daemon.log").contains("nobody"));
    failed_run(home.path(), &["daemon"]);
    assert_eq!(log(home.path(), "daemon.log").lines().count(), 1);
}

#[test]
fn inbox_does_not_bind_its_port_when_launchd_hands_over_no_socket() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[agents.pickle]\ntransport='official'\npublic_host='x'",
    )
    .unwrap();
    failed_run(home.path(), &["inbox", "serve", "pickle", "--launchd"]);
    let log = log(home.path(), "inbox-pickle.log");
    assert!(!log.contains("listening on"));
    assert!(!home.path().join("run").exists());
    assert_eq!(log.lines().count(), 1);
}

#[test]
fn bridge_does_not_start_when_launchd_hands_over_no_socket() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[agents.dots]\ntransport='official'\npublic_base_url='https://x.example'\nredirect_uri=''",
    )
    .unwrap();
    failed_run(home.path(), &["dots", "serve", "--launchd"]);
    assert_eq!(log(home.path(), "bridge-dots.log").lines().count(), 1);
    assert!(!home.path().join("run").exists());
    // Refused before the keys were read or created, which prepares this directory first.
    assert!(!home.path().join("dots").exists());
}
