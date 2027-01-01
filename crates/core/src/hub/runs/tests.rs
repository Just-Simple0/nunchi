//! Runs over the socket, with agents that answer only when a test lets them.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::*;
use crate::hub::Recorder;
use crate::inbox::{Action, Answer, Outcome, Policy};
use crate::ipc::{Client, Server};
use crate::ledger::Ledger;
use crate::model::{
    ApprovalKind, AskOptions, Capabilities, Delivery, HistoryQuery, Task, TaskQuery, TaskState,
    Transport,
};
use crate::provider::{
    ApprovalRequest, EventSink, OutboundTask, Provider, ProviderError, ProviderEvent, QUEUE,
};
use crate::relay::Language;
use crate::room::{NewRoom, RoomChange, RoomQuery};
use crate::run::{Run, StartRun};

mod commit;
pub(in crate::hub) mod logs;
mod recovery;
mod rollback;
use logs::Logs;

/// Only ends a test that hangs.
const LIMIT: Duration = Duration::from_secs(60);

impl Logs {
    async fn commit_error(&self) {
        timeout(LIMIT, self.wait_for("ledger commit outcome unknown:"))
            .await
            .unwrap();
    }
}

/// Called whenever an agent is asked whether it fetches its tasks, which the hub does once
/// more after it has stored a task and before it sends it.
type OnLook = Arc<Mutex<Option<Box<dyn FnMut() + Send>>>>;

/// What panics, as `agent.method`.
type Broken = Arc<Mutex<BTreeSet<&'static str>>>;

/// A task that reached an agent, and the way to answer it.
type Sent = (String, OutboundTask, EventSink);

struct Agent {
    id: &'static str,
    inbox: bool,
    sent: mpsc::UnboundedSender<Sent>,
    broken: Broken,
    /// Told whenever an agent is asked what it can do.
    asked: Arc<Notify>,
    /// How often that was.
    asks: Arc<AtomicU32>,
    on_look: OnLook,
}

impl Agent {
    fn check(&self, method: &str) {
        let broken = lock(&self.broken).contains(&*format!("{}.{method}", self.id));
        assert!(!broken, "the adapter is broken");
    }
}

#[async_trait::async_trait]
impl Provider for Agent {
    fn id(&self) -> &str {
        self.id
    }

    fn capabilities(&self) -> Capabilities {
        self.asked.notify_one();
        self.asks.fetch_add(1, Ordering::Relaxed);
        self.check("capabilities");
        Capabilities {
            delivery: Delivery::Push,
            transport: Transport::Local,
            wakeable: true,
            files: false,
            approvals: true,
        }
    }

    fn task_limit(&self) -> Option<crate::provider::TaskLimit> {
        (self.id == "small").then_some(crate::provider::TaskLimit {
            max: 8,
            overhead: 1,
            ampersand_extra: 4,
            angle_bracket_extra: 3,
        })
    }

    fn inbox(&self) -> Option<Policy> {
        self.check("inbox");
        if let Some(look) = &mut *lock(&self.on_look) {
            look();
        }
        self.inbox.then_some(Policy {
            max_claims: 1,
            lease_secs: 600,
            expire_secs: 600,
            max_reply_bytes: 1000,
            max_task_chars: None,
        })
    }

    async fn send(&self, task: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        // Kept by the test, so the task stays open after this returns.
        self.sent.send((self.id.to_owned(), task, sink)).unwrap();
        Ok(())
    }
}

struct Daemon {
    dir: tempfile::TempDir,
    hub: Arc<Hub>,
    client: Client,
    sent: mpsc::UnboundedReceiver<Sent>,
    broken: Broken,
    /// Told whenever an agent is asked what it can do.
    asked: Arc<Notify>,
    /// How often that was.
    asks: Arc<AtomicU32>,
    on_look: OnLook,
    stop: oneshot::Sender<()>,
    running: JoinHandle<Result<()>>,
}

