#[path = "pickle/fake.rs"]
mod fake;
#[path = "pickle/guards.rs"]
mod guards;
#[path = "pickle/rig.rs"]
mod rig;
#[path = "../src/testing.rs"]
mod testing;

use std::sync::Arc;

use axum::http::StatusCode;
use fake::{Backend, Failure, HEAD_SEQ, Step, assistant, user};
use nunchi_core::Error;
use nunchi_core::ipc::Server;
use nunchi_core::model::{ApprovalState, EventKind, TaskState};
use nunchi_providers::pickle::keychain::SecretStore;
use rig::{BOUND, failing_post, history, hub, items, rig, run, scripted, unanswered};
use serde_json::{Value, json};
use tokio::time::timeout;

#[tokio::test]
async fn announced_reply_extends_the_wait_and_echo_is_dropped() {
    let mut steps = vec![items(vec![
        user("맛집 찾아줘"),
        assistant("정리해서 알려 드릴게요!"),
    ])];
    // Far more silent polls than the quiet window: an announcement alone must not finish.
    steps.extend((0..20).map(|_| Step::default()));
    steps.push(items(vec![
        json!({"role": "subagent", "title": "검색"}),
        assistant(
            "식당 3곳이에요. 토큰 eyJhbGciOiJIUzI1NiJ9.eyJmYWtlIjoieWVzIn0.ZmFrZXNpZ25hdHVyZQ",
        ),
    ]));
    let rig = rig(scripted(steps), "").await;

    let done = run(&rig.hub, "맛집 찾아줘").await;
    assert_eq!(done.state, TaskState::Completed, "{:?}", done.error);
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("정리해서 알려 드릴게요!\n\n식당 3곳이에요. 토큰 [masked]")
    );
    let events = history(&rig.hub).await;
    assert!(events.contains(&(EventKind::Progress, "작업 위임: 검색".into())));
    assert_eq!(
        events
            .iter()
            .filter(|(_, text)| text == "맛집 찾아줘")
            .count(),
        1,
        "only the submission: {events:?}"
    );

    let backend = rig.backend.lock().unwrap();
    assert_eq!(backend.posts, ["맛집 찾아줘"]);
    assert_eq!(
        backend.refresh_tokens,
        ["fake-token-0"],
        "one refresh serves the whole task"
    );
    assert_eq!(backend.unauthorised, 0);
    let stored: Value =
        serde_json::from_str(&rig.store.get(&rig.account).unwrap().unwrap()).unwrap();
    assert_eq!(stored["login_session_token"], "fake-token-1");
    assert_eq!(stored["user_id"], "fake-user");
    assert_eq!(
        rig.store.get("pickle-session").unwrap(),
        None,
        "a loopback backend never uses the production account"
    );
}

#[tokio::test]
async fn card_approval_is_recorded_then_resolved_before_the_reply() {
    let card_seq = HEAD_SEQ + 2;
    let rig = rig(
        scripted(vec![
            items(vec![
                user("결제해 줘"),
                json!({"role": "agent_request", "state": "pending", "request": {
                    "kind": "card", "question": "결제할까요?", "options": [{"label": "1. 네"}, {"label": "2. 아니요"}]}}),
            ]),
            Step {
                items: vec![assistant("결제를 마쳤어요")],
                card_states: vec![json!({"seq": card_seq, "state": "answered"})],
                ..Step::default()
            },
        ]),
        "",
    )
    .await;

    let done = run(&rig.hub, "결제해 줘").await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("결제를 마쳤어요"),
        "{:?}",
        done.error
    );
    let approvals = rig.hub.approvals(false).await.unwrap();
    assert_eq!(approvals.len(), 1);
    assert_eq!(
        (
            approvals[0].key.as_str(),
            approvals[0].question.raw(),
            approvals[0].state
        ),
        (
            card_seq.to_string().as_str(),
            "결제할까요?",
            ApprovalState::Answered
        )
    );
    assert_eq!(approvals[0].options, ["네", "아니요"]);
    let kinds: Vec<EventKind> = history(&rig.hub)
        .await
        .into_iter()
        .map(|(kind, _)| kind)
        .collect();
    assert_eq!(
        kinds,
        [
            EventKind::Submitted,
            EventKind::Delivered,
            EventKind::Approval,
            EventKind::ApprovalResolved,
            EventKind::Reply
        ]
    );
}

#[tokio::test]
async fn replacing_cards_cannot_extend_one_task_indefinitely() {
    let cards = (0..1025)
        .map(|_| json!({"role":"agent_request","request":{"kind":"card","question":"OK?"}}))
        .collect();
    let closed = Step {
        items: vec![assistant("done")],
        card_states: (1..=1025)
            .map(|n| json!({"seq":HEAD_SEQ+n,"state":"answered"}))
            .collect(),
        ..Step::default()
    };
    let rig = rig(scripted(vec![items(cards), closed]), "").await;
    let done = run(&rig.hub, "cards").await;
    assert_eq!(
        done.error.as_ref().map(|text| text.raw()),
        Some("Pickle event budget exceeded")
    );
}

