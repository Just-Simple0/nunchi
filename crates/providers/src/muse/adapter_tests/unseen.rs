//! Events after the stored cursor that nunchi may not have read.
use super::*;
use crate::muse::tests::LIMIT;
use nunchi_core::{Error, ipc::Server, ledger_path, model::RouteBlock, socket_path};
use rusqlite::Connection;
use std::pin::pin;
use tokio::{sync::Notify, time::timeout};

const MAY_MISS: &str = "확인하지 못했을 수 있어";

fn typed(seq: u64) -> Value {
    json!({"seq":seq,"event_name":"message.user","display_text":"secret-typed"})
}

fn push(seq: u64, text: &str) -> Value {
    json!({"seq":seq,"event_name":"message.assistant","message_id":"p",
        "reply_to_message_id":"p","display_text":text})
}

fn message(seq: u64, text: &str) -> Value {
    json!({"seq":seq,"event_name":"message.assistant","status":"done","display_text":text})
}

fn start_at(rig: &Rig, cursor: &str) {
    Ledger::open(&ledger_path(rig.home.path()))
        .unwrap()
        .set_provider_state("muse", "cursor:test-vm", cursor)
        .unwrap();
}

fn cursor(rig: &Rig) -> String {
    Connection::open(ledger_path(rig.home.path()))
        .unwrap()
        .query_row(
            "SELECT value FROM provider_state WHERE key LIKE 'cursor:sha256:%'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

fn newest(log: &[Value], count: usize) -> (i32, Value) {
    let tail = &log[log.len().saturating_sub(count)..];
    (200, history(tail.to_vec().into()))
}

/// Answers the query with limit 100.
type Wide = fn(&[Value]) -> (i32, Value);
const FULL: Wide = |log| newest(log, 100);
const CUT: Wide = |log| newest(log, 30);
const REFUSED: Wide = |_| (400, json!({}));
const EMPTY: Wide = |_| (200, history(json!([])));
// Also closes the connection.
const OVERSIZED: Wide = |_| (200, Value::String("a".repeat(4 * 1024 * 1024)));

/// Runs a task against the conversation `log`, to which sending adds the answer. Returns the
/// task and how often it was sent.
async fn run_on(rig: &Rig, log: &mut Vec<Value>, wide: Wide) -> (Task, usize) {
    let mut posts = 0;
    let done = rig
        .run(|path, b| match path {
            "/chat/history?limit=1" => newest(log, 1),
            "/chat/history?limit=30" => newest(log, 30),
            "/chat/history?limit=100" => wide(log),
            "/chat/stream" => {
                posts += 1;
                let last = log.last().unwrap()["seq"].as_u64().unwrap();
                log.push(message(last + 1, "ok"));
                normal(path, b)
            }
            _ => normal(path, b),
        })
        .await;
    (done, posts)
}

async fn sends(rig: &Rig, log: &mut Vec<Value>, wide: Wide) {
    let (done, posts) = run_on(rig, log, wide).await;
    assert_eq!(
        (done.result.as_ref().map(|text| text.raw()), posts),
        (Some("ok"), 1),
        "{:?}",
        done.error
    );
    assert_eq!(rig.hub.routes().await.unwrap()[0].disabled, None);
}

/// Runs a task that must not be sent and returns the block it left.
async fn blocks(rig: &Rig, log: &mut Vec<Value>, wide: Wide) -> RouteBlock {
    let (done, posts) = run_on(rig, log, wide).await;
    assert_eq!((done.state, posts), (TaskState::Failed, 0));
    let route = rig.hub.routes().await.unwrap().remove(0);
    route
        .disabled
        .unwrap_or_else(|| panic!("not blocked: {:?}", done.error))
}

async fn enable(rig: &Rig, block: RouteBlock) {
    rig.hub
        .enable_route("muse", block.changed_ms, block.confirm)
        .await
        .unwrap();
}

/// The recorded notices, none of which may hold what was said in the app.
async fn notices(rig: &Rig) -> Vec<String> {
    let events = rig.events().await;
    assert!(!format!("{events:?}").contains("secret-"), "{events:?}");
    unstored(&events).into_iter().map(str::to_owned).collect()
}

#[tokio::test]
async fn wider_read_that_reaches_the_cursor_leaves_no_doubt() {
    let rig = Rig::new("").await;
    start_at(&rig, "10");
    let mut log: Vec<_> = (1..=60).map(typed).collect();
    log[19] = message(20, "secret-answer");
    sends(&rig, &mut log, FULL).await;
    let notes = notices(&rig).await;
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("비서 메시지 1건"), "{notes:?}");
    assert!(!notes[0].contains(MAY_MISS), "{notes:?}");
}

#[tokio::test]
async fn unread_span_is_noted_once_and_the_task_is_sent() {
    for (wide, count) in [
        (FULL, 100),
        (CUT, 30),
        (REFUSED, 30),
        (EMPTY, 30),
        (OVERSIZED, 30),
    ] {
        let rig = Rig::new("").await;
        start_at(&rig, "1");
        let mut log: Vec<_> = (1..=200).map(|seq| message(seq, "secret-answer")).collect();
        sends(&rig, &mut log, wide).await;
        // The next task has nothing left to say about the same span.
        sends(&rig, &mut log, wide).await;
        let notes = notices(&rig).await;
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].contains(&format!("적어도 {count}건")) && notes[0].contains(MAY_MISS),
            "{notes:?}"
        );
    }
}

