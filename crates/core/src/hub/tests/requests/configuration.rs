//! What a changed configuration does to the switch and to what waits.
use super::*;
use crate::request::RequestState;
use std::sync::Mutex;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Dispatch, Event, Metadata, Subscriber};

/// Every line this thread logs, with its fields.
#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<String>>>);

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{field}={value:?} "));
    }
}

impl Subscriber for Logged {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut line = Line(String::new());
        event.record(&mut line);
        self.0.lock().unwrap().push(line.0);
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

fn start(path: &std::path::Path, agents: [(&'static str, Option<Policy>); 3]) -> Hub {
    let agents = agents.map(|(id, inbox)| -> Arc<dyn Provider> { agent(id, inbox) });
    Hub::new(Ledger::open(path).unwrap(), agents.into()).unwrap()
}

async fn requests(hub: &Hub) -> Vec<AgentRequest> {
    let query = Default::default();
    hub.agent_requests(query).await.unwrap().page.requests
}

/// Who is on, and the state of each sender's requests.
async fn state(hub: &Hub) -> (Vec<String>, Vec<String>) {
    let owner = hub.agent_requests(Default::default()).await.unwrap();
    let on = owner.requesters.into_iter().filter(|(_, on)| *on);
    let rows = owner.page.requests.into_iter();
    let rows = rows.map(|row| format!("{} {:?}", row.requester, row.state));
    let mut rows: Vec<_> = rows.collect();
    rows.sort_unstable();
    (on.map(|(id, _)| id).collect(), rows)
}

const INBOX: Option<Policy> = Some(POLICY);
const ALL: [(&str, Option<Policy>); 3] = [("a", INBOX), ("b", None), ("c", INBOX)];

/// `a` and `c` are on; each has one delivered and one waiting request.
async fn two_senders(path: &std::path::Path) -> Vec<String> {
    let hub = start(path, ALL);
    let mut tasks = Vec::new();
    for sender in ["a", "c"] {
        hub.set_requester(sender.into(), true).await.unwrap();
        hub.inbox(sender.into(), file("b", "sent")).await.unwrap();
        let waits =
            |row: &AgentRequest| row.requester == sender && row.state == RequestState::Pending;
        let row = requests(&hub).await.into_iter().find(waits).unwrap();
        let sent = hub.decide_request(row.id.clone(), confirm(&row)).await;
        let Ok(D::Delivered(id)) = sent else { panic!() };
        hub.wait(&id, Duration::from_secs(5)).await.unwrap();
        tasks.push(id);
        hub.inbox(sender.into(), file("b", "waits")).await.unwrap();
    }
    tasks
}

#[tokio::test]
async fn a_requester_that_loses_its_inbox_comes_back_off_and_the_others_keep_theirs() {
    let gone = [("x", None), ("b", None), ("c", INBOX)];
    let without_inbox = [("a", None), ("b", None), ("c", INBOX)];
    for changed in [gone, without_inbox] {
        let dir = tempfile::tempdir().unwrap();
        let path = crate::ledger_path(dir.path());
        let tasks = two_senders(&path).await;
        let expected = |on: &[&str], rows: [&str; 4]| {
            let on = on.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
            (on, rows.map(str::to_owned).to_vec())
        };
        let kept = ["a Confirmed", "a Pending", "c Confirmed", "c Pending"];
        let declined = ["a Confirmed", "a Declined", "c Confirmed", "c Pending"];
        assert_eq!(
            state(&start(&path, ALL)).await,
            expected(&["a", "c"], kept),
            "a restart alone changes nothing"
        );
        for agents in [changed, ALL] {
            let hub = start(&path, agents);
            assert_eq!(state(&hub).await, expected(&["c"], declined));
            for id in &tasks {
                assert_eq!(hub.task(id).await.unwrap().state, TaskState::Completed);
            }
        }
        let refused = start(&path, ALL).inbox("a".into(), file("b", "new")).await;
        assert!(matches!(
            refused.unwrap(),
            Outcome::Request(R::Refused(crate::request::Refusal::Off))
        ));
    }
}

#[tokio::test]
async fn a_start_that_cannot_turn_a_requester_off_still_serves_and_logs_no_text() {
    // With a single subscriber, a test on another thread could disable a line for this one too.
    let _second = Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let logged = Logged::default();
    let _guard = tracing::subscriber::set_default(logged.clone());
    let rig = Rig::new().await;
    let path = crate::ledger_path(rig._dir.path());
    rig.db
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE UPDATE OF state ON agent_requests
             BEGIN SELECT RAISE(ABORT,'full'); END",
        )
        .unwrap();
    let agents = [("b", None), ("c", INBOX), ("d", None)];
    let hub = start(&path, agents);
    let lines = std::mem::take(&mut *logged.0.lock().unwrap());
    assert_eq!(lines.len(), 1);
    for private in [rig.row.text.raw(), &rig.row.nonce, &rig.row.id, "first"] {
        assert!(!lines[0].contains(private));
    }
    let answer = hub.decide_request(rig.row.id.clone(), confirm(&rig.row));
    assert_eq!(answer.await.unwrap(), D::Unregistered);
    rig.pending();
    assert_eq!(hub.submit("b", "work").await.unwrap().agent, "b");
    drop(hub);

    rig.db.execute_batch("DROP TRIGGER refuse").unwrap();
    let hub = start(&path, agents);
    let rows = requests(&hub).await;
    assert_eq!(rows[0].state, RequestState::Declined);
}
