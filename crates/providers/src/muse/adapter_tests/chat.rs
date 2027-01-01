use super::*;
use nunchi_core::model::{ApprovalKind, ApprovalState};

#[tokio::test]
async fn unreadable_baseline_never_posts() {
    for body in [json!({"ok":true}), history(json!([{"seq":"bad"}]))] {
        let rig = Rig::new("").await;
        let done = rig
            .run(|path, b| match path {
                "/chat/history?limit=1" => (200, body.clone()),
                "/approvals" => normal(path, b),
                _ => panic!("sent without baseline"),
            })
            .await;
        assert!(
            done.error
                .unwrap()
                .raw()
                .contains("unreadable chat history")
        );
        assert_eq!(rig.hub.routes().await.unwrap()[0].disabled, None);
    }
}

#[tokio::test]
async fn echo_and_push_are_not_answers_and_streaming_seq_is_reread() {
    let rig = Rig::new("").await;
    let mut polls = 0;
    let done = rig.run(|path,b|match path {
        "/chat/stream"=>{
            let v:Value = serde_json::from_slice(b).unwrap();
            assert_eq!(v["items"],json!([{"type":"text","text":"question"}]));
            assert_eq!(v["capabilities"],json!({}));
            assert_eq!(v["node_id"].as_str().unwrap().len(),16);
            normal(path,b)
        }
        "/chat/history?limit=30"=>{
            polls+=1;
            let mut events = json!([
                {"seq":1,"event_name":"message.user","message_id":"ours","display_text":"echo"},
                {"seq":2,"event_name":"message.user","message_id":"app","display_text":"typed"},
                {"seq":3,"event_name":"message.assistant","message_id":"push","reply_to_message_id":"push","display_text":"notice"},
                {"seq":4,"event_name":"message.assistant","payload":{"status":"done","display_text":"정리해서 드릴게요!"}}
            ]);
            if polls>4 {
                events.as_array_mut().unwrap().push(json!({"seq":5,"event_name":"message.assistant","payload":{
                    "status":if polls==5 {""} else {"done"},
                    "display_text":if polls==5 {"partial"} else {"\u{2068}result\u{2069} test-access test-cookie test-hatch-3"},
                    "resources":[{"uri":"sandbox://workspace/file.mp4"},{"uri":"sandbox://workspace/../bad"},{"kind":"citation","uri":"sandbox://workspace/link"}]
                }}));
            }
            (200,history(events))
        }
        _=>normal(path,b),
    }).await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some(
            "정리해서 드릴게요!\n\nresult [masked] [masked] [masked]\n\nsandbox://workspace/file.mp4"
        ),
        "{:?}",
        done.error
    );
    let progress: Vec<_> = rig
        .events()
        .await
        .into_iter()
        .filter(|e| e.0 == EventKind::Progress)
        .map(|e| e.1)
        .collect();
    assert_eq!(progress, ["[앱에서 보낸 글] typed", "notice"]);
    assert_eq!(rig.count("/api/hatch/token"), 1);
}

fn card() -> Value {
    json!({"approval_id":"invalid key","status":"pending",
        "display":{"permission_question":{"text":"{assistant} 질문"},"action_description":"action","short_explanation":"why"},
        "decision_options":[{"label_text":"허용"},{"label_text":"거부"}]})
}

#[tokio::test]
async fn pending_approval_is_recorded_without_posting() {
    let rig = Rig::new("").await;
    let mut posts = 0;
    let done = rig
        .run(|path, b| {
            posts += usize::from(path == "/chat/stream");
            match path {
                "/approvals" => (200, json!({"pending":[card()]})),
                _ => normal(path, b),
            }
        })
        .await;
    assert_eq!(posts, 0);
    assert_eq!(done.state, TaskState::Failed);
    assert_eq!(
        done.error.as_ref().map(|text| text.raw()),
        Some("pending approval: answer it in the Muse app")
    );
    let rows = rig.hub.approvals(false).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].task_id, done.id);
    assert_eq!(rows[0].state, ApprovalState::Closed);
    assert_eq!(rows[0].options, ["허용", "거부"]);
    assert!(
        rig.events()
            .await
            .contains(&(EventKind::Progress, "열린 승인 1건: 앱에서 확인".into()))
    );
}

