use std::collections::HashMap;

use axum::extract::Query;

use super::*;

#[tokio::test]
async fn one_escaped_mention_then_only_the_assistants_answers_from_every_page() {
    let posts = Arc::new(Mutex::new(Vec::new()));
    let (seen, reads) = (Arc::clone(&posts), Arc::new(Mutex::new(0)));
    let router = posting(&posts, accepted).route(
        "/api/conversations.replies",
        get(
            async move |headers: HeaderMap, Query(query): Query<HashMap<String, String>>| {
                assert!(headers["authorization"] == format!("Bearer {TOKEN}"));
                assert_eq!((&*query["channel"], &*query["ts"]), ("C0CHANNEL1", ROOT));
                let done = marker(&seen);
                let message = |ts: &str, user: &str, text: &str| {
                    json!({"ts": ts, "user": user, "app_id": DOT_APP, "text": text})
                };
                if !query.contains_key("cursor") {
                    *reads.lock().unwrap() += 1;
                    // Not from the assistant: the task itself, the nunchi bot, a person and a
                    // bot message without a user. All of them carry the marker.
                    return Json(json!({"ok": true, "has_more": true, "messages": [
                        message(ROOT, "U0NUNCHI01", &done),
                        message("1000.000002", "U0NUNCHI01", &format!("bot {done}")),
                        message("1000.000003", "U0PERSON01", &format!("person {done}")),
                        {"ts": "1000.000004", "bot_id": "B0DOT00001", "text": format!("bot {done}")},
                    ], "response_metadata": {"next_cursor": "next="}}));
                }
                assert_eq!(query["cursor"], "next=");
                let mut messages = vec![message(ROOT, "U0NUNCHI01", &done)];
                let read = *reads.lock().unwrap();
                if read > 1 {
                    messages.push(message("1000.000005", DOT, "checking &lt;a&gt;"));
                }
                if read > 3 {
                    let text = format!("1 &lt; 2 &amp;amp; &amp;lt;\n`{done}`");
                    let mut last = message("1000.000006", DOT, &text);
                    // As real assistants send it: the user id together with a bot id.
                    last["bot_id"] = json!("B0DOT00001");
                    messages.push(last);
                }
                Json(json!({"ok": true, "messages": messages}))
            },
        ),
    );
    let prompt = "<!channel> <@U0PERSON01> a & b &lt;";
    let (task, hub) = Fake::new().await.run(router, prompt).await;
    assert_eq!(
        task.result.as_ref().map(|text| text.raw()),
        Some("1 < 2 &amp; &lt;")
    );
    assert_eq!(
        events(&hub).await,
        [
            (EventKind::Submitted, prompt.to_owned()),
            (EventKind::Delivered, String::new()),
            (EventKind::Progress, "checking <a>".into()),
            (EventKind::Reply, "1 < 2 &amp; &lt;".into()),
        ]
    );
    let posts = posts.lock().unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0]["channel"], "C0CHANNEL1");
    assert_eq!(posts[0]["unfurl_links"], false);
    assert_eq!(posts[0].get("thread_ts"), None);
    let text = posts[0]["text"].as_str().unwrap();
    assert!(text.starts_with(&format!(
        "<@{DOT}> &lt;!channel&gt; &lt;@U0PERSON01&gt; a &amp; b &amp;lt;\n"
    )));
    assert_eq!(text.matches('<').count(), 1);
}

/// The three ways assistants were seen to answer, each next to messages that are not theirs.
#[tokio::test]
async fn assistant_is_the_configured_user_and_app_together() {
    const OWNER: &str = "U0OWNER001";
    let owned = |app: &str, call: &str| {
        CONFIG.replace(DOT, OWNER).replace(DOT_APP, app) + &format!("slack_call='{call}'\n")
    };
    let footer = "*다음을 사용하여 보냄* Muse";
    let context = json!({"type": "context", "elements": [{"type": "mrkdwn", "text": footer}]});
    for (config, start, message, flat, line_break) in [
        (
            CONFIG.to_owned(),
            format!("<@{DOT}> go"),
            json!({"user": DOT, "app_id": DOT_APP, "bot_id": "B0DOT00001"}),
            "",
            true,
        ),
        (
            owned("A0MUSE0001", "Muse <확인>"),
            "Muse &lt;확인&gt; go".into(),
            json!({"user": OWNER, "app_id": "A0MUSE0001", "mcp_app": {}, "app_attribution": {}}),
            footer,
            false,
        ),
        (
            owned("A0PICKLE01", "피클"),
            "피클 go".into(),
            json!({"user": OWNER, "app_id": "A0PICKLE01", "bot_id": "B0PICKLE01", "bot_profile": {}}),
            footer,
            true,
        ),
    ] {
        let posts = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&posts);
        let context = context.clone();
        let router = posting(&posts, accepted).route(
            "/api/conversations.replies",
            get(async move || {
                let done = marker(&seen);
                let (user, app) = (message["user"].clone(), message["app_id"].clone());
                let mut last = message;
                last["ts"] = json!("1000.000009");
                last["text"] = json!(format!("one  two  {done} {flat}"));
                if line_break {
                    let text = json!([{"type": "text", "text": format!("one\n\ntwo\n{done}")}]);
                    let section = json!([{"type": "rich_text_section", "elements": text}]);
                    last["blocks"] = json!([{"type": "rich_text", "elements": section}, context]);
                }
                let typed = format!("not the assistant {done}");
                Json(json!({"ok": true, "messages": [
                    // The owner typing, another app of the same user, the same app of another
                    // user, and a message without a user.
                    {"ts": "1000.000002", "user": user, "client_msg_id": "c", "text": typed},
                    {"ts": "1000.000003", "user": user, "app_id": "A0OTHER001", "text": typed},
                    {"ts": "1000.000004", "user": "U0PERSON01", "app_id": app, "text": typed},
                    {"ts": "1000.000005", "bot_id": "B0OTHER001", "app_id": app, "text": typed},
                    last,
                ]}))
            }),
        );
        let (task, hub) = Fake::configured(&config).await.run(router, "go").await;
        let expected = if line_break { "one\n\ntwo" } else { "one  two" };
        assert_eq!(task.result.as_ref().map(|text| text.raw()), Some(expected));
        assert_eq!(events(&hub).await.len(), 3);
        let posts = posts.lock().unwrap();
        assert!(posts[0]["text"].as_str().unwrap().starts_with(&start));
    }
}

#[tokio::test]
async fn text_read_before_a_failure_is_kept() {
    let posts = Arc::new(Mutex::new(Vec::new()));
    let reads = Arc::new(Mutex::new(0));
    let router = posting(&posts, accepted).route(
        "/api/conversations.replies",
        get(async move || {
            let mut reads = reads.lock().unwrap();
            *reads += 1;
            Json(if *reads == 1 {
                json!({"ok": true, "messages": [{"ts": "1000.000002", "user": DOT, "app_id": DOT_APP, "text": "par"}]})
            } else {
                json!({"ok": false, "error": "thread_not_found"})
            })
        }),
    );
    let (task, hub) = Fake::new().await.run(router, "go").await;
    assert_eq!(task.state, TaskState::Failed);
    assert_eq!(events(&hub).await[2], (EventKind::Progress, "par".into()));
    assert!(task.error.unwrap().raw().contains("already in Slack"));
}
