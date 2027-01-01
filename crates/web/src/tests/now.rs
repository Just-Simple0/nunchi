use nunchi_core::model::ApprovalKind;
use nunchi_core::provider::{ApprovalRequest, ProviderEvent};

use super::harness::{Daemon, HOSTILE, Web, unanswering};
use crate::Lang;

const PAGE: &str = "/tasks?filter=now";
const PART: &str = "/part/tasks?filter=now";

#[tokio::test]
async fn a_task_moving_to_waiting_appears_once_in_one_read() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("moving.sock");
    let reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    let _asked = unanswering(&socket, move |line| {
        let request: serde_json::Value = serde_json::from_str(line).unwrap();
        let body = &request["body"];
        let first = count.fetch_add(1, Ordering::SeqCst) == 0;
        // The only task is working at the first read and waiting at every later read.
        if body["op"] == "tasks" {
            let state = if first {
                "working"
            } else {
                "awaiting_approval"
            };
            let states = body["states"].as_array().unwrap();
            assert!(!states.iter().any(|s| s == state));
            return Some(
                "{\"v\":3,\"body\":{\"type\":\"tasks\",\"data\":{\"tasks\":[],\"next\":null}}}\n",
            );
        }
        Some(concat!(
            r#"{"v":3,"body":{"type":"task_overview","data":{"waiting":{"tasks":[],"more":false},"#,
            r#""open":{"tasks":[{"id":"one","agent":"a","preview":"test","state":"working","#,
            r#""last_event_ms":10,"progress":null,"inbound":false}],"more":false},"#,
            r#""finished":{"tasks":[],"more":false}}}}"#,
            "\n"
        ))
    });
    let web = Web::start(socket).await;
    web.log_in().await;
    let body = web.page(PART).await;
    assert_eq!(body.matches(r#"id="task-one""#).count(), 1);
    assert!(!body.contains("empty-next"));
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn only_navigation_defaults_to_now_and_empty_links_to_chat() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    let all = web.page("/tasks").await;
    let base = &web.app.secrets.base;
    assert!(all.contains(&format!(r#"id="nav-tasks" href="{base}{PAGE}""#)));
    assert!(all.contains(r#"/tasks?filter=all" aria-current="page""#));
    let empty = web.page(PART).await;
    assert!(empty.contains(&format!(r#"id="empty-next" href="{base}/chat""#)));
    assert!(!empty.contains("<section"));
}

#[tokio::test]
async fn overview_groups_all_six_states_and_limits_recent_results() {
    let daemon = Daemon::start().await;
    let web = Web::with_language(daemon.socket(), Some(Lang::En), None).await;
    web.log_in().await;
    for n in 0..11 {
        let done = daemon.ask("helper", &format!("done-{n}.")).await;
        daemon.record(&done.id, ProviderEvent::Reply("ok".into()));
    }
    daemon.lost_task("lost").await;
    let choice = daemon.ask("helper", "choose").await;
    daemon.record(
        &choice.id,
        ProviderEvent::Approval(ApprovalRequest {
            key: "choice".into(),
            kind: ApprovalKind::Choice,
            question: "which".into(),
            options: vec!["a".into()],
        }),
    );
    let card = daemon.ask("helper", "confirm").await;
    daemon.approval(&card, "card", "question", "option");
    daemon.ask("mailbox", "queued").await;
    let delivered = daemon.ask("helper", "received").await;
    daemon.record(&delivered.id, ProviderEvent::Delivered);
    let body = web.page(PART).await;
    let (_, sections) = body.split_once("Needs attention").unwrap();
    let (waiting, sections) = sections.split_once("In progress").unwrap();
    let (open, finished) = sections.split_once("Recently finished").unwrap();
    assert!(waiting.contains("choose") && waiting.contains("confirm"));
    assert_eq!(waiting.matches("Respond in").count(), 2);
    assert!(open.contains("queued") && open.contains("received"));
    assert!(open.contains("Waiting for the assistant"));
    assert!(open.contains("Delivered. No progress"));
    assert_eq!(open.matches("until it finishes").count(), 1);
    assert_eq!(finished.matches("id=\"task-").count(), 10);
    assert!(finished.contains("lost") && finished.contains("Check what was done"));
    assert!(finished.contains("done-2.") && !finished.contains("done-1."));
    assert!(finished.contains("filter=completed") && finished.contains("filter=failed"));
}

#[tokio::test]
async fn progress_is_escaped_and_approval_content_never_reaches_now() {
    let daemon = Daemon::start().await;
    let task = daemon.ask("helper", "check").await;
    daemon.record(&task.id, ProviderEvent::Progress("earlier".into()));
    daemon.record(
        &task.id,
        ProviderEvent::Progress(format!("안 했어 {HOSTILE}").into()),
    );
    daemon.approval(&task, "private-key", "private-question", "private-option");
    for lang in [Lang::Ko, Lang::En] {
        let web = Web::with_language(daemon.socket(), Some(lang), None).await;
        web.log_in().await;
        for path in [PAGE, PART] {
            let body = web.page(path).await;
            assert!(!body.contains("private-"), "approval leaked on {path}");
            assert!(body.contains(&format!("/task?id={}", task.id)));
            assert!(body.contains("안 했어 &lt;script&gt;alert(1)"));
            assert!(!body.contains("<script>alert") && !body.contains("<img src=x"));
            assert!(!body.contains("earlier"));
            assert!(body.contains("data-elapsed="));
        }
        assert_eq!(web.page(PART).await, web.page(PART).await);
    }
}

#[tokio::test]
async fn a_daemon_without_task_overview_is_outdated_not_quiet() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("old.sock");
    let _asked = unanswering(&socket, |line| {
        Some(if line.contains("\"task_overview\"") {
            "{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"malformed request: unknown variant `task_overview`\"}}\n"
        } else {
            "{\"v\":3,\"body\":{\"type\":\"tasks\",\"data\":{\"tasks\":[],\"next\":null}}}\n"
        })
    });
    let web = Web::start(socket).await;
    web.log_in().await;
    assert!(web.page(PART).await.contains("데몬이 이전 버전"));
    assert!(
        web.page("/part/tasks")
            .await
            .contains("아직 맡긴 작업이 없어")
    );
}
