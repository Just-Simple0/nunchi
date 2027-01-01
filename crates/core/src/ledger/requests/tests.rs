use super::*;
use crate::request::{Refusal::*, RequestOutcome::*, RequestStatus::*};
use std::path::Path;

fn ledger() -> Ledger {
    let db = Ledger::open(Path::new(":memory:")).unwrap();
    db.lock()
        .execute_batch("INSERT INTO request_senders VALUES ('a',0),('c',0)")
        .unwrap();
    db
}

fn new(key: &str) -> NewRequest<'_> {
    NewRequest {
        requester: "a",
        recipient: "b",
        text: "한글",
        idempotency_key: key,
    }
}

fn file(db: &Ledger, req: NewRequest<'_>, now: i64) -> RequestOutcome {
    db.file(req, |id| matches!(id, "a" | "b" | "c"), now)
        .unwrap()
}

fn one(out: RequestOutcome) -> RequestView {
    let Request(view) = out else {
        panic!("expected a request")
    };
    view
}

#[test]
fn bad_keys_empty_text_and_invalid_recipients_are_refusals() {
    let db = ledger();
    for key in ["", "a b", "키", "\n", &"a".repeat(129)] {
        assert!(matches!(file(&db, new(key), 0), Refused(InvalidKey)));
    }
    for text in ["", "\u{200b}\u{2066}", " \t\n\u{200b}"] {
        assert!(matches!(
            file(&db, NewRequest { text, ..new("1") }, 0),
            Refused(Empty)
        ));
    }
    for recipient in ["a", "unknown"] {
        assert!(matches!(
            file(
                &db,
                NewRequest {
                    recipient,
                    ..new("1")
                },
                0
            ),
            Refused(InvalidRecipient)
        ));
    }
    one(file(&db, new(&"x".repeat(128)), 0));
}

#[test]
fn invisible_only_requests_leave_all_slots_for_visible_scripts_and_emoji() {
    let db = ledger();
    for (i, text) in ["\u{fe0f}", "\u{2800}", " \t\u{2800}\n\u{fe0f} "]
        .into_iter()
        .enumerate()
    {
        assert!(matches!(
            file(
                &db,
                NewRequest {
                    text,
                    ..new(&i.to_string())
                },
                0
            ),
            Refused(Empty)
        ));
    }
    assert!(
        matches!(db.list("a",0).unwrap(), List(page) if page.requests.is_empty() && !page.more)
    );
    for (key, text) in [("4", "❤️"), ("5", "👩‍🔬"), ("6", "한글 नमस्ते مرحبا 𐀀")]
    {
        one(file(&db, NewRequest { text, ..new(key) }, 0));
    }
}

#[test]
fn cleaned_records_only_non_line_changes_on_first_filing() {
    for (original, replay, cleaned) in [
        ("a\r\nb", "a\nb", false),
        ("a\rb", "ab", false),
        ("a\u{2028}b\u{2029}", "a\nb\n", false),
        ("a\tb", "a\t\u{200b}b", false),
        ("a\r\n\u{202e}b", "a\nb", true),
        ("a\u{200b}b", "ab", true),
        ("a\u{2013}b", "a-b", true),
    ] {
        let db = ledger();
        let mut id = None;
        for text in [original, replay] {
            let view = one(file(&db, NewRequest { text, ..new("1") }, 0));
            assert_eq!(&view.id, id.get_or_insert_with(|| view.id.clone()));
            assert!(serde_json::to_value(view).unwrap().get("cleaned").is_none());
            let owner = db.agent_requests(&RequestQuery::default(), 0).unwrap();
            assert_eq!(owner.requests.len(), 1);
            let row = &owner.requests[0];
            assert!(row.text == crate::text::sanitize(original));
            assert_eq!(serde_json::to_value(row).unwrap()["cleaned"], cleaned);
        }
    }
}

#[test]
fn sanitized_scalars_are_counted_without_cutting_or_trimming() {
    let db = ledger();
    let exact = format!(" {} ", "🌊".repeat(19_998));
    let send = |text: &str| file(&db, NewRequest { text, ..new("1") }, 0);
    assert!(matches!(send(&format!("{exact}가")), Refused(TooLong)));
    let view = one(send(&format!("\u{200b}{exact}")));
    let owner = db
        .agent_requests(&RequestQuery::default(), 0)
        .unwrap()
        .requests
        .pop()
        .unwrap();
    assert!(owner.text == exact && owner.id == view.id && !owner.nonce.is_empty());
    let json = serde_json::to_string(&view).unwrap();
    assert!(!json.contains(&owner.nonce) && !json.contains("idempotency_key"));
    assert!(view.next.is_some());
}

