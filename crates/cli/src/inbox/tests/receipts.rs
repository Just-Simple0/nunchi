use super::*;
use nunchi_core::model::{HistoryQuery, TaskState};

async fn rest_result(request: reqwest::RequestBuilder) -> Result<Value, String> {
    let response = request.send().await.unwrap();
    let status = response.status();
    let value: Value = response.json().await.unwrap();
    if status == 409 {
        return Err(value["error"].as_str().unwrap().to_owned());
    }
    assert_eq!(status, 200);
    Ok(value)
}

#[tokio::test]
async fn progress_byte_limit_keeps_replays_and_final_answers_available() {
    for mut settings in [rest(POLICY), mcp::settings()] {
        let rest = matches!(settings.front_end, FrontEnd::Rest);
        settings.policy.max_reply_bytes = 128 * 1024;
        mcp::exercise_hub_with(settings, async |hub, client, p| {
            let id = hub.submit("alpha", "work").await.unwrap().id;
            let claim = client
                .inbox("alpha", Action::Claim(id.clone()))
                .await
                .unwrap();
            let Outcome::Claimed { lease, .. } = claim else {
                panic!()
            };
            let reply = async |key: &str, is_final: bool, text: &str| {
                let mut body = json!({"text":text,"final":is_final,"idempotency_key":key});
                if rest {
                    let url = format!("{}/v1/tasks/{id}/reply", p.base);
                    let post = p.http.post(url).bearer_auth(&p.value).header(LEASE, &lease);
                    rest_result(post.json(&body)).await
                } else {
                    body["task_id"] = json!(id);
                    body["lease"] = json!(lease);
                    p.tool("reply_task", body).await
                }
            };
            // 64 replies of exactly 128 KiB, including embedded NUL and multibyte text.
            let text = "가\0".repeat(32768);
            for n in 0..64 {
                let saved = reply(&n.to_string(), false, &text).await.unwrap();
                assert_eq!(saved, json!({"state":"working","replayed":false}));
            }
            let reason = reply("extra", false, "x").await.unwrap_err();
            assert!(reason.contains("progress") && reason.contains("final"));
            assert_eq!(reply("0", false, "x").await.unwrap()["replayed"], true);
            assert_eq!(
                reply("extra", true, "x").await.unwrap()["state"],
                "completed"
            );
        })
        .await;
    }
}

#[tokio::test]
async fn reply_rejections_keep_status_without_echoing_input() {
    exercise(Client::new("/missing".into()), POLICY, async |p| {
        let url = format!(
            "{}/v1/tasks/00000000-0000-7000-8000-000000000000/reply",
            p.base
        );
        let post = || p.http.post(&url).bearer_auth(&p.value);
        for (status, request) in [
            (422, post().json(&json!({"final":"private-marker"}))),
            (
                400,
                post()
                    .header("content-type", "application/json")
                    .body(r#"{"text":"private-marker","#),
            ),
            (415, post().body("private-marker")),
        ] {
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), status);
            let text = response.text().await.unwrap();
            assert!(!text.contains("private-marker"));
            assert!(serde_json::from_str::<Value>(&text).unwrap()["error"].is_string());
        }
    })
    .await;
}

#[tokio::test]
async fn task_argument_errors_do_not_echo_input() {
    exercise_with(Client::new("/missing".into()), mcp::settings(), async |p| {
        for (tool, args) in [
            ("reply_task", json!({"final":"private-marker"})),
            ("claim_task", json!({"task_id":["private-marker"]})),
            ("list_tasks", json!({"private-marker":1})),
        ] {
            let reason = p.text(tool, args).await.unwrap_err();
            assert!(!reason.contains("private-marker"), "{tool}");
        }
    })
    .await;
}

#[tokio::test]
async fn route_block_refuses_only_pickup_until_cleared() {
    for settings in [rest(POLICY), mcp::settings()] {
        let rest = matches!(settings.front_end, FrontEnd::Rest);
        let dir = tempfile::tempdir().unwrap();
        mcp::exercise_in(dir.path(), settings, async |hub, client, p| {
            let ledger = Ledger::open(&nunchi_core::ledger_path(dir.path())).unwrap();
            let id = hub.submit("alpha", "waiting").await.unwrap().id;
            let active = hub.submit("alpha", "active").await.unwrap().id;
            client
                .inbox("alpha", Action::Claim(active.clone()))
                .await
                .unwrap();
            ledger
                .disable_route("alpha", nunchi_core::model::Transport::Official, "off")
                .unwrap();
            let claim = async || {
                if rest {
                    let url = format!("{}/v1/tasks/{id}/claim", p.base);
                    let post = p.http.post(url).bearer_auth(&p.value);
                    rest_result(post.json(&json!({}))).await
                } else {
                    p.tool("claim_task", json!({"task_id":id})).await
                }
            };
            assert!(claim().await.unwrap_err().contains("route"));
            let call = async |action| client.inbox("alpha", action).await.unwrap();
            assert!(matches!(call(Action::Count).await, Outcome::Count(1)));
            assert!(matches!(call(Action::List).await, Outcome::List(rows) if rows[0].id == id));
            assert!(matches!(
                call(Action::Get(id.clone())).await,
                Outcome::Task {
                    state: TaskState::Submitted,
                    claims: 0,
                    ..
                }
            ));
            let done = Action::Reply {
                id: active,
                lease: None,
                answer: nunchi_core::inbox::Answer {
                    text: "done".into(),
                    is_final: true,
                    idempotency_key: "end".into(),
                },
            };
            assert!(matches!(
                call(done).await,
                Outcome::Replied {
                    state: TaskState::Completed,
                    ..
                }
            ));
            let block = hub
                .routes()
                .await
                .unwrap()
                .into_iter()
                .find_map(|r| r.disabled)
                .unwrap();
            hub.enable_route("alpha", block.changed_ms, block.confirm)
                .await
                .unwrap();
            assert_eq!(claim().await.unwrap()["claims"], 1);
        })
        .await;
    }
}

