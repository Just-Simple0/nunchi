use super::*;
use nunchi_core::model::TaskState;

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
