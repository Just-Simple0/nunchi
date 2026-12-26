//! Smaller promises of the dashboard (#59).

use std::path::Path;

use reqwest::{RequestBuilder, header, redirect};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use super::harness::{Daemon, Web};
use super::requests::fake_daemon;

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

fn issue(web: &Web) -> String {
    web.app.forms.lock().unwrap().issue().unwrap()
}

/// The bound the task page puts on its button for forgetting.
fn upto(tasks: &str) -> &str {
    let start = tasks.find(r#"name="upto" value=""#).unwrap() + 19;
    &tasks[start..start + tasks[start..].find('"').unwrap()]
}

/// The button for forgetting, pressed with neither a session nor an origin.
fn bare_forget(web: &Web, csrf: &str, upto: &str) -> RequestBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .build()
        .unwrap()
        .post(format!("{}{}/forget", web.url, web.app.secrets.base))
        .form(&[("csrf", csrf), ("upto", upto)])
}

fn forget(web: &Web, csrf: &str, upto: &str) -> RequestBuilder {
    bare_forget(web, csrf, upto)
        .header(header::COOKIE, web.cookie())
        .header(header::ORIGIN, &web.url)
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
    assert!(chat.contains("맡길 비서가"), "{chat}");
    assert!(
        chat.contains(r#"<button type="submit" disabled>"#),
        "{chat}"
    );
}

/// With any page script or none: the browser falls back to the option that chooses nobody and
/// refuses to send it, and nothing but the current script asks for new options.
#[tokio::test]
async fn the_picker_chooses_nobody_and_only_the_page_script_refreshes_it() {
    let daemon = Daemon::start().await;
    daemon.room("duo", "Two", &["mailbox", "helper"]).await;
    daemon.room("solo", "One", &["helper"]).await;
    let web = logged_in(daemon.socket()).await;
    let nobody = r#"<option value="" disabled selected>비서를 골라</option><option value=""#;
    for (page, part) in [
        ("/chat", "/part/agents"),
        ("/room?id=duo", "/part/agents?room=duo"),
        ("/room?id=solo", "/part/agents?room=solo"),
    ] {
        let body = web.page(page).await;
        let (_, picker) = body.split_once(r#"<select id="agent""#).unwrap();
        let (attributes, options) = picker.split_once('>').unwrap();
        for wanted in [
            " required ",
            r#"autocomplete="off""#,
            r#"hx-trigger="nunchi-agents""#,
        ] {
            assert!(attributes.contains(wanted), "{page} {attributes}");
        }
        for options in [options, &web.page(part).await] {
            assert!(options.starts_with(nobody), "{page} {options}");
        }
        assert_eq!(body.matches(" selected").count(), 1, "{page}");
    }
    // The chat with one assistant has nothing to choose.
    let fixed = web.page("/chat?agent=helper").await;
    assert!(fixed.contains(r#"<input type="hidden" name="agent" value="helper">"#));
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
    // Sent, and no browser ever says it showed the answer.
    web.send(&issue(&web), "helper", "once").await;
    let tasks = web.page("/tasks").await;
    assert!(tasks.contains("data-unseen"), "{tasks}");
    let upto = upto(&tasks);

    // One made after the page was drawn is not covered by it.
    web.send(&issue(&web), "helper", "later").await;

    let csrf = &web.app.secrets.csrf;
    let wrong = forget(&web, &"0".repeat(64), upto).send().await.unwrap();
    assert_eq!(wrong.status(), 403);
    let done = forget(&web, csrf, upto).send().await.unwrap();
    assert_eq!(done.status(), 303);
    assert_eq!(
        done.headers()[header::LOCATION],
        format!("{}/tasks?forgot=1", web.app.secrets.base)
    );
    assert_eq!(daemon.tasks().await.len(), 2, "forgetting sends nothing");

    let again = web.send(&issue(&web), "helper", "once").await;
    assert!(again.headers().contains_key("hx-trigger"));
    let kept = web.send(&issue(&web), "helper", "later").await;
    assert!(kept.text().await.unwrap().contains("data-question"));
}

#[tokio::test]
async fn forgetting_keeps_a_send_that_was_on_its_way_when_the_page_was_drawn() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("d.sock");
    // Hangs up on every send, at once or, while held, when it is released.
    let (mut asked, release) = fake_daemon(&socket, None);
    let web = logged_in(socket).await;
    release.send(true).unwrap();
    web.send(&issue(&web), "helper", "lost").await;
    asked.recv().await.unwrap();

    release.send(false).unwrap();
    let form = issue(&web);
    let (_, tasks) = tokio::join!(web.send(&form, "helper", "flying"), async {
        asked.recv().await.unwrap();
        let tasks = web.page("/tasks").await;
        release.send(true).unwrap();
        tasks
    });

    // The page counted only the lost one, and the other has ended since.
    let done = forget(&web, &web.app.secrets.csrf, upto(&tasks));
    assert_eq!(
        done.send().await.unwrap().headers()[header::LOCATION],
        format!("{}/tasks?forgot=1", web.app.secrets.base)
    );
    let again = web.send(&issue(&web), "helper", "flying").await;
    assert!(again.text().await.unwrap().contains("data-question"));
    assert!(asked.try_recv().is_err(), "the same words were sent twice");
}

#[tokio::test]
async fn forgetting_needs_the_session_and_this_origin() {
    let daemon = Daemon::start().await;
    let web = logged_in(daemon.socket()).await;
    web.send(&issue(&web), "helper", "once").await;
    let tasks = web.page("/tasks").await;
    let bare = || bare_forget(&web, &web.app.secrets.csrf, upto(&tasks));
    let anonymous = bare().header(header::ORIGIN, &web.url);
    assert_eq!(anonymous.send().await.unwrap().status(), 401);
    let foreign = bare()
        .header(header::COOKIE, web.cookie())
        .header(header::ORIGIN, "http://evil.example");
    assert_eq!(foreign.send().await.unwrap().status(), 403);
    let again = web.send(&issue(&web), "helper", "once").await;
    assert!(again.text().await.unwrap().contains("data-question"));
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