#[tokio::test]
async fn unread_span_before_an_unfinished_message_is_noted_once() {
    let rig = Rig::new("").await;
    start_at(&rig, "1");
    let mut log: Vec<_> = (1..=200).map(|seq| message(seq, "secret-answer")).collect();
    // The oldest event of the first window never completes and then falls out of the window.
    log[170]["status"] = "".into();
    sends(&rig, &mut log, REFUSED).await;
    sends(&rig, &mut log, REFUSED).await;
    let notes = notices(&rig).await;
    let doubts = notes.iter().filter(|note| note.contains(MAY_MISS));
    assert_eq!(doubts.count(), 1, "{notes:?}");
    // It was not seen complete, so the count stays a lower bound.
    assert!(notes[1].contains("적어도 29건"), "{notes:?}");
}

#[tokio::test]
async fn unread_span_is_not_noted_again_after_a_failed_send() {
    let rig = Rig::new("").await;
    start_at(&rig, "1");
    let mut log: Vec<_> = (1..=200).map(|seq| message(seq, "secret-answer")).collect();
    log[170]["status"] = "".into();
    let failed = rig
        .run(|path, b| match path {
            "/chat/history?limit=1" => newest(&log, 1),
            "/chat/history?limit=30" => newest(&log, 30),
            "/chat/stream" => (502, json!({})),
            _ => normal(path, b),
        })
        .await;
    assert!(failed.error.unwrap().raw().contains("vm_unavailable"));
    sends(&rig, &mut log, REFUSED).await;
    let notes = notices(&rig).await;
    let doubts = notes.iter().filter(|note| note.contains(MAY_MISS));
    assert_eq!(doubts.count(), 1, "{notes:?}");
}

#[tokio::test]
async fn skipped_numbers_never_stop_a_task() {
    // The window reaches the stored cursor in the first case and cannot in the second.
    for (start, doubts) in [("5", 0), ("7", 1)] {
        let rig = Rig::new("").await;
        start_at(&rig, start);
        let mut log: Vec<_> = [5, 9, 14, 20].map(typed).into();
        if start == "7" {
            log.remove(0);
        }
        sends(&rig, &mut log, FULL).await;
        sends(&rig, &mut log, FULL).await;
        let notes = notices(&rig).await;
        assert_eq!(notes.len(), doubts, "{notes:?}");
        assert!(notes.iter().all(|note| note.contains(MAY_MISS)));
    }
}

#[tokio::test]
async fn unread_span_while_waiting_is_noted_once_and_stops_nothing() {
    for wide in [REFUSED, EMPTY] {
        let rig = Rig::new("").await;
        let mut log = Vec::new();
        let done = rig
            .run(|path, b| match path {
                "/chat/history?limit=30" => newest(&log, 30),
                "/chat/history?limit=100" => wide(&log),
                "/chat/stream" => {
                    // Other events: what is typed in the app during a task is recorded on purpose.
                    log.extend((1..=149).map(|seq| json!({"seq":seq,"event_name":"tool"})));
                    log.push(message(150, "ok"));
                    normal(path, b)
                }
                _ => normal(path, b),
            })
            .await;
        assert_eq!(
            done.result.as_ref().map(|text| text.raw()),
            Some("ok"),
            "{:?}",
            done.error
        );
        sends(&rig, &mut log, wide).await;
        let notes = notices(&rig).await;
        assert!(notes.len() == 1 && notes[0].contains(MAY_MISS), "{notes:?}");
    }
}

