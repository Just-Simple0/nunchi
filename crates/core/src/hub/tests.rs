//! What needs the hub's insides: waking waiters of a failed inbox task, the event queue's limit
//! and the end of a stop.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use super::runs::tests::logs::Logs;
use super::*;
use crate::inbox::Policy;
use crate::model::{Capabilities, Delivery, TaskState};

mod requests;

#[tokio::test]
async fn a_route_block_is_logged_with_its_hidden_characters_written_out() {
    let dir = tempfile::tempdir().unwrap();
    let path = crate::ledger_path(dir.path());
    let hub = Hub::new(Ledger::open(&path).unwrap(), vec![]).unwrap();
    let logs = Logs::start();
    let reason = "sus\u{202e}pen\u{200b}ded\u{2028}now";
    let route = hub
        .disable_route("agent".into(), reason.into())
        .await
        .unwrap();
    assert_eq!(route.disabled.unwrap().reason, reason);
    let lines = logs.with("kill switch disabled the route");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains(r"sus\u{202e}pen\u{200b}ded\u{2028}now"),
        "{lines:?}"
    );
    assert!(
        !lines[0].contains(['\u{202e}', '\u{200b}', '\u{2028}']),
        "{lines:?}"
    );
}

/// Longer than any wait here lasts unless nothing wakes it.
const LONG: Duration = Duration::from_secs(600);

struct Mailbox;

#[async_trait::async_trait]
impl Provider for Mailbox {
    fn id(&self) -> &str {
        "mailbox"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Inbound,
            transport: Transport::Local,
            wakeable: false,
            files: false,
            approvals: false,
        }
    }

    fn inbox(&self) -> Option<Policy> {
        Some(Policy {
            max_claims: 1,
            // The lease is over as soon as it starts.
            lease_secs: 0,
            expire_secs: 3600,
            max_reply_bytes: 1024,
            max_task_chars: None,
        })
    }

    async fn send(&self, _: OutboundTask, _: EventSink) -> Result<(), ProviderError> {
        unreachable!("an inbox task is picked up, not sent")
    }
}

/// A hub with one task whose only lease has run out, which nobody has noticed yet.
async fn overdue() -> (Hub, String) {
    let ledger = Ledger::open(Path::new(":memory:")).unwrap();
    let hub = Hub::new(ledger, vec![Arc::new(Mailbox)]).unwrap();
    let id = hub.submit("mailbox", "x").await.unwrap().id;
    let claim = hub.inbox("mailbox".into(), Action::Claim(id.clone())).await;
    assert!(matches!(claim, Ok(Outcome::Claimed { claims: 1, .. })));
    assert_eq!(hub.task(&id).await.unwrap().state, TaskState::Working);
    (hub, id)
}

#[tokio::test(start_paused = true)]
async fn the_sweep_that_fails_a_task_wakes_its_waiter() {
    let (hub, id) = overdue().await;
    let start = Instant::now();
    let task = tokio::select! {
        task = hub.wait(&id, LONG) => task.unwrap(),
        () = hub.sweep_inboxes() => unreachable!("the hub is open"),
    };
    assert_eq!(task.state, TaskState::Failed);
    assert!(start.elapsed() < LONG, "only the deadline ended the wait");
}

#[tokio::test(start_paused = true)]
async fn an_inbox_request_that_fails_a_task_wakes_its_waiter() {
    let (hub, id) = overdue().await;
    let start = Instant::now();
    let request = async {
        // This moment passes only once the waiter is waiting.
        tokio::time::sleep(Duration::from_millis(1)).await;
        hub.inbox("mailbox".into(), Action::Count).await.unwrap();
    };
    let (task, ()) = tokio::join!(hub.wait(&id, LONG), request);
    assert_eq!(task.unwrap().state, TaskState::Failed);
    assert!(start.elapsed() < LONG, "only the deadline ended the wait");
}

struct Agent<F>(F);

#[async_trait::async_trait]
impl<F, Fut> Provider for Agent<F>
where
    F: Fn(EventSink) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<(), ProviderError>> + Send,
{
    fn id(&self) -> &str {
        "agent"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            delivery: Delivery::Sync,
            transport: Transport::Private,
            wakeable: true,
            files: false,
            approvals: false,
        }
    }

    async fn send(&self, _: OutboundTask, sink: EventSink) -> Result<(), ProviderError> {
        (self.0)(sink).await
    }
}

