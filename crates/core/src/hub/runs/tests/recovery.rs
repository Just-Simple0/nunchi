use super::*;

const BAD_END: &str =
    "CREATE TABLE bad(id TEXT REFERENCES tasks(id) DEFERRABLE INITIALLY DEFERRED);
     CREATE TRIGGER bad_end AFTER UPDATE OF stop ON runs
     BEGIN INSERT INTO bad VALUES('missing'); END;";

async fn block_next(daemon: &Daemon) -> crate::model::RouteBlock {
    let hub = &daemon.hub;
    hub.ledger
        .disable_route("b", Transport::Local, "off")
        .unwrap();
    let routes = hub.routes().await.unwrap();
    routes.into_iter().find_map(|route| route.disabled).unwrap()
}

#[tokio::test]
async fn clearing_a_block_cannot_resume_a_run_whose_stop_rolled_back() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    let block = block_next(&daemon).await;
    let db = daemon.db();
    db.execute_batch(BAD_END).unwrap();
    let logs = Logs::start();
    answer(&sink, "answer");
    logs.commit_error().await;
    let route = daemon
        .hub
        .enable_route("b", block.changed_ms, block.confirm)
        .await
        .unwrap();
    assert!(route.disabled.is_none());
    db.execute_batch("DROP TRIGGER bad_end").unwrap();
    stopped_without_sending(daemon).await;
}

async fn stopped_without_sending(daemon: Daemon) {
    assert!(daemon.hub.ledger.due_runs().unwrap().is_empty());
    notify(&daemon.hub.changed);
    assert_eq!(daemon.ended("r").await, RunStop::Unknown);
    assert_eq!(daemon.run("r").await.step, 0);
    assert_eq!(daemon.count().await, 1);
    assert_eq!(daemon.stop_and_count_pending().await.1, 0);
}

#[tokio::test]
async fn a_rolled_back_step_never_restarts_even_if_a_later_stop_rolls_back() {
    for press_stop in [false, true] {
        let mut daemon = start().await;
        daemon.begin("r", ["a", "b"]).await;
        let (_, _, sink) = daemon.arrival().await;
        let db = daemon.db();
        db.execute_batch(BAD_END).unwrap();
        db.execute_batch(
            "CREATE TRIGGER bad_step AFTER INSERT ON tasks
             BEGIN INSERT INTO bad VALUES('missing'); END;",
        )
        .unwrap();
        let logs = Logs::start();
        answer(&sink, "answer");
        logs.commit_error().await;
        if press_stop {
            let id = daemon.run("r").await.id;
            let err = daemon.client.stop_run(&id).await.unwrap_err();
            assert!(err.is_outcome_unknown());
        }
        db.execute_batch("DROP TRIGGER bad_step; DROP TRIGGER bad_end")
            .unwrap();
        stopped_without_sending(daemon).await;
    }
}

#[tokio::test]
async fn a_rolled_back_stop_or_archive_still_blocks_a_late_reply() {
    for archive in [false, true] {
        let mut daemon = start().await;
        let first = daemon.begin("r", ["a", "b"]).await;
        let (_, _, sink) = daemon.arrival().await;
        let db = daemon.db();
        db.execute_batch(BAD_END).unwrap();
        let result = if archive {
            let change = RoomChange {
                room_id: "r".into(),
                archived: Some(true),
                ..Default::default()
            };
            daemon.client.change_room(change).await
        } else {
            daemon.client.stop_run(&daemon.run("r").await.id).await
        };
        assert!(result.unwrap_err().is_outcome_unknown());
        db.execute_batch("DROP TRIGGER bad_end").unwrap();
        answer(&sink, "late");
        let done = daemon.client.wait(&first.id, LIMIT).await.unwrap();
        assert_eq!(done.result.as_ref().map(|text| text.raw()), Some("late"));
        stopped_without_sending(daemon).await;
    }
}

#[tokio::test]
async fn the_last_step_cannot_be_reconsidered_after_a_failed_stop() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    for _ in 0..=3 {
        let (_, _, sink) = daemon.arrival().await;
        answer(&sink, "answer");
    }
    assert_eq!(daemon.ended("r").await, RunStop::Done);
    // Normally the last reply ends the run. Exercise hand_over's own limit check.
    let db = daemon.db();
    let logs = Logs::start();
    db.execute_batch(&format!(
        "BEGIN; UPDATE runs SET stop=NULL; {BAD_END} COMMIT;"
    ))
    .unwrap();
    notify(&daemon.hub.changed);
    logs.commit_error().await;
    db.execute_batch("DROP TRIGGER bad_end").unwrap();
    assert_eq!(daemon.ended("r").await, RunStop::Unknown);
    assert_eq!(daemon.count().await, 4);
    assert_eq!(daemon.stop_and_count_pending().await.1, 0);
}

#[tokio::test]
async fn a_stored_stop_keeps_the_exact_reason_after_a_commit_error() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    block_next(&daemon).await;
    let logs = Logs::start();
    daemon.fail_next_commit();
    answer(&sink, "answer");
    logs.commit_error().await;
    daemon.hub.ledger.idle().await;
    assert_eq!(daemon.run("r").await.stop, Some(RunStop::RouteOff));
    assert_eq!(daemon.stop_and_count_pending().await.1, 0);
}

#[tokio::test]
async fn a_stored_final_reply_wakes_the_relay_even_when_commit_reports_failure() {
    let mut daemon = start().await;
    let first = daemon.begin("r", ["mailbox", "a"]).await;
    let claim = Action::Claim(first.id.clone());
    let Outcome::Claimed { lease, .. } = daemon.client.inbox("mailbox", claim).await.unwrap()
    else {
        panic!("not claimed");
    };
    let reply = || Action::Reply {
        id: first.id.clone(),
        lease: Some(lease.clone()),
        answer: Answer {
            text: "answer".into(),
            is_final: true,
            idempotency_key: "k".into(),
        },
    };
    let changes = daemon.hub.changed.subscribe();
    daemon.fail_next_commit();
    let result = daemon.hub.inbox("mailbox".into(), reply()).await;
    assert!(matches!(result, Err(Error::Ledger(_))), "{result:?}");
    assert_eq!(
        daemon.hub.task(&first.id).await.unwrap().state,
        TaskState::Completed
    );
    assert!(changes.has_changed().unwrap(), "reply did not wake waiters");
    let (agent, next, _sink) = daemon.arrival().await;
    assert_eq!(agent, "a");
    assert_eq!(daemon.run("r").await.task.id, next.id);
    let replay = daemon.client.inbox("mailbox", reply()).await.unwrap();
    assert!(matches!(replay, Outcome::Replied { replayed: true, .. }));
    assert_eq!(daemon.count().await, 2);
    assert_eq!(daemon.stop_and_count_pending().await.1, 0);
}

#[tokio::test]
async fn a_stored_claim_wakes_waiters_even_when_commit_reports_failure() {
    let daemon = start().await;
    let task = daemon.client.ask("mailbox", "x").await.unwrap();
    let changes = daemon.hub.changed.subscribe();
    daemon.fail_next_commit();
    let claim = Action::Claim(task.id.clone());
    let result = daemon.client.inbox("mailbox", claim).await;
    assert!(matches!(result, Err(Error::Remote(text)) if text.raw().starts_with("ledger: ")));
    assert_eq!(
        daemon.hub.task(&task.id).await.unwrap().state,
        TaskState::Working
    );
    assert!(changes.has_changed().unwrap(), "claim did not wake waiters");
    daemon.stop().await;
}