#[tokio::test]
async fn messages_held_back_by_an_unfinished_one_are_noted_when_they_slide_away() {
    let rig = Rig::new("").await;
    let mut log = Vec::new();
    let mut polls = 0;
    let done = rig
        .run(|path, b| match path {
            "/chat/history?limit=30" => {
                polls += 1;
                if polls == 2 {
                    // The window now starts at 11, after messages seen but not yet handled.
                    log.extend((21..=39).map(|seq| json!({"seq":seq,"event_name":"tool"})));
                    log.push(message(40, "ok"));
                }
                newest(&log, 30)
            }
            "/chat/history?limit=100" => REFUSED(&log),
            "/chat/stream" => {
                log.push(message(1, "unfinished"));
                log[0]["status"] = "".into();
                log.extend((2..=20).map(|seq| json!({"seq":seq,"event_name":"tool"})));
                normal(path, b)
            }
            _ => normal(path, b),
        })
        .await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("ok"),
        "{:?}",
        done.error
    );
    let notes = notices(&rig).await;
    assert!(notes.len() == 1 && notes[0].contains(MAY_MISS), "{notes:?}");
}

#[tokio::test]
async fn count_while_waiting_is_a_lower_bound_if_the_wider_read_is_empty() {
    let rig = Rig::new("").await;
    start_at(&rig, "10");
    let mut log: Vec<_> = (1..=13).map(|seq| message(seq, "secret-answer")).collect();
    // Unfinished when the task is sent, and out of the window before it is seen complete.
    log[10]["status"] = "".into();
    let done = rig
        .run(|path, b| match path {
            "/chat/history?limit=1" => newest(&log, 1),
            "/chat/history?limit=30" => newest(&log, 30),
            "/chat/history?limit=100" => EMPTY(&log),
            "/chat/stream" => {
                log.extend((14..=40).map(|seq| json!({"seq":seq,"event_name":"tool"})));
                log.push(message(41, "ok"));
                normal(path, b)
            }
            _ => normal(path, b),
        })
        .await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("ok"),
        "{:?}",
        done.error
    );
    let notes = notices(&rig).await;
    assert!(
        notes.len() == 1 && notes[0].contains("적어도 2건"),
        "{notes:?}"
    );
}

#[tokio::test]
async fn warnings_in_the_wider_window_block_one_by_one_before_anything_is_sent() {
    let rig = Rig::new("").await;
    start_at(&rig, "10");
    let mut log: Vec<_> = (1..=60).map(typed).collect();
    log[19] = push(20, "suspended secret-notice");
    log[49] = push(50, "warning secret-notice");
    for (reason, seq) in [("suspend", "20"), ("warning", "50")] {
        let block = blocks(&rig, &mut log, FULL).await;
        assert_eq!((block.reason.raw(), cursor(&rig).as_str()), (reason, seq));
        enable(&rig, block).await;
    }
    sends(&rig, &mut log, FULL).await;
    assert!(notices(&rig).await.is_empty());
}

#[tokio::test]
async fn warning_after_an_unread_span_blocks_and_still_notes_the_span() {
    let rig = Rig::new("").await;
    start_at(&rig, "1");
    let mut log: Vec<_> = (1..=200).map(typed).collect();
    log[189] = push(190, "warning secret-notice");
    let block = blocks(&rig, &mut log, REFUSED).await;
    assert_eq!(block.reason, "warning");
    enable(&rig, block).await;
    sends(&rig, &mut log, REFUSED).await;
    let notes = notices(&rig).await;
    assert!(notes.len() == 1 && notes[0].contains(MAY_MISS), "{notes:?}");
}

#[tokio::test]
async fn account_refusal_of_the_wider_read_still_blocks() {
    let rig = Rig::new("").await;
    start_at(&rig, "1");
    let mut log: Vec<_> = (1..=200).map(typed).collect();
    let block = blocks(&rig, &mut log, |_| (403, json!({}))).await;
    assert_eq!(block.reason, "forbidden: HTTP 403");
}

#[tokio::test]
async fn warning_already_read_outranks_an_account_refusal_of_the_wider_read() {
    let rig = Rig::new("").await;
    start_at(&rig, "1");
    let mut log: Vec<_> = (1..=200).map(typed).collect();
    log[189] = push(190, "warning secret-notice");
    let block = blocks(&rig, &mut log, |_| (403, json!({}))).await;
    assert_eq!(block.reason, "warning");
    assert_eq!(cursor(&rig), "1", "the span is still to be checked");
}

