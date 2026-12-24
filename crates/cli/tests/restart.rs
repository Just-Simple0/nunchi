//! Kills the real daemon the way a crash would and starts it again on the same home.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use nunchi_core::Error;
use nunchi_core::inbox::{Action, Outcome};
use nunchi_core::ipc::Client;
use nunchi_core::model::{HistoryQuery, TaskState};
use tokio::time::timeout;

const BOUND: Duration = Duration::from_secs(15);

struct Daemon(Child);

impl Daemon {
    fn start(home: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nunchi"))
            .arg("daemon")
            .env("NUNCHI_HOME", home)
            .env("RUST_LOG", "info")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let daemon = Self(child);
        let (ready, listening) = mpsc::channel();
        // Reads to the end so the daemon never writes to a closed or full pipe.
        std::thread::spawn(move || {
            for line in output.lines() {
                if line.unwrap().contains("nunchi daemon listening") {
                    ready.send(()).unwrap();
                }
            }
        });
        listening
            .recv_timeout(BOUND)
            .expect("the daemon did not start");
        daemon
    }
}

impl Drop for Daemon {
    /// SIGKILL: the daemon gets no chance to clean up.
    fn drop(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

#[tokio::test]
async fn killed_daemon_restarts_with_its_waiting_inbox_task_and_history() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    std::fs::write(
        home.join("config.toml"),
        "[agents.pickle]\ntransport='official'\npublic_host='x'",
    )
    .unwrap();
    let socket = nunchi_core::socket_path(home);
    let client = Client::new(socket.clone());
    let query = HistoryQuery {
        limit: 10,
        ..Default::default()
    };
    timeout(BOUND * 3, async {
        let daemon = Daemon::start(home);
        let echoed = client.ask("echo", "before").await.unwrap();
        let echoed = client.wait(&echoed.id, BOUND).await.unwrap();
        assert_eq!(echoed.state, TaskState::Completed);
        let waiting = client.ask("pickle", "pick me up").await.unwrap();
        let history = client.history(query.clone()).await.unwrap();
        drop(daemon);
        assert!(socket.exists(), "a killed daemon leaves its socket behind");
        assert!(matches!(
            client.agents().await,
            Err(Error::DaemonUnavailable(_))
        ));

        let _daemon = Daemon::start(home);
        assert_eq!(client.history(query).await.unwrap(), history);
        assert_eq!(client.status(&echoed.id).await.unwrap(), echoed);
        assert_eq!(client.status(&waiting.id).await.unwrap(), waiting);
        let claim = Action::Claim(waiting.id);
        assert!(matches!(
            client.inbox("pickle", claim).await.unwrap(),
            Outcome::Claimed { claims: 1, .. }
        ));
    })
    .await
    .expect("the daemon stopped answering");
}
