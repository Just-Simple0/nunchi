//! What an agent asks a person to approve stays off the terminal.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use nunchi_core::ledger::Ledger;
use nunchi_core::model::{ApprovalKind, ApprovalOutcome};
use nunchi_core::provider::{ApprovalRequest, ProviderEvent};

/// How long the daemon may take to log that it is listening.
const BOUND: Duration = Duration::from_secs(20);

struct Daemon(Child, Receiver<String>);

impl Daemon {
    fn start(home: &Path) -> Self {
        let mut child = nunchi(home, &["daemon"])
            .env("RUST_LOG", "info")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = mpsc::channel();
        // Reads to the end so the daemon never writes to a closed or full pipe.
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                let _ = sender.send(line);
            }
        });
        let daemon = Self(child, lines);
        while !daemon
            .1
            .recv_timeout(BOUND)
            .expect("the daemon did not start listening")
            .contains("nunchi daemon listening")
        {}
        daemon
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

fn nunchi(home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nunchi"));
    command.args(args).env("NUNCHI_HOME", home);
    command
}

fn output(home: &Path, args: &[&str]) -> String {
    let output = nunchi(home, args).output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8([output.stdout, output.stderr].concat()).unwrap()
}

#[test]
fn approval_details_never_reach_the_terminal_commands() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let _daemon = Daemon::start(home);
    // The built-in assistant asks for nothing, so the request is written beside the daemon.
    let ledger = Ledger::open(&nunchi_core::ledger_path(home)).unwrap();
    let task = ledger.create_task("echo", "book a table").unwrap();
    let progress = ProviderEvent::Progress("table 482913 found".into());
    ledger.record(&task.id, &progress).unwrap();
    // Both hidden events match the search and are newer than the one that may be shown.
    let key = "K-SECRET 482913";
    let approval = ProviderEvent::Approval(ApprovalRequest {
        key: key.into(),
        kind: ApprovalKind::Card,
        question: "Q-SECRET 482913".into(),
        options: vec!["O-SECRET".into()],
    });
    ledger.record(&task.id, &approval).unwrap();
    let resolved = ProviderEvent::ApprovalResolved {
        key: key.into(),
        outcome: ApprovalOutcome::Answered,
    };
    ledger.record(&task.id, &resolved).unwrap();

    let approvals = output(home, &["approvals", "--all"]);
    let history = output(home, &["history"]);
    let found = output(home, &["history", "--search", "482913"]);
    let newest_match = output(home, &["history", "--search", "482913", "--limit", "1"]);
    for text in [&approvals, &history, &found] {
        for detail in ["Q-SECRET", "O-SECRET", "K-SECRET"] {
            assert!(!text.contains(detail), "{detail} in {text}");
        }
    }
    let fields: Vec<&str> = approvals.trim_end().split('\t').collect();
    assert_eq!(fields[1..], ["echo", &task.id, "card", "answered", "1"]);
    for kind in ["approval", "approval_resolved"] {
        let row = format!("\t{kind}\t(approval details: see the agent's app or nunchi web)\n");
        assert!(history.contains(&row), "{kind} in {history}");
    }
    assert!(history.contains("\tprogress\ttable 482913 found\n"));
    assert!(
        newest_match.ends_with("\tprogress\ttable 482913 found\n"),
        "{newest_match}"
    );
    assert_eq!(found, newest_match);
    assert!(found.ends_with("\tprogress\ttable 482913 found\n"));
    assert_eq!(found.lines().count(), 1);
}
