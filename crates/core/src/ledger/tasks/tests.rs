use std::path::Path;

use super::*;
use crate::inbox::{Action, Policy};
use crate::model::Transport;
use crate::provider::ProviderEvent;

fn ledger() -> Ledger {
    Ledger::open(Path::new(":memory:")).unwrap()
}

fn query(limit: u32) -> TaskQuery {
    TaskQuery {
        limit,
        ..Default::default()
    }
}

fn ids(page: &TaskPage) -> Vec<&str> {
    page.tasks.iter().map(|task| task.id.as_str()).collect()
}

#[test]
fn activity_pages_follow_end_time_not_creation_or_late_events() {
    let ledger = ledger();
    let old = ledger.create_task("a", "old").unwrap();
    let new = ledger.create_task("a", "new").unwrap();
    let conn = ledger.lock();
    Ledger::append(&conn, new.clone(), &ProviderEvent::Failed("x".into()), 20).unwrap();
    let done = Ledger::append(&conn, old.clone(), &ProviderEvent::Reply("ok".into()), 30).unwrap();
    Ledger::append(&conn, done, &ProviderEvent::Progress("late".into()), 40).unwrap();
    drop(conn);

    let mut wanted = query(1);
    wanted.with_progress = true;
    wanted.states = vec![TaskState::Completed, TaskState::Failed];
    let first = ledger.tasks(&wanted).unwrap();
    assert_eq!(ids(&first), [&old.id]);
    assert_eq!(first.tasks[0].updated_ms, 30);
    assert_eq!(first.tasks[0].activity.as_ref().unwrap().last_event_ms, 40);
    wanted.before = first.next;
    assert_eq!(ids(&ledger.tasks(&wanted).unwrap()), [&new.id]);
}

#[test]
fn activity_is_opt_in_and_only_the_latest_progress_is_excerpted() {
    let ledger = ledger();
    let task = ledger.create_task("a", "work").unwrap();
    let conn = ledger.lock();
    let progress = ProviderEvent::Progress("first".into());
    let task = Ledger::append(&conn, task, &progress, 10).unwrap();
    let progress = ProviderEvent::Progress("가".repeat(300));
    let task = Ledger::append(&conn, task, &progress, 20).unwrap();
    Ledger::append(&conn, task, &ProviderEvent::Delivered, 30).unwrap();
    drop(conn);
    let mut wanted = query(1);
    let request = serde_json::to_value(crate::ipc::Request::Tasks(wanted.clone())).unwrap();
    assert!(request.get("with_progress").is_none());
    let reply = serde_json::to_value(ledger.tasks(&wanted).unwrap()).unwrap();
    assert!(reply["tasks"][0].get("activity").is_none());

    wanted.with_progress = true;
    let page = ledger.tasks(&wanted).unwrap();
    let activity = page.tasks[0].activity.as_ref().unwrap();
    assert_eq!(activity.last_event_ms, 30);
    let latest = activity.progress.as_ref().unwrap();
    assert_eq!(latest.ts_ms, 20);
    assert_eq!(latest.text, "가".repeat(200));
}

#[test]
fn pages_newest_first_without_gaps_or_repeats() {
    let ledger = ledger();
    let made: Vec<String> = (0..5)
        .map(|n| ledger.create_task("a", &format!("task {n}")).unwrap().id)
        .collect();
    let first = ledger.tasks(&query(2)).unwrap();
    assert_eq!(ids(&first), [&made[4], &made[3]]);
    // A task created between pages must not shift the next one.
    ledger.create_task("a", "later").unwrap();
    let mut next = query(2);
    next.before = first.next.clone();
    let second = ledger.tasks(&next).unwrap();
    assert_eq!(ids(&second), [&made[2], &made[1]]);
    next.before = second.next.clone();
    let last = ledger.tasks(&next).unwrap();
    assert_eq!(ids(&last), [&made[0]]);
    assert_eq!(last.next, None);
    next.before = Some("no such task".into());
    assert!(ledger.tasks(&next).unwrap().tasks.is_empty());
}

#[test]
fn filters_by_agent_and_states() {
    let ledger = ledger();
    let open = ledger.create_task("a", "open").unwrap();
    let done = ledger.create_task("a", "done").unwrap();
    let failed = ledger.create_task("b", "failed").unwrap();
    ledger
        .record(&done.id, &ProviderEvent::Reply("ok".into()))
        .unwrap();
    ledger
        .record(&failed.id, &ProviderEvent::Failed("no".into()))
        .unwrap();
    let mut wanted = query(10);
    wanted.states = vec![TaskState::Completed, TaskState::Failed];
    assert_eq!(ids(&ledger.tasks(&wanted).unwrap()), [&failed.id, &done.id]);
    wanted.agent = Some("a".into());
    assert_eq!(ids(&ledger.tasks(&wanted).unwrap()), [&done.id]);
    wanted.states.clear();
    assert_eq!(ids(&ledger.tasks(&wanted).unwrap()), [&done.id, &open.id]);
}

#[test]
fn rows_are_small_and_the_page_is_bounded() {
    let ledger = ledger();
    let long = "가".repeat(100_000);
    for _ in 0..MAX_PAGE + 1 {
        ledger.create_task("a", &long).unwrap();
    }
    let page = ledger.tasks(&query(u32::MAX)).unwrap();
    assert_eq!(page.tasks.len(), MAX_PAGE as usize);
    assert!(page.next.is_some());
    assert_eq!(
        page.tasks[0].preview.chars().count(),
        PREVIEW_CHARS as usize
    );
    assert!(serde_json::to_vec(&page).unwrap().len() < crate::MAX_REPLY_BYTES / 16);
    assert_eq!(ledger.tasks(&query(0)).unwrap().tasks.len(), 1);
}

#[test]
fn only_a_claimed_failure_may_have_been_handled() {
    let ledger = ledger();
    let policy = Policy {
        expire_secs: 3600,
        lease_secs: 600,
        max_claims: 3,
        max_reply_bytes: 1024,
        max_task_chars: None,
    };
    let claimed = ledger
        .submit("a", (Transport::Official, Some(policy)), "claimed")
        .unwrap();
    let unclaimed = ledger
        .submit("a", (Transport::Official, Some(policy)), "unclaimed")
        .unwrap();
    ledger
        .inbox("a", policy, Action::Claim(claimed.id.clone()))
        .unwrap();
    for task in [&claimed, &unclaimed] {
        ledger
            .record(&task.id, &ProviderEvent::Failed("gone".into()))
            .unwrap();
    }
    let page = ledger.tasks(&query(10)).unwrap();
    assert_eq!(
        page.tasks
            .iter()
            .map(|task| (task.id.as_str(), task.maybe_handled))
            .collect::<Vec<_>>(),
        [(unclaimed.id.as_str(), false), (claimed.id.as_str(), true)]
    );
}
