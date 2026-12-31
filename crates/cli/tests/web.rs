use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};

/// The login address opens the dashboard, so it must never reach a pipe or a log file.
#[test]
fn web_refuses_to_print_the_login_address_into_a_pipe() {
    for (lang, locale, expected) in [
        ("en", "ko_KR.UTF-8", "interactive terminal"),
        ("ko", "C", "터미널에서"),
    ] {
        refuses_pipe(lang, locale, expected);
    }
}

fn refuses_pipe(lang: &str, locale: &str, expected: &str) {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_nunchi"))
        .args(["web", "--no-open", "--port", "0", "--lang", lang])
        .env("LC_ALL", locale)
        .env("NUNCHI_HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Ends at once when the command refuses; a server that started prints a line instead.
    let mut printed = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut printed)
        .unwrap();
    if !printed.is_empty() {
        child.kill().unwrap();
    }
    let status = child.wait().unwrap();
    assert!(printed.is_empty(), "unexpected stdout");
    assert!(!status.success());
    let mut error = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut error)
        .unwrap();
    assert!(error.contains(expected), "missing terminal warning");
}