#[tokio::test]
async fn warning_in_the_first_query_leaves_older_ones_to_be_reviewed() {
    let rig = Rig::new("").await;
    start_at(&rig, "1");
    let mut log = vec![push(2, "suspended"), typed(3), push(4, "warning")];
    for (reason, seq) in [("suspend", "2"), ("warning", "4")] {
        let block = blocks(&rig, &mut log, FULL).await;
        assert_eq!((block.reason.raw(), cursor(&rig).as_str()), (reason, seq));
        enable(&rig, block).await;
    }
    sends(&rig, &mut log, FULL).await;
}

#[tokio::test]
async fn warning_in_the_first_query_blocks_even_if_the_rest_cannot_be_read() {
    let rig = Rig::new("").await;
    start_at(&rig, "1");
    rig.run(|path, b| match path {
        "/chat/history?limit=1" => (200, history(json!([push(4, "warning")]))),
        "/chat/history?limit=30" => (500, json!({})),
        "/chat/stream" => panic!("sent after a warning"),
        _ => normal(path, b),
    })
    .await;
    let block = rig.hub.routes().await.unwrap().remove(0).disabled.unwrap();
    assert_eq!(block.reason, "warning");
    assert_eq!(cursor(&rig), "1", "the span is still to be checked");
}

#[tokio::test]
async fn warning_in_only_one_of_two_reads_still_blocks() {
    let log = |last: u64, warned: u64, text: &str| -> Vec<Value> {
        let mut log: Vec<_> = (1..=last).map(typed).collect();
        log[warned as usize - 1] = push(warned, text);
        log
    };
    // The first two differ between limit=1 and limit=30, the others between 30 and 100.
    for (last, warned, texts) in [
        (4, 4, ["suspended", "", ""]),
        (4, 4, ["", "suspended", ""]),
        (60, 50, ["", "", "suspended"]),
        (60, 50, ["", "suspended", ""]),
    ] {
        let rig = Rig::new("").await;
        start_at(&rig, "1");
        let [first, narrow, wide] = texts.map(|text| log(last, warned, text));
        rig.run(|path, b| match path {
            "/chat/history?limit=1" => newest(&first, 1),
            "/chat/history?limit=30" => newest(&narrow, 30),
            "/chat/history?limit=100" => newest(&wide, 100),
            "/chat/stream" => panic!("sent after a warning: {texts:?}"),
            _ => normal(path, b),
        })
        .await;
        let block = rig.hub.routes().await.unwrap().remove(0).disabled.unwrap();
        assert_eq!(block.reason, "suspend", "{texts:?}");
        assert_eq!(cursor(&rig), warned.to_string(), "{texts:?}");
    }
}

fn refuse_notices(rig: &Rig) -> Connection {
    let db = Connection::open(ledger_path(rig.home.path())).unwrap();
    db.execute_batch(&format!(
        "CREATE TRIGGER refuse BEFORE INSERT ON events WHEN NEW.text LIKE '%{MAY_MISS}%'
         BEGIN SELECT RAISE(ABORT,'notice refused'); END;"
    ))
    .unwrap();
    db
}

#[tokio::test]
async fn refused_notice_before_sending_leaves_the_span_for_the_next_task() {
    let rig = Rig::new("").await;
    start_at(&rig, "1");
    let mut log: Vec<_> = (1..=200).map(typed).collect();
    let db = refuse_notices(&rig);
    let (done, posts) = run_on(&rig, &mut log, REFUSED).await;
    assert!(done.error.unwrap().raw().contains("notice refused"));
    assert_eq!((posts, cursor(&rig).as_str()), (0, "1"));
    db.execute_batch("DROP TRIGGER refuse").unwrap();
    sends(&rig, &mut log, REFUSED).await;
    assert_eq!(notices(&rig).await.len(), 1);
}

#[tokio::test]
async fn refused_notice_before_a_warning_still_blocks_once() {
    let rig = Rig::new("").await;
    start_at(&rig, "1");
    let mut log: Vec<_> = (1..=200).map(typed).collect();
    log[189] = push(190, "warning secret-notice");
    let db = refuse_notices(&rig);
    let block = blocks(&rig, &mut log, REFUSED).await;
    assert_eq!(
        (block.reason.raw(), cursor(&rig).as_str()),
        ("warning", "190")
    );
    db.execute_batch("DROP TRIGGER refuse").unwrap();
    enable(&rig, block).await;
    sends(&rig, &mut log, REFUSED).await;
    // The block passed the span, so its notice is lost.
    assert!(notices(&rig).await.is_empty());
}