#[test]
fn replay_precedes_pending_limit_switch_and_recipient_checks() {
    let db = ledger();
    let first = one(file(&db, new("1"), 0));
    for key in ["2", "3"] {
        one(file(&db, new(key), 0));
    }
    assert!(matches!(file(&db, new("4"), 0), Refused(TooManyOpen)));
    assert_eq!(one(file(&db, new("1"), 0)).id, first.id);
    one(file(
        &db,
        NewRequest {
            requester: "c",
            ..new("1")
        },
        0,
    ));
    db.lock()
        .execute_batch(
            "UPDATE agent_requests SET state='declined', decided_ms=1 WHERE requester='a';
             DELETE FROM request_senders",
        )
        .unwrap();
    let replay = one(db
        .file(
            NewRequest {
                text: "한\u{200b}글",
                ..new("1")
            },
            |_| false,
            1,
        )
        .unwrap());
    assert_eq!((replay.id, replay.state), (first.id, Declined));
    for req in [
        NewRequest {
            text: "",
            ..new("1")
        },
        NewRequest {
            recipient: "unknown",
            ..new("1")
        },
    ] {
        assert!(matches!(file(&db, req, 1), Refused(KeyReused)));
    }
    assert!(matches!(
        file(
            &db,
            NewRequest {
                text: "",
                ..new("4")
            },
            1
        ),
        Refused(Off)
    ));
    assert!(db.history(&Default::default()).unwrap().is_empty());
}

#[test]
fn decided_requests_count_until_exactly_one_day() {
    let db = ledger();
    for i in 0..10 {
        one(file(&db, new(&i.to_string()), i));
        db.lock()
            .execute(
                "UPDATE agent_requests SET state='declined', decided_ms=?1 WHERE state='pending'",
                [i],
            )
            .unwrap();
    }
    assert!(matches!(
        file(&db, new("next"), 86_399_999),
        Refused(DailyLimit)
    ));
    one(file(&db, new("0"), 86_399_999));
    one(file(&db, new("next"), 86_400_000));
    assert!(matches!(
        file(&db, new("more"), 86_400_000),
        Refused(DailyLimit)
    ));
}

#[test]
fn confirmed_requests_count_toward_the_daily_limit() {
    let db = ledger();
    db.lock().execute_batch(
        "INSERT INTO tasks(id,agent,prompt,state,created_ms,updated_ms)
         VALUES ('task','b','x','submitted',0,0);
         INSERT INTO agent_requests VALUES ('first','a','b','x','n','first','confirmed',0,259200000,0,'task',0);"
    ).unwrap();
    for i in 1..10 {
        db.lock().execute(
            "INSERT INTO agent_requests VALUES (?1,'a','b','x','n',?1,'declined',?2,?3,?2,NULL,0)",
            params![i.to_string(),i,i+EXPIRY_MS],
        ).unwrap();
    }
    assert!(matches!(file(&db, new("next"), 10), Refused(DailyLimit)));
}

#[test]
fn owner_id_selects_only_the_requested_row() {
    let db = ledger();
    let id = one(file(&db, new("1"), 0)).id;
    one(file(&db, new("2"), 1));
    let query = RequestQuery {
        id: Some(id.clone()),
        state: None,
    };
    let page = db.agent_requests(&query, 2).unwrap();
    assert!(!page.more);
    let rows = page.requests;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id);
}

