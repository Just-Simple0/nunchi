use std::path::Path;

use nunchi_core::model::{Task, TaskState};
use nunchi_core::provider::ProviderEvent;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use super::harness::{Daemon, HOSTILE, Web, answering, outlast, unanswering};
use crate::Lang;
use crate::views::query_value;

async fn logged_in() -> (Daemon, Web) {
    logged_in_with(Lang::Ko).await
}

async fn logged_in_with(lang: Lang) -> (Daemon, Web) {
    let daemon = Daemon::start().await;
    let web = Web::with_language(daemon.socket(), Some(lang), None).await;
    web.log_in().await;
    (daemon, web)
}

#[tokio::test]
async fn agent_and_user_text_is_only_ever_text() {
    for lang in [Lang::Ko, Lang::En] {
        only_ever_text(lang).await;
    }
}

/// Appended to a word of its own for each place, so that no place passes on another's text.
const HIDDEN: &str = "\u{202e}\u{2066}\u{200b}\u{2028}end";

/// A selector or tags where ordinary text has them, and the same ones where it does not.
const SELECTED: &str =
    "❤\u{fe0e} 漢\u{e0100} ᠠ\u{180b} 🏴\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}";
const ASTRAY: &str = "a\u{fe0e}가\u{e0100}b\u{180b}c\u{e0067}";

async fn only_ever_text(lang: Lang) {
    let (daemon, web) = logged_in_with(lang).await;
    let answered = daemon.ask("helper", HOSTILE).await;
    daemon.record(&answered.id, ProviderEvent::Progress(HOSTILE.into()));
    daemon.record(&answered.id, ProviderEvent::Reply(HOSTILE.into()));
    let failed = daemon.ask(HOSTILE, HOSTILE).await;
    // Marked, so the recorded reason is told apart from the same text in the prompt.
    daemon.record(
        &failed.id,
        ProviderEvent::Failed(format!("reason {HOSTILE}").into()),
    );
    let waiting = daemon.ask(HOSTILE, HOSTILE).await;
    daemon.approval(&waiting, HOSTILE, HOSTILE, HOSTILE);
    // One of each place an assistant's text can be shown, with characters that cannot be seen.
    let hidden = |word: &str| format!("{word}{HIDDEN}");
    let working = daemon.ask("helper", &hidden("working")).await;
    daemon.record(
        &working.id,
        ProviderEvent::Progress(hidden("progress").into()),
    );
    let replied = daemon.ask("helper", &hidden("prompt")).await;
    daemon.record(&replied.id, ProviderEvent::Reply(hidden("reply").into()));
    let lost = daemon.ask("helper", &hidden("lost")).await;
    daemon.record(&lost.id, ProviderEvent::Failed(hidden("failure").into()));
    let asking = daemon.ask("helper", &hidden("asking")).await;
    daemon.approval(&asking, "hidden", &hidden("question"), &hidden("option"));
    let selected = daemon.ask("helper", "selectors").await;
    let reply = format!("{SELECTED} {ASTRAY}");
    daemon.record(&selected.id, ProviderEvent::Reply(reply.into()));
    // The daemon refuses a hostile id here, but keeps any reason text.
    let reason = format!(
        r#"<script>alert(1)</script>"'><img src=x>{}"#,
        hidden("route")
    );
    daemon
        .client()
        .disable_route("helper", &reason)
        .await
        .unwrap();

    let hostile = query_value(HOSTILE);
    let mut paths = vec![
        "/chat".to_owned(),
        "/part/chat".to_owned(),
        format!("/chat?agent={hostile}"),
        format!("/part/chat?agent={hostile}"),
        format!("/part/nav?at=agent&agent={hostile}"),
        "/part/agents".to_owned(),
        "/tasks".to_owned(),
        format!("/tasks?filter={hostile}&before={hostile}"),
        "/part/tasks".to_owned(),
        "/approvals".to_owned(),
        "/part/approvals?all=true".to_owned(),
        format!("/search?q={hostile}"),
        format!("/task?id={hostile}"),
    ];
    let failed_detail = format!("/part/task?id={}", failed.id);
    let detail = |task: &Task| format!("/part/task?id={}", task.id);
    // Where each word has to be, written out.
    let shows_hidden: [(String, &[&str]); 9] = [
        (
            "/part/chat".into(),
            &["progress", "reply", "failure", "working", "route"],
        ),
        ("/part/tasks".into(), &["working", "prompt"]),
        ("/part/tasks?filter=now".into(), &["working", "progress"]),
        ("/part/approvals?all=true".into(), &["question", "option"]),
        ("/part/search?q=reply".into(), &["reply"]),
        (detail(&working), &["working", "progress"]),
        (detail(&replied), &["prompt", "reply"]),
        (detail(&lost), &["failure"]),
        (detail(&asking), &["question", "option"]),
    ];
    paths.extend(shows_hidden.iter().map(|(path, _)| path.clone()));
    for task in [&answered, &failed, &waiting] {
        paths.push(format!("/task?id={}", task.id));
        paths.push(format!("/part/task?id={}", task.id));
    }
    let mut bodies = Vec::new();
    for path in &paths {
        bodies.push((path.clone(), web.page(path).await));
    }
    let form = web.form().await;
    let refused = web.send(&form, &format!("no {HOSTILE}"), "x").await;
    bodies.push(("send".into(), refused.text().await.unwrap()));
    for (path, body) in &bodies {
        for raw in [
            "<script>alert",
            "<img src=x",
            "<div hx-get=\"/evil",
            "\"'><",
        ] {
            assert!(!body.contains(raw), "{path} has {raw}");
        }
        assert!(
            !body.contains(['\u{202e}', '\u{2066}', '\u{200b}', '\u{2028}']),
            "{path} has a hidden character"
        );
    }
    for (path, words) in &shows_hidden {
        let body = &bodies.iter().find(|(p, _)| p == path).unwrap().1;
        for word in *words {
            let shown = format!(r"{word}\u{{202e}}\u{{2066}}\u{{200b}}\u{{2028}}end");
            assert!(body.contains(&shown), "{path} lacks {word}");
        }
    }
    let shown = format!(r"{SELECTED} a\u{{fe0e}}가\u{{e0100}}b\u{{180b}}c\u{{e0067}}");
    let body = web.page(&detail(&selected)).await;
    assert!(body.contains(&shown), "{body}");
    // The text is there, escaped, so the checks above are not passing on empty pages.
    for path in [
        "/part/chat",
        "/part/tasks",
        "/part/approvals?all=true",
        "send",
    ] {
        let body = &bodies.iter().find(|(p, _)| p == path).unwrap().1;
        assert!(body.contains("&lt;script&gt;alert(1)"), "{path}");
    }
    let body = &bodies.iter().find(|(p, _)| *p == failed_detail).unwrap().1;
    assert!(body.contains("reason &lt;script&gt;alert(1)"), "{body}");
}

