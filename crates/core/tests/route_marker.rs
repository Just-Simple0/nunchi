//! A block the ledger refuses to record is kept in a marker file next to the ledger.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use async_trait::async_trait;
use nunchi_core::Error;
use nunchi_core::hub::Hub;
use nunchi_core::ipc::block_login;
use nunchi_core::ledger::Ledger;
use nunchi_core::ledger_path;
use nunchi_core::model::{BlockSource, Capabilities, Delivery, RouteBlock, TaskState, Transport};
use nunchi_core::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use rusqlite::Connection;

/// Only ends a test that hangs.
const LIMIT: Duration = Duration::from_secs(60);
const UNREADABLE: &str = "a saved route block could not be read";

/// Reports the prompt as a block signal, or answers when the prompt is `ok`.
struct Agent(&'static str);

#[async_trait]
impl Provider for Agent {
    fn id(&self) -> &str {
        self.0
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Sync,
            transport: Transport::Private,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        if task.prompt == "ok" {
            return sink.emit(ProviderEvent::Reply("done".into()));
        }
        Err(ProviderError::Blocked {
            reason: task.prompt,
        })
    }
}

fn start(home: &Path) -> Hub {
    let ledger = Ledger::open(&ledger_path(home)).unwrap();
    Hub::new(
        ledger,
        vec![Arc::new(Agent("demo")), Arc::new(Agent("other"))],
    )
    .unwrap()
}

async fn run(hub: &Hub, agent: &str, prompt: &str) -> TaskState {
    let task = hub.submit(agent, prompt).await.unwrap();
    hub.wait(&task.id, LIMIT).await.unwrap().state
}

async fn block(hub: &Hub, agent: &str) -> Option<RouteBlock> {
    let routes = hub.routes().await.unwrap();
    routes
        .into_iter()
        .find(|route| route.agent == agent)
        .unwrap()
        .disabled
}

async fn assert_rejected(hub: &Hub) {
    assert!(matches!(
        hub.submit("demo", "ok").await,
        Err(Error::RouteDisabled { .. })
    ));
}

fn marker(home: &Path) -> PathBuf {
    home.join("route-block.private.demo.json")
}

fn refuse(home: &Path) -> Connection {
    let db = Connection::open(ledger_path(home)).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse BEFORE INSERT ON routes BEGIN SELECT RAISE(ABORT, 'full'); END;",
    )
    .unwrap();
    db
}

fn accept(db: &Connection) {
    db.execute_batch("DROP TRIGGER refuse").unwrap();
}

#[tokio::test]
async fn refused_block_survives_restart_until_a_person_confirms_it() {
    for recovered in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let hub = start(home);
        let db = refuse(home);
        assert_eq!(run(&hub, "demo", "warning").await, TaskState::Failed);
        let seen = block(&hub, "demo").await.unwrap();
        assert_eq!(seen.source, BlockSource::Marker);
        let meta = fs::symlink_metadata(marker(home)).unwrap();
        assert!(meta.is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        drop(hub);
        if recovered {
            accept(&db);
        }

        let hub = start(home);
        let kept = block(&hub, "demo").await.unwrap();
        assert_eq!(
            kept.source,
            if recovered {
                BlockSource::Ledger
            } else {
                BlockSource::Marker
            }
        );
        assert_eq!(marker(home).exists(), !recovered);
        assert_eq!(
            (&kept.reason, kept.changed_ms, &kept.confirm),
            (&seen.reason, seen.changed_ms, &seen.confirm)
        );
        assert_rejected(&hub).await;
        assert_eq!(run(&hub, "other", "ok").await, TaskState::Completed);
        assert!(matches!(
            hub.enable_route("demo", kept.changed_ms, Some("wrong".into()))
                .await,
            Err(Error::RouteNotConfirmed(_))
        ));
        assert_eq!(marker(home).exists(), !recovered);
        let route = hub
            .enable_route("demo", kept.changed_ms, kept.confirm)
            .await
            .unwrap();
        assert_eq!(route.disabled, None);
        assert!(!marker(home).exists());
        drop(hub);
        assert_eq!(run(&start(home), "demo", "ok").await, TaskState::Completed);
    }
}

#[tokio::test]
async fn submit_retries_a_block_that_nothing_could_store() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let hub = start(home);
    let db = refuse(home);
    fs::create_dir(marker(home)).unwrap();
    run(&hub, "demo", "warning").await;
    let first = block(&hub, "demo").await.unwrap();
    assert_eq!(first.source, BlockSource::Memory);
    assert_rejected(&hub).await;
    assert_eq!(run(&hub, "other", "ok").await, TaskState::Completed);

    fs::remove_dir(marker(home)).unwrap();
    assert_rejected(&hub).await;
    assert_eq!(
        block(&hub, "demo").await.unwrap().source,
        BlockSource::Marker
    );

    accept(&db);
    assert_rejected(&hub).await;
    let saved = block(&hub, "demo").await.unwrap();
    assert_eq!(saved.source, BlockSource::Ledger);
    assert_eq!(
        (saved.changed_ms, saved.confirm),
        (first.changed_ms, first.confirm)
    );
    assert!(!marker(home).exists());
}

