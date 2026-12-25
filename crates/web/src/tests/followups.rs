//! Smaller promises of the dashboard (#59).

use std::path::Path;

use reqwest::{header, redirect};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use super::harness::{Daemon, Web};

/// A daemon with no agents that cannot read its approvals.
fn without_agents(socket: &Path) {
    let listener = UnixListener::bind(socket).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            let body = match request["body"]["op"].as_str().unwrap() {
                "approvals" => serde_json::json!({"type": "error", "data": "ledger: broken"}),
                op => serde_json::json!({"type": op, "data": []}),
            };
            let answer = serde_json::json!({"v": request["v"], "body": body});
            let _ = write.write_all(format!("{answer}\n").as_bytes()).await;
        }
    });
}

async fn logged_in(socket: std::path::PathBuf) -> Web {
    let web = Web::start(socket).await;
    web.log_in().await;
    web
}

#[tokio::test]
async fn a_count_that_cannot_be_read_marks_the_menu_unread() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("d.sock");
    without_agents(&socket);
    let web = logged_in(socket).await;
    let nav = web.get("/part/nav?at=chat").send().await.unwrap();
    assert_eq!(nav.headers()["nunchi-unread"], "true");
}

#[tokio::test]
async fn with_no_agents_the_form_is_shut_and_says_why() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("d.sock");
    without_agents(&socket);
    let web = logged_in(socket).await;
    let chat = web.page("/chat").await;
    assert!(chat.contains("data-no-agents"), "{chat}");
    assert!(
        chat.contains(r#"<button type="submit" disabled>"#),
        "{chat}"
    );
}

#[tokio::test]
async fn a_socket_that_cannot_be_opened_is_not_called_a_refusal() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("file");
    std::fs::write(&file, "").unwrap();
    // A path through a file fails to connect in a way that is not "no daemon".
    let web = logged_in(file.join("d.sock")).await;
    let form = web.app.forms.lock().unwrap().issue().unwrap();
    let body = web.send(&form, "helper", "x").await.text().await.unwrap();
    assert!(body.contains("연결하지"), "{body}");
    assert!(!body.contains("받지"), "{body}");
}

#[tokio::test]
async fn the_owner_can_forget_unseen_sends_and_is_then_not_asked() {
    let daemon = Daemon::start().await;
    let web = logged_in(daemon.socket()).await;
    let issue = || web.app.forms.lock().unwrap().issue().unwrap();
    // Sent, and no browser ever says it showed the answer.
    web.send(&issue(), "helper", "once").await;
    let tasks = web.page("/tasks").await;
    assert!(tasks.contains("data-unseen"), "{tasks}");
    let start = tasks.find(r#"name="upto" value=""#).unwrap() + 19;
    let upto = &tasks[start..start + tasks[start..].find('"').unwrap()];

    // One made after the page was drawn is not covered by it.
    web.send(&issue(), "helper", "later").await;

    let browser = reqwest::Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .build()
        .unwrap();
    let forget = |csrf: &str| {
        browser
            .post(format!("{}{}/forget", web.url, web.app.secrets.base))
            .header(header::COOKIE, web.cookie())
            .header(header::ORIGIN, &web.url)
            .form(&[("csrf", csrf), ("upto", upto)])
            .send()
    };
    let wrong = forget(&"0".repeat(64)).await.unwrap();
    assert_eq!(wrong.status(), 403);
    let done = forget(&web.app.secrets.csrf).await.unwrap();
    assert_eq!(done.status(), 303);
    assert_eq!(
        done.headers()[header::LOCATION],
        format!("{}/tasks?forgot=1", web.app.secrets.base)
    );
    assert_eq!(daemon.tasks().await.len(), 2, "forgetting sends nothing");

    let again = web.send(&issue(), "helper", "once").await;
    assert!(again.headers().contains_key("hx-trigger"));
    let kept = web.send(&issue(), "helper", "later").await;
    assert!(kept.text().await.unwrap().contains("data-question"));
}

#[tokio::test]
async fn two_very_long_approvals_show_one_and_say_where_the_rest_is() {
    let daemon = Daemon::start().await;
    let web = logged_in(daemon.socket()).await;
    let task = daemon.ask("helper", "approve twice").await;
    // Either fits in a reply (16 MiB) and both do not.
    let long = "x".repeat(10 << 20);
    daemon.approval(&task, "a", &long, "ok");
    daemon.approval(&task, "b", &long, "ok");
    let page = web.page("/part/approvals").await;
    assert_eq!(page.matches("<article").count(), 1);
    assert!(page.contains("data-partial"));
    assert!(page.contains("/tasks?filter=waiting"));
}
