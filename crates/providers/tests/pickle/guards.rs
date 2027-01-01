//! Negative paths of the kill switch and the session binding: what must not be sent.

use std::sync::Arc;

use axum::http::StatusCode;
use nunchi_core::Error;
use nunchi_core::hub::Hub;
use nunchi_core::ledger::Ledger;
use nunchi_core::model::{ApprovalKind, ApprovalState, EventKind, TaskState};
use nunchi_core::provider::Provider;
use nunchi_providers::pickle::keychain::SecretStore;
use serde_json::json;

use crate::fake::{Backend, Failure, Fault, HEAD_SEQ, Step, assistant};
use crate::rig::{
    Rig, failing_post, history, hub, items, rig, rig_with, run, scripted, unanswered,
};

#[tokio::test]
async fn unrecognised_refusals_block_the_route_instead_of_asking_for_login() {
    let refresh = |body: &'static str| Backend {
        fail_refresh: Some(Failure::json(StatusCode::UNAUTHORIZED, body)),
        ..Backend::default()
    };
    for backend in [
        refresh(r#"{"detail":"unknown_reason"}"#),
        refresh(r#"{"error":{"code":"session_revoked_by_policy"}}"#),
        failing_post(Failure::json(StatusCode::TOO_MANY_REQUESTS, "{}")),
        failing_post(Failure {
            status: StatusCode::FORBIDDEN,
            content_type: "text/plain",
            body: "denied",
        }),
    ] {
        let rig = rig(backend, "").await;
        let done = run(&rig.hub, "hello").await;
        assert_eq!(done.state, TaskState::Failed);
        let error = done.error.unwrap();
        assert!(
            !error.raw().contains("run `nunchi login pickle`"),
            "{error:?}"
        );
        assert!(
            rig.hub.routes().await.unwrap()[0].disabled.is_some(),
            "{error:?}"
        );
    }
}

fn unavailable() -> Fault {
    Fault::Refused(Failure::json(StatusCode::SERVICE_UNAVAILABLE, "{}"))
}

#[tokio::test]
async fn polling_outlives_a_few_transient_failures_in_a_row() {
    let mut backend = scripted(vec![items(vec![assistant("답")])]);
    backend.delta_faults = [unavailable(), Fault::Cut(StatusCode::OK), unavailable()].into();
    let rig = rig(backend, "").await;
    let done = run(&rig.hub, "질문").await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("답"),
        "{:?}",
        done.error
    );
    let backend = rig.backend.lock().unwrap();
    assert_eq!(
        (backend.post_attempts, backend.refresh_tokens.len()),
        (1, 1)
    );
}

#[tokio::test]
async fn polling_gives_up_after_the_retries_and_keeps_the_route() {
    let mut backend = scripted(vec![items(vec![assistant("답")])]);
    backend.delta_faults = (0..5).map(|_| unavailable()).collect();
    let rig = rig(backend, "").await;
    let done = run(&rig.hub, "질문").await;
    assert_eq!(
        done.error.as_ref().map(|text| text.raw()),
        Some("Pickle returned HTTP 503 `-`")
    );
    assert_eq!(rig.backend.lock().unwrap().delta_faults.len(), 1);
    assert_eq!(rig.hub.routes().await.unwrap()[0].disabled, None);
}

#[tokio::test]
async fn a_prompt_is_never_posted_twice() {
    let failure = Failure::json(StatusCode::SERVICE_UNAVAILABLE, "{}");
    let rig = rig(failing_post(failure), "").await;
    let done = run(&rig.hub, "질문").await;
    assert_eq!(
        done.error.as_ref().map(|text| text.raw()),
        Some("Pickle returned HTTP 503 `-`")
    );
    assert_eq!(rig.backend.lock().unwrap().post_attempts, 1);
}

#[tokio::test]
async fn an_oversized_body_fails_the_task_without_a_retry() {
    let mut backend = scripted(vec![items(vec![assistant("답")])]);
    backend.delta_faults = [Fault::Huge(StatusCode::OK), unavailable()].into();
    let rig = rig(backend, "").await;
    let done = run(&rig.hub, "질문").await;
    let error = done.error.unwrap();
    assert!(error.raw().contains("larger than 16 MiB"), "{error:?}");
    assert_eq!(rig.backend.lock().unwrap().delta_faults.len(), 1);
}

