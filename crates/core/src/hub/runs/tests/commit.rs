use super::*;

async fn uncertain_step(daemon: &mut Daemon, receiver: &str) {
    daemon.begin("r", ["a", receiver]).await;
    let (_, _, sink) = daemon.arrival().await;
    let logs = Logs::start();
    daemon.fail_next_commit();
    answer(&sink, "answer");
    logs.commit_error().await;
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
    daemon.fail_next_commit();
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
        task.error.as_ref().map(|text| text.raw()),
        Some("not sent: could not confirm the ledger commit")
    );
    // The first agent's task was consumed by uncertain_step.
    assert_eq!(daemon.stop_and_count_pending().await.1, 0);
}
