//! Runs the real binary with `--launchd` outside launchd: it must fail, and say why in its log.

#[path = "../src/dots/versions/pins.rs"]
mod pins;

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
fn job_that_gets_no_socket_removes_the_record_of_its_last_run() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[agents.pickle]\ntransport='official'\npublic_host='x'",
    )
    .unwrap();
    let record = home.path().join("run/inbox-pickle");
    std::fs::create_dir(home.path().join("run")).unwrap();
    std::fs::write(&record, "1 1").unwrap();
    failed_run(home.path(), &["inbox", "serve", "pickle", "--launchd"]);
    assert!(!record.exists());
    assert_eq!(log(home.path(), "inbox-pickle.log").lines().count(), 1);
}

#[test]
fn bridge_without_runtime_says_why_and_touches_no_bridge_state() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[agents.dots]\ntransport='official'\npublic_base_url='https://x.example'\nredirect_uri=''",
    )
    .unwrap();
    failed_run(home.path(), &["dots", "serve", "--launchd"]);
    // launchd discards stderr, so this line is all a person gets to see.
    let failure = log(home.path(), "bridge-dots.log");
    assert_eq!(failure.lines().count(), 1);
    assert!(failure.contains("install dots-bridge first"), "{failure}");
    assert!(!home.path().join("dots").exists());
}

#[test]
fn bridge_does_not_start_when_launchd_hands_over_no_socket() {
    let home = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    let python = pins::test_python(external.path());
    std::fs::write(
        home.path().join("config.toml"),
        format!("[agents.dots]\ntransport='official'\npublic_base_url='https://x.example'\nredirect_uri=''\nbridge_python='{}'", python.display()),
    )
    .unwrap();
    failed_run(home.path(), &["dots", "serve", "--launchd"]);
    let failure = log(home.path(), "bridge-dots.log");
    assert_eq!(failure.lines().count(), 1);
    assert!(failure.contains("launchd did not hand over"), "{failure}");
    assert!(!home.path().join("run").exists());
    // Refused before the keys were read or created, which prepares this directory first.
    assert!(!home.path().join("dots").exists());
}
