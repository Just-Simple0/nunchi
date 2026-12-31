//! Send the login address through a private pipe, never the process list.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::Lang;

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Browser,
    Manual,
    Ssh,
}

fn mode(no_open: bool, connection: bool, tty: bool) -> Mode {
    if connection || tty {
        Mode::Ssh
    } else if no_open {
        Mode::Manual
    } else {
        Mode::Browser
    }
}

pub(super) fn dashboard(no_open: bool, lang: Lang, address: String) {
    let connection = std::env::var_os("SSH_CONNECTION").is_some();
    let tty = std::env::var_os("SSH_TTY").is_some();
    match mode(no_open, connection, tty) {
        Mode::Manual => println!("{}", lang.t(
            "이 컴퓨터에서 원하는 브라우저로 위 주소를 열어.",
            "Open the address above in your preferred browser on this computer."
        )),
        Mode::Ssh => println!("{}", lang.t(
            "SSH로 접속해서 브라우저를 열지 않았어. 서버가 실행 중인 컴퓨터에서 위 주소를 열어.",
            "Not opening a browser over SSH. Open the address above on the computer running the server."
        )),
        Mode::Browser => {
            println!("{}", lang.t(
                "기본 브라우저가 열리면 이 주소는 쓴 거야. 다른 브라우저를 쓰려면 Ctrl-C로 끄고 `nunchi web --no-open`을 실행해.",
                "Opening the default browser uses up this address. For another browser, stop with Ctrl-C and run `nunchi web --no-open`."
            ));
            // Neither serving nor runtime shutdown should wait for a blocked child.
            if launch(Path::new("/usr/bin/osascript"), address, lang).is_err() {
                failed(lang);
            }
        }
    }
}

fn failed(lang: Lang) {
    let notice = lang.t(
        "브라우저를 열지 못했어. 위 주소를 직접 열어.",
        "Could not open the browser. Open the address above yourself.",
    );
    eprintln!("{notice}");
}

fn launch(
    program: &'static Path,
    address: String,
    lang: Lang,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().spawn(move || {
        if !open(program, &address) {
            failed(lang);
        }
    })
}

fn open(program: &Path, address: &str) -> bool {
    let Ok(mut child) = Command::new(program)
        .arg("-")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    // Only login_url supplies the address (decimal port and hexadecimal code).
    // Drop stdin before waiting, and reap the child even after a broken pipe.
    let sent = child.stdin.take().is_some_and(|mut pipe| {
        writeln!(pipe, "open location \"{address}\" without error reporting").is_ok()
    });
    child.wait().is_ok_and(|status| status.success()) && sent
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn login_page_still_answers_after_the_opener_fails() {
        let listener = crate::bind(0, Lang::En).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let home = tempfile::tempdir().unwrap();
        let client = nunchi_core::ipc::Client::new(home.path().join("test.sock"));
        let (app, _) = crate::App::new(client, port, None).unwrap();
        let server = tokio::spawn(crate::serve::serve(
            listener,
            crate::router(app),
            std::future::pending(),
        ));
        for lang in [Lang::Ko, Lang::En] {
            launch(Path::new("/usr/bin/false"), "test".into(), lang)
                .unwrap()
                .join()
                .unwrap();
            let response = reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(format!("http://127.0.0.1:{port}/"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            println!("GET / {}", response.status());
        }
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
    }

    #[test]
    fn opens_only_on_a_local_terminal_without_the_opt_out() {
        assert_eq!(mode(false, false, false), Mode::Browser);
        assert_eq!(mode(true, false, false), Mode::Manual);
        assert_eq!(mode(false, true, false), Mode::Ssh);
        assert_eq!(mode(false, false, true), Mode::Ssh);
        assert_eq!(mode(true, true, true), Mode::Ssh);
    }

    #[test]
    fn only_stdin_carries_the_address() {
        let dir = tempfile::tempdir().unwrap();
        let stub = dir.path().join("stub");
        fs::write(
            &stub,
            r#"#!/bin/sh
set -eu
printf '%s\n' "$@" > "$0.args"
/usr/bin/env | /usr/bin/awk -F= '/test-marker/ { print "test-marker" } /^CARGO_MANIFEST_DIR=/ { print $1 }' > "$0.env"
/bin/cat > "$0.stdin"
"#,
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
        // Never send a real login code to a recording stub.
        let address = crate::login_url(4321, "test-marker");
        // Cargo supplies this variable; the shell does not create it on startup.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        assert!(open(&stub, &address));
        let recorded = |ext| fs::read_to_string(stub.with_extension(ext)).unwrap();
        assert!(recorded("args") == "-\n");
        let environment = recorded("env");
        assert!(!environment.contains("test-marker"));
        assert!(!environment.contains("CARGO_MANIFEST_DIR"));
        assert!(
            recorded("stdin") == format!("open location \"{address}\" without error reporting\n")
        );
    }

    #[test]
    fn missing_program_and_unsuccessful_exit_both_fail() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!open(&dir.path().join("absent"), "test"));
        assert!(!open(Path::new("/usr/bin/false"), "test"));
    }

    #[test]
    fn a_broken_pipe_is_a_failure_even_on_exit_zero() {
        // More than the pipe can buffer, so the write must encounter the closed reader.
        assert!(!open(Path::new("/usr/bin/true"), &"x".repeat(1 << 22)));
    }
}
