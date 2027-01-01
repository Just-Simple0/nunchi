//! What the person and Muse said outside nunchi's tasks never reaches the ledger.
use super::*;
use nunchi_core::ledger_path;

#[tokio::test]
async fn messages_before_the_prompt_are_counted_but_never_stored() {
    let rig = Rig::new("").await;
    Ledger::open(&ledger_path(rig.home.path()))
        .unwrap()
        .set_provider_state("muse", "cursor:test-vm", "1")
        .unwrap();
    let message = |seq: u64, status: &str, text: &str| {
        json!({"seq":seq,"event_name":"message.assistant","status":status,"display_text":text,
            "resources":[{"uri":"sandbox://workspace/secret-file"}]})
    };
    let push = |seq: u64, text: &str| {
        json!({"seq":seq,"event_name":"message.assistant","message_id":"p",
            "reply_to_message_id":"p","display_text":text})
    };
    let typed = json!({"seq":6,"event_name":"message.user","message_id":"app","display_text":"secret-user"});
    let before = |status: &str| {
        vec![
            message(5, "done", "secret-answer"),
            typed.clone(),
            push(7, "secret-push"),
            message(8, status, "secret-stream"),
            push(12, "secret-tail"),
        ]
    };
    let mut posted = false;
    let done = rig
        .run(|path, b| match path {
            "/chat/history?limit=1" => (200, history(json!([push(12, "secret-tail")]))),
            // Seq 2 to 4 fell out of the window, and seq 8 is still being written.
            "/chat/history?limit=30" if !posted => (200, history(before("").into())),
            "/chat/history?limit=30" => {
                let mut events = before("done");
                events.push(
                    json!({"seq":13,"event_name":"message.assistant","status":"done",
                    "display_text":"current"}),
                );
                (200, history(events.into()))
            }
            "/chat/stream" => {
                posted = true;
                normal(path, b)
            }
            _ => normal(path, b),
        })
        .await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("current"),
        "{:?}",
        done.error
    );
    let events = rig.events().await;
    let notes = unstored(&events);
    assert_eq!(notes.len(), 2, "{events:?}");
    assert!(notes[0].contains("비서 메시지 적어도 2건"), "{notes:?}");
    assert!(notes[1].contains("비서 메시지 2건"), "{notes:?}");

    // A warning among such messages still turns the route off before anything is sent.
    let blocked = rig
        .run(|path, b| match path {
            "/chat/history?limit=1" => (200, history(json!([message(16, "done", "secret-last")]))),
            "/chat/history?limit=30" => (
                200,
                history(json!([
                    message(14, "done", "secret-late"),
                    push(15, "정지 secret-notice"),
                    message(16, "done", "secret-last")
                ])),
            ),
            "/chat/stream" => panic!("sent after a warning"),
            _ => normal(path, b),
        })
        .await;
    assert_eq!(blocked.state, TaskState::Failed);
    let block = rig.hub.routes().await.unwrap().remove(0).disabled.unwrap();
    assert_eq!(block.reason, "정지");

    let events = rig.events().await;
    assert!(
        !serde_json::to_string(&(events, blocked))
            .unwrap()
            .contains("secret-")
    );
    for file in std::fs::read_dir(rig.home.path()).unwrap() {
        let path = file.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                !bytes.windows(7).any(|part| part == b"secret-"),
                "{}",
                path.display()
            );
        }
    }
}
