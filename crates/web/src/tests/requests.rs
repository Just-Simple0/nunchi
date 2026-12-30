//! What a logged-in browser's requests may do, and what the server leaves behind.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nunchi_core::ipc::Reply;
use nunchi_core::provider::ProviderEvent;
use reqwest::header;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, UnixListener};
use tokio::sync::{mpsc, watch};

use super::harness::{Daemon, Web};

#[tokio::test]
async fn a_form_needs_the_session_token() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    let form = web.form().await;
    let wrong = "0".repeat(64);
    let fields = [
        ("csrf", wrong.as_str()),
        ("form", &form),
        ("agent", "helper"),
        ("prompt", "x"),
    ];
    assert_eq!(web.post_form(&fields).send().await.unwrap().status(), 403);
    assert!(daemon.tasks().await.is_empty());
}

#[tokio::test]
async fn one_form_makes_one_task() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    let form = web.form().await;
    let (first, second) = tokio::join!(
        web.send(&form, "helper", "once"),
        web.send(&form, "helper", "once")
    );
    let third = web.send(&form, "helper", "once").await;
    for response in [first, second, third] {
        assert_eq!(response.headers()["hx-trigger"], "sent");
    }
    assert_eq!(daemon.tasks().await.len(), 1);
    // An id this server never issued, as after a restart or eviction, sends nothing.
    let stale = web.send(&"f".repeat(64), "helper", "once").await;
    assert!(!stale.headers().contains_key("hx-trigger"));
    assert_eq!(daemon.tasks().await.len(), 1);
}

#[tokio::test]
async fn an_edited_form_is_not_reported_as_sent() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    let form = web.form().await;
    // The browser never got this answer, so it posts the same form id again.
    web.send(&form, "helper", "first").await;
    let mut fresh = String::new();
    for (agent, prompt) in [("helper", "edited"), ("mailbox", "first")] {
        let response = web.send(&form, agent, prompt).await;
        assert!(!response.headers().contains_key("hx-trigger"));
        let body = response.text().await.unwrap();
        assert!(body.contains("안\u{a0}보냈어"), "{body}");
        let start = body.find(r#"id="form-id" value=""#).unwrap() + 20;
        fresh = body[start..start + 64].to_owned();
    }
    assert_eq!(daemon.tasks().await.len(), 1);
    assert_eq!(
        web.send(&fresh, "helper", "edited").await.headers()["hx-trigger"],
        "sent"
    );
    assert_eq!(daemon.tasks().await.len(), 2);
}

/// A daemon that reports each task it is handed and, once released, answers with `reply`,
/// or hangs up without a word when there is none.
pub(super) fn fake_daemon(
    socket: &Path,
    reply: Option<String>,
) -> (mpsc::UnboundedReceiver<()>, watch::Sender<bool>) {
    let listener = UnixListener::bind(socket).unwrap();
    let (asks, asked) = mpsc::unbounded_channel();
    let (release, released) = watch::channel(false);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (asks, mut released, reply) = (asks.clone(), released.clone(), reply.clone());
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                let op = request["body"]["op"].as_str().unwrap();
                let body = if op == "ask" {
                    asks.send(()).unwrap();
                    released.wait_for(|open| *open).await.unwrap();
                    reply
                } else {
                    Some(serde_json::json!({"type": op, "data": []}).to_string())
                };
                if let Some(body) = body {
                    let answer = format!("{{\"v\":{},\"body\":{body}}}\n", request["v"]);
                    // Whoever asked may have stopped listening.
                    let _ = write.write_all(answer.as_bytes()).await;
                }
            });
        }
    });
    (asked, release)
}

#[tokio::test]
async fn a_browser_that_leaves_mid_send_does_not_send_twice() {
    let daemon = Daemon::start().await;
    let reply = Reply::Task(daemon.ask("helper", "a real task to answer with").await);
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("slow.sock");
    let (mut asked, release) = fake_daemon(&socket, Some(serde_json::to_string(&reply).unwrap()));
    let web = Web::start(socket).await;
    web.log_in().await;
    let form = web.form().await;

    let secrets = &web.app.secrets;
    let fields = format!("csrf={}&form={form}&agent=helper&prompt=once", secrets.csrf);
    let request = format!(
        "POST {}/send HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nCookie: {}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{fields}",
        secrets.base,
        secrets.authority,
        secrets.origin,
        web.cookie(),
        fields.len()
    );
    let mut browser = TcpStream::connect(&secrets.authority).await.unwrap();
    browser.write_all(request.as_bytes()).await.unwrap();
    asked.recv().await.unwrap();
    browser.shutdown().await.unwrap();
    // The server closing its side is the sign that it has given up on the request.
    let mut answered = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), browser.read_to_end(&mut answered))
        .await
        .unwrap()
        .unwrap();
    assert!(answered.is_empty());

    release.send(true).unwrap();
    let again = web.send(&form, "helper", "once").await;
    assert_eq!(again.headers()["hx-trigger"], "sent");
    assert!(asked.try_recv().is_err(), "the task was sent a second time");
}