impl Daemon {
    /// Agents `a` and `b` get their tasks sent, `mailbox` fetches them.
    async fn start(dir: tempfile::TempDir) -> Self {
        let (sender, sent) = mpsc::unbounded_channel();
        let broken = Broken::default();
        let asked = Arc::new(Notify::new());
        let asks = Arc::new(AtomicU32::new(0));
        let on_look = OnLook::default();
        let agent = |id, inbox| -> Arc<dyn Provider> {
            Arc::new(Agent {
                id,
                inbox,
                sent: sender.clone(),
                broken: Arc::clone(&broken),
                asked: Arc::clone(&asked),
                asks: Arc::clone(&asks),
                on_look: Arc::clone(&on_look),
            })
        };
        let agents = vec![
            agent("a", false),
            agent("b", false),
            agent("mailbox", true),
            agent("small", false),
        ];
        let ledger = Ledger::open(&crate::ledger_path(dir.path())).unwrap();
        let hub = Arc::new(Hub::new(ledger, agents).unwrap());
        let socket = crate::socket_path(dir.path());
        let server = Server::bind(&socket).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let run = server.run(Arc::clone(&hub), async { stopped.await.unwrap() });
        Self {
            dir,
            hub,
            client: Client::new(socket),
            sent,
            broken,
            asked,
            asks,
            on_look,
            stop,
            running: tokio::spawn(run),
        }
    }

    async fn stop(self) -> tempfile::TempDir {
        self.stop_and_count_pending().await.0
    }

    /// Count unconsumed deliveries after the daemon has joined the adapter workers.
    async fn stop_and_count_pending(self) -> (tempfile::TempDir, usize) {
        self.stop.send(()).unwrap();
        timeout(LIMIT, self.running)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        (self.dir, self.sent.len())
    }

    async fn automatic(&self, id: &str, order: [&str; 2]) {
        let agents = order.map(str::to_owned).to_vec();
        let new = NewRoom {
            id: id.into(),
            name: id.into(),
            agents: agents.clone(),
        };
        self.client.create_room(new).await.unwrap();
        let on = RoomChange {
            room_id: id.into(),
            automatic: Some(true),
            order: Some(agents),
            ..Default::default()
        };
        self.client.change_room(on).await.unwrap();
    }

    async fn begin(&self, id: &str, order: [&str; 2]) -> Task {
        self.automatic(id, order).await;
        let start = StartRun {
            order: order.map(str::to_owned).to_vec(),
            hand_overs: 3,
            language: Language::Ko,
        };
        let options = AskOptions {
            room_id: Some(id),
            run: Some(&start),
            ..Default::default()
        };
        let sent = self.client.ask_with(order[0], "여행 계획", options).await;
        sent.unwrap().task
    }

    /// The next task that reaches an agent.
    async fn arrival(&mut self) -> Sent {
        timeout(LIMIT, self.sent.recv()).await.unwrap().unwrap()
    }

    async fn run(&self, id: &str) -> Run {
        let query = RoomQuery {
            room_id: Some(id.into()),
            ..Default::default()
        };
        let mut page = self.client.rooms(query).await.unwrap();
        page.rooms.remove(0).run.unwrap()
    }

    async fn ended(&self, id: &str) -> RunStop {
        let mut changes = self.hub.changed.subscribe();
        timeout(LIMIT, async {
            loop {
                if let Some(why) = self.run(id).await.stop {
                    return why;
                }
                changes.changed().await.unwrap();
            }
        })
        .await
        .unwrap()
    }

    fn fail_next_commit(&self) {
        self.hub
            .ledger
            .report_commit_failure
            .store(true, Ordering::SeqCst);
    }

    /// Another connection to the ledger.
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(crate::ledger_path(self.dir.path())).unwrap()
    }

    /// Sends one request through room `other`, from its start to its end.
    async fn complete_another_run(&mut self) {
        self.begin("other", ["a", "b"]).await;
        for _ in 0..=3 {
            let (_, task, sink) = self.arrival().await;
            let task = self.client.status(&task.id).await.unwrap();
            assert_eq!(task.room.unwrap().id, "other");
            answer(&sink, "answer");
        }
        assert_eq!(self.ended("other").await, RunStop::Done);
    }

    async fn count(&self) -> usize {
        let query = TaskQuery {
            limit: 200,
            ..Default::default()
        };
        self.client.tasks(query).await.unwrap().tasks.len()
    }
}