#[tokio::test]
async fn unanswered_card_expires_and_fails_the_task() {
    let card =
        json!({"role": "agent_request", "request": {"kind": "otp", "question": "인증번호?"}});
    let rig = rig(unanswered(card), "card_ttl_secs = 20").await;
    let done = run(&rig.hub, "로그인해 줘").await;
    assert_eq!(done.state, TaskState::Failed);
    assert_eq!(
        done.error.as_ref().map(|text| text.raw()),
        Some("an approval was not answered within 20s")
    );
    assert_eq!(
        rig.hub.approvals(false).await.unwrap()[0].state,
        ApprovalState::Expired
    );
}

#[tokio::test]
async fn suspension_disables_the_route_and_rejects_later_tasks() {
    let suspended = Failure::json(StatusCode::FORBIDDEN, r#"{"detail":"account_suspended"}"#);
    let rig = rig(failing_post(suspended), "").await;
    let done = run(&rig.hub, "hello").await;
    assert_eq!(done.state, TaskState::Failed);
    assert!(done.error.unwrap().raw().contains("account_suspended"));
    let routes = rig.hub.routes().await.unwrap();
    assert!(
        routes[0]
            .disabled
            .as_ref()
            .unwrap()
            .reason
            .raw()
            .contains("account_suspended")
    );
    assert!(matches!(
        rig.hub.submit("pickle", "again").await,
        Err(Error::RouteDisabled { .. })
    ));
}

#[tokio::test]
async fn app_proof_demand_on_refresh_disables_the_route() {
    let rig = rig(
        Backend {
            fail_refresh: Some(Failure::json(
                StatusCode::UNAUTHORIZED,
                r#"{"detail":"app_proof_required"}"#,
            )),
            ..Backend::default()
        },
        "",
    )
    .await;
    let done = run(&rig.hub, "hello").await;
    assert_eq!(done.state, TaskState::Failed);
    let error = done.error.unwrap();
    assert!(error.raw().contains("login-blocked"), "{error:?}");
    assert!(
        !error.raw().contains("run `nunchi login pickle`"),
        "{error:?}"
    );
    let routes = rig.hub.routes().await.unwrap();
    assert!(
        routes[0]
            .disabled
            .as_ref()
            .unwrap()
            .reason
            .raw()
            .contains("app_proof_required")
    );
    assert!(matches!(
        rig.hub.submit("pickle", "again").await,
        Err(Error::RouteDisabled { .. })
    ));
}

#[tokio::test]
async fn login_and_profile_failures_fail_the_task_with_a_hint() {
    let cases = [
        (
            Backend {
                fail_refresh: Some(Failure::json(
                    StatusCode::UNAUTHORIZED,
                    r#"{"detail":"session_not_found"}"#,
                )),
                ..Backend::default()
            },
            "login required: run `nunchi login pickle`",
        ),
        (
            failing_post(Failure {
                status: StatusCode::FORBIDDEN,
                content_type: "text/html",
                body: "<html><body>403 ERROR</body></html>",
            }),
            "update app_version/app_build under [agents.pickle]",
        ),
    ];
    for (backend, hint) in cases {
        let rig = rig(backend, "").await;
        let done = run(&rig.hub, "hello").await;
        assert_eq!(done.state, TaskState::Failed);
        assert!(
            done.error
                .as_ref()
                .map(|text| text.raw())
                .unwrap()
                .contains(hint),
            "{:?}",
            done.error
        );
        assert_eq!(
            rig.hub.routes().await.unwrap()[0].disabled,
            None,
            "the route stays on"
        );
    }
}

#[tokio::test]
async fn shutdown_stops_polling_and_frees_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::bind(&nunchi_core::socket_path(dir.path()))
        .await
        .unwrap();
    let mut rig = rig(scripted(vec![]), "").await;
    let daemon = Arc::new(rig.hub);
    let stuck = daemon.submit("pickle", "never answered").await.unwrap();
    timeout(BOUND, rig.posted.recv()).await.unwrap().unwrap();

    timeout(BOUND, server.run(Arc::clone(&daemon), async {}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        daemon.task(&stuck.id).await.unwrap().state,
        TaskState::Failed
    );

    // A fresh hub over the same adapter must not queue behind the stopped poll loop.
    rig.backend
        .lock()
        .unwrap()
        .answer_next_prompt(items(vec![assistant("다시 왔어요")]));
    let next = hub(&rig.pickle);
    let done = run(&next, "again").await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("다시 왔어요"),
        "{:?}",
        done.error
    );
    assert!(
        !history(&next)
            .await
            .iter()
            .any(|(_, text)| text == "앞 작업 대기 중")
    );
}