#[tokio::test]
async fn a_full_event_queue_refuses_an_event_and_loses_none() {
    let agent = Agent(|sink: EventSink| async move {
        // Without an await in between, nothing is recorded meanwhile.
        // Fill the queue without exhausting the task's progress budget.
        for _ in 1..QUEUE {
            sink.emit(ProviderEvent::Delivered)?;
        }
        sink.emit(ProviderEvent::Progress("queued".into()))?;
        let refused = sink.emit(ProviderEvent::Progress("refused".into()));
        let waits = ProviderEvent::Progress("waited for room".into());
        sink.emit_with_state(waits, "key", "value").await?;
        refused
    });
    let dir = tempfile::tempdir().unwrap();
    let path = crate::ledger_path(dir.path());
    let hub = Hub::new(Ledger::open(&path).unwrap(), vec![Arc::new(agent)]).unwrap();
    let id = hub.submit("agent", "x").await.unwrap().id;
    let task = hub.wait(&id, LONG).await.unwrap();
    let error = task.error.expect("the queue took every event");
    assert!(error.raw().contains("4096 are waiting"), "{error:?}");
    let db = rusqlite::Connection::open(&path).unwrap();
    let count = |kind: &str, text: &str| {
        let sql = "SELECT count(*) FROM events WHERE kind = ?1 AND text = ?2";
        db.query_row(sql, [kind, text], |row| row.get::<_, u32>(0))
            .unwrap()
    };
    assert_eq!(count("delivered", ""), u32::try_from(QUEUE - 1).unwrap());
    assert_eq!(
        (
            count("progress", "queued"),
            count("progress", "refused"),
            count("progress", "waited for room")
        ),
        (1, 0, 1)
    );
}

/// Lets a spinning adapter go when the test ends, or its runtime could not be dropped.
struct Release(Arc<AtomicBool>);