#[tokio::test]
async fn warning_after_an_unread_span_blocks_even_if_the_daemon_stops_during_a_ledger_write() {
    let mut rig = Rig::new("").await;
    start_at(&rig, "1");
    let mut log: Vec<_> = (1..=200).map(typed).collect();
    log[189] = push(190, "warning secret-notice");
    let path = ledger_path(rig.home.path());
    let db = Connection::open(&path).unwrap();
    let server = Server::bind(&socket_path(rig.home.path())).await.unwrap();
    let reading = Notify::new();
    let found = async {
        reading.notified().await;
        // Free again once the task has found the warning.
        drop(rig.muse.queue.lock().await);
    };
    tokio::select! {
        done = rig.run(|path, b| match path {
            "/chat/history?limit=1" => newest(&log, 1),
            "/chat/history?limit=30" => newest(&log, 30),
            "/chat/history?limit=100" => {
                db.execute_batch("BEGIN IMMEDIATE").unwrap();
                reading.notify_one();
                (400, json!({}))
            }
            "/chat/stream" => panic!("sent after a warning"),
            _ => normal(path, b),
        }) => panic!("ended while the ledger was held: {done:?}"),
        () = found => {}
    }
    let mut stopping = pin!(server.run(rig.hub.clone(), async {}));
    tokio::select! {
        biased;
        done = &mut stopping => panic!("stopped while the ledger was held: {done:?}"),
        () = std::future::ready(()) => {}
    }
    db.execute_batch("COMMIT").unwrap();
    timeout(LIMIT, stopping).await.unwrap().unwrap();

    blocked_after_restart(&mut rig).await;
}

async fn blocked_after_restart(rig: &mut Rig) {
    let settings = rig.muse.queue.lock().await.settings.clone();
    rig.muse = Arc::new(Muse::new(settings, rig.store.clone(), rig.home.path()));
    let ledger = Ledger::open(&ledger_path(rig.home.path())).unwrap();
    rig.hub = Arc::new(Hub::new(ledger, vec![rig.muse.clone()]).unwrap());
    let block = rig.hub.routes().await.unwrap().remove(0).disabled;
    assert_eq!(block.expect("the block was lost").reason, "warning");
    let next = rig.hub.submit("muse", "question").await;
    assert!(matches!(next, Err(Error::RouteDisabled { .. })), "{next:?}");
}

/// Stops the daemon while Muse does not answer `unanswered`, which reads further back than a
/// warning already seen.
async fn stop_while_reading_on(unanswered: &str, polling: bool, busy: bool) {
    let mut rig = Rig::new("").await;
    let mut log: Vec<_> = (1..=200)
        .map(|seq| json!({"seq":seq,"event_name":"tool"}))
        .collect();
    log[199] = push(200, "warning secret-notice");
    if !polling {
        start_at(&rig, "1");
    }
    let db = Connection::open(ledger_path(rig.home.path())).unwrap();
    let server = Server::bind(&socket_path(rig.home.path())).await.unwrap();
    let reading = Notify::new();
    let mut posts = 0;
    {
        let fake = &rig.fake;
        let mut gateway = pin!(async {
            loop {
                fake.serve(0, |_, req| {
                    if req.path == unanswered && (posts > 0 || !polling) {
                        if busy {
                            db.execute_batch("BEGIN IMMEDIATE").unwrap();
                        }
                        reading.notify_one();
                        return vec![];
                    }
                    let (status, value) = match req.path.as_str() {
                        "/chat/history?limit=1" if polling => normal(&req.path, &req.body),
                        "/chat/history?limit=1" => newest(&log, 1),
                        "/chat/history?limit=30" => newest(&log, 30),
                        "/chat/stream" => {
                            posts += 1;
                            normal(&req.path, &req.body)
                        }
                        _ => normal(&req.path, &req.body),
                    };
                    vec![FrameKind::Response(ApplicationResponse {
                        status,
                        body: value.to_string().into_bytes(),
                        end_body: true,
                        ..Default::default()
                    })]
                })
                .await;
            }
        });
        rig.hub.submit("muse", "question").await.unwrap();
        tokio::select! {
            () = &mut gateway => unreachable!(),
            read = timeout(LIMIT, reading.notified()) => read.expect("Muse did not read on"),
        }
        let mut stopping = pin!(server.run(rig.hub.clone(), async {}));
        tokio::select! {
            biased;
            done = &mut stopping => panic!("stopped before the task did: {done:?}"),
            () = std::future::ready(()) => {}
        }
        if busy {
            db.execute_batch("COMMIT").unwrap();
        }
        tokio::select! {
            () = &mut gateway => unreachable!(),
            done = timeout(LIMIT, stopping) => done.unwrap().unwrap(),
        }
    }
    assert_eq!(posts, usize::from(polling), "sent after a warning");
    assert_eq!(cursor(&rig), if polling { "0" } else { "1" });
    blocked_after_restart(&mut rig).await;
}