fn answer(sink: &EventSink, text: &str) {
    sink.emit(ProviderEvent::Reply(text.into())).unwrap();
}

async fn start() -> Daemon {
    Daemon::start(tempfile::tempdir().unwrap()).await
}

#[tokio::test]
async fn recipient_limit_stops_the_run_before_a_second_task() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "small"]).await;
    let (_, _, sink) = daemon.arrival().await;
    answer(&sink, "ok");
    assert_eq!(daemon.ended("r").await, RunStop::TooLong);
    assert_eq!(daemon.count().await, 1);
    daemon.stop().await;
}

#[tokio::test]
async fn a_run_goes_from_agent_to_agent_by_itself_and_ends_at_its_number() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    for step in 0..=3 {
        let (agent, task, sink) = daemon.arrival().await;
        assert_eq!(agent, ["a", "b"][step % 2]);
        assert_eq!(task.prompt.raw().contains("참고 자료 시작"), step > 0);
        answer(&sink, "answer");
        // Said twice, and once more when the next task may be there already.
        answer(&sink, "answer");
    }
    assert_eq!(daemon.ended("r").await, RunStop::Done);
    assert_eq!(daemon.count().await, 4);
    daemon.stop().await;
}

#[tokio::test]
async fn a_run_also_goes_through_an_agent_that_fetches_its_tasks() {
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
    for _ in 0..2 {
        daemon.client.inbox("mailbox", reply()).await.unwrap();
    }
    let (agent, _, sink) = daemon.arrival().await;
    assert_eq!(agent, "a");
    answer(&sink, "answer");
    let mut changes = daemon.hub.changed.subscribe();
    while daemon.run("r").await.step < 2 {
        timeout(LIMIT, changes.changed()).await.unwrap().unwrap();
    }
    let waiting = daemon.client.inbox("mailbox", Action::Count).await;
    assert!(matches!(waiting, Ok(Outcome::Count(1))));
    assert_eq!(daemon.count().await, 3);
    daemon.stop().await;
}

#[tokio::test]
async fn stopping_while_an_agent_works_lets_it_finish_and_sends_nothing_more() {
    let mut daemon = start().await;
    let first = daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    let id = daemon.run("r").await.id;
    let room = daemon.client.stop_run(&id).await.unwrap();
    assert_eq!(room.run.unwrap().stop, Some(RunStop::Pressed));
    answer(&sink, "answer");
    let done = daemon.client.wait(&first.id, LIMIT).await.unwrap();
    assert_eq!(done.state, TaskState::Completed);
    // Another room's run is handled after that reply, so it had its chance.
    daemon.begin("other", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    answer(&sink, "answer");
    let (agent, task, _) = daemon.arrival().await;
    let next = daemon.client.status(&task.id).await.unwrap();
    assert_eq!((&*agent, &*next.room.unwrap().id), ("b", "other"));
    assert_eq!(daemon.count().await, 3);
    daemon.stop().await;
}

#[tokio::test]
async fn a_stop_after_a_hand_over_is_stored_and_before_it_is_sent_lets_only_that_one_go() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    let ledger = Arc::clone(&daemon.hub.ledger);
    let id = daemon.run("r").await.id;
    *lock(&daemon.on_look) = Some(Box::new(move || {
        let query = RoomQuery {
            room_id: Some("r".into()),
            ..Default::default()
        };
        let run = ledger.rooms(&query).unwrap().rooms.remove(0).run.unwrap();
        if run.step == 1 && run.stop.is_none() {
            ledger.stop_run(&id, RunStop::Pressed).unwrap();
        }
    }));
    answer(&sink, "answer");
    let (agent, second, sink) = daemon.arrival().await;
    *lock(&daemon.on_look) = None;
    let run = daemon.run("r").await;
    // Only the look in between could have stopped it.
    assert_eq!((&*agent, run.stop), ("b", Some(RunStop::Pressed)));
    assert_eq!((run.step, &run.task.id), (1, &second.id));
    assert_eq!(daemon.count().await, 2);
    let events = daemon.client.history(Default::default()).await.unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.task_id == second.id && event.automatic)
    );

    answer(&sink, "answer");
    daemon.client.wait(&second.id, LIMIT).await.unwrap();
    // Another room's run is handled after that reply, so it had its chance.
    daemon.begin("other", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    answer(&sink, "answer");
    let (_, task, _) = daemon.arrival().await;
    let next = daemon.client.status(&task.id).await.unwrap();
    assert_eq!(
        (&*next.room.unwrap().id, daemon.count().await),
        ("other", 4)
    );
    daemon.stop().await;
}

