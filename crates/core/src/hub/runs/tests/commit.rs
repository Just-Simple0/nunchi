use super::*;

async fn first_reply(daemon: &mut Daemon, receiver: &str) -> EventSink {
    daemon.begin("r", ["a", receiver]).await;
    daemon.arrival().await.2
}

async fn uncertain_step(daemon: &mut Daemon, receiver: &str) {
    let sink = first_reply(daemon, receiver).await;
    let logs = Logs::start();
    daemon
        .hub
        .ledger
        .report_commit_failure
        .store(true, Ordering::SeqCst);
    answer(&sink, "answer");
    timeout(LIMIT, logs.wait_for("ledger commit outcome unknown:"))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_stored_inbox_step_stays_open_and_its_answer_goes_on_once() {
    let mut daemon = start().await;
    uncertain_step(&mut daemon, "mailbox").await;
    // Let the loop finish settling any losses from the hand-over.
    daemon.complete_another_run().await;
    let run = daemon.run("r").await;
    assert_eq!((run.step, run.stop), (1, None));
    let claim = Action::Claim(run.task.id.clone());
    let Outcome::Claimed { lease, .. } = daemon.client.inbox("mailbox", claim).await.unwrap()
    else {
        panic!("not claimed");
    };
    let reply = Action::Reply {
        id: run.task.id,
        lease: Some(lease),
        answer: Answer {
            text: "reply".into(),
            is_final: true,
            idempotency_key: "k".into(),
        },
    };
    daemon.client.inbox("mailbox", reply).await.unwrap();
    let (agent, next, _sink) = daemon.arrival().await;
    let run = daemon.run("r").await;
    assert_eq!((agent.as_str(), run.step, run.task.id), ("a", 2, next.id));
    assert_eq!(daemon.count().await, 3 + 4);
    daemon.stop().await;
}

#[tokio::test]
async fn a_stored_push_submission_never_reaches_the_adapter_after_commit_error() {
    let daemon = start().await;
    daemon
        .hub
        .ledger
        .report_commit_failure
        .store(true, Ordering::SeqCst);
    let result = daemon.hub.submit("b", "plain").await;
    assert!(matches!(result, Err(Error::Commit(_))));
    assert_eq!(daemon.count().await, 1);
    assert_eq!(daemon.stop_and_count_pending().await.1, 0);
}

#[tokio::test]
async fn a_stored_push_step_fails_as_unsent_and_ends_its_run_as_failed() {
    let mut daemon = start().await;
    uncertain_step(&mut daemon, "b").await;
    assert_eq!(daemon.ended("r").await, RunStop::Failed);
    let run = daemon.run("r").await;
    let task = daemon.client.status(&run.task.id).await.unwrap();
    assert_eq!((run.step, task.state), (1, TaskState::Failed));
    assert_eq!(
        task.error.as_deref(),
        Some("not sent: could not confirm the ledger commit")
    );
    // The first agent's task was consumed by first_reply.
    assert_eq!(daemon.stop_and_count_pending().await.1, 0);
}

const BAD_COMMIT: &str =
    "CREATE TABLE bad(id TEXT REFERENCES tasks(id) DEFERRABLE INITIALLY DEFERRED);
    CREATE TRIGGER bad_step AFTER INSERT ON tasks WHEN NEW.agent='b'
    BEGIN INSERT INTO bad VALUES('missing'); END;";

#[tokio::test]
async fn repeated_rollbacks_wait_between_attempts_and_respect_a_stop() {
    let mut daemon = start().await;
    let sink = first_reply(&mut daemon, "b").await;
    let db = daemon.db();
    db.execute_batch(BAD_COMMIT).unwrap();
    let logs = Logs::start();
    let (look, mut attempts) = mpsc::unbounded_channel();
    *lock(&daemon.on_look) = Some(Box::new(move || look.send(Instant::now()).unwrap()));
    answer(&sink, "answer");
    timeout(LIMIT, logs.wait_for("ledger commit outcome unknown:"))
        .await
        .unwrap();
    let first = attempts.try_recv().unwrap();
    notify(&daemon.hub.changed);
    let second = timeout(LIMIT, attempts.recv()).await.unwrap().unwrap();
    assert!(second.duration_since(first) >= RETRY);
    daemon.hub.ledger.idle().await;
    let run = daemon.run("r").await;
    daemon.client.stop_run(&run.id).await.unwrap();
    db.execute_batch("DROP TRIGGER bad_step").unwrap();
    timeout(LIMIT, logs.wait_for("works again")).await.unwrap();
    assert_eq!(logs.with("ledger commit outcome unknown:").len(), 1);
    assert_eq!(daemon.run("r").await.stop, Some(RunStop::Pressed));
    assert_eq!(daemon.count().await, 1);
    daemon.stop().await;
}

#[tokio::test]
async fn a_rolled_back_step_is_tried_again_once_without_another_event() {
    let mut daemon = start().await;
    let sink = first_reply(&mut daemon, "b").await;
    let db = daemon.db();
    db.execute_batch(BAD_COMMIT).unwrap();
    let logs = Logs::start();
    answer(&sink, "answer");
    timeout(LIMIT, logs.wait_for("ledger commit outcome unknown:"))
        .await
        .unwrap();
    db.execute_batch("DROP TRIGGER bad_step").unwrap();
    let mut changes = daemon.hub.changed.subscribe();
    let run = timeout(LIMIT, async {
        loop {
            let run = daemon.run("r").await;
            if run.step != 0 || run.stop.is_some() {
                break run;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert_eq!((run.step, run.stop), (1, None));
    let (agent, task, _sink) = daemon.arrival().await;
    assert_eq!((agent.as_str(), task.id), ("b", run.task.id));
    assert_eq!(daemon.count().await, 2);
    daemon.stop().await;
}
