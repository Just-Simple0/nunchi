use super::harness::{Daemon, Web, unanswering};
mod detail;
use crate::Lang;
use nunchi_core::inbox::{Action, Outcome};
use nunchi_core::relay::{Asked, request_message};
use nunchi_core::request::{
    Decision, DecisionOutcome, RequestAction, RequestOutcome, RequestQuery,
};

async fn file(daemon: &Daemon, key: &str, text: &str) -> String {
    let client = daemon.client();
    client.set_requester("mailbox", true).await.unwrap();
    let action = Action::Request(RequestAction::File {
        to: "helper".into(),
        text: text.into(),
        idempotency_key: key.into(),
    });
    let Outcome::Request(RequestOutcome::Request(row)) =
        client.inbox("mailbox", action).await.unwrap()
    else {
        panic!("filing failed")
    };
    row.id
}

fn menu(page: &str) -> &str {
    page.split_once("id=\"nav-requests\"")
        .unwrap()
        .1
        .split_once("</a>")
        .unwrap()
        .0
}

#[tokio::test]
async fn only_detail_has_the_complete_escaped_delivery_in_the_page_language() {
    let daemon = Daemon::start().await;
    let end = "<button>not a control</button>";
    let text = format!("{}{end}", "글".repeat(20_000 - end.len()));
    let id = file(&daemon, "long", &format!("\u{200b}{text}")).await;
    let data = daemon
        .client()
        .agent_requests(RequestQuery::default())
        .await
        .unwrap();
    let request = &data.page.requests[0];
    for (lang, title, count) in [
        (Lang::Ko, "부탁", "20000자"),
        (Lang::En, "Requests", "20000 characters"),
    ] {
        let web = Web::with_language(daemon.socket(), Some(lang), None).await;
        web.log_in().await;
        for path in ["/requests", "/part/requests"] {
            let list = web.page(path).await;
            assert!(list.contains(&format!("/request?id={id}")));
            assert!(list.contains(count) && list.contains("mailbox") && list.contains("helper"));
            assert!(!list.contains("<form") && !list.contains("<button"));
            assert!(!list.contains("not a control") && !list.contains(&request.nonce));
        }
        let detail = web.page(&format!("/request?id={id}")).await;
        assert!(menu(&detail).contains(title));
        assert!(detail.contains(count) && detail.contains(lang.t("보이지 않는", "hidden")));
        let shown = request_message(
            lang.into(),
            Asked {
                requester: "mailbox",
                recipient: "helper",
                text: &text,
                nonce: &request.nonce,
            },
        );
        let escaped = maud::html! { (shown) }.into_string();
        assert!(detail.contains(&format!("class=\"block text\">{escaped}</div>")));
        assert_eq!(detail.matches("not a control").count(), 1);
        assert!(!detail.contains("<button") && !detail.contains('\u{200b}'));
    }
}

#[tokio::test]
async fn polling_moves_decided_requests_out_of_the_waiting_count() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    assert!(web.page("/requests").await.contains("class=\"empty\""));
    let first = file(&daemon, "one", "one").await;
    let second = file(&daemon, "two", "two").await;
    let nav = "/part/nav?at=requests";
    assert!(menu(&web.page("/chat").await).contains("class=\"count\">2"));
    daemon
        .client()
        .decide_request(&first, Decision::Decline)
        .await
        .unwrap();
    let refreshed = web.page(nav).await;
    assert!(menu(&refreshed).contains("aria-current=\"page\""));
    assert!(menu(&refreshed).contains("class=\"count\">1"));
    let list = web.page("/part/requests").await;
    assert!(list.find(&second).unwrap() < list.find(&first).unwrap());
    assert!(list.contains("거절") && list.contains("data-ms"));
    let client = daemon.client();
    let rows = client
        .agent_requests(RequestQuery::default())
        .await
        .unwrap();
    let row = &rows.page.requests[0];
    let language = Lang::Ko.into();
    let shown = request_message(
        language,
        Asked {
            requester: &row.requester,
            recipient: &row.recipient,
            text: &row.text,
            nonce: &row.nonce,
        },
    );
    let DecisionOutcome::Delivered(task) = client
        .decide_request(&second, Decision::Confirm { language, shown })
        .await
        .unwrap()
    else {
        panic!("not delivered")
    };
    let detail = web.page(&format!("/part/request?id={second}")).await;
    assert!(detail.contains(&format!("/task?id={task}")));
    assert!(!detail.contains("완료"));
    assert!(!menu(&web.page(nav).await).contains("class=\"count\""));
}

#[tokio::test]
async fn missing_malformed_and_unknown_ids_return_to_the_list() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    let id = file(&daemon, "one", "private body").await;
    for suffix in [
        "",
        "?id=",
        "?id=%FF",
        "?id=00000000-0000-0000-0000-000000000000",
        &format!("?id={id}&id={id}"),
    ] {
        let html = web.page(&format!("/request{suffix}")).await;
        assert!(html.contains("id=\"empty-next\"") && html.contains("/requests"));
        assert!(!html.contains("private body") && !html.contains("/part/request?"));
    }
}

#[tokio::test]
async fn an_old_daemon_only_blocks_the_requests_view() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("old.sock");
    unanswering(&socket, |line| {
        let body: serde_json::Value = serde_json::from_str(line).unwrap();
        Some(match body["body"]["op"].as_str().unwrap() {
            "agents" => "{\"v\":3,\"body\":{\"type\":\"agents\",\"data\":[]}}\n",
            "routes" => "{\"v\":3,\"body\":{\"type\":\"routes\",\"data\":[]}}\n",
            "rooms" => "{\"v\":3,\"body\":{\"type\":\"rooms\",\"data\":{\"rooms\":[]}}}\n",
            "approvals" => "{\"v\":3,\"body\":{\"type\":\"approvals\",\"data\":[]}}\n",
            "history" => "{\"v\":3,\"body\":{\"type\":\"history\",\"data\":[]}}\n",
            "tasks" => "{\"v\":3,\"body\":{\"type\":\"tasks\",\"data\":{\"tasks\":[]}}}\n",
            "agent_requests" => {
                "{\"v\":3,\"body\":{\"type\":\"error\",\"data\":\"malformed request: unknown variant\"}}\n"
            }
            _ => panic!("unexpected operation"),
        })
    });
    let web = Web::start(socket).await;
    web.log_in().await;
    let nav = web.get("/part/nav?at=chat").send().await.unwrap();
    assert!(!nav.headers().contains_key("nunchi-unread"));
    assert!(menu(&nav.text().await.unwrap()).contains("class=\"count\">?"));
    for path in ["/approvals", "/chat", "/rooms"] {
        let page = web.page(path).await;
        assert!(page.contains("nav-search") && page.contains("data-read"));
        assert!(!page.contains("restart-risk"));
    }
    for path in ["/requests", "/part/requests"] {
        let page = web.page(path).await;
        assert!(page.contains("nunchi daemon") && page.contains("restart-risk"));
        assert!(!page.contains("class=\"empty\""));
    }
}