impl Drop for Release {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_leaves_an_adapter_that_never_awaits_but_keeps_its_block() {
    stop_beside_a_spinning_adapter(false).await;
    // An event wakes the task's recorder on the thread that then spins, and no other thread takes
    // it over. That needs the recorder to be waiting already, which one round may miss.
    for _ in 0..10 {
        stop_beside_a_spinning_adapter(true).await;
    }
}

async fn stop_beside_a_spinning_adapter(emits: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = crate::ledger_path(dir.path());
    let released = Release(Arc::default());
    let (spinning, mut reached) = mpsc::unbounded_channel();
    let flag = Arc::clone(&released.0);
    let agent = Agent(move |sink: EventSink| {
        let (flag, spinning) = (Arc::clone(&flag), spinning.clone());
        async move {
            let started = ProviderEvent::Progress("started".into());
            sink.emit_with_state(started, "key", "value").await?;
            sink.state().block_found("account suspended");
            if emits {
                sink.emit(ProviderEvent::Progress("last".into()))?;
            }
            spinning.send(()).unwrap();
            while !flag.load(Ordering::Relaxed) {
                std::hint::spin_loop();
            }
            Ok(())
        }
    });
    let hub = Hub::new(Ledger::open(&path).unwrap(), vec![Arc::new(agent)]).unwrap();
    let id = hub.submit("agent", "x").await.unwrap().id;
    reached.recv().await.unwrap();
    // The time for the stop is over at once. The timeout only ends a test that hangs.
    let closed = tokio::time::timeout(Duration::from_secs(60), hub.close(Instant::now())).await;
    closed.expect("the stop waits for the adapter");

    let idle = Agent(|_| async { Ok(()) });
    let next = Hub::new(Ledger::open(&path).unwrap(), vec![Arc::new(idle)]).unwrap();
    let block = next.routes().await.unwrap().remove(0).disabled;
    assert_eq!(
        block.expect("the block was lost").reason,
        "account suspended"
    );
    let task = next.task(&id).await.unwrap();
    assert_eq!(
        task.error.as_ref().map(|text| text.raw()),
        Some("the daemon stopped before the agent finished; not re-sent")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_leaves_a_request_that_cannot_be_cancelled_and_keeps_the_daemon_lock() {
    let dir = tempfile::tempdir().unwrap();
    let socket = crate::socket_path(dir.path());
    let server = crate::ipc::Server::bind(&socket).await.unwrap();
    let ledger = Ledger::open(&crate::ledger_path(dir.path())).unwrap();
    let hub = Hub::new(ledger, vec![]).unwrap();
    let released = Release(Arc::default());
    let flag = Arc::clone(&released.0);
    let (spinning, mut reached) = mpsc::unbounded_channel();
    let mut handlers = JoinSet::new();
    handlers.spawn(async move {
        spinning.send(()).unwrap();
        while !flag.load(Ordering::Relaxed) {
            std::hint::spin_loop();
        }
    });
    reached.recv().await.unwrap();
    // The time for the stop is over at once. The timeout only ends a test that hangs.
    let stop = server.stop(&hub, handlers, Instant::now());
    let stopped = tokio::time::timeout(Duration::from_secs(60), stop).await;
    stopped.expect("the stop waits for the request").unwrap();
    assert!(crate::ipc::daemon_lock_held(dir.path()).unwrap());
}

#[tokio::test(start_paused = true)]
async fn a_stop_ends_at_its_limit_while_a_request_never_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let server = crate::ipc::Server::bind(&crate::socket_path(dir.path()))
        .await
        .unwrap();
    let ledger = Ledger::open(&crate::ledger_path(dir.path())).unwrap();
    let hub = Arc::new(Hub::new(ledger, vec![Arc::new(Mailbox)]).unwrap());
    let request = hub.enter().unwrap();
    let start = Instant::now();
    let stopped = tokio::time::timeout(LONG, server.run(Arc::clone(&hub), async {})).await;
    stopped.expect("the stop waits for the request").unwrap();
    assert_eq!(start.elapsed(), crate::ipc::STOP_LIMIT);
    drop(request);
    let late = hub.submit("mailbox", "late").await;
    assert!(matches!(late, Err(Error::ShuttingDown)), "{late:?}");
}

fn marked(path: &Path) -> bool {
    crate::ledger::Markers::beside(path)
        .load("agent", Transport::Private)
        .is_some()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_block_reported_after_the_stop_ran_out_of_time_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = crate::ledger_path(dir.path());
    let released = Release(Arc::default());
    let (step, mut steps) = mpsc::unbounded_channel();
    let flag = Arc::clone(&released.0);
    let agent = Agent(move |sink: EventSink| {
        let (flag, step) = (Arc::clone(&flag), step.clone());
        async move {
            step.send(()).unwrap();
            while !flag.load(Ordering::Relaxed) {
                std::hint::spin_loop();
            }
            sink.state().block_found("account suspended");
            step.send(()).unwrap();
            Ok(())
        }
    });
    let hub = Hub::new(Ledger::open(&path).unwrap(), vec![Arc::new(agent)]).unwrap();
    hub.submit("agent", "x").await.unwrap();
    steps.recv().await.unwrap();
    hub.close(Instant::now()).await;
    assert!(!marked(&path));
    drop(released);
    steps.recv().await.unwrap();
    assert!(marked(&path), "the block was lost");
}

#[tokio::test]
async fn a_returned_block_the_ledger_has_not_taken_by_the_deadline_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = crate::ledger_path(dir.path());
    let go = Arc::new(tokio::sync::Notify::new());
    let (returning, mut returned) = mpsc::unbounded_channel();
    let wait = Arc::clone(&go);
    let agent = Agent(move |_| {
        let (wait, returning) = (Arc::clone(&wait), returning.clone());
        async move {
            wait.notified().await;
            returning.send(()).unwrap();
            let reason = "account suspended".into();
            Err(ProviderError::Blocked { reason })
        }
    });
    let hub = Hub::new(Ledger::open(&path).unwrap(), vec![Arc::new(agent)]).unwrap();
    hub.submit("agent", "x").await.unwrap();
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    go.notify_one();
    returned.recv().await.unwrap();
    hub.close(Instant::now()).await;
    assert!(marked(&path), "the block was lost");
    other.execute_batch("COMMIT").unwrap();
}

#[tokio::test]
async fn a_block_marked_twice_or_after_it_was_stored_never_undoes_the_person() {
    let dir = tempfile::tempdir().unwrap();
    let path = crate::ledger_path(dir.path());
    let agent = || -> Vec<Arc<dyn Provider>> { vec![Arc::new(Agent(|_| async { Ok(()) }))] };
    let hub = Hub::new(Ledger::open(&path).unwrap(), agent()).unwrap();
    let state = hub.state("agent", Transport::Private);
    lock(&hub.states).push(state.clone());
    let block = async || hub.routes().await.unwrap().remove(0).disabled;

    state.block_found("account suspended");
    hub.mark_found_blocks();
    hub.mark_found_blocks();
    assert!(marked(&path));
    state.block_found("account suspended");
    state.record_block("account suspended");
    let stored = block().await.unwrap();
    assert_eq!(stored.reason, "account suspended");
    // The recorder of the task may never run again after the ledger has the block.
    hub.enable_route("agent", stored.changed_ms, stored.confirm)
        .await
        .unwrap();
    hub.mark_found_blocks();
    assert!(!marked(&path));
    assert_eq!(block().await, None);
}
