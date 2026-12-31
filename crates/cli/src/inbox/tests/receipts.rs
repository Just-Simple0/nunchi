use super::*;
use nunchi_core::model::{HistoryQuery, TaskState};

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