#[tokio::test]
async fn expired_approval_allows_send_and_new_cards_resolve_once() {
    for (end, state) in [
        (json!([]), ApprovalState::Answered),
        (
            json!([{"approval_id":"invalid key","status":"approved"}]),
            ApprovalState::Answered,
        ),
        (
            json!([{"approval_id":"invalid key","status":"pending","request_expires_at_ms":1.0}]),
            ApprovalState::Expired,
        ),
    ] {
        let rig = Rig::new("").await;
        let mut polls = 0;
        let done = rig
            .run(|path, b| {
                if path != "/approvals" {
                    return normal(path, b);
                }
                polls += 1;
                let mut items = vec![
                    json!({"status":"pending","approval_id":"past","request_expires_at_ms":1000}),
                ];
                if (2..=5).contains(&polls) {
                    items.push(card())
                }
                if polls > 5 {
                    items.extend(end.as_array().unwrap().iter().cloned())
                }
                (200, json!({"pending_approvals":items}))
            })
            .await;
        assert_eq!(
            done.result.as_ref().map(|text| text.raw()),
            Some("answer"),
            "{:?}",
            done.error
        );
        let approvals = rig.hub.approvals(false).await.unwrap();
        assert_eq!(approvals.len(), 1);
        let row = &approvals[0];
        assert_eq!((row.kind, row.state), (ApprovalKind::Card, state));
        assert!(row.key.starts_with("h-") && row.key.len() == 18);
        assert_eq!(row.question, "뮤즈 질문\naction\nwhy");
        assert_eq!(row.options, ["허용", "거부"]);
        let events = rig.events().await;
        assert_eq!(
            events
                .iter()
                .filter(|e| e.0 == EventKind::ApprovalResolved)
                .count(),
            1
        );
        assert_eq!(
            events.iter().filter(|e| e.0 == EventKind::Approval).count(),
            1
        );
    }
}

#[tokio::test]
async fn open_card_pauses_max_wait_until_local_ttl() {
    let rig = Rig::new("max_wait_secs=25\ncard_ttl_secs=50").await;
    let mut posted = false;
    let mut looks = 0;
    let done = rig
        .run(|path, b| {
            if path == "/chat/stream" {
                posted = true
            }
            if posted && path == "/approvals" {
                looks += 1;
                // The second look means the card is on record. max_wait passes during it, and
                // the card's own time during the third, which only a paused max_wait allows.
                if looks > 1 {
                    leap(Duration::from_secs(26));
                }
                return (200, json!({"pending":[card()]}));
            }
            normal(path, b)
        })
        .await;
    assert_eq!(
        done.error.as_ref().map(|text| text.raw()),
        Some("approval expired")
    );
    assert_eq!(looks, 3);
    assert_eq!(
        rig.hub.approvals(false).await.unwrap()[0].state,
        ApprovalState::Expired
    );
}

#[tokio::test]
async fn timeout_leaves_the_late_answer_out_of_the_next_turn() {
    let rig = Rig::new("max_wait_secs=25").await;
    let mut node = Value::Null;
    let first = rig
        .run(|path, b| match path {
            "/chat/stream" => {
                node = serde_json::from_slice::<Value>(b).unwrap()["node_id"].clone();
                normal(path, b)
            }
            "/chat/history?limit=30" => {
                leap(Duration::from_secs(25));
                (200, history(json!([])))
            }
            _ => normal(path, b),
        })
        .await;
    assert_eq!(first.error.as_ref().map(|text| text.raw()), Some("timeout"));
    let next = rig.run(|path,b|match path {
        "/chat/history?limit=1"=>normal("/chat/history?limit=30",b),
        "/chat/history?limit=30"=>(200,history(json!([{"seq":2,"event_name":"message.assistant","status":"done","display_text":"new"}]))),
        "/chat/stream"=>{
            assert_eq!(serde_json::from_slice::<Value>(b).unwrap()["node_id"],node);
            normal(path,b)
        }
        _=>normal(path,b)
    }).await;
    assert_eq!(next.result.as_ref().map(|text| text.raw()), Some("new"));
    let events = rig.events().await;
    let notes = unstored(&events);
    assert!(
        notes.len() == 1 && notes[0].contains("비서 메시지 1건"),
        "{events:?}"
    );
    assert!(!events.iter().any(|(_, text)| text.contains("answer")));
}
