//! Kills the real daemon the way a crash would and starts it again on the same home.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use nunchi_core::Error;
use nunchi_core::inbox::{Action, Outcome};
use nunchi_core::ipc::Client;
use nunchi_core::model::{HistoryQuery, TaskQuery, TaskState};
use nunchi_core::relay::{Asked, Language, request_message};
use nunchi_core::request::{
    Decision, DecisionOutcome, Refusal, RequestAction, RequestOutcome, RequestQuery, RequestState,
};
use tokio::time::timeout;

const BOUND: Duration = Duration::from_secs(60);

struct Daemon {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Daemon {
    fn start(home: &Path) -> Self {
        let mut child = command(home).stdout(Stdio::piped()).spawn().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = mpsc::channel();
        let daemon = Self { child, lines };
        // Reads to the end so the daemon never writes to a closed or full pipe.
        std::thread::spawn(move || {
            for line in output.lines() {
                let _ = sender.send(line.unwrap());
            }
        });
        daemon.logs("nunchi daemon listening");
        daemon
    }

    fn logs(&self, text: &str) {
        while !self
            .lines
            .recv_timeout(BOUND)
            .unwrap_or_else(|err| panic!("the daemon did not log `{text}`: {err}"))
            .contains(text)
        {}
    }
}

fn command(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nunchi"));
    command
        .arg("daemon")
        .env("NUNCHI_HOME", home)
        .env("RUST_LOG", "info");
    command
}

impl Drop for Daemon {
    /// SIGKILL: the daemon gets no chance to clean up.
    fn drop(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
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

#[tokio::test]
async fn requests_start_off_on_a_0_2_0_ledger_and_survive_kills_as_one_task_each() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let config = |agent| format!("[agents.{agent}]\ntransport='official'\npublic_host='x'\n");
    std::fs::write(home.join("config.toml"), config("pickle") + &config("duet")).unwrap();
    let client = Client::new(nunchi_core::socket_path(home));
    let file = |key: &str| {
        Action::Request(RequestAction::File {
            to: "duet".into(),
            text: "help me".into(),
            idempotency_key: key.into(),
        })
    };
    let rows = async || {
        let query = RequestQuery::default();
        client.agent_requests(query).await.unwrap().page.requests
    };
    timeout(BOUND * 3, async {
        let daemon = Daemon::start(home);
        let old = client.ask("pickle", "pick me up").await.unwrap();
        drop(daemon);
        // What 0.2.0 left behind: schema 8 only added these two tables.
        rusqlite::Connection::open(nunchi_core::ledger_path(home))
            .unwrap()
            .execute_batch(
                "DROP TABLE agent_requests; DROP TABLE request_senders; PRAGMA user_version=7;",
            )
            .unwrap();

        let daemon = Daemon::start(home);
        assert_eq!(client.status(&old.id).await.unwrap(), old);
        assert!(matches!(
            client.inbox("pickle", file("a")).await.unwrap(),
            Outcome::Request(RequestOutcome::Refused(Refusal::Off))
        ));
        client.set_requester("pickle", true).await.unwrap();
        for key in ["a", "b"] {
            assert!(matches!(
                client.inbox("pickle", file(key)).await.unwrap(),
                Outcome::Request(RequestOutcome::Request(_))
            ));
        }
        drop(daemon);

        let mut daemon = Daemon::start(home);
        let waiting = rows().await;
        assert_eq!(waiting.len(), 2);
        assert!(waiting.iter().all(|r| r.state == RequestState::Pending));
        for (delivered, request) in waiting.iter().enumerate() {
            let confirm = || Decision::Confirm {
                language: Language::En,
                shown: request_message(
                    Language::En,
                    Asked {
                        requester: &request.requester,
                        recipient: &request.recipient,
                        text: request.text.raw(),
                        nonce: &request.nonce,
                    },
                ),
            };
            let outcome = client.decide_request(&request.id, confirm()).await.unwrap();
            let DecisionOutcome::Delivered(id) = &outcome else {
                panic!("{outcome:?}")
            };
            let task = client.status(id).await.unwrap();
            drop(daemon);

            daemon = Daemon::start(home);
            assert_eq!(client.status(id).await.unwrap(), task);
            assert_eq!(
                client.decide_request(&request.id, confirm()).await.unwrap(),
                outcome
            );
            let query = TaskQuery {
                limit: 10,
                ..Default::default()
            };
            assert_eq!(
                client.tasks(query).await.unwrap().tasks.len(),
                delivered + 2
            );
            // Nothing was added or lost, and only the delivered ones are no longer waiting.
            let mut after: Vec<_> = rows().await.into_iter().map(|r| (r.id, r.state)).collect();
            let mut expected: Vec<_> = waiting
                .iter()
                .enumerate()
                .map(|(i, r)| match i <= delivered {
                    true => (r.id.clone(), RequestState::Confirmed),
                    false => (r.id.clone(), RequestState::Pending),
                })
                .collect();
            after.sort_by(|a, b| a.0.cmp(&b.0));
            expected.sort_by(|a, b| a.0.cmp(&b.0));
            assert_eq!(after, expected);
            assert!(matches!(
                client
                    .inbox("duet", Action::Claim(id.clone()))
                    .await
                    .unwrap(),
                Outcome::Claimed { claims: 1, .. }
            ));
        }
        let requesters = client
            .agent_requests(RequestQuery::default())
            .await
            .unwrap()
            .requesters;
        assert_eq!(
            requesters,
            [("duet".into(), false), ("pickle".into(), true)].into()
        );
    })
    .await
    .expect("the daemon stopped answering");
}

/// Takes about 25 seconds: one refused request, then what the daemon waits before it gives up.
#[tokio::test]
async fn a_daemon_that_could_not_stop_cleanly_keeps_others_out_until_it_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let client = Client::new(nunchi_core::socket_path(home));
    let mut old = Daemon::start(home);
    let ledger = rusqlite::Connection::open(nunchi_core::ledger_path(home)).unwrap();
    ledger.execute_batch("BEGIN IMMEDIATE").unwrap();
    // Each waits up to 5 seconds for the ledger, one after the other.
    let mut asks = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let client = client.clone();
        asks.spawn(async move { client.ask("echo", "held").await });
    }
    // The first refusal shows that the daemon is working on them.
    let refused = asks.join_next().await.unwrap().unwrap();
    assert!(matches!(refused, Err(Error::Remote(_))), "{refused:?}");
    let pid = rustix::process::Pid::from_child(&old.child);
    let signal = |signal| rustix::process::kill_process(pid, signal).unwrap();
    signal(rustix::process::Signal::TERM);

    old.logs("nunchi daemon stopped");
    // Frozen, it cannot end before the next daemon has tried.
    signal(rustix::process::Signal::STOP);
    let refused = command(home).output().unwrap();
    let error = String::from_utf8(refused.stderr).unwrap();
    assert!(error.contains("a daemon is already running"), "{error}");
    signal(rustix::process::Signal::CONT);
    assert_eq!(old.child.wait().unwrap().code(), Some(1));

    ledger.execute_batch("COMMIT").unwrap();
    let _new = Daemon::start(home);
    let task = client.ask("echo", "after").await.unwrap();
    let task = client.wait(&task.id, BOUND).await.unwrap();
    assert_eq!(task.state, TaskState::Completed);
}