#[tokio::test]
async fn warning_already_read_blocks_if_the_daemon_stops_while_reading_on() {
    for busy in [false, true] {
        stop_while_reading_on("/chat/history?limit=30", false, busy).await;
        for polling in [false, true] {
            stop_while_reading_on("/chat/history?limit=100", polling, busy).await;
        }
    }
}

#[tokio::test]
async fn refused_notice_while_waiting_leaves_the_span_for_the_next_task() {
    let rig = Rig::new("").await;
    let db = refuse_notices(&rig);
    let mut log = Vec::new();
    let done = rig
        .run(|path, b| match path {
            "/chat/history?limit=30" => newest(&log, 30),
            "/chat/stream" => {
                log.extend((1..=150).map(|seq| json!({"seq":seq,"event_name":"tool"})));
                normal(path, b)
            }
            _ => normal(path, b),
        })
        .await;
    assert!(done.error.unwrap().raw().contains("notice refused"));
    assert_eq!(cursor(&rig), "0");
    db.execute_batch("DROP TRIGGER refuse").unwrap();
    sends(&rig, &mut log, REFUSED).await;
    assert_eq!(notices(&rig).await.len(), 1);
}

#[tokio::test]
async fn warning_already_read_blocks_even_if_the_connection_cannot_be_reopened() {
    let rig = Rig::new("").await;
    start_at(&rig, "1");
    let mut log: Vec<_> = (1..=60).map(typed).collect();
    log[49] = push(50, "warning secret-notice");
    rig.run(|path, b| match path {
        "/chat/history?limit=1" => newest(&log, 1),
        "/chat/history?limit=30" => newest(&log, 30),
        "/chat/history?limit=100" => {
            // Without a stored session the reconnect fails.
            assert!(rig.store.delete(&rig.account).unwrap());
            OVERSIZED(&log)
        }
        "/chat/stream" => panic!("sent after a warning"),
        _ => normal(path, b),
    })
    .await;
    let block = rig.hub.routes().await.unwrap().remove(0).disabled.unwrap();
    assert_eq!(block.reason, "warning");
    assert_eq!(cursor(&rig), "1", "the span is still to be checked");
}

#[tokio::test]
async fn reconnect_renews_a_token_the_gateway_no_longer_accepts() {
    let rig = Rig::new("").await;
    start_at(&rig, "1");
    let mut log: Vec<_> = (1..=60).map(typed).collect();
    let mut handle = |_: ServiceType, req: super::super::wire::ApplicationRequest| {
        let (status, value) = match req.path.as_str() {
            "/chat/history?limit=1" => newest(&log, 1),
            "/chat/history?limit=30" => newest(&log, 30),
            "/chat/history?limit=100" => OVERSIZED(&log),
            "/chat/stream" => {
                log.push(message(61, "ok"));
                normal(&req.path, &req.body)
            }
            _ => normal(&req.path, &req.body),
        };
        vec![FrameKind::Response(ApplicationResponse {
            status,
            body: value.to_string().into_bytes(),
            end_body: true,
            ..Default::default()
        })]
    };
    let server = async {
        rig.fake.serve(0, &mut handle).await;
        rig.fake.unauthorized().await;
        loop {
            rig.fake.serve(0, &mut handle).await;
        }
    };
    let done = tokio::select! {
        done = run(&rig.hub) => done,
        () = server => unreachable!(),
    };
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("ok"),
        "{:?}",
        done.error
    );
    assert_eq!(rig.count("/api/hatch/token"), 2);
}