#[tokio::test]
async fn a_task_that_does_not_ask_for_a_run_starts_none() {
    let mut daemon = start().await;
    daemon.automatic("r", ["a", "b"]).await;
    let in_room = AskOptions {
        room_id: Some("r"),
        ..Default::default()
    };
    daemon.client.ask_with("a", "x", in_room).await.unwrap();
    daemon.client.ask("a", "x").await.unwrap();
    for _ in 0..2 {
        let (_, task, sink) = daemon.arrival().await;
        answer(&sink, "answer");
        daemon.client.wait(&task.id, LIMIT).await.unwrap();
    }
    assert!(daemon.hub.ledger.due_runs().unwrap().is_empty());
    assert_eq!(daemon.count().await, 2);
    daemon.stop().await;
}

#[tokio::test]
async fn a_block_only_the_daemon_knows_of_ends_the_run() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    let markers = &daemon.hub.ledger.markers;
    markers.add("b", Transport::Local, "suspended").unwrap();
    lock(&daemon.hub.unrecorded_blocks).adopt(&daemon.hub.ledger, "b", Transport::Local);
    answer(&sink, "answer");
    assert_eq!(daemon.ended("r").await, RunStop::RouteOff);
    assert_eq!(daemon.count().await, 1);
    daemon.stop().await;
}

#[tokio::test]
async fn a_hand_over_that_breaks_ends_its_run_and_nothing_else() {
    for panics in [false, true] {
        let mut daemon = start().await;
        daemon.begin("r", ["a", "b"]).await;
        let (_, _, sink) = daemon.arrival().await;
        let db = rusqlite::Connection::open(crate::ledger_path(daemon.dir.path())).unwrap();
        if panics {
            lock(&daemon.broken).insert("b.capabilities");
        } else {
            let refuse = "CREATE TRIGGER refuse BEFORE UPDATE OF run_step ON tasks
                          BEGIN SELECT RAISE(ABORT, 'disk full'); END;";
            db.execute_batch(refuse).unwrap();
        }
        answer(&sink, "answer");
        assert_eq!(daemon.ended("r").await, RunStop::Unknown);
        assert_eq!(daemon.count().await, 1);
        lock(&daemon.broken).clear();
        db.execute_batch("DROP TRIGGER IF EXISTS refuse").unwrap();

        daemon.begin("other", ["b", "a"]).await;
        let (_, _, sink) = daemon.arrival().await;
        answer(&sink, "answer");
        assert_eq!(daemon.arrival().await.0, "a");
        assert_eq!((daemon.run("r").await.step, daemon.count().await), (0, 3));
        daemon.stop().await;
    }
}

#[tokio::test]
async fn a_run_whose_end_cannot_be_stored_never_goes_on_later() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    let db = rusqlite::Connection::open(crate::ledger_path(daemon.dir.path())).unwrap();
    db.execute_batch(
        "CREATE TRIGGER no_task BEFORE UPDATE OF run_step ON tasks
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;
         CREATE TRIGGER no_end BEFORE UPDATE OF stop ON runs
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    )
    .unwrap();
    // Forgets that the agents were asked when the task was sent.
    let _ = timeout(Duration::ZERO, daemon.asked.notified()).await;
    answer(&sink, "answer");
    // They are asked again right before the hand-over is stored, which has begun on this
    // thread by the time the test goes on.
    timeout(LIMIT, daemon.asked.notified()).await.unwrap();
    daemon.hub.ledger.idle().await;
    db.execute_batch("DROP TRIGGER no_task").unwrap();
    notify(&daemon.hub.changed);
    let other = daemon.client.ask("a", "x").await.unwrap();
    assert_eq!(daemon.arrival().await.1.id, other.id);
    db.execute_batch("DROP TRIGGER no_end").unwrap();
    notify(&daemon.hub.changed);
    assert_eq!(daemon.ended("r").await, RunStop::Unknown);
    assert_eq!(daemon.count().await, 2);
    daemon.stop().await;
}

