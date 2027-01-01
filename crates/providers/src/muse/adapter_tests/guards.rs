use super::*;

#[tokio::test]
async fn refusal_latches_even_for_racing_tasks_and_never_echoes_body() {
    for (code, body, reason) in [
        (403, "", "403"),
        (401, "unknown", "401"),
        (
            400,
            r#"{"nested":[{"warning":"test-cookie https://example.invalid"}]}"#,
            "warning",
        ),
        (502, r#"{"reason":"계정 제한 test-access"}"#, "제한"),
        (200, "<html>captcha test-hatch</html>", "captcha"),
        (
            200,
            r#"{"type":"checkpoint","message":"test-cookie"}"#,
            "checkpoint",
        ),
    ] {
        let rig = Rig::new("").await;
        rig.backend.lock().unwrap().fail = Some((code, body.into()));
        let first = run(&rig.hub).await;
        let block = rig.hub.routes().await.unwrap()[0].disabled.clone().unwrap();
        assert!(block.reason.raw().contains(reason), "{block:?}");
        let diagnostic = serde_json::to_string(&(&block, &first)).unwrap();
        for marker in [
            "test-cookie",
            "test-access",
            "test-hatch",
            "https://",
            "계정",
            "unknown",
        ] {
            assert!(!diagnostic.contains(marker));
        }
        assert!(matches!(
            rig.hub.submit("muse", "again").await,
            Err(nunchi_core::Error::RouteDisabled { .. })
        ));
        assert!(
            run(&hub(&rig.muse))
                .await
                .error
                .unwrap()
                .raw()
                .contains("not sent")
        );
        assert_eq!(rig.count("/api/auth/check"), 1);
        rig.backend.lock().unwrap().fail = None;
        rig.hub
            .enable_route("muse", block.changed_ms, block.confirm)
            .await
            .unwrap();
        assert_eq!(rig.run(normal).await.state, TaskState::Completed);
    }
}

#[tokio::test]
async fn warning_push_after_partial_blocks_once_and_stays_behind_cursor() {
    let rig = Rig::new("").await;
    let push = json!({"seq":2,"event_name":"message.assistant","payload":{
        "message_id":"p","reply_to_message_id":"p","display_text":"정지 test-cookie"}});
    let done = rig
        .run(|path, b| match path {
            "/chat/history?limit=30" => (
                200,
                history(json!([
                    {"seq":1,"event_name":"message.assistant","status":""},push
                ])),
            ),
            _ => normal(path, b),
        })
        .await;
    let block = rig.hub.routes().await.unwrap()[0].disabled.clone().unwrap();
    assert_eq!(block.reason, "정지");
    assert_eq!(done.state, TaskState::Failed);
    assert!(
        !rig.events()
            .await
            .iter()
            .any(|(_, text)| text.contains("test-cookie"))
    );
    rig.hub
        .enable_route("muse", block.changed_ms, block.confirm)
        .await
        .unwrap();
    let done = rig.run(|path,b|match path {
        "/chat/history?limit=1"=>(200,history(json!([push]))),
        "/chat/history?limit=30"=>(200,history(json!([push,{"seq":3,"event_name":"message.assistant","status":"done","display_text":"경고라는 일반 답"}]))),
        _=>normal(path,b),
    }).await;
    assert_eq!(
        done.result.as_ref().map(|text| text.raw()),
        Some("경고라는 일반 답")
    );
}

#[test]
fn gated_statuses_and_tls_fail_closed_without_exposing_urls() {
    use crate::muse::{MuseError, refusal};
    use nunchi_core::provider::ProviderError;
    for code in [401, 403, 423, 429, 451] {
        let err =
            refusal::response(code, b"http://example.invalid/?auth_token=reflected").unwrap_err();
        assert!(!format!("{err:?}").contains("http://"));
        assert!(matches!(
            ProviderError::from(err),
            ProviderError::Blocked { .. }
        ));
    }
    assert!(matches!(
        ProviderError::from(MuseError::new("tls_cert", "untrusted certificate")),
        ProviderError::Blocked { .. }
    ));
}

#[tokio::test]
async fn first_pin_matches_then_rotates_once_or_blocks_in_strict_mode() {
    for strict in [false, true] {
        let mut rig = Rig::new(&format!("strict_pin={strict}")).await;
        let fingerprint = |key: &[u8]| {
            key[..8]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        let old = fingerprint(&rig.fake.public);
        let baseline = |path: &str, b: &[u8]| {
            if path == "/chat/history?limit=1" {
                (200, json!({}))
            } else {
                normal(path, b)
            }
        };
        assert!(
            rig.run(baseline)
                .await
                .error
                .unwrap()
                .raw()
                .contains("history")
        );
        rig.fake.rotate();
        let new = fingerprint(&rig.fake.public);
        let done = rig.run(baseline).await;
        if strict {
            assert!(done.error.unwrap().raw().contains("pin_mismatch"));
            assert!(rig.hub.routes().await.unwrap()[0].disabled.is_some());
        } else {
            assert!(done.error.unwrap().raw().contains("history"));
            assert_eq!(rig.run(normal).await.state, TaskState::Completed);
            let changes: Vec<_> = rig
                .events()
                .await
                .into_iter()
                .filter(|e| e.0 == EventKind::Progress)
                .collect();
            assert_eq!(
                changes,
                [(EventKind::Progress, format!("서버 키 회전 {old}→{new}"))]
            );
        }
    }
}

#[tokio::test]
async fn gateway_unauthorized_refreshes_once_then_requests_login() {
    let rig = Rig::new("").await;
    let server = async {
        rig.fake.unauthorized().await;
        rig.fake.unauthorized().await;
    };
    let (done, ()) = super::super::tests::paired(run(&rig.hub), server).await;
    assert!(done.error.unwrap().raw().contains("nunchi login muse"));
    assert_eq!(rig.count("/api/hatch/token"), 2);
    assert_eq!(rig.hub.routes().await.unwrap()[0].disabled, None);
}

#[tokio::test]
async fn rpc_502_and_503_wake_only_once() {
    let rig = Rig::new("").await;
    let mut statuses = [502, 503].into_iter();
    let done = rig
        .run(|path, b| {
            if path == "/chat/history?limit=1"
                && let Some(code) = statuses.next()
            {
                return (code, json!({}));
            }
            normal(path, b)
        })
        .await;
    assert_eq!(done.state, TaskState::Completed, "{:?}", done.error);
    assert_eq!(rig.count("/api/hatch/vm/wake"), 1);
}
