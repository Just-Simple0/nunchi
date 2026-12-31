use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::super::harness::{Web, responding};
use crate::Lang;
use nunchi_core::request::RequestState;
use serde_json::json;

const ID: &str = "00000000-0000-0000-0000-000000000001";

/// The working tasks are numbered from newest to oldest. Only `source` has a requester.
async fn poll(state: RequestState, source: Option<usize>, total: usize) -> ([String; 2], usize) {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("detail.sock");
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    responding(&socket, move |line| {
        count.fetch_add(1, Ordering::Relaxed);
        let wire: serde_json::Value = serde_json::from_str(line).unwrap();
        let req = &wire["body"];
        let body = match req["op"].as_str().unwrap() {
            "agent_requests" => json!({"type":"agent_requests","data":{
                "requesters":{"mailbox":true},"page":{"more":false,"requests":[{
                    "id":ID,"requester":"mailbox","recipient":"helper","state":state,
                    "created_ms":10,"expires_ms":100,"cleaned":false,"nonce":"frame",
                    "text":"<button>sample</button>",
                    "decided_ms":(state != RequestState::Pending).then_some(90),
                    "task_id":(state == RequestState::Confirmed).then_some("sent")
                }]}
            }}),
            "tasks" => {
                let limit = usize::try_from(req["limit"].as_u64().unwrap()).unwrap();
                let rows: Vec<_> = (1..=total.min(limit))
                    .map(|i| {
                        json!({
                            "id":i.to_string(),"agent":"mailbox","state":"working","preview":"",
                            "created_ms":0,"updated_ms":0,"maybe_handled":false
                        })
                    })
                    .collect();
                json!({"type":"tasks","data":{"tasks":rows,"next":(total>limit).then_some("older")}})
            }
            "inbox" => {
                let id = req["action"]["get"].as_str().unwrap();
                let from = (source == Some(id.parse().unwrap())).then_some("other");
                json!({"type":"inbox","data":{"task":{
                    "requester":from,"id":id,"state":"working","text":"","claims":1
                }}})
            }
            "status" | "agents" => json!({"type":"error","data":"unavailable"}),
            _ => panic!("unexpected request"),
        };
        Some(format!("{}\n", json!({"v":wire["v"],"body":body})))
    });
    let web = Web::start(socket).await;
    web.log_in().await;
    let mut pages = [String::new(), String::new()];
    for (page, lang) in pages.iter_mut().zip([Lang::Ko, Lang::En]) {
        let response = web
            .get(&format!("/part/request?id={ID}"))
            .header("Accept-Language", lang.code())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        *page = response.text().await.unwrap();
    }
    (pages, calls.load(Ordering::Relaxed))
}

#[tokio::test]
async fn decisions_show_only_the_filed_text_and_skip_provenance() {
    for state in [
        RequestState::Confirmed,
        RequestState::Declined,
        RequestState::Expired,
    ] {
        let (pages, calls) = poll(state, Some(1), 1).await;
        for (page, lang) in pages.iter().zip([Lang::Ko, Lang::En]) {
            assert!(page.contains(lang.t("부탁 내용", "Request text")));
            assert!(
                page.contains("class=\"block text\">&lt;button&gt;sample&lt;/button&gt;</div>")
            );
            assert!(!page.contains("frame"));
            if state == RequestState::Confirmed {
                assert!(page.contains(lang.t("진행 상황", "progress is unknown")));
                assert!(
                    !page
                        .to_lowercase()
                        .contains(lang.t("전달했어", "delivered"))
                );
            } else {
                assert!(!page.contains("notice warn"));
            }
            assert_eq!(
                page.contains("/task?id=sent"),
                state == RequestState::Confirmed
            );
        }
        assert_eq!(
            calls,
            if state == RequestState::Confirmed {
                4
            } else {
                2
            }
        );
    }
}

#[tokio::test]
async fn pending_checks_only_twenty_newest_and_distinguishes_unknown_from_both_answers() {
    for (source, total, per_poll) in [
        (Some(20), 206, 22),
        (Some(21), 206, 22),
        (None, 20, 22),
        (Some(1), 21, 3),
    ] {
        let (pages, calls) = poll(RequestState::Pending, source, total).await;
        for (page, lang) in pages.iter().zip([Lang::Ko, Lang::En]) {
            assert!(page.contains(lang.t("전달문 미리 보기", "Delivery preview")));
            assert!(page.contains(lang.t("만든 회사로", "company behind")));
            assert!(page.contains("frame"));
            match source {
                Some(1 | 20) => assert!(page.contains(lang.t("처리하고 있어", "is also working"))),
                Some(21) => assert!(page.contains(lang.t("확인하지 못", "Could not check"))),
                _ => assert!(!page.contains("notice warn")),
            }
        }
        // One additional directory read per pending detail, never per working task.
        assert_eq!(calls, 2 * (per_poll + 1));
    }
}