#[tokio::test]
async fn a_refusal_with_an_oversized_or_cut_body_turns_the_route_off_by_its_status() {
    for fault in [
        Fault::Huge(StatusCode::UNAUTHORIZED),
        Fault::Cut(StatusCode::UNAUTHORIZED),
    ] {
        let mut backend = scripted(vec![items(vec![assistant("답")])]);
        backend.delta_faults = [fault, unavailable()].into();
        let rig = rig(backend, "").await;
        let error = run(&rig.hub, "질문").await.error.unwrap();
        assert!(
            error.raw().contains("(HTTP 401, `non-JSON body`)"),
            "{error:?}"
        );
        assert!(rig.hub.routes().await.unwrap()[0].disabled.is_some());
        assert_eq!(rig.backend.lock().unwrap().delta_faults.len(), 1);
    }
}

#[tokio::test]
async fn latched_block_stops_tasks_that_raced_the_kill_switch_until_enabled() {
    let suspended = Failure::json(StatusCode::FORBIDDEN, r#"{"detail":"account_suspended"}"#);
    let rig = rig(failing_post(suspended), "").await;
    assert_eq!(run(&rig.hub, "first").await.state, TaskState::Failed);
    assert_eq!(rig.backend.lock().unwrap().post_attempts, 1);

    // A hub with no recorded block stands in for a task that passed the route check
    // before the hub committed the block.
    let racing = hub(&rig.pickle);
    let raced = run(&racing, "raced").await;
    assert_eq!(raced.state, TaskState::Failed);
    assert!(raced.error.unwrap().raw().contains("not sent"));
    assert_eq!(rig.backend.lock().unwrap().post_attempts, 1);
    assert!(racing.routes().await.unwrap()[0].disabled.is_some());

    let block = rig.hub.routes().await.unwrap()[0].disabled.clone().unwrap();
    rig.hub
        .enable_route("pickle", block.changed_ms, block.confirm)
        .await
        .unwrap();
    {
        let mut backend = rig.backend.lock().unwrap();
        backend.fail_post = None;
        backend.answer_next_prompt(items(vec![assistant("다시 왔어요")]));
    }
    let done = run(&rig.hub, "after").await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("다시 왔어요"),
        "{:?}",
        done.error
    );
    let backend = rig.backend.lock().unwrap();
    assert_eq!(
        (backend.post_attempts, backend.posts.as_slice()),
        (2, &["after".to_owned()][..])
    );
}

#[tokio::test]
async fn open_card_from_an_earlier_exchange_fails_the_task_unsent() {
    let card = json!({"seq": HEAD_SEQ + 1, "role": "agent_request", "state": "pending",
        "request": {"kind": "card", "question": "결제할까요?"}});
    let held = rig(
        Backend {
            messages: vec![card.clone()],
            ..Backend::default()
        },
        "",
    )
    .await;
    let done = run(&held.hub, "hello").await;
    assert_eq!(done.state, TaskState::Failed);
    assert!(
        done.error
            .as_ref()
            .map(|text| text.raw())
            .unwrap()
            .contains("still open in the Pickle app"),
        "{:?}",
        done.error
    );
    let approvals = held.hub.approvals(false).await.unwrap();
    assert_eq!(approvals.len(), 1);
    assert_eq!(
        (
            approvals[0].task_id.as_str(),
            approvals[0].key.as_str(),
            approvals[0].state
        ),
        (done.id.as_str(), "11", ApprovalState::Closed),
        "the failed task no longer waits on the card"
    );
    assert_eq!(held.backend.lock().unwrap().post_attempts, 0);

    // The card is behind the cursor now, but it is still open, so the next task is held too.
    let again = assert_held(&held, 0).await;
    assert_eq!(
        held.hub.approvals(false).await.unwrap()[0].task_id,
        again.id,
        "the approval row follows the latest held task"
    );

    // Once the app reports an answer, the next prompt goes out. The answer is history for
    // this task; the held task's row stays closed since another task does not change it.
    {
        let mut backend = held.backend.lock().unwrap();
        backend.card_states = vec![json!({"seq": HEAD_SEQ + 1, "state": "answered"})];
        backend.answer_next_prompt(items(vec![assistant("네")]));
    }
    let done = run(&held.hub, "after").await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("네"),
        "{:?}",
        done.error
    );
    assert_eq!(held.backend.lock().unwrap().posts, ["after".to_owned()]);
    let approvals = held.hub.approvals(false).await.unwrap();
    assert_eq!(
        (approvals[0].task_id.as_str(), approvals[0].state),
        (again.id.as_str(), ApprovalState::Closed)
    );

    // The same card already answered does not hold the prompt back.
    let answered = rig(
        Backend {
            messages: vec![card],
            card_states: vec![json!({"seq": HEAD_SEQ + 1, "state": "answered"})],
            script: vec![items(vec![assistant("네")])].into(),
            ..Backend::default()
        },
        "",
    )
    .await;
    let done = run(&answered.hub, "hello").await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("네"),
        "{:?}",
        done.error
    );
}