#[tokio::test]
async fn a_restart_during_a_step_ends_the_run_and_sends_nothing() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    answer(&sink, "answer");
    let (_, second, _sink) = daemon.arrival().await;
    let dir = daemon.stop().await;

    let mut daemon = Daemon::start(dir).await;
    let run = daemon.run("r").await;
    assert_eq!((run.stop, run.step), (Some(RunStop::Restarted), 1));
    let task = daemon.client.status(&second.id).await.unwrap();
    assert_eq!(task.state, TaskState::Failed);
    // The first thing that reaches an agent is a new request.
    let next = daemon.client.ask("a", "new").await.unwrap();
    assert_eq!(daemon.arrival().await.1.id, next.id);
    assert_eq!(daemon.count().await, 3);
    daemon.stop().await;
}

fn approval(kind: ApprovalKind) -> ProviderEvent {
    ProviderEvent::Approval(ApprovalRequest {
        key: "k".into(),
        kind,
        question: "pay?".into(),
        options: Vec::new(),
    })
}

fn losable() -> [ProviderEvent; 5] {
    [
        approval(ApprovalKind::Card),
        approval(ApprovalKind::Otp),
        approval(ApprovalKind::Choice),
        ProviderEvent::Failed("gave up".into()),
        ProviderEvent::Progress("working".into()),
    ]
}

const NO_EVENT: &str = "CREATE TRIGGER no_event BEFORE INSERT ON events
    BEGIN SELECT RAISE(ABORT, 'disk full'); END;";
const NO_END: &str = "CREATE TRIGGER no_end BEFORE UPDATE OF stop ON runs WHEN OLD.room_id = 'r'
    BEGIN SELECT RAISE(ABORT, 'disk full'); END;";

/// Reports `event` while no event can be stored, and returns once that has failed.
async fn lose(db: &rusqlite::Connection, sink: &EventSink, event: ProviderEvent) {
    db.execute_batch(NO_EVENT).unwrap();
    let failed = sink.emit_with_state(event, "cursor", "1").await;
    assert!(matches!(failed, Err(ProviderError::State(_))));
    db.execute_batch("DROP TRIGGER no_event").unwrap();
}

#[tokio::test]
async fn a_run_that_lost_an_event_never_goes_on_and_others_do() {
    // Whether the stop can be stored before the reply, or only long after it.
    for late in [false, true] {
        for event in losable() {
            let mut daemon = start().await;
            let first = daemon.begin("r", ["a", "b"]).await;
            let (_, _, sink) = daemon.arrival().await;
            let db = daemon.db();
            if late {
                db.execute_batch(NO_END).unwrap();
            }
            lose(&db, &sink, event.clone()).await;
            answer(&sink, "answer");
            let done = daemon.client.wait(&first.id, LIMIT).await.unwrap();
            assert_eq!(
                done.result.as_ref().map(|text| text.raw()),
                Some("answer"),
                "{event:?}"
            );
            daemon.complete_another_run().await;
            if late {
                assert_eq!(daemon.run("r").await.stop, None);
                db.execute_batch("DROP TRIGGER no_end").unwrap();
            }
            assert_eq!(daemon.ended("r").await, RunStop::Unknown, "{event:?}");
            assert_eq!((daemon.run("r").await.step, daemon.count().await), (0, 5));
            daemon.stop().await;
        }
    }
}

const SETTLING: &str = "storing that a run stopped or a task was not sent";

#[tokio::test]
async fn a_panic_settling_one_run_does_not_stop_the_others() {
    let mut daemon = start().await;
    let first = daemon.begin("r", ["a", "b"]).await;
    let _sent = daemon.arrival().await;
    let logs = Logs::start();
    daemon.hub.ledger.panic_on_next_settlement();
    daemon.hub.ledger.lose(&first.id);
    timeout(LIMIT, logs.wait_for(SETTLING)).await.unwrap();
    daemon.complete_another_run().await;
    assert_eq!(daemon.ended("r").await, RunStop::Unknown);
    assert_eq!(daemon.count().await, 5);
    daemon.stop().await;
}

