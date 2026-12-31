//! Runs the real CLI against a scripted daemon socket: lost, cut and refused replies, and the
//! exit code for each task state.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use nunchi_core::ledger::Ledger;
use nunchi_core::model::{Task, TaskState};

const BOUND: Duration = Duration::from_secs(60);
const MAYBE_SUBMITTED: &str = "may have been submitted";

/// Answers one connection per reply with its bytes, then closes it.
fn daemon(home: &Path, replies: Vec<String>) {
    let listener = UnixListener::bind(nunchi_core::socket_path(home)).unwrap();
    std::thread::spawn(move || {
        for reply in replies {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(BOUND)).unwrap();
            BufReader::new(&stream)
                .read_line(&mut String::new())
                .unwrap();
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
}

fn daemon_again(home: &Path, reply: &str) {
    std::fs::remove_file(nunchi_core::socket_path(home)).unwrap();
    daemon(home, vec![reply.into()]);
}

fn run(home: &Path, args: &[&str]) -> Output {
    let child = Command::new(env!("CARGO_BIN_EXE_nunchi"))
        .args(args)
        .env("NUNCHI_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (done, output) = mpsc::channel::<std::io::Result<Output>>();
    std::thread::spawn(move || done.send(child.wait_with_output()));
    output.recv_timeout(BOUND).expect("nunchi hung").unwrap()
}

/// Runs the CLI, expects it to fail with nothing on stdout, and returns its stderr.
fn failure(home: &Path, args: &[&str]) -> String {
    let output = run(home, args);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    String::from_utf8(output.stderr).unwrap()
}

fn task() -> Task {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    ledger.create_task("echo", "hello").unwrap()
}

fn reply(task: &Task) -> String {
    let reply = serde_json::json!({"v": 3, "body": {"type": "task", "data": task}});
    format!("{reply}\n")
}

fn refusal() -> String {
    "{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"unknown agent `x`\"}}\n".into()
}

#[test]
fn ask_warns_of_a_possible_submission_when_no_complete_reply_comes() {
    let cut = "{\"v\":3,\"body\":{\"ty";
    let unreadable = "{\"v\":3,\"body\":{\"type\":\"unheard_of\"}}\n";
    let commit = "{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"ledger commit outcome unknown: full\"}}\n";
    for reply in ["", cut, "not json\n", unreadable, commit] {
        let home = tempfile::tempdir().unwrap();
        daemon(home.path(), vec![reply.into()]);
        let stderr = failure(home.path(), &["ask", "echo", "hello"]);
        assert!(stderr.contains(MAYBE_SUBMITTED), "{reply:?}: {stderr}");
        assert!(stderr.contains("`nunchi history`"), "{stderr}");

        daemon_again(home.path(), reply);
        let keyed = ["ask", "--idempotency-key", "k", "echo", "hello"];
        let stderr = failure(home.path(), &keyed);
        assert!(stderr.contains(MAYBE_SUBMITTED), "{reply:?}: {stderr}");
        assert!(stderr.contains("`nunchi history`"), "{stderr}");
        assert!(
            stderr.contains("same --idempotency-key and prompt"),
            "{stderr}"
        );
        assert!(stderr.contains("`not sent`, use a new key"), "{stderr}");
    }
}

#[test]
fn an_existing_task_is_announced_and_exits_like_its_state() {
    for (state, waited) in [
        (TaskState::Completed, 0),
        (TaskState::Failed, 1),
        (TaskState::Working, 3),
    ] {
        let mut known = task();
        known.state = state;
        let existing = serde_json::json!({"v": 3, "body": {"type": "existing", "data": known}});
        let existing = format!("{existing}\n");
        let home = tempfile::tempdir().unwrap();
        daemon(home.path(), vec![existing.clone(), existing, reply(&known)]);
        let ask = ["ask", "--idempotency-key", "k", "echo", "hello"];
        let waiting = [&ask[..], &["--wait", "--timeout", "0"]].concat();
        for (args, code) in [(&ask[..], 0), (&waiting[..], waited)] {
            let output = run(home.path(), args);
            assert_eq!(output.status.code(), Some(code), "{args:?} {state:?}");
            let row = format!("{}\techo\t{}\n", known.id, state.as_str());
            assert_eq!(String::from_utf8(output.stdout).unwrap(), row);
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(stderr.contains(&known.id), "{stderr}");
            assert!(stderr.contains("sent nothing new"), "{stderr}");
        }
    }
}

#[test]
fn ask_does_not_warn_when_the_daemon_refuses() {
    let home = tempfile::tempdir().unwrap();
    daemon(home.path(), vec![refusal()]);
    let stderr = failure(home.path(), &["ask", "x", "hello"]);
    assert_eq!(stderr, "nunchi: unknown agent `x`\n");
}

#[test]
fn ask_does_not_warn_when_the_request_never_left() {
    // No socket at all, and a plain file where the socket should be.
    for obstacle in [false, true] {
        let home = tempfile::tempdir().unwrap();
        if obstacle {
            std::fs::write(nunchi_core::socket_path(home.path()), "").unwrap();
        }
        let stderr = failure(home.path(), &["ask", "echo", "hello"]);
        assert!(!stderr.contains(MAYBE_SUBMITTED), "{stderr}");
    }
}

#[test]
fn ask_does_not_warn_about_a_request_too_large_to_send() {
    let home = tempfile::tempdir().unwrap();
    // Each control character takes six bytes once escaped.
    let prompt = "\u{1}".repeat(200_000);
    let stderr = failure(home.path(), &["ask", "echo", &prompt]);
    assert_eq!(stderr, "nunchi: protocol: request exceeds 1048576 bytes\n");
}

#[test]
fn ask_does_not_warn_when_a_daemon_of_another_version_refuses() {
    let home = tempfile::tempdir().unwrap();
    let reply = "{\"v\":2,\"body\":{\"type\":\"error\",\"data\":\"unsupported\"}}\n";
    daemon(home.path(), vec![reply.into()]);
    let stderr = failure(home.path(), &["ask", "echo", "hello"]);
    assert_eq!(
        stderr,
        "nunchi: protocol: daemon speaks protocol 2, this client speaks 3; \
         restart the daemon with the same build as this client\n"
    );
}

#[test]
fn waiting_exits_zero_only_for_a_completed_task() {
    for (state, code) in [
        (TaskState::Completed, 0),
        (TaskState::Failed, 1),
        (TaskState::Submitted, 3),
        (TaskState::Working, 3),
        (TaskState::InputRequired, 3),
        (TaskState::AwaitingApproval, 3),
    ] {
        let accepted = task();
        let mut ended = accepted.clone();
        ended.state = state;
        let printed = format!("{}\techo\t{}\n", ended.id, state.as_str());
        let replies = vec![
            reply(&accepted),
            reply(&ended),
            reply(&ended),
            reply(&ended),
        ];
        let home = tempfile::tempdir().unwrap();
        daemon(home.path(), replies);
        for (args, code) in [
            (
                vec!["ask", "--wait", "--timeout", "0", "echo", "hello"],
                code,
            ),
            (vec!["wait", "--timeout", "0", &ended.id], code),
            // Neither of these waits, so the state is only reported.
            (vec!["status", &ended.id], 0),
        ] {
            let output = run(home.path(), &args);
            assert_eq!(output.status.code(), Some(code), "{args:?} {state:?}");
            assert_eq!(String::from_utf8(output.stdout).unwrap(), printed);
            assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
        }
    }
    // A usage error keeps a code of its own.
    let home = tempfile::tempdir().unwrap();
    assert_eq!(run(home.path(), &["wait"]).status.code(), Some(2));
}

#[test]
fn ask_wait_names_the_submitted_task_when_only_waiting_fails() {
    for wait_reply in [String::new(), refusal()] {
        let home = tempfile::tempdir().unwrap();
        let accepted = task();
        let id = &accepted.id;
        daemon(home.path(), vec![reply(&accepted), wait_reply]);
        let stderr = failure(home.path(), &["ask", "--wait", "echo", "hello"]);
        assert!(
            stderr.contains(&format!("task {id} was submitted")),
            "{stderr}"
        );
        assert!(stderr.contains(&format!("`nunchi wait {id}`")), "{stderr}");
        assert!(!stderr.contains(MAYBE_SUBMITTED), "{stderr}");
    }
}

#[test]
fn io_error_prints_its_cause_once() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(nunchi_core::socket_path(home.path()), "").unwrap();
    std::fs::create_dir(home.path().join("daemon.lock")).unwrap();
    // The client fails to connect; the daemon fails to open its lock file.
    for command in ["agents", "daemon"] {
        let stderr = failure(home.path(), &[command]);
        assert!(stderr.starts_with("nunchi: io: "), "{stderr}");
        assert_eq!(stderr.matches("os error").count(), 1, "{stderr}");
    }
}

#[test]
fn ledger_error_prints_its_cause_once() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        nunchi_core::ledger_path(home.path()),
        "not a database".repeat(100),
    )
    .unwrap();
    let stderr = failure(home.path(), &["daemon"]);
    assert_eq!(stderr.matches("not a database").count(), 1, "{stderr}");
}

#[test]
fn ask_reports_the_rendered_limit_without_printing_a_task() {
    let home = tempfile::tempdir().unwrap();
    let reason = nunchi_core::Error::TaskTooLong {
        agent: "x".into(),
        length: 4001,
        limit: 4000,
    }
    .to_string();
    let reply = serde_json::json!({"v":3,"body":{"type":"error","data":reason}});
    daemon(home.path(), vec![format!("{reply}\n")]);
    let stderr = failure(home.path(), &["ask", "x", "&<>"]);
    assert_eq!(stderr, format!("nunchi: {reason}\n"));
    assert!(stderr.contains("4001 characters, limit 4000"));
    assert!(stderr.contains("escaping and added instructions"));
}