#[tokio::test]
async fn an_unclear_outcome_is_reported_and_not_repeated() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("mute.sock");
    let (mut asked, release) = fake_daemon(&socket, None);
    release.send(true).unwrap();
    let web = Web::start(socket).await;
    web.log_in().await;
    let form = web.form().await;
    for _ in 0..2 {
        let response = web.send(&form, "helper", "once").await;
        assert!(!response.headers().contains_key("hx-trigger"));
        let body = response.text().await.unwrap();
        assert!(body.contains("보냈는지 확인하지 못했어"), "{body}");
        let list = format!(r#"href="{}/tasks""#, web.app.secrets.base);
        assert!(body.contains(&list), "{body}");
    }
    asked.recv().await.unwrap();
    assert!(asked.try_recv().is_err(), "the task was sent a second time");
}

#[tokio::test]
async fn a_sent_task_without_a_next_form_id_is_still_reported_as_sent() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    let form = web.form().await;
    web.app.forms.lock().unwrap().exhausted = true;
    let response = web.send(&form, "helper", "once").await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["hx-trigger"], "sent");
    let body = response.text().await.unwrap();
    assert!(
        !body.contains("error-text") && !body.contains("form-id"),
        "{body}"
    );
    assert_eq!(daemon.tasks().await.len(), 1);
    // The form keeps its id, which repeats the answer instead of the task.
    web.send(&form, "helper", "once").await;
    assert_eq!(daemon.tasks().await.len(), 1);
}

#[tokio::test]
async fn a_refused_send_can_be_pressed_again() {
    let mut daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    let form = web.form().await;
    daemon.stop().await;
    let refused = web.send(&form, "helper", "later").await;
    assert!(!refused.headers().contains_key("hx-trigger"));
    // What the page script looks for to reword this once the daemon is back.
    assert!(refused.text().await.unwrap().contains("data-was-off"));
    daemon.restart().await;
    assert_eq!(
        web.send(&form, "helper", "later").await.headers()["hx-trigger"],
        "sent"
    );
    assert_eq!(daemon.tasks().await.len(), 1);
}

#[tokio::test]
async fn oversized_bodies_are_refused() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    let long_code = web.login_request(&"a".repeat(129)).send().await.unwrap();
    assert_eq!(long_code.status(), 413);
    web.log_in().await;
    let form = web.form().await;
    let huge = web.send(&form, "helper", &"a".repeat(1 << 20)).await;
    assert_eq!(huge.status(), 413);
    let too_many_chars = web.send(&form, "helper", &"a".repeat(100_001)).await;
    assert!(!too_many_chars.headers().contains_key("hx-trigger"));
    assert!(daemon.tasks().await.is_empty());
}

#[tokio::test]
async fn every_response_forbids_caching_sniffing_framing_and_foreign_content() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    let responses = [
        web.http.get(&web.url).send().await.unwrap(),
        web.get("/chat").send().await.unwrap(),
        web.get("/part/chat").send().await.unwrap(),
        web.http
            .get(format!("{}/nope", web.url))
            .send()
            .await
            .unwrap(),
        web.get("/chat")
            .header(header::HOST, "evil")
            .send()
            .await
            .unwrap(),
    ];
    for response in responses {
        let headers = response.headers();
        let csp = headers["content-security-policy"].to_str().unwrap();
        for rule in [
            "default-src 'none'",
            "script-src 'self';",
            "style-src 'self';",
            "frame-ancestors 'none'",
            "form-action 'self';",
            "base-uri 'none';",
            "connect-src 'self';",
        ] {
            assert!(csp.contains(rule), "{csp}");
        }
        assert!(!csp.contains("unsafe"), "{csp}");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::REFERRER_POLICY], "same-origin");
    }
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn logs_hold_no_secrets_prompts_or_replies() {
    // Callsite interest is shared across threads. Capture the very first event in a
    // process where no parallel test can register a competing subscriber.
    const CHILD: &str = "NUNCHI_WEB_LOG_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .env(CHILD, "1")
            .args(["--exact", std::thread::current().name().unwrap()])
            .output()
            .unwrap();
        assert!(output.status.success(), "isolated log capture failed");
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }
    let captured = Captured::default();
    let writer = captured.clone();
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            // The test's own HTTP client is not the server.
            .with_env_filter("trace,reqwest=off,hyper_util::client=off")
            .with_writer(move || writer.clone())
            .finish(),
    )
    .unwrap();
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.login_request("wrong-code-guess").send().await.unwrap();
    web.log_in().await;
    let form = web.form().await;
    web.send(&form, "helper", "private-prompt").await;
    let task = daemon.tasks().await.remove(0);
    daemon.record(&task.id, ProviderEvent::Reply("private-reply".into()));
    web.page("/chat").await;
    web.page("/search?q=private-prompt").await;
    let id = super::agent_requests::file(&daemon, "sample", "private-request").await;
    let path = format!("/request?id={id}");
    let page = web.page(&path).await;
    let (shown, _) = page
        .split_once("class=\"block text\">")
        .unwrap()
        .1
        .split_once("</div>")
        .unwrap();
    let fields = [
        ("csrf", web.app.secrets.csrf.as_str()),
        ("id", &id),
        ("language", "ko"),
        ("text", shown),
        ("step", "deliver"),
    ];
    let result = web
        .post(&path, &fields)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(result.contains("request-task"));
    tracing::debug!(target: "nunchi_web", "marker");
    let log = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("marker"), "the capture works");
    let secrets = &web.app.secrets;
    for secret in [
        &web.code,
        "wrong-code-guess",
        &secrets.session,
        &secrets.csrf,
        &secrets.base,
        "private-prompt",
        "private-reply",
        "private-request",
    ] {
        assert!(!log.contains(secret), "private data in logs");
    }
}