#[tokio::test]
async fn a_task_back_in_the_queue_is_read_with_a_warning_before_it_is_claimed_again() {
    // The lease is already over when the next request arrives.
    let policy = Policy {
        lease_secs: 0,
        ..POLICY
    };
    mcp::exercise_hub_with(rest(policy), async |hub, _, p| {
        let task = hub.submit("alpha", "do it").await.unwrap();
        let path = format!("/v1/tasks/{}", task.id);
        for (claims, warns) in [(0, false), (1, true)] {
            let read = p.get(&path).bearer_auth(&p.value).send().await.unwrap();
            let read: Value = read.json().await.unwrap();
            assert_eq!(
                (&read["state"], &read["claims"]),
                (&json!("submitted"), &json!(claims))
            );
            assert_eq!(read["task"], "do it");
            assert_eq!(read["notice"].as_str().unwrap().contains("반복하지"), warns);
            let claim = p.http.post(format!("{}{path}/claim", p.base));
            let claim = claim.bearer_auth(&p.value).json(&json!({}));
            assert_eq!(claim.send().await.unwrap().status(), 200);
        }
    })
    .await;
}

#[tokio::test]
async fn a_rest_reply_reusing_a_key_for_the_other_kind_is_refused_not_lost() {
    mcp::exercise_hub_with(rest(POLICY), async |hub, _, p| {
        let task = hub.submit("alpha", "do it").await.unwrap();
        let url = format!("{}/v1/tasks/{}", p.base, task.id);
        let post = |action: &str| p.http.post(format!("{url}/{action}")).bearer_auth(&p.value);
        let claim = post("claim").json(&json!({})).send().await.unwrap();
        let lease = &claim.headers()[LEASE];
        let reply = async |text: &str, is_final: bool, key: &str| {
            let body = json!({"text":text,"final":is_final,"idempotency_key":key});
            let request = post("reply").header(LEASE, lease).json(&body);
            let response = request.send().await.unwrap();
            let status = response.status().as_u16();
            (status, response.json::<Value>().await.unwrap())
        };
        let success =
            |state: &str, replayed: bool| (200, json!({"state":state,"replayed":replayed}));

        assert_eq!(reply("half", false, "1").await, success("working", false));
        assert_eq!(reply("half", false, "1").await, success("working", true));
        let (status, body) = reply("done", true, "1").await;
        assert_eq!(status, 409);
        assert!(body["error"].is_string());
        let saved = hub.task(&task.id).await.unwrap();
        assert_eq!((saved.state, saved.result), (TaskState::Working, None));

        assert_eq!(reply("done", true, "2").await, success("completed", false));
        assert_eq!(reply("done", true, "2").await, success("completed", true));
        let (status, body) = reply("half", false, "2").await;
        assert_eq!(status, 409);
        assert!(body["error"].is_string());
        let saved = hub.task(&task.id).await.unwrap();
        assert_eq!(saved.result.as_deref(), Some("done"));
    })
    .await;
}

#[tokio::test]
async fn a_rest_reply_that_is_not_an_object_records_nothing() {
    mcp::exercise_hub_with(rest(POLICY), async |hub, _, p| {
        let task = hub.submit("alpha", "do it").await.unwrap();
        let path = format!("/v1/tasks/{}", task.id);
        let post = |action: &str| {
            let request = p.http.post(format!("{}{path}/{action}", p.base));
            request.bearer_auth(&p.value)
        };
        let claim = post("claim").json(&json!({})).send().await.unwrap();
        let lease = &claim.headers()[LEASE];
        let recorded = async || {
            let read = p.get(&path).bearer_auth(&p.value).send().await.unwrap();
            let read: Value = read.json().await.unwrap();
            let history = hub.history(&HistoryQuery::default()).await.unwrap();
            let saved = hub.task(&task.id).await.unwrap();
            (read, format!("{history:?} {saved:?}"))
        };
        let before = recorded().await;
        let documented = json!({"text":"ok","final":true,"idempotency_key":"1"});
        for body in [
            json!(["ok", true, "1"]),
            json!([documented]),
            json!("ok"),
            json!(1),
            json!(null),
        ] {
            let reply = post("reply").header(LEASE, lease).json(&body);
            assert_eq!(reply.send().await.unwrap().status(), 422, "{body}");
            assert_eq!(recorded().await, before, "{body}");
        }
        let reply = post("reply").header(LEASE, lease).json(&documented);
        let response = reply.send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.json::<Value>().await.unwrap(),
            json!({"state":"completed","replayed":false})
        );
    })
    .await;
}