#[tokio::test]
async fn card_expired_locally_still_holds_the_next_task_until_the_app_closes_it() {
    let card =
        json!({"role": "agent_request", "request": {"kind": "otp", "question": "인증번호?"}});
    let rig = rig(unanswered(card), "card_ttl_secs = 20").await;
    let first = run(&rig.hub, "로그인해 줘").await;
    assert_eq!(first.state, TaskState::Failed);
    assert_eq!(
        rig.hub.approvals(false).await.unwrap()[0].state,
        ApprovalState::Expired
    );

    // A posted prompt would complete with this reply; the backend never closed the card.
    rig.backend
        .lock()
        .unwrap()
        .answer_next_prompt(items(vec![assistant("인증번호로 답해 버렸어요")]));
    let held = assert_held(&rig, 1).await;
    let approvals = rig.hub.approvals(false).await.unwrap();
    assert_eq!(
        (approvals[0].task_id.as_str(), approvals[0].state),
        (held.id.as_str(), ApprovalState::Closed)
    );
}

#[tokio::test]
async fn card_known_only_from_card_states_holds_the_first_task() {
    // A fresh room starts its cursor at the head, so an earlier card shows up only here.
    let rig = rig(
        Backend {
            card_states: vec![json!({"seq": 5, "state": "pending"})],
            ..Backend::default()
        },
        "",
    )
    .await;
    let held = assert_held(&rig, 0).await;
    let approvals = rig.hub.approvals(false).await.unwrap();
    assert_eq!(approvals.len(), 1);
    assert_eq!(
        (
            approvals[0].task_id.as_str(),
            approvals[0].key.as_str(),
            approvals[0].question.raw()
        ),
        (held.id.as_str(), "5", "Pickle 앱에 열린 승인 카드가 있어요")
    );

    {
        let mut backend = rig.backend.lock().unwrap();
        backend.card_states = vec![json!({"seq": 5, "state": "answered"})];
        backend.answer_next_prompt(items(vec![assistant("네")]));
    }
    let done = run(&rig.hub, "after").await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("네"),
        "{:?}",
        done.error
    );
    assert_eq!(rig.backend.lock().unwrap().posts, ["after".to_owned()]);
}

#[tokio::test]
async fn placeholder_card_takes_the_question_from_its_later_message() {
    let rig = rig(
        Backend {
            card_states: vec![json!({"seq": HEAD_SEQ + 1, "state": "pending"})],
            ..Backend::default()
        },
        "",
    )
    .await;
    assert_held(&rig, 0).await;
    rig.backend
        .lock()
        .unwrap()
        .messages
        .push(json!({"seq": HEAD_SEQ + 1,
        "role": "agent_request", "request": {"kind": "otp", "question": "인증번호?"}}));

    let held = assert_held(&rig, 0).await;
    let approvals = rig.hub.approvals(false).await.unwrap();
    assert_eq!(
        (
            approvals[0].task_id.as_str(),
            approvals[0].question.raw(),
            approvals[0].kind
        ),
        (held.id.as_str(), "인증번호?", ApprovalKind::Otp)
    );
}

#[tokio::test]
async fn sync_without_a_character_room_never_falls_back_to_another_room() {
    let rig = rig(
        Backend {
            rooms: Some(json!([{"kind": "dm", "room_id": "other"}])),
            ..Backend::default()
        },
        "",
    )
    .await;
    let done = run(&rig.hub, "hello").await;
    assert_eq!(
        done.error.as_ref().map(|text| text.raw()),
        Some("Pickle sync returned no character room")
    );
    assert_eq!(rig.backend.lock().unwrap().post_attempts, 0);
}

