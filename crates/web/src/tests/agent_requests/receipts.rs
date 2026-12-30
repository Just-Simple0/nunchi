use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use reqwest::header;
use serde_json::json;

use super::super::harness::{Web, freeze, jump, responding};
use super::{DecisionOutcome, Lang};

const ID: &str = "00000000-0000-0000-0000-000000000001";

enum Reply {
    Decision(DecisionOutcome),
    Lost,
    Timeout,
}

async fn deliver(web: &Web, lang: Lang) -> String {
    let path = format!("/request?id={ID}");
    web.post(
        &path,
        &[
            ("id", ID),
            ("language", lang.code()),
            ("step", "deliver"),
            ("text", "sample"),
            ("csrf", &web.app.secrets.csrf),
        ],
    )
    .header(header::ACCEPT_LANGUAGE, lang.code())
    .send()
    .await
    .unwrap()
    .text()
    .await
    .unwrap()
}

#[tokio::test]
async fn reread_after_each_reply_including_a_lost_reply_controls_the_page() {
    use DecisionOutcome::*;
    use Reply::Decision;
    for (outcome, state, ko, en) in [
        (
            Reply::Lost,
            "pending",
            "결과를 확인하지",
            "result is unknown",
        ),
        (
            Decision(Delivered("sent".into())),
            "confirmed",
            "작업 보기",
            "View task",
        ),
        (Reply::Lost, "confirmed", "작업 보기", "View task"),
        (Reply::Timeout, "confirmed", "작업 보기", "View task"),
        (
            Reply::Lost,
            "unread",
            "결과를 확인하지",
            "result is unknown",
        ),
        (Decision(Declined), "declined", "거절", "Declined"),
        (Decision(Expired), "expired", "만료", "Expired"),
        (
            Decision(Unknown),
            "missing",
            "그런 부탁",
            "Request not found",
        ),
        (
            Decision(TextDiffers),
            "pending",
            "글이 달라",
            "text differs",
        ),
        (Decision(RouteOff), "pending", "경로", "route"),
        (Decision(Unregistered), "pending", "설정", "configured"),
        (Decision(TooLong), "pending", "길어", "too long"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let socket = home.path().join("d.sock");
        let writes = Arc::new(AtomicUsize::new(0));
        let calls = writes.clone();
        let slow = matches!(outcome, Reply::Timeout);
        let lost = matches!(outcome, Reply::Lost);
        let mut asked = responding(&socket, move |line| {
            let wire: serde_json::Value = serde_json::from_str(line).unwrap();
            let body = match wire["body"]["op"].as_str().unwrap() {
                "decide_request" => {
                    calls.fetch_add(1, Ordering::SeqCst);
                    match &outcome {
                        Decision(result) => json!({"type":"decided","data":result}),
                        Reply::Lost => return Some(String::new()),
                        Reply::Timeout => return None,
                    }
                }
                "agent_requests" if state != "unread" => {
                    let mut rows = vec![];
                    if state != "missing" {
                        rows.push(json!({
                            "id":ID,"requester":"mailbox","recipient":"helper","state":state,
                            "created_ms":1,"expires_ms":10,"nonce":"frame","text":"sample",
                            "cleaned":false,"task_id":(state=="confirmed").then_some("sent")
                        }));
                    }
                    json!({"type":"agent_requests","data":{"page":{"requests":rows,"more":false},"requesters":{}}})
                }
                _ => json!({"type":"error","data":"unavailable"}),
            };
            Some(format!("{}\n", json!({"v":wire["v"],"body":body})))
        });
        let web = Web::start(socket).await;
        web.log_in().await;
        for lang in [Lang::Ko, Lang::En] {
            let body = if slow {
                let _still = freeze();
                tokio::join!(deliver(&web, lang), async {
                    asked.recv().await.unwrap();
                    jump(Duration::from_secs(11));
                })
                .0
            } else {
                deliver(&web, lang).await
            };
            assert!(body.contains(lang.t(ko, en)), "{state} {en}");
            assert_eq!(body.contains("/task?id=sent"), state == "confirmed");
            assert_eq!(body.contains("name=\"text\""), state == "pending");
            if state == "confirmed" {
                assert!(body.contains(lang.t("진행 상황", "progress is unknown")));
            }
            if lost && state != "confirmed" {
                let text = body.to_lowercase().replace('\u{a0}', " ");
                for claim in [
                    "not sent",
                    "wasn't sent",
                    "nothing was sent",
                    "안 보냈",
                    "못 보냈",
                    "보내지 않았",
                ] {
                    assert!(!text.contains(claim), "uncertain result: {state}");
                }
            }
            if state == "unread" {
                assert!(body.contains(&format!("/request?id={ID}")));
                assert!(!body.contains(lang.t("보냈어", "not sent")));
            }
        }
        assert_eq!(writes.load(Ordering::SeqCst), 2);
    }
}
