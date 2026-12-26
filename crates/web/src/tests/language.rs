use super::harness::{Daemon, Web, outlast, unanswering};
use crate::Lang;
use nunchi_core::provider::ProviderEvent;

fn english(body: &str, path: &str) {
    assert!(!body.is_empty(), "{path}");
    assert!(!body.contains(|c| ('가'..='힣').contains(&c)), "{path}");
    if !path.starts_with("/part/") {
        assert!(body.contains(r#"<html lang="en">"#), "{path}");
    }
}

#[tokio::test]
async fn override_then_browser_weight_then_header_order() {
    let daemon = Daemon::start().await;
    for (forced, header, expected) in [
        (None, None, "en"),
        (None, Some("fr, *"), "en"),
        (None, Some("ko;q=0"), "en"),
        (None, Some("KO-kr, en-US"), "ko"),
        (None, Some("en, ko"), "en"),
        (None, Some("ko;q=0.5, en;q=0.6"), "en"),
        (None, Some("en;q=0.7, ko-KR;q=0.701"), "ko"),
        (None, Some("ko;q=bad, ko;q=1.1, ko-"), "en"),
        (Some(Lang::Ko), Some("en"), "ko"),
        (Some(Lang::En), Some("ko"), "en"),
    ] {
        let web = Web::with_language(daemon.socket(), forced, header).await;
        let login = web
            .http
            .get(&web.url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        web.log_in().await;
        for body in [login, web.page("/chat").await] {
            assert!(
                body.contains(&format!(r#"<html lang="{expected}">"#)),
                "{header:?}"
            );
        }
        let nav = web.page("/part/nav?at=tasks").await;
        assert!(nav.contains(if expected == "ko" {
            "승인함"
        } else {
            "Approvals"
        }));
    }
}

#[tokio::test]
async fn english_pages_and_polled_regions_keep_original_data() {
    let mut daemon = Daemon::start().await;
    let web = Web::with_language(daemon.socket(), None, Some("en-US")).await;
    english(
        &web.http
            .get(&web.url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "/",
    );
    let denied = web.get("/chat").send().await.unwrap();
    assert_eq!(denied.status(), 401);
    assert_eq!(denied.text().await.unwrap(), "Sign in required");
    web.log_in().await;
    let waiting = daemon.ask("helper", "check").await;
    daemon.approval(&waiting, "key", "confirm", "yes");
    let failed = daemon.ask("helper", "other").await;
    for room in ["trip", "old"] {
        daemon.room(room, room, &["helper", "mailbox"]).await;
    }
    daemon.archive("old").await;
    daemon.record(&failed.id, ProviderEvent::Failed("offline".into()));
    let done = daemon.ask("helper", "done").await;
    daemon.record(&done.id, ProviderEvent::Reply("finished".into()));
    for path in [
        "/chat",
        &format!("/pass?id={}", done.id),
        &format!("/pass?id={}", failed.id),
        "/chat?agent=mailbox",
        "/tasks",
        "/tasks?filter=completed",
        "/task?id=missing",
        "/approvals",
        "/search",
        "/search?q=check",
        "/part/chat",
        "/part/chat?agent=helper",
        "/part/nav?at=chat",
        "/part/agents",
        "/part/tasks",
        "/part/approvals",
        "/part/search?q=none",
        "/room?id=trip",
        "/room?id=old",
        "/room?id=missing",
        "/room/new",
        "/room/edit?id=trip",
        "/room/stop?id=trip",
        "/rooms",
        "/rooms?archived=true",
        "/part/room?id=trip",
        "/part/agents?room=trip",
        &format!("/task?id={}", waiting.id),
        &format!("/part/task?id={}", failed.id),
    ] {
        english(&web.page(path).await, path);
    }
    assert!(web.page("/part/search?q=check").await.contains("1 result<"));
    let form = web.form().await;
    let sent = web
        .send(&form, "helper", "again")
        .await
        .text()
        .await
        .unwrap();
    assert!(sent.contains("Sent."));
    let edited = web
        .send(&form, "helper", "edited")
        .await
        .text()
        .await
        .unwrap();
    assert!(edited.contains("current task was not sent"));
    assert!(
        web.page("/tasks?forgot=2")
            .await
            .contains("Forgot 2 sends. Nothing new was sent.")
    );
    daemon.record(&waiting.id, ProviderEvent::Failed("안 했어 <x>".into()));
    assert!(web.page("/part/chat").await.contains("안 했어 &lt;x&gt;"));
    daemon.stop().await;
    english(&web.page("/chat").await, "/chat");
}

#[tokio::test]
async fn timeout_uses_the_language_of_this_request() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("silent.sock");
    let mut asked = unanswering(&socket, |_| None);
    let web = Web::with_language(socket, None, None).await;
    web.log_in().await;
    for path in ["/chat", "/part/chat"] {
        let response = outlast(&mut asked, web.get(path).send()).await.unwrap();
        assert_eq!(response.status(), 504);
        let body = response.text().await.unwrap();
        english(&body, path);
        assert!(body.contains("may interrupt tasks"));
    }
}
