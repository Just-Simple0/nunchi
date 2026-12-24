//! What a logged-in browser's requests may do, and what the server leaves behind.

use std::io::Write;
use std::sync::{Arc, Mutex};

use nunchi_core::provider::ProviderEvent;
use reqwest::header;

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
async fn a_refused_send_can_be_pressed_again() {
    let mut daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    let form = web.form().await;
    daemon.stop().await;
    let refused = web.send(&form, "helper", "later").await;
    assert!(!refused.headers().contains_key("hx-trigger"));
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
    let captured = Captured::default();
    let writer = captured.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            // The test's own HTTP client is not the server.
            .with_env_filter("trace,reqwest=off,hyper_util::client=off")
            .with_writer(move || writer.clone())
            .finish(),
    );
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
    ] {
        assert!(!log.contains(secret), "logged {secret}: {log}");
    }
}