#[tokio::test]
async fn unusable_marker_blocks_only_its_own_route() {
    let secret = r#"{"v":1,"changed_ms":1,"reasons":{"v":2,"reasons":[],"hidden":[]}}"#;
    // Usable on its own, so only refusing the link itself gives the expected reason.
    let valid = secret.replacen("[]", r#"[{"digest":"d","text":"from the target"}]"#, 1);
    for case in ["empty", "truncated", "no reason", "symlink", "unreadable"] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let path = marker(home);
        let target = home.join("target");
        fs::write(&target, &valid).unwrap();
        match case {
            "empty" => fs::write(&path, "").unwrap(),
            "truncated" => fs::write(&path, &secret[..20]).unwrap(),
            "no reason" => fs::write(&path, secret).unwrap(),
            "symlink" => symlink(&target, &path).unwrap(),
            _ => {
                fs::write(&path, secret).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
            }
        }
        let hub = start(home);
        let found = block(&hub, "demo").await.expect(case);
        assert_eq!(found.source, BlockSource::Ledger, "{case}");
        assert_eq!(found.reason, UNREADABLE, "{case}");
        assert!(fs::symlink_metadata(&path).is_err(), "{case}");
        assert_eq!(fs::read_to_string(&target).unwrap(), valid, "{case}");
        assert_rejected(&hub).await;
        assert_eq!(run(&hub, "other", "ok").await, TaskState::Completed);
        hub.enable_route("demo", found.changed_ms, found.confirm)
            .await
            .unwrap();
        assert_eq!(run(&hub, "demo", "ok").await, TaskState::Completed);
    }
}

#[tokio::test]
async fn fifo_in_the_markers_place_blocks_the_route_without_hanging_startup() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_owned();
    let made = Command::new("mkfifo").arg(marker(&home)).status().unwrap();
    assert!(made.success());
    let (started, hub) = mpsc::channel();
    // A startup that waits for a writer stays on this thread instead of hanging the test.
    std::thread::spawn(move || {
        // Nobody listens once the test has given up.
        let _ = started.send(start(&home));
    });
    let hub = hub.recv_timeout(LIMIT).expect("startup hung on the FIFO");
    assert_eq!(block(&hub, "demo").await.unwrap().reason, UNREADABLE);
    assert_rejected(&hub).await;
    assert_eq!(run(&hub, "other", "ok").await, TaskState::Completed);
}

#[tokio::test]
async fn writing_a_marker_replaces_symlinks_instead_of_following_them() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let hub = start(home);
    let _db = refuse(home);
    let target = home.join("target");
    fs::write(&target, "untouched").unwrap();
    symlink(&target, marker(home)).unwrap();
    symlink(&target, home.join("route-block.private.demo.json.tmp")).unwrap();
    run(&hub, "demo", "warning").await;
    assert_eq!(
        block(&hub, "demo").await.unwrap().source,
        BlockSource::Marker
    );
    assert!(fs::symlink_metadata(marker(home)).unwrap().is_file());
    assert_eq!(fs::read_to_string(&target).unwrap(), "untouched");
}

#[tokio::test]
async fn enable_fails_while_the_marker_cannot_be_removed() {
    for refused in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        drop(start(home));
        let _db = refused.then(|| refuse(home));
        fs::create_dir(marker(home)).unwrap();
        let hub = start(home);
        let found = block(&hub, "demo").await.unwrap();
        let enable = || hub.enable_route("demo", found.changed_ms, found.confirm.clone());
        assert!(matches!(enable().await, Err(Error::Io(_))));
        assert_rejected(&hub).await;
        fs::remove_dir(marker(home)).unwrap();
        assert_eq!(enable().await.unwrap().disabled, None);
        assert_eq!(run(&hub, "demo", "ok").await, TaskState::Completed);
    }
}

#[tokio::test]
async fn marker_left_by_a_failed_enable_blocks_again_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    // The ledger holds the first reason only, so enabling has both a row and a marker to clear.
    let source = block_login(home, "demo", "warning").await.unwrap();
    assert_eq!(source, BlockSource::Ledger);
    let db = refuse(home);
    let source = block_login(home, "demo", "banned").await.unwrap();
    assert_eq!(source, BlockSource::Marker);
    let hub = start(home);
    let seen = block(&hub, "demo").await.unwrap();
    assert_eq!(seen.reason, "banned; warning");

    fs::set_permissions(home, fs::Permissions::from_mode(0o500)).unwrap();
    let enabled = hub
        .enable_route("demo", seen.changed_ms, seen.confirm.clone())
        .await;
    fs::set_permissions(home, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(enabled, Err(Error::Io(_))));
    let row: bool = db
        .query_row("SELECT enabled FROM routes", [], |row| row.get(0))
        .unwrap();
    assert!(row, "the ledger row was enabled before the marker failed");
    drop(hub);
    accept(&db);

    let hub = start(home);
    let kept = block(&hub, "demo").await.unwrap();
    assert_eq!(kept.reason, seen.reason);
    assert_rejected(&hub).await;
    assert!(matches!(
        hub.enable_route("demo", seen.changed_ms, seen.confirm)
            .await,
        Err(Error::RouteNotConfirmed(_))
    ));
    let route = hub
        .enable_route("demo", kept.changed_ms, kept.confirm)
        .await
        .unwrap();
    assert_eq!(route.disabled, None);
    drop(hub);
    assert_eq!(run(&start(home), "demo", "ok").await, TaskState::Completed);
}

#[tokio::test]
async fn login_block_without_a_daemon_falls_back_to_a_marker() {
    for broken in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        drop(start(home));
        let db = refuse(home);
        let version: u32 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        if broken {
            db.pragma_update(None, "user_version", 99).unwrap();
        }
        // Ids differing only in case would share a file on a case-insensitive volume.
        for (agent, reason) in [("demo", "warning"), ("Demo", "captcha"), ("demo", "banned")] {
            let source = block_login(home, agent, reason).await.unwrap();
            assert_eq!(source, BlockSource::Marker);
        }
        db.pragma_update(None, "user_version", version).unwrap();
        accept(&db);
        let hub = start(home);
        assert_eq!(block(&hub, "demo").await.unwrap().reason, "warning; banned");
    }
}