#[tokio::test]
async fn a_stop_that_cannot_be_stored_is_tried_again_without_any_news() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    let db = daemon.db();
    db.execute_batch(NO_END).unwrap();
    let logs = Logs::start();
    lose(&db, &sink, ProviderEvent::Progress("x".into())).await;
    // The first try fails. Whatever news there was cannot bring the next one forward.
    timeout(LIMIT, logs.wait_for(SETTLING)).await.unwrap();
    db.execute_batch("DROP TRIGGER no_end").unwrap();
    assert_eq!(daemon.ended("r").await, RunStop::Unknown);
    assert_eq!(daemon.count().await, 1);
    daemon.stop().await;
}

#[tokio::test]
async fn omitted_progress_advances_the_cursor_and_the_run_passes_the_reply() {
    let mut daemon = start().await;
    let first = daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    daemon
        .db()
        .execute("UPDATE tasks SET updated_ms=0 WHERE id=?1", [&first.id])
        .unwrap();
    let oversized = ProviderEvent::Progress("x".repeat(8 * 1024 * 1024 + 1).into());
    sink.emit_with_state(oversized, "cursor", "42")
        .await
        .unwrap();
    let working = daemon.client.status(&first.id).await.unwrap();
    assert_eq!(working.state, TaskState::Working);
    assert_ne!(working.updated_ms, 0);
    assert_eq!(
        sink.state().get("cursor").await.unwrap().as_deref(),
        Some("42")
    );
    let events = daemon
        .hub
        .history(&HistoryQuery {
            limit: 1,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(events[0].kind, crate::model::EventKind::Progress);
    let notice = events[0].text.as_ref().unwrap();
    assert!(notice.raw().starts_with("[생략한 진행 기록]"));
    answer(&sink, "kept answer");
    let (agent, task, _) = daemon.arrival().await;
    assert_eq!(agent, "b");
    assert!(task.prompt.raw().contains("kept answer"));
    daemon.stop().await;
}

#[tokio::test]
async fn a_run_whose_agent_overflows_the_queue_does_not_go_on() {
    let mut daemon = start().await;
    let first = daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    // Nothing else runs on this thread meanwhile, so none of them is taken off the queue.
    for _ in 0..QUEUE {
        sink.emit(ProviderEvent::Progress("x".into())).unwrap();
    }
    assert!(sink.emit(approval(ApprovalKind::Card)).is_err());
    let reply = ProviderEvent::Reply("answer".into());
    sink.emit_with_state(reply, "cursor", "1").await.unwrap();
    let done = daemon.client.status(&first.id).await.unwrap();
    assert_eq!(done.state, TaskState::Completed);
    assert_eq!(daemon.ended("r").await, RunStop::Unknown);
    assert_eq!(daemon.count().await, 1);
    daemon.stop().await;
}

#[tokio::test]
async fn a_recorder_that_panics_loses_the_run_of_its_task() {
    let mut daemon = start().await;
    let first = daemon.begin("r", ["a", "b"]).await;
    let _sent = daemon.arrival().await;
    let recorder = Recorder {
        ledger: Arc::clone(&daemon.hub.ledger),
        changed: Arc::clone(&daemon.hub.changed),
        task_id: first.id,
        state: daemon.hub.state("a", Transport::Local),
    };
    let broken = tokio::spawn(async move {
        let _recorder = recorder;
        panic!("the recorder is broken");
    });
    assert!(broken.await.unwrap_err().is_panic());
    assert_eq!(daemon.ended("r").await, RunStop::Unknown);
    daemon.stop().await;
}

#[tokio::test]
async fn a_broken_agent_stops_only_the_runs_that_need_it() {
    for method in ["mailbox.capabilities", "mailbox.inbox"] {
        let mut daemon = start().await;
        daemon.begin("r", ["a", "mailbox"]).await;
        let (_, _, sink) = daemon.arrival().await;
        lock(&daemon.broken).insert(method);
        daemon.complete_another_run().await;
        let plain = daemon.client.ask("b", "x").await.unwrap();
        let (_, task, plain_sink) = daemon.arrival().await;
        assert_eq!(task.id, plain.id);
        answer(&plain_sink, "answer");
        let done = daemon.client.wait(&plain.id, LIMIT).await.unwrap();
        assert_eq!(done.state, TaskState::Completed);
        answer(&sink, "answer");
        assert_eq!(daemon.ended("r").await, RunStop::Unknown, "{method}");
        assert_eq!(daemon.count().await, 6);
        daemon.stop().await;
    }
}

/// Lets the agent that is asked for the `nth` time from now on panic, once.
fn panic_at(daemon: &Daemon, nth: usize) {
    let mut asked = 0;
    *lock(&daemon.on_look) = Some(Box::new(move || {
        asked += 1;
        assert!(asked != nth, "the adapter is broken");
    }));
}

#[tokio::test]
async fn a_stored_task_that_cannot_be_sent_fails_and_ends_its_run() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    // Asked once before the task is stored, and once more to send it.
    panic_at(&daemon, 2);
    answer(&sink, "answer");
    assert_eq!(daemon.ended("r").await, RunStop::Failed);
    let run = daemon.run("r").await;
    let task = daemon.client.status(&run.task.id).await.unwrap();
    assert_eq!((run.step, task.state), (1, TaskState::Failed));
    assert_eq!(
        task.error.as_ref().map(|text| text.raw()),
        Some("not sent: agent adapter panicked")
    );
    assert_eq!(daemon.count().await, 2);

    panic_at(&daemon, 2);
    let asked = daemon.client.ask("a", "x").await.unwrap();
    let failed = daemon.client.wait(&asked.id, LIMIT).await.unwrap();
    assert_eq!(failed.state, TaskState::Failed);
    daemon.stop().await;
}

#[tokio::test(start_paused = true)]
async fn an_outage_is_logged_when_it_begins_once_a_minute_and_when_it_is_over() {
    let logs = Logs::start();
    let mut outage = Outage::of("trying");
    outage.worked();
    for _ in 0..150 {
        outage.failed(&Error::ShuttingDown);
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    for _ in 0..2 {
        outage.worked();
    }
    outage.failed(&Error::ShuttingDown);
    let lines = logs.with("trying");
    let tries = ["=1 ", "=61 ", "=121 ", "=150 ", "=1 "];
    assert_eq!(lines.len(), tries.len(), "{lines:?}");
    for (line, tries) in lines.iter().zip(tries) {
        assert!(line.contains(&format!("failed_tries{tries}")), "{line}");
    }
    assert!(lines[3].contains("works again"));
}

#[tokio::test]
async fn other_news_makes_no_more_tries_questions_or_log_lines() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    let other = daemon.client.ask("a", "x").await.unwrap();
    let (_, _, busy) = daemon.arrival().await;
    let db = daemon.db();
    db.execute_batch(NO_END).unwrap();
    let logs = Logs::start();
    let begun = tokio::time::Instant::now();
    lose(&db, &sink, ProviderEvent::Progress("x".into())).await;
    let asks = daemon.asks.load(Ordering::Relaxed);
    let reply = ProviderEvent::Reply("answer".into());
    sink.emit_with_state(reply, "cursor", "1").await.unwrap();
    for n in 0..200 {
        let news = ProviderEvent::Progress(n.to_string().into());
        busy.emit_with_state(news, "cursor", "1").await.unwrap();
    }
    answer(&busy, "answer");
    daemon.client.wait(&other.id, LIMIT).await.unwrap();
    db.execute_batch("DROP TRIGGER no_end").unwrap();
    assert_eq!(daemon.ended("r").await, RunStop::Unknown);
    // The last try is noted after it has woken the test.
    timeout(LIMIT, logs.wait_for("works again")).await.unwrap();
    let seconds = begun.elapsed().as_secs();
    assert_eq!(daemon.asks.load(Ordering::Relaxed), asks);
    let settling = logs.with(SETTLING);
    // It began and it was over. The third line is about the lost event itself.
    assert_eq!(
        (settling.len(), logs.with("").len()),
        (2, 3),
        "{settling:?}"
    );
    let (_, tries) = settling[1].split_once("failed_tries=").unwrap();
    let tries: u64 = tries.split(' ').next().unwrap().parse().unwrap();
    assert!((1..=seconds + 1).contains(&tries), "{tries} in {seconds} s");
    println!("failed tries {tries}, log lines {}", logs.with("").len());
    daemon.stop().await;
}

#[tokio::test]
async fn an_event_whose_sender_gave_up_waiting_for_the_queue_is_lost() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    // Nothing else runs on this thread meanwhile, so none of them is taken off the queue.
    for _ in 0..QUEUE {
        sink.emit(ProviderEvent::Progress("x".into())).unwrap();
    }
    let asked = sink.emit_with_state(approval(ApprovalKind::Card), "cursor", "1");
    let mut asked = Box::pin(asked);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(asked.as_mut().poll(&mut context).is_pending());
    drop(asked);
    let reply = ProviderEvent::Reply("answer".into());
    sink.emit_with_state(reply, "cursor", "1").await.unwrap();
    assert_eq!(daemon.ended("r").await, RunStop::Unknown);
    assert_eq!(daemon.count().await, 1);
    daemon.stop().await;
}

