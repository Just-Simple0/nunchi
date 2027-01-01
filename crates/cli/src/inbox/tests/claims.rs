use super::*;
use nunchi_core::model::{BlockSource, Transport};

#[tokio::test]
async fn malformed_claim_bodies_keep_status_without_echoing_input() {
    exercise(Client::new("/missing".into()), POLICY, async |p| {
        let url = format!("{}/v1/tasks/id/claim", p.base);
        let post = || p.http.post(&url).bearer_auth(&p.value);
        let json = || post().header("content-type", "application/json");
        let mut results = Vec::new();
        for request in [
            json().body(r#"{"private-marker":"#),
            json().body(r#"{"private-marker":1}"#),
            json().body("private-marker".repeat(100)),
            post().body("private-marker"),
            // The raw_value feature expects a string under this reserved key.
            json().body(r#"{"private-marker":{"$serde_json::private::RawValue":false}}"#),
        ] {
            let response = request.send().await.unwrap();
            let status = response.status().as_u16();
            let text = response.text().await.unwrap();
            let fixed = serde_json::from_str::<Value>(&text)
                .is_ok_and(|v| v["error"].is_string() && !text.contains("private-marker"));
            results.push((status, fixed));
        }
        assert_eq!(results, [400, 400, 413, 415, 422].map(|s| (s, true)));
    })
    .await;
}

async fn blocked_queue(home: &Path, source: BlockSource) -> Vec<String> {
    let mut ids = vec!["00000000-0000-7000-8000-000000000000".to_owned()];
    mcp::exercise_in(home, rest(POLICY), async |hub, client, _| {
        ids.push(hub.submit("beta", "other").await.unwrap().id);
        let done = hub.submit("alpha", "finished").await.unwrap().id;
        requests::answer(&client, "alpha", &done, "done").await;
        ids.push(done);
        let active = hub.submit("alpha", "claimed").await.unwrap().id;
        assert!(matches!(
            client
                .inbox("alpha", Action::Claim(active.clone()))
                .await
                .unwrap(),
            Outcome::Claimed { .. }
        ));
        ids.push(active);
        ids.push(hub.submit("alpha", "waiting").await.unwrap().id);
    })
    .await;
    let path = nunchi_core::ledger_path(home);
    if source == BlockSource::Memory {
        // Restore a block on startup but let neither the row nor a new marker be written.
        rusqlite::Connection::open(path).unwrap().execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON routes BEGIN SELECT RAISE(ABORT,'full'); END"
        ).unwrap();
        std::fs::create_dir(home.join("route-block.official.alpha.json")).unwrap();
    } else {
        Ledger::open(&path)
            .unwrap()
            .disable_route("alpha", Transport::Official, "off")
            .unwrap();
    }
    ids
}

#[tokio::test]
async fn claim_refusals_check_ownership_and_state_before_either_block() {
    let mut observed = Vec::new();
    for source in [BlockSource::Memory, BlockSource::Ledger] {
        for settings in [rest(POLICY), mcp::settings()] {
            let rest = matches!(settings.front_end, FrontEnd::Rest);
            let dir = tempfile::tempdir().unwrap();
            let ids = blocked_queue(dir.path(), source).await;
            mcp::exercise_in(dir.path(), settings, async |hub, _, p| {
                let block = hub
                    .routes()
                    .await
                    .unwrap()
                    .into_iter()
                    .find_map(|r| r.disabled)
                    .unwrap();
                assert_eq!(block.source, source);
                for id in &ids {
                    let refusal = if rest {
                        let url = format!("{}/v1/tasks/{id}/claim", p.base);
                        let post = p.http.post(url).bearer_auth(&p.value).json(&json!({}));
                        let response = post.send().await.unwrap();
                        let status = response.status().as_u16();
                        let body = response.text().await.unwrap();
                        match (status, body.as_str()) {
                            (404, "") => "missing",
                            (409, "") => "conflict",
                            (409, _)
                                if serde_json::from_str::<Value>(&body).unwrap()["error"]
                                    == ROUTE_OFF =>
                            {
                                "off"
                            }
                            _ => panic!("unexpected REST claim result: {status}"),
                        }
                    } else {
                        let reason = p
                            .tool("claim_task", json!({"task_id":id}))
                            .await
                            .unwrap_err();
                        match reason.as_str() {
                            ROUTE_OFF => "off",
                            text if text.contains("no such task") => "missing",
                            text if text.contains("not free to claim") => "conflict",
                            _ => panic!("unexpected MCP claim error: {reason}"),
                        }
                    };
                    observed.push(refusal);
                }
            })
            .await;
        }
    }
    assert_eq!(
        observed,
        ["missing", "missing", "missing", "conflict", "off"].repeat(4)
    );
}