#[tokio::test]
async fn approval_content_stays_on_the_approvals_page_and_its_task() {
    for (lang, nothing_found) in [(Lang::Ko, "결과 0개"), (Lang::En, "0 results")] {
        approval_content_stays(lang, nothing_found).await;
    }
}

async fn approval_content_stays(lang: Lang, nothing_found: &str) {
    let (daemon, web) = logged_in_with(lang).await;
    let task = daemon.ask("helper", "buy it").await;
    daemon.approval(&task, "key-1", "code 482913 please", "option-771");
    for path in ["/approvals".to_owned(), format!("/task?id={}", task.id)] {
        let body = web.page(&path).await;
        assert!(
            body.contains("482913") && body.contains("option-771"),
            "{path}"
        );
        // A task's own page does not link to itself from its request.
        let approvals = web.page("/approvals").await;
        assert!(approvals.contains("id=\"approval-task-"));
        let detail = web.page(&format!("/task?id={}", task.id)).await;
        assert!(!detail.contains("approval-task-"));
        // Nothing on the page answers.
        assert!(
            !body.contains("<form") && !body.contains("<button"),
            "{path}"
        );
    }
    for path in [
        "/chat",
        "/chat?agent=helper",
        "/tasks",
        "/search?q=482913",
        "/search?q=key-1",
    ] {
        let body = web.page(path).await;
        assert!(!body.contains("code 482913 please"), "{path}");
        assert!(!body.contains("option-771"), "{path}");
    }
    assert!(web.page("/search?q=482913").await.contains(nothing_found));
}

#[tokio::test]
async fn shows_route_blocks_slow_agents_and_possibly_handled_failures() {
    let (daemon, web) = logged_in().await;
    let lost = daemon.lost_task("call the shop").await;
    assert_eq!(lost.state, TaskState::Failed);
    assert!(lost.maybe_handled);
    daemon
        .client()
        .disable_route("helper", "account warning")
        .await
        .unwrap();
    let mailbox = web.page("/chat?agent=mailbox").await;
    assert!(mailbox.contains("답이\u{a0}늦을\u{a0}수\u{a0}있어"));
    for path in [
        "/part/chat".to_owned(),
        "/part/tasks".to_owned(),
        format!("/part/task?id={}", lost.id),
    ] {
        let body = web.page(&path).await;
        assert!(
            body.contains("했을\u{a0}수\u{a0}있어") || body.contains("처리 여부 확인"),
            "{path}"
        );
    }
    let helper = web.page("/chat?agent=helper").await;
    assert!(helper.contains("account warning") && helper.contains("경로가 꺼졌어"));
    assert!(helper.contains("nunchi route enable helper"));
    // The transport is named for people, not by its setting value.
    assert!(helper.contains("비공개 경로") && !helper.contains("(private"));
}