#[tokio::test]
async fn suspension_notice_in_the_room_disables_the_route_once() {
    let late = json!({"seq": HEAD_SEQ + 1, "role": "assistant", "text": "app-only"});
    let notice = json!({"seq": HEAD_SEQ + 2, "role": "system", "notice": "계정이 정지되었습니다"});
    let rig = rig(
        Backend {
            messages: vec![late, notice],
            ..Backend::default()
        },
        "",
    )
    .await;
    let done = run(&rig.hub, "hello").await;
    assert_eq!(done.state, TaskState::Failed);
    assert!(!done.error.unwrap().raw().contains("계정이"));
    let block = rig.hub.routes().await.unwrap()[0].disabled.clone().unwrap();
    assert!(
        block.reason.raw().contains("`정지`") && !block.reason.raw().contains("계정이"),
        "{}",
        block.reason.shown()
    );
    assert!(matches!(
        rig.hub.submit("pickle", "again").await,
        Err(Error::RouteDisabled { .. })
    ));
    assert_eq!(rig.backend.lock().unwrap().post_attempts, 0);
    let events = history(&rig.hub).await;
    assert!(
        events
            .iter()
            .any(|(kind, text)| *kind == EventKind::Progress && text.contains("비서 메시지 1건")),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|(_, text)| text.contains("app-only") || text.contains("계정이"))
    );

    // The notice is behind the stored cursor, so it does not block the route again.
    rig.hub
        .enable_route("pickle", block.changed_ms, block.confirm)
        .await
        .unwrap();
    rig.backend
        .lock()
        .unwrap()
        .answer_next_prompt(items(vec![assistant("다시 왔어요")]));
    let done = run(&rig.hub, "after").await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("다시 왔어요"),
        "{:?}",
        done.error
    );
    assert_eq!(rig.backend.lock().unwrap().posts, ["after".to_owned()]);
}

#[tokio::test]
async fn messages_before_the_prompt_are_counted_but_never_stored() {
    let rig = rig(
        Backend {
            messages: vec![
                json!({"seq": HEAD_SEQ + 1, "role": "user", "text": "secret-user"}),
                json!({"seq": HEAD_SEQ + 2, "role": "subagent", "title": "secret-job"}),
                json!({"seq": HEAD_SEQ + 3, "role": "assistant", "text": "secret-answer"}),
                json!({"seq": HEAD_SEQ + 4, "role": "system", "notice": "secret-notice"}),
                json!({"seq": HEAD_SEQ + 5, "role": "agent_request", "state": "pending",
                    "request": {"kind": "card", "question": "결제할까요?"}}),
            ],
            ..Backend::default()
        },
        "",
    )
    .await;
    let home = tempfile::tempdir().unwrap();
    let ledger = Ledger::open(&nunchi_core::ledger_path(home.path())).unwrap();
    let hub = Hub::new(ledger, vec![Arc::clone(&rig.pickle) as Arc<dyn Provider>]).unwrap();

    // The card among them is still recorded and still holds the prompt back.
    let held = run(&hub, "hello").await;
    assert_eq!(held.state, TaskState::Failed);
    assert_eq!(hub.approvals(false).await.unwrap()[0].key, "15");
    {
        let mut backend = rig.backend.lock().unwrap();
        assert_eq!(backend.post_attempts, 0);
        backend.card_states = vec![json!({"seq": HEAD_SEQ + 5, "state": "answered"})];
        backend.answer_next_prompt(items(vec![assistant("current")]));
    }
    let done = run(&hub, "after").await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("current"),
        "{:?}",
        done.error
    );

    let events = history(&hub).await;
    let progress: Vec<_> = events
        .iter()
        .filter(|(kind, _)| *kind == EventKind::Progress)
        .collect();
    assert!(
        progress.len() == 1 && progress[0].1.contains("비서 메시지 3건"),
        "{events:?}"
    );
    assert!(
        !serde_json::to_string(&(events, held, done))
            .unwrap()
            .contains("secret-")
    );
    for file in std::fs::read_dir(home.path()).unwrap() {
        let path = file.unwrap().path();
        let bytes = std::fs::read(&path).unwrap();
        assert!(
            !bytes.windows(7).any(|part| part == b"secret-"),
            "{}",
            path.display()
        );
    }
}

