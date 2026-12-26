//! Runs over the socket, with agents that answer only when a test lets them.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::*;
use crate::inbox::{Action, Answer, Outcome, Policy};
use crate::ipc::{Client, Server};
use crate::ledger::Ledger;
use crate::model::{AskOptions, Capabilities, Delivery, Task, TaskQuery, TaskState, Transport};
use crate::provider::{EventSink, OutboundTask, Provider, ProviderError, ProviderEvent};
use crate::relay::Language;
use crate::room::{NewRoom, RoomChange, RoomQuery};
use crate::run::{Run, StartRun};

/// Only ends a test that hangs.
const LIMIT: Duration = Duration::from_secs(60);

/// Called whenever an agent is asked whether it fetches its tasks, which the hub does once
/// more after it has stored a task and before it sends it.
type OnLook = Arc<Mutex<Option<Box<dyn FnMut() + Send>>>>;

/// A task that reached an agent, and the way to answer it.
type Sent = (String, OutboundTask, EventSink);

struct Agent {
    id: &'static str,
    inbox: bool,
    sent: mpsc::UnboundedSender<Sent>,
    panics: Arc<AtomicBool>,
    /// Told whenever an agent is asked what it can do.
    asked: Arc<Notify>,
    on_look: OnLook,
}

#[async_trait::async_trait]
impl Provider for Agent {
    fn id(&self) -> &str {
        self.id
    }

    fn capabilities(&self) -> Capabilities {
        self.asked.notify_one();
        assert!(
            !self.panics.load(Ordering::Relaxed),
            "the adapter is broken"
        );
        Capabilities {
            delivery: Delivery::Push,
            transport: Transport::Local,
            wakeable: true,
            files: false,
            approvals: true,
        }
    }

    fn inbox(&self) -> Option<Policy> {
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
    panics: Arc<AtomicBool>,
    /// Told whenever an agent is asked what it can do.
    asked: Arc<Notify>,
    on_look: OnLook,
    stop: oneshot::Sender<()>,
    running: JoinHandle<Result<()>>,
}

impl Daemon {
    /// Agents `a` and `b` get their tasks sent, `mailbox` fetches them.
    async fn start(dir: tempfile::TempDir) -> Self {
        let (sender, sent) = mpsc::unbounded_channel();
        let panics = Arc::new(AtomicBool::new(false));
        let asked = Arc::new(Notify::new());
        let on_look = OnLook::default();
        let agent = |id, inbox| -> Arc<dyn Provider> {
            Arc::new(Agent {
                id,
                inbox,
                sent: sender.clone(),
                panics: Arc::clone(&panics),
                asked: Arc::clone(&asked),
                on_look: Arc::clone(&on_look),
            })
        };
        let agents = vec![agent("a", false), agent("b", false), agent("mailbox", true)];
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
            panics,
            asked,
            on_look,
            stop,
            running: tokio::spawn(run),
        }
    }

    async fn stop(self) -> tempfile::TempDir {
        self.stop.send(()).unwrap();
        timeout(LIMIT, self.running)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        self.dir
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
async fn a_run_goes_from_agent_to_agent_by_itself_and_ends_at_its_number() {
    let mut daemon = start().await;
    daemon.begin("r", ["a", "b"]).await;
    for step in 0..=3 {
        let (agent, task, sink) = daemon.arrival().await;
        assert_eq!(agent, ["a", "b"][step % 2]);
        assert_eq!(task.prompt.contains("참고 자료 시작"), step > 0);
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
    let marked = |event: &&crate::model::Event| event.task_id == second.id && event.automatic;
    assert!(events.iter().any(|event| marked(&event)));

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
            daemon.panics.store(true, Ordering::Relaxed);
        } else {
            let refuse = "CREATE TRIGGER refuse BEFORE UPDATE OF run_step ON tasks
                          BEGIN SELECT RAISE(ABORT, 'disk full'); END;";
            db.execute_batch(refuse).unwrap();
        }
        answer(&sink, "answer");
        assert_eq!(daemon.ended("r").await, RunStop::Unknown);
        assert_eq!(daemon.count().await, 1);
        daemon.panics.store(false, Ordering::Relaxed);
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