#[tokio::test]
async fn filters_tasks_by_state() {
    let (daemon, web) = logged_in().await;
    daemon.ask("helper", "still-open").await;
    let done = daemon.ask("helper", "all-done").await;
    daemon.record(&done.id, ProviderEvent::Reply("ok".into()));
    let completed = web.page("/part/tasks?filter=completed").await;
    assert!(completed.contains("all-done") && !completed.contains("still-open"));
}

#[tokio::test]
async fn a_reply_over_the_ipc_limit_shows_fewer_messages() {
    let (daemon, web) = logged_in().await;
    let task = daemon.ask("helper", "big").await;
    // Each byte becomes six in the reply, so three of these cannot travel together.
    for n in 0..3 {
        daemon.record(
            &task.id,
            ProviderEvent::Progress(format!("part-{n}{}", "\u{1}".repeat(1 << 20)).into()),
        );
    }
    let chat = web.page("/part/chat").await;
    assert!(chat.contains("part-2") && !chat.contains("part-0"));
}

#[tokio::test]
async fn a_search_that_failed_recovers_by_itself() {
    let (mut daemon, web) = logged_in().await;
    daemon.ask("helper", "find-me").await;
    daemon.stop().await;
    let page = web.page("/search?q=find-me").await;
    // The results region itself is polled; the navigation is polled anyway.
    assert!(page.contains(r#"<div id="live" data-poll"#));
    assert!(page.contains("/part/search?q=find-me"));
    assert!(!page.contains("data-read"));
    assert_eq!(
        web.get("/part/search?q=find-me")
            .send()
            .await
            .unwrap()
            .status(),
        503
    );
    daemon.restart().await;
    let found = web.page("/part/search?q=find-me").await;
    assert!(found.contains("result-task-"));
}

#[tokio::test]
async fn an_unknown_task_is_not_found_rather_than_unreadable() {
    let (daemon, web) = logged_in().await;
    daemon.ask("helper", "one").await;
    let page = web.page("/task?id=no-such-task").await;
    assert!(page.contains(r#"id="empty-next""#) && page.contains("/tasks"));
    assert!(!page.contains("/part/task?id="), "nothing to poll for");
    assert!(!page.contains("class=\"recorded\""), "not a read error");
}

#[tokio::test]
async fn only_a_daemon_that_is_off_is_called_off() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("sour.sock");
    answering(
        &socket,
        "{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"boom\"}}\n",
    );
    let web = Web::start(socket.clone()).await;
    web.log_in().await;
    // 503 is what the page script reads as "off".
    let agents = web.get("/part/agents").send().await.unwrap();
    assert_eq!(agents.status(), 204);
    assert_eq!(agents.headers()["nunchi-unread"], "true");
    let chat = web.get("/part/chat").send().await.unwrap();
    assert_eq!(chat.status(), 200);
    assert_eq!(chat.headers()["nunchi-unread"], "true");
    let nav = web.get("/part/nav?at=chat").send().await.unwrap();
    assert_eq!(nav.headers()["nunchi-unread"], "true");
    // An error the daemon reports, or a connection it drops, is not another build of it.
    assert!(!web.page("/part/chat").await.contains("nunchi web"));
    let dropped = home.path().join("dropped.sock");
    answering(&dropped, "");
    let cut = Web::start(dropped).await;
    cut.log_in().await;
    assert!(!cut.page("/part/chat").await.contains("nunchi web"));
    // Nothing on a page drawn from a failed read counts as read.
    for path in [
        "/chat",
        "/tasks",
        "/approvals",
        "/search?q=x",
        "/task?id=some-task",
    ] {
        let page = web.page(path).await;
        assert!(!page.contains("data-read"), "{path}");
    }
    // A read that failed is not a missing task.
    let task = web.page("/task?id=some-task").await;
    assert!(task.contains(r#"class="recorded""#) && !task.contains(r#"id="empty-next""#));

    std::fs::remove_file(&socket).unwrap();
    assert_eq!(web.get("/part/agents").send().await.unwrap().status(), 503);
}

#[tokio::test]
async fn a_read_that_worked_is_not_marked_unread() {
    let (_daemon, web) = logged_in().await;
    for path in ["/part/chat", "/part/agents"] {
        let response = web.get(path).send().await.unwrap();
        assert!(!response.headers().contains_key("nunchi-unread"), "{path}");
    }
}

#[tokio::test]
async fn recorded_text_is_shown_exactly_as_written() {
    let (daemon, web) = logged_in().await;
    // The dashboard joins these words in its own sentences, never in an agent's.
    let reason = "안 했어, 다시 할 수 있어";
    let task = daemon.ask("helper", "x").await;
    daemon.record(&task.id, ProviderEvent::Failed(reason.into()));
    for path in [
        "/part/chat".to_owned(),
        format!("/part/task?id={}", task.id),
    ] {
        assert!(web.page(&path).await.contains(reason), "{path}");
    }
}

#[tokio::test]
async fn a_daemon_that_never_answers_is_reported_as_such() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("silent.sock");
    let mut asked = unanswering(&socket, |_| None);
    let web = Web::start(socket).await;
    web.log_in().await;
    for path in ["/part/chat", "/part/agents", "/chat"] {
        let response = outlast(&mut asked, web.get(path).send()).await.unwrap();
        assert_eq!(response.status(), 504, "{path}");
    }
    let page = outlast(&mut asked, web.get("/chat").send()).await.unwrap();
    let page = page.text().await.unwrap();
    // No form id is spent on a page that was never shown.
    assert_eq!(web.app.forms.lock().unwrap().issued(), 0);
    // A page that could not be drawn asks again by itself; a region gets only a notice.
    assert!(page.contains("<main>") && page.contains(r#"http-equiv="refresh""#));
    let part = outlast(&mut asked, web.get("/part/chat").send())
        .await
        .unwrap();
    let part = part.text().await.unwrap();
    assert!(part.contains(r#"role="alert""#) && !part.contains("<html"));
    assert_warns_of_a_restart(&part);
}

#[tokio::test]
async fn no_form_id_is_spent_when_only_the_navigation_goes_unanswered() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("half.sock");
    // Everything the page body reads is answered; the approvals count, read last, never is.
    let mut asked = unanswering(&socket, |request| {
        let reply = "{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"x\"}}\n";
        (!request.contains("approvals")).then_some(reply)
    });
    let web = Web::start(socket).await;
    web.log_in().await;
    let page = outlast(&mut asked, web.get("/chat").send()).await.unwrap();
    assert_eq!(page.status(), 504);
    assert_eq!(web.app.forms.lock().unwrap().issued(), 0);
}

#[tokio::test]
async fn another_build_of_the_daemon_is_named_with_what_to_do() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("other.sock");
    answering(
        &socket,
        "{\"v\":99,\"body\":{\"type\":\"error\",\"data\":\"x\"}}\n",
    );
    let web = Web::start(socket).await;
    web.log_in().await;
    let body = web.page("/part/chat").await;
    assert!(body.contains("nunchi web") && body.contains("nunchi daemon"));
    assert_warns_of_a_restart(&body);
}

fn assert_warns_of_a_restart(body: &str) {
    let risk = body.split_once(r#"<p class="restart-risk">"#);
    assert!(
        risk.is_some_and(|(_, rest)| rest.contains("끊길")),
        "{body}"
    );
}

#[tokio::test]
async fn says_when_the_daemon_is_gone_and_recovers() {
    let (mut daemon, web) = logged_in().await;
    daemon.stop().await;
    // Nothing can be picked or sent while there is nobody to send it to.
    for path in ["/chat", "/chat?agent=helper"] {
        let body = web.page(path).await;
        assert!(
            body.contains(r#"<button type="submit" disabled data-offline"#),
            "{path}"
        );
    }
    assert!(
        web.page("/chat")
            .await
            .contains(r#"<option value="" disabled selected>"#)
    );
    assert!(web.page("/chat").await.contains("데몬이 꺼져 있어"));
    // The navigation only notes that the list is missing; the body explains.
    let nav = web.page("/part/nav?at=chat").await;
    assert!(nav.contains(r#"class="nav-note""#) && !nav.contains("notice"));
    for path in [
        "/part/chat",
        "/part/tasks",
        "/part/approvals",
        "/part/agents",
    ] {
        // 503 makes the page keep what it already shows, and the body replaces a notice.
        let response = web.get(path).send().await.unwrap();
        assert_eq!(response.status(), 503, "{path}");
        if path != "/part/agents" {
            let body = response.text().await.unwrap();
            assert!(body.contains("data-daemon-off"), "{path}");
        }
    }
    let nav = web.get("/part/nav?at=chat").send().await.unwrap();
    assert_eq!(nav.headers()["nunchi-unread"], "off");
    daemon.restart().await;
    assert_eq!(web.get("/part/chat").send().await.unwrap().status(), 200);
    let body = web.page("/chat").await;
    assert!(body.contains(r#"<button type="submit">"#));
}

/// A daemon from before the task list and the newer query fields: it answers what it knows
/// and refuses the rest the way the real one does.
async fn old_daemon(socket: &Path, unknown_request: String, unknown_field: String, task: String) {
    let listener = UnixListener::bind(socket).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            BufReader::new(read).read_line(&mut line).await.unwrap();
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            let asked = &request["body"];
            let body = match asked["op"].as_str().unwrap() {
                "tasks" => unknown_request.clone(),
                "status" => task.clone(),
                "approvals" if !asked["task_id"].is_null() || !asked["limit"].is_null() => {
                    unknown_field.clone()
                }
                "history" if !asked["task_id"].is_null() => unknown_field.clone(),
                op => serde_json::json!({"type": op, "data": []}).to_string(),
            };
            let reply = format!("{{\"v\":{},\"body\":{body}}}\n", request["v"]);
            write.write_all(reply.as_bytes()).await.unwrap();
        }
    });
}

/// What the real daemon answers to `request`, taken as the reply's body.
async fn real_answer(daemon: &Daemon, request: &str) -> String {
    let mut stream = UnixStream::connect(daemon.socket()).await.unwrap();
    let line = format!(
        "{{\"v\":{},\"body\":{request}}}\n",
        nunchi_core::ipc::PROTOCOL_VERSION
    );
    stream.write_all(line.as_bytes()).await.unwrap();
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).await.unwrap();
    let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
    reply["body"].to_string()
}

#[tokio::test]
async fn only_the_inbox_and_task_ask_for_approval_details() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("previous.sock");
    let daemon = Daemon::start().await;
    let task = real_answer(
        &daemon,
        r#"{"op":"ask","agent":"helper","prompt":"before"}"#,
    )
    .await;
    let (send, mut seen) = tokio::sync::mpsc::unbounded_channel();
    super::harness::responding(&socket, move |line| {
        let request: serde_json::Value = serde_json::from_str(line).unwrap();
        let body = &request["body"];
        let op = body["op"].as_str().unwrap();
        let response = match op {
            "approvals" | "history" => {
                send.send(body["include_details"].clone()).unwrap();
                r#"{"type":"error","data":"malformed request: unknown field `include_details`, expected one of `all`, `task_id`, `limit`"}"#.to_owned()
            }
            "status" => task.clone(),
            "rooms" => r#"{"type":"rooms","data":{"rooms":[]}}"#.to_owned(),
            _ => serde_json::json!({"type": op, "data": []}).to_string(),
        };
        Some(format!("{{\"v\":3,\"body\":{response}}}\n"))
    });
    let web = Web::start(socket).await;
    web.log_in().await;
    for (path, details) in [
        ("/part/nav?at=chat", false),
        ("/part/chat", false),
        ("/part/search?q=private", false),
        ("/part/approvals", true),
        ("/part/task?id=any", true),
    ] {
        let page = web.page(path).await;
        assert_eq!(seen.try_recv().unwrap(), details, "{path}");
        if details {
            assert!(page.contains("데몬이 이전 버전"), "{path}");
            assert!(!page.contains("class=\"approval\""));
        }
    }
}

#[tokio::test]
async fn an_older_daemon_is_reported_not_crashed_on() {
    let daemon = Daemon::start().await;
    let unknown_request = real_answer(&daemon, r#"{"op":"from_the_future"}"#).await;
    let unknown_field = real_answer(
        &daemon,
        r#"{"op":"approvals","all":true,"from_the_future":1}"#,
    )
    .await;
    let task = real_answer(
        &daemon,
        r#"{"op":"ask","agent":"helper","prompt":"before the update"}"#,
    )
    .await;

    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("old.sock");
    old_daemon(&socket, unknown_request, unknown_field, task).await;
    let web = Web::start(socket).await;
    web.log_in().await;
    for path in [
        "/tasks",
        "/chat",
        "/task?id=any",
        "/approvals",
        "/approvals?all=true",
    ] {
        let page = web.page(path).await;
        assert!(page.contains("데몬이 이전 버전"), "{path}");
        assert!(!page.contains("승인 요청이 없"), "{path}");
        assert_warns_of_a_restart(&page);
    }
    // A missing badge would read as nothing waiting.
    let nav = web.page("/part/nav?at=chat").await;
    assert!(nav.contains(r#"<span class="count">?<span"#), "{nav}");
}