#[tokio::test]
async fn suspension_notice_still_records_the_rest_of_its_delta() {
    let card =
        json!({"role": "agent_request", "request": {"kind": "card", "question": "결제할까요?"}});
    let rig = rig(
        scripted(vec![
            items(vec![card]),
            Step {
                items: vec![
                    json!({"role": "subagent", "title": "결제"}),
                    assistant("결제를 마쳤어요"),
                    json!({"role": "system", "notice": "계정 이용이 제한되었습니다"}),
                ],
                card_states: vec![json!({"seq": HEAD_SEQ + 1, "state": "answered"})],
                ..Step::default()
            },
        ]),
        "",
    )
    .await;
    let done = run(&rig.hub, "결제해 줘").await;
    assert_eq!(done.state, TaskState::Failed);
    let block = rig.hub.routes().await.unwrap()[0].disabled.clone().unwrap();
    assert!(
        block.reason.raw().contains("`제한`"),
        "{}",
        block.reason.shown()
    );
    let approvals = rig.hub.approvals(false).await.unwrap();
    assert_eq!(
        (approvals.len(), approvals[0].state),
        (1, ApprovalState::Answered)
    );
    let events = history(&rig.hub).await;
    assert!(
        events.contains(&(EventKind::Progress, "작업 위임: 결제".into()))
            && events.contains(&(
                EventKind::Progress,
                "[정지 전 받은 답] 결제를 마쳤어요".into()
            )),
        "{events:?}"
    );
    assert!(!events.iter().any(|(_, text)| text.contains("계정 이용")));
}

async fn assert_held(rig: &Rig, posts_before: usize) -> nunchi_core::model::Task {
    let done = run(&rig.hub, "hello again").await;
    assert_eq!(done.state, TaskState::Failed);
    assert!(
        done.error
            .as_ref()
            .map(|text| text.raw())
            .unwrap()
            .contains("still open in the Pickle app"),
        "{:?}",
        done.error
    );
    assert_eq!(rig.backend.lock().unwrap().post_attempts, posts_before);
    done
}

#[tokio::test]
async fn session_from_another_backend_is_never_sent() {
    let a = rig(Backend::default(), "").await;
    let b = rig_with(Backend::default(), "", Arc::clone(&a.store)).await;
    assert_ne!(a.account, b.account);

    let done = run(&b.hub, "hello").await;
    assert!(done.error.unwrap().raw().contains("login required"));

    let a_session = a.store.get(&a.account).unwrap().unwrap();
    a.store.set(&b.account, &a_session).unwrap();
    let done = run(&b.hub, "hello").await;
    assert!(
        done.error
            .as_ref()
            .map(|text| text.raw())
            .unwrap()
            .contains("different backend"),
        "{:?}",
        done.error
    );
    assert_eq!(b.hub.routes().await.unwrap()[0].disabled, None);
    assert_eq!(a.store.get("pickle-session").unwrap(), None);
    let backend = b.backend.lock().unwrap();
    assert!(backend.refresh_tokens.is_empty() && backend.post_attempts == 0);
}

#[tokio::test]
async fn suspension_notice_disables_the_route_even_if_the_cursor_cannot_be_stored() {
    let notice = json!({"seq": HEAD_SEQ + 1, "role": "system", "notice": "계정이 정지되었습니다"});
    let rig = rig(
        Backend {
            messages: vec![notice],
            ..Backend::default()
        },
        "",
    )
    .await;
    let home = tempfile::tempdir().unwrap();
    let path = nunchi_core::ledger_path(home.path());
    let pickle = Arc::clone(&rig.pickle) as Arc<dyn Provider>;
    let hub = Hub::new(Ledger::open(&path).unwrap(), vec![pickle]).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse BEFORE UPDATE ON provider_state WHEN NEW.key = 'cursor'
         BEGIN SELECT RAISE(ABORT,'refused'); END;",
    )
    .unwrap();
    assert_eq!(run(&hub, "hello").await.state, TaskState::Failed);
    let block = hub.routes().await.unwrap().remove(0).disabled;
    assert!(
        block
            .expect("the block was lost")
            .reason
            .raw()
            .contains("`정지`")
    );

    // A hub with no recorded block stands in for a task that was already queued. The app no longer
    // shows the notice, so only the latch can hold the task back.
    {
        let mut backend = rig.backend.lock().unwrap();
        backend.messages.clear();
        backend.answer_next_prompt(items(vec![assistant("sent")]));
    }
    let queued = run(&rig.hub, "queued").await;
    assert!(
        queued
            .error
            .expect("it was sent")
            .raw()
            .contains("not sent")
    );
    assert_eq!(rig.backend.lock().unwrap().post_attempts, 0);
}