#[test]
fn owner_page_keeps_the_last_decision_even_when_filed_first() {
    let db = ledger();
    let first = one(file(&db, new("first"), 0)).id;
    for now in 1..=10 {
        let key = now.to_string();
        let req = NewRequest {
            requester: "c",
            ..new(&key)
        };
        let id = one(file(&db, req, now)).id;
        db.with_requests(|| now, |tx| tx.decline(&id)).unwrap();
    }
    let query = RequestQuery::default();
    let before = db.agent_requests(&query, 11).unwrap();
    let row = &before.requests[0];
    assert_eq!(row.id, first);
    let shown = request_message(
        Language::Ko,
        Asked {
            requester: &row.requester,
            recipient: &row.recipient,
            text: row.text.raw(),
            nonce: &row.nonce,
        },
    );
    let route = (crate::model::Transport::Local, None, None);
    let ((decision, _), _) = db
        .with_requests(|| 12, |tx| tx.confirm(row, route, (Language::Ko, &shown)))
        .unwrap();
    assert!(matches!(decision, D::Delivered(_)));
    let after = db.agent_requests(&query, 13).unwrap();
    assert!(after.more);
    assert_eq!(after.requests[0].id, first);
    assert!(
        after
            .requests
            .iter()
            .filter_map(|r| r.decided_ms)
            .eq([12, 10, 9, 8, 7, 6, 5, 4, 3, 2])
    );
}

#[test]
fn owner_page_keeps_all_pending_before_newest_decisions() {
    let db = ledger();
    let mut waiting = Vec::new();
    for requester in ["a", "c"] {
        for i in 0..3 {
            waiting.push(
                one(file(
                    &db,
                    NewRequest {
                        requester,
                        ..new(&i.to_string())
                    },
                    i,
                ))
                .id,
            );
        }
    }
    for i in 3..10 {
        db.lock().execute(
            "INSERT INTO agent_requests VALUES (?1,'c','b','x','n',?1,'declined',?2,?3,?2,NULL,0)",
            params![i.to_string(),i,i+EXPIRY_MS],
        ).unwrap();
    }
    let page = db.agent_requests(&RequestQuery::default(), 10).unwrap();
    assert!(page.more);
    let rows = page.requests;
    assert_eq!(rows.len(), 10);
    assert!(rows[..6].iter().all(|r| waiting.contains(&r.id)));
    assert!(rows[6..].iter().map(|r| r.created_ms).eq([9, 8, 7, 6]));
}

#[test]
fn requester_page_keeps_the_newest_forty_including_old_pending() {
    let db = ledger();
    let mut ids = Vec::new();
    for i in 0..41 {
        let now = (i / 10) * DAY_MS + i;
        let id = one(file(&db, new(&i.to_string()), now)).id;
        if i != 20 {
            db.lock()
                .execute(
                    "UPDATE agent_requests SET state='declined',decided_ms=created_ms WHERE id=?1",
                    [&id],
                )
                .unwrap();
        }
        ids.push(id);
    }
    let List(page) = db.list("a", 4 * DAY_MS + 41).unwrap() else {
        panic!()
    };
    assert!(page.more);
    let rows = page.requests;
    assert_eq!(rows.len(), 40);
    assert!(rows.iter().map(|r| &r.id).eq(ids.iter().rev().take(40)));
    assert_eq!(rows[20].state, Pending);
}

#[test]
fn full_owner_page_of_four_byte_scalars_fits_the_ipc_reply() {
    let db = ledger();
    let body = "🌊".repeat(20_000);
    for i in 0..10 {
        let task = db.create_task("b", "x").unwrap();
        db.lock()
            .execute(
                "INSERT INTO agent_requests VALUES (?1,?2,?3,?4,?5,?6,'confirmed',?7,?8,?7,?9,0)",
                params![
                    uuid::Uuid::now_v7().to_string(),
                    "a".repeat(128),
                    "b".repeat(128),
                    body,
                    uuid::Uuid::new_v4().simple().to_string(),
                    i.to_string(),
                    i64::MAX - EXPIRY_MS,
                    i64::MAX,
                    task.id
                ],
            )
            .unwrap();
    }
    let page = db
        .agent_requests(&RequestQuery::default(), i64::MAX)
        .unwrap();
    assert_eq!(page.requests.len(), 10);
    assert!(!page.more);
    let bytes = serde_json::to_vec(&page).unwrap().len();
    println!("owner page bytes: {bytes}");
    assert!(bytes < crate::MAX_REPLY_BYTES);
}