#[tokio::test]
async fn an_event_dropped_when_all_others_are_recorded_ends_the_run_at_once() {
    let mut daemon = start().await;
    let first = daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    // Only these events change this hub. Each commit is followed by one notification,
    // which can come after the last row is already visible to history.
    let last = daemon
        .hub
        .changed
        .borrow()
        .wrapping_add(u64::try_from(QUEUE).unwrap());
    // Keep the last report observable even when the queue exceeds the progress budget.
    for _ in 1..QUEUE {
        sink.emit(ProviderEvent::Delivered).unwrap();
    }
    sink.emit(ProviderEvent::Progress(QUEUE.to_string().into()))
        .unwrap();
    let asked = sink.emit_with_state(approval(ApprovalKind::Card), "cursor", "1");
    let mut asked = Box::pin(asked);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(asked.as_mut().poll(&mut context).is_pending());
    let newest = HistoryQuery {
        task_id: Some(first.id),
        limit: 1,
        ..Default::default()
    };
    let mut handled = daemon.hub.relayed.subscribe();
    timeout(LIMIT, handled.wait_for(|generation| *generation == last))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        daemon.hub.history(&newest).await.unwrap()[0].text,
        Some(QUEUE.to_string().into())
    );
    drop(asked);
    assert_eq!(daemon.ended("r").await, RunStop::Unknown);
    daemon.stop().await;
}

