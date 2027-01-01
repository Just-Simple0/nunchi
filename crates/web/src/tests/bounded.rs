//! Reads stay within one daemon reply however much is stored.

use nunchi_core::model::{ApprovalOutcome, Task};
use nunchi_core::provider::ProviderEvent;

use super::harness::{Daemon, Web};

async fn logged_in() -> (Daemon, Web) {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    (daemon, web)
}

/// Each byte becomes six in the reply, so three of these cannot travel together.
fn oversized(daemon: &Daemon, task: &Task) {
    for n in 0..3 {
        let question = format!("big-{n}{}", "\u{1}".repeat(1 << 20));
        daemon.approval(task, &format!("big-{n}"), &question, "option");
    }
}

#[tokio::test]
async fn a_task_page_reads_only_its_own_approvals() {
    let (daemon, web) = logged_in().await;
    let task = daemon.ask("helper", "small").await;
    daemon.approval(&task, "mine", "question-mine", "option-mine");
    let other = daemon.ask("helper", "other").await;
    oversized(&daemon, &other);
    let body = web.page(&format!("/part/task?id={}", task.id)).await;
    assert!(body.contains("question-mine") && !body.contains("big-"));
    assert!(!body.contains("data-partial"));
}

#[tokio::test]
async fn approvals_too_long_for_one_reply_show_the_pending_and_newest_ones() {
    let (daemon, web) = logged_in().await;
    let task = daemon.ask("helper", "waiting").await;
    daemon.approval(&task, "waiting", "question-waiting", "option");
    let other = daemon.ask("helper", "other").await;
    oversized(&daemon, &other);
    for n in 0..3 {
        daemon.record(
            &other.id,
            ProviderEvent::ApprovalResolved {
                key: format!("big-{n}"),
                outcome: ApprovalOutcome::Answered,
            },
        );
    }
    let body = web.page("/part/approvals?all=true").await;
    assert!(body.contains("question-waiting"), "pending comes first");
    assert!(!body.contains("big-0"));
    assert!(body.contains("data-partial"));
}

#[tokio::test]
async fn a_pending_approval_stands_above_newer_answered_ones() {
    let (daemon, web) = logged_in().await;
    let task = daemon.ask("helper", "waiting").await;
    daemon.approval(&task, "waiting", "question-waiting", "option");
    daemon.approval(&task, "done", "question-done", "option");
    daemon.record(
        &task.id,
        ProviderEvent::ApprovalResolved {
            key: "done".into(),
            outcome: ApprovalOutcome::Answered,
        },
    );
    for path in [
        "/part/approvals?all=true",
        &format!("/part/task?id={}", task.id),
    ] {
        let body = web.page(path).await;
        let at = |text| body.find(text).unwrap();
        assert!(at("question-waiting") < at("question-done"), "{path}");
    }
    let nav = web.page("/part/nav?at=chat").await;
    assert!(nav.contains(r#"id="nav-agent-helper""#), "{nav}");
}

#[tokio::test]
async fn more_approvals_than_one_page_are_said_to_be_left_out() {
    let (daemon, web) = logged_in().await;
    let task = daemon.ask("helper", "many").await;
    let add = |n: u32| daemon.approval(&task, &format!("k{n}"), &format!("q-{n}."), "option");
    (0..200).for_each(add);
    for path in ["/part/approvals", &format!("/part/task?id={}", task.id)] {
        let body = web.page(path).await;
        assert!(body.contains("q-0.") && !body.contains("data-partial"));
    }
    let nav = web.page("/part/nav?at=chat").await;
    assert!(nav.contains(r#"<span class="count">200<span"#), "{nav}");

    add(200);
    for path in ["/part/approvals", &format!("/part/task?id={}", task.id)] {
        let body = web.page(path).await;
        assert!(body.contains("q-200.") && body.contains("data-partial"));
        assert_eq!(body.matches("<article").count(), 200, "{path}");
    }
    let nav = web.page("/part/nav?at=chat").await;
    assert!(nav.contains(r#"<span class="count">200+<span"#), "{nav}");
}

#[tokio::test]
async fn an_old_task_still_shows_its_own_history() {
    let (daemon, web) = logged_in().await;
    let old = daemon.ask("helper", "old").await;
    let newer = daemon.ask("helper", "newer").await;
    for n in 0..500 {
        daemon.record(
            &newer.id,
            ProviderEvent::Progress(format!("noise-{n}.").into()),
        );
    }
    let body = web.page(&format!("/part/task?id={}", old.id)).await;
    assert!(body.contains("맡김") && !body.contains("noise-"));
    assert!(!body.contains("data-partial"));
    // The newer task has one event more than the page reads, its first.
    let body = web.page(&format!("/part/task?id={}", newer.id)).await;
    assert!(body.contains("noise-499.") && body.contains("data-partial"));
}
