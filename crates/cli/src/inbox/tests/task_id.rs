//! With no daemon behind the server, only an id that was never dispatched looks missing.
use super::*;

const VALID: &str = "00000000-0000-7000-8000-000000000000";
const MALFORMED: [&str; 4] = [
    "id",
    "00000000000070008000000000000000",
    "{00000000-0000-7000-8000-000000000000}",
    // 36 bytes, but not a UUID.
    "zzzzzzzz-0000-7000-8000-000000000000",
];

#[tokio::test]
async fn rest_routes_answer_404_for_a_malformed_task_id_without_the_daemon() {
    exercise(Client::new("/missing".into()), POLICY, async |p| {
        for (id, expected) in MALFORMED
            .map(|id| (id, 404))
            .into_iter()
            .chain([(VALID, 503)])
        {
            let url = format!("{}/v1/tasks/{id}", p.base);
            let answer = json!({"text":"x","final":true,"idempotency_key":"k"});
            for request in [
                p.http.get(&url),
                p.http.get(format!("{}/v1/requests/{id}", p.base)),
                p.http.post(format!("{url}/claim")).json(&json!({})),
                p.http.post(format!("{url}/reply")).json(&answer),
            ] {
                let response = request.bearer_auth(&p.value).send().await.unwrap();
                assert_eq!(response.status(), expected, "{}", response.url());
            }
        }
    })
    .await;
}

#[tokio::test]
async fn mcp_tools_report_a_malformed_task_id_as_missing_without_the_daemon() {
    exercise_with(Client::new("/missing".into()), mcp::settings(), async |p| {
        let refusals = async |id: &str| {
            let reply =
                json!({"task_id":id,"lease":VALID,"text":"x","final":true,"idempotency_key":"k"});
            [
                p.tool("claim_task", json!({"task_id":id}))
                    .await
                    .unwrap_err(),
                p.tool("reply_task", reply).await.unwrap_err(),
            ]
        };
        let [offline, _] = refusals(VALID).await;
        let [missing, _] = refusals(MALFORMED[0]).await;
        assert_ne!(missing, offline);
        for id in MALFORMED {
            assert_eq!(refusals(id).await, [missing.as_str(); 2], "{id}");
        }
    })
    .await;
}