#[tokio::test]
async fn an_unsent_task_whose_failure_is_not_stored_fails_later_and_is_never_sent() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    let (_, _, sink) = daemon.arrival().await;
    let db = daemon.db();
    db.execute_batch(
        "CREATE TRIGGER no_failure BEFORE INSERT ON events WHEN NEW.kind = 'failed'
         BEGIN SELECT RAISE(ABORT, 'disk full'); END",
    )
    .unwrap();
    panic_at(&daemon, 2);
    answer(&sink, "answer");
    // The run does not wait for the failure of its task.
    assert_eq!(daemon.ended("r").await, RunStop::Unknown);
    let second = daemon.run("r").await.task.id;
    panic_at(&daemon, 2);
    let plain = daemon.client.ask("a", "x").await.unwrap().id;
    for id in [&second, &plain] {
        let task = daemon.client.status(id).await.unwrap();
        assert_eq!(task.state, TaskState::Submitted);
    }
    db.execute_batch("DROP TRIGGER no_failure").unwrap();
    for id in [&second, &plain] {
        let task = daemon.client.wait(id, LIMIT).await.unwrap();
        assert_eq!(
            task.error.as_ref().map(|text| text.raw()),
            Some("not sent: agent adapter panicked")
        );
        let sql = "SELECT count(*) FROM events WHERE task_id = ?1 AND kind = 'failed'";
        let failures: u32 = db.query_row(sql, [id], |row| row.get(0)).unwrap();
        assert_eq!(failures, 1);
    }
    // The first thing that reaches an agent is a new request.
    let next = daemon.client.ask("a", "new").await.unwrap();
    assert_eq!(daemon.arrival().await.1.id, next.id);
    daemon.stop().await;
}