#[test]
fn each_operation_expires_at_the_deadline_even_on_refusal() {
    let due = 259_200_000;
    for op in 0..5 {
        let db = ledger();
        let id = one(file(&db, new("1"), 0)).id;
        assert_eq!(one(db.get("a", &id, due - 1).unwrap()).state, Pending);
        match op {
            0 => assert_eq!(one(db.get("a", &id, due).unwrap()).state, Expired),
            1 => assert_eq!(one(file(&db, new("1"), due)).state, Expired),
            2 => assert!(
                matches!(db.list("a",due).unwrap(),List(page) if page.requests[0].state==Expired)
            ),
            3 => assert_eq!(
                db.agent_requests(&RequestQuery::default(), due)
                    .unwrap()
                    .requests[0]
                    .state,
                RequestState::Expired
            ),
            _ => assert!(matches!(file(&db, new(""), due), Refused(InvalidKey))),
        }
        let decided: i64 = db
            .lock()
            .query_row("SELECT decided_ms FROM agent_requests", [], |r| r.get(0))
            .unwrap();
        assert_eq!(decided, due);
        assert_eq!(one(db.get("a", &id, due + 1).unwrap()).state, Expired);
    }
}

#[test]
fn sweep_expires_overdue_rows_without_creating_tasks_or_events() {
    let db = ledger();
    one(file(&db, new("1"), 0));
    assert!(db.sweep().unwrap());
    assert!(!db.sweep().unwrap());
    let counts: (u32, u32, u32) = db
        .lock()
        .query_row(
            "SELECT (SELECT count(*) FROM tasks), (SELECT count(*) FROM events),
                (SELECT count(*) FROM agent_requests WHERE state='expired')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(counts, (0, 0, 1));
}

#[test]
fn dropped_write_keeps_neither_expiry_nor_new_request() {
    let db = ledger();
    one(file(&db, new("1"), 0));
    let result = db.request_transaction(300_000_000, |tx| {
        one(store(tx, new("2"), |_| true, 300_000_000)?);
        Err::<(), _>(crate::Error::ShuttingDown)
    });
    assert!(matches!(result, Err(crate::Error::ShuttingDown)));
    assert!(
        matches!(db.list("a",1).unwrap(),List(page) if page.requests.len()==1 && page.requests[0].state==Pending)
    );
}

#[test]
fn task_states_hide_provider_errors_and_waiting_details() {
    let db = ledger();
    let id = one(file(&db, new("1"), 0)).id;
    let task = db.create_task("b", "x").unwrap();
    db.lock()
        .execute(
            "UPDATE agent_requests SET state='confirmed', decided_ms=1, task_id=?1",
            [task.id],
        )
        .unwrap();
    for (state, expected) in [
        ("submitted", Submitted),
        ("working", Working),
        ("input_required", Working),
        ("awaiting_approval", Working),
        ("auth_required", Working),
        ("failed", Failed),
        ("completed", Completed),
    ] {
        db.lock()
            .execute(
                "UPDATE tasks SET state=?1,error='private',result='done'",
                [state],
            )
            .unwrap();
        let view = one(db.get("a", &id, 2).unwrap());
        assert_eq!(view.state, expected);
        assert!(
            view.answer.as_ref().map(|text| text.raw())
                == match state {
                    "completed" => Some("done"),
                    "failed" => Some("The task failed."),
                    _ => None,
                }
        );
    }
}

#[test]
fn quoted_windows_merge_across_senders_before_the_cut() {
    let left = format!("a{}", "b".repeat(31));
    let right = format!("{}c", "b".repeat(31));
    let prefix = "한".repeat(99_969);
    for reversed in [false, true] {
        let db = ledger();
        let task = db.create_task("b", "x").unwrap();
        let other = db.create_task("b", "y").unwrap();
        let mut rows = [("a", &left, &task.id), ("c", &right, &other.id)];
        if reversed {
            rows.reverse();
        }
        for (requester, nonce, task_id) in rows {
            let req = NewRequest {
                requester,
                ..new("1")
            };
            let id = one(file(&db, req, 0)).id;
            db.lock().execute(
                "UPDATE agent_requests SET state='confirmed', decided_ms=1, nonce=?2, task_id=?3 WHERE id=?1",
                params![id, nonce, task_id],
            ).unwrap();
        }
        let id = one(file(&db, new("1"), 2)).id;
        for overlap in [1, 31, 0] {
            let raw = format!("{prefix}{left}{}🌊끝", &right[overlap..]);
            db.lock()
                .execute(
                    "UPDATE tasks SET state='completed',result=?1 WHERE id=?2",
                    (&raw, &task.id),
                )
                .unwrap();
            let expected = format!("{prefix}[…]🌊끝");
            for out in [db.get("a", &id, 2).unwrap(), file(&db, new("1"), 2)] {
                let view = one(out);
                assert!(
                    view.answer.as_ref().map(|t| t.raw()) == Some(expected.as_str())
                        && !view.truncated,
                    "overlap={overlap}, reversed={reversed}"
                );
            }
            assert!(db.task(&task.id).unwrap().unwrap().result == Some(raw.into()));
        }
    }
}

#[test]
fn quoted_windows_preserve_near_matches_and_surrounding_unicode() {
    let db = ledger();
    let id = one(file(&db, new("1"), 0)).id;
    let task = db.create_task("b", "x").unwrap();
    let nonce = "abcdef01".repeat(4);
    db.lock()
        .execute(
            "UPDATE agent_requests SET state='confirmed', decided_ms=1, nonce=?1, task_id=?2",
            (&nonce, &task.id),
        )
        .unwrap();
    let near = format!(
        "{} {} {}",
        "0".repeat(64),
        nonce.to_uppercase(),
        &nonce[..31]
    );
    for (raw, expected, truncated) in [
        (format!("한{near}🌊"), format!("한{near}🌊"), false),
        (format!("한00{nonce}ff🌊"), "한00[…]ff🌊".into(), false),
        (
            format!("{}{nonce}", "x".repeat(99_998)),
            format!("{}[…", "x".repeat(99_998)),
            true,
        ),
    ] {
        db.lock()
            .execute("UPDATE tasks SET state='completed',result=?1", [&raw])
            .unwrap();
        let view = one(db.get("a", &id, 2).unwrap());
        assert!(view.answer == Some(expected.into()));
        assert_eq!(view.truncated, truncated);
    }
}

#[test]
fn reflected_nonce_is_removed_before_cutting_get_and_replay_only() {
    let db = ledger();
    let id = one(file(&db, new("1"), 0)).id;
    let nonce: String = db
        .lock()
        .query_row("SELECT nonce FROM agent_requests WHERE id=?1", [&id], |r| {
            r.get(0)
        })
        .unwrap();
    let task = db.create_task("b", "x").unwrap();
    db.lock()
        .execute(
            "UPDATE agent_requests SET state='confirmed', decided_ms=1, task_id=?1",
            [&task.id],
        )
        .unwrap();
    let prefix = "가".repeat(99_997);
    let near = &nonce[..nonce.len() - 1];
    for (raw, expected, cut) in [
        (
            format!("{nonce} {near} {nonce}"),
            format!("[…] {near} […]"),
            false,
        ),
        (format!("{prefix}{nonce}"), format!("{prefix}[…]"), false),
        (format!("{prefix}{nonce}끝"), format!("{prefix}[…]"), true),
    ] {
        db.lock()
            .execute("UPDATE tasks SET state='completed',result=?1", [&raw])
            .unwrap();
        for out in [db.get("a", &id, 2).unwrap(), file(&db, new("1"), 2)] {
            let view = one(out);
            assert!(view.answer.as_ref().map(|t| t.raw()) == Some(expected.as_str()));
            assert_eq!(view.truncated, cut);
        }
        assert!(db.task(&task.id).unwrap().unwrap().result == Some(raw.into()));
    }
}

#[test]
fn answers_stop_before_a_scalar_that_exceeds_the_escaped_utf16_budget() {
    let db = ledger();
    let id = one(file(&db, new("1"), 0)).id;
    let task = db.create_task("b", "x").unwrap();
    db.lock()
        .execute(
            "UPDATE agent_requests SET state='confirmed', decided_ms=1, task_id=?1",
            [task.id],
        )
        .unwrap();
    for (tail, keep) in [
        ("🌊", "🌊"),
        ("🌊가", "🌊"),
        ("가🌊", "가"),
        ("가\"", "가"),
        ("가\n", "가"),
    ] {
        let prefix = format!("\"\n{}", "한".repeat(99_994));
        db.lock()
            .execute(
                "UPDATE tasks SET state='completed',result=?1",
                [format!("{prefix}{tail}")],
            )
            .unwrap();
        let view = one(db.get("a", &id, 2).unwrap());
        assert_eq!(view.truncated, tail != keep);
        assert!(view.answer.unwrap() == format!("{prefix}{keep}"));
    }
}
