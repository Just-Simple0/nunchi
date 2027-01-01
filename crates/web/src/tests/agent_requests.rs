use super::harness::{Daemon, Web, unanswering};
mod decisions;
mod detail;
mod receipts;
use crate::Lang;
use nunchi_core::inbox::{Action, Outcome};
use nunchi_core::relay::{Asked, request_message};
use nunchi_core::request::{
    Decision, DecisionOutcome, RequestAction, RequestOutcome, RequestQuery,
};

pub(super) async fn file(daemon: &Daemon, key: &str, text: &str) -> String {
    file_to(daemon, key, ("helper", text)).await
}

async fn file_to(daemon: &Daemon, key: &str, (recipient, text): (&str, &str)) -> String {
    let client = daemon.client();
    client.set_requester("mailbox", true).await.unwrap();
    let action = Action::Request(RequestAction::File {
        to: recipient.into(),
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

#[tokio::test]
async fn only_a_local_recipient_changes_the_delivery_warning() {
    let daemon = Daemon::start().await;
    for (agent, local) in [(super::harness::HOSTILE, true), ("helper", false)] {
        let key = if local { "local" } else { "remote" };
        let id = file_to(&daemon, key, (agent, "sample")).await;
        for lang in [Lang::Ko, Lang::En] {
            let web = Web::with_language(daemon.socket(), Some(lang), None).await;
            web.log_in().await;
            let page = web.page(&format!("/part/request?id={id}")).await;
            assert_eq!(
                page.contains(lang.t("컴퓨터 안에서만", "only on this computer")),
                local
            );
            assert_eq!(
                page.contains(lang.t("만든 회사로", "company behind")),
                !local
            );
            assert!(page.contains(lang.t("그 회사가", "its company")));
        }
    }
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
async fn one_refresh_shows_both_the_request_and_the_current_switch() {
    let daemon = Daemon::start().await;
    let web = Web::start(daemon.socket()).await;
    web.log_in().await;
    for path in ["/requests", "/part/requests"] {
        assert!(
            web.page(path)
                .await
                .contains("agent=mailbox&amp;allowed=true")
        );
    }
    let id = file(&daemon, "first", "new").await;
    let page = web.page("/requests").await;
    let fragment = web.page("/part/requests").await;
    assert!(fragment.contains(&id) && fragment.contains("agent=mailbox&amp;allowed=false"));
    let live = page
        .split_once("id=\"live\"")
        .unwrap()
        .1
        .split_once("</div>")
        .unwrap()
        .0;
    assert!(live.contains("agent=mailbox&amp;allowed=false"));
    daemon
        .client()
        .set_requester("mailbox", false)
        .await
        .unwrap();
    let refreshed = web.page("/part/requests").await;
    assert!(refreshed.contains("거절") && refreshed.contains("agent=mailbox&amp;allowed=true"));
}

#[tokio::test]
async fn a_partial_waiting_list_still_offers_off_without_a_count() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("partial.sock");
    super::harness::responding(&socket, |line| {
        let wire: serde_json::Value = serde_json::from_str(line).unwrap();
        let body = match wire["body"]["op"].as_str().unwrap() {
            "agent_requests" => serde_json::json!({"type":"agent_requests","data":{
                "requesters":{"mailbox":true},"page":{"more":true,"requests":[{
                    "id":"one","requester":"mailbox","recipient":"helper","state":"pending",
                    "created_ms":1,"expires_ms":10,"nonce":"frame","text":"sample","cleaned":false
                }]}
            }}),
            _ => serde_json::json!({"type":"error","data":"unavailable"}),
        };
        Some(format!(
            "{}\n",
            serde_json::json!({"v":wire["v"],"body":body})
        ))
    });
    let web = Web::start(socket).await;
    web.log_in().await;
    for lang in [Lang::Ko, Lang::En] {
        let page = web
            .get("/requester?agent=mailbox&allowed=false")
            .header("Accept-Language", lang.code())
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(page.contains("name=\"allowed\" value=\"false\""));
        assert!(page.contains(lang.t("모두 거절", "declines all")));
        assert!(!page.contains(lang.t("1건", "Waiting now: 1")));
    }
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
            assert!(list.contains(&format!("data-remaining=\"{}\"", request.expires_ms)));
            assert!(list.contains(lang.t("분 남음", "min left")));
            assert!(list.contains(&format!("/request?id={id}")));
            assert!(list.contains(count) && list.contains("mailbox") && list.contains("helper"));
            assert!(!list.contains("<form") && !list.contains("<button"));
            assert!(!list.contains("not a control") && !list.contains(&request.nonce));
        }
        let detail = web.page(&format!("/request?id={id}")).await;
        assert!(detail.contains(lang.t("분 남음", "min left")));
        let poll = web.page(&format!("/part/request?id={id}")).await;
        assert!(poll.contains(&format!("data-remaining=\"{}\"", request.expires_ms)));
        assert!(poll.contains(lang.t("분 남음", "min left")));
        assert!(poll.contains("id=\"deliver\""));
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
        assert_eq!(detail.matches("not a control").count(), 2);
        assert!(detail.contains(&format!("name=\"text\" value=\"{escaped}\"")));
        assert_eq!(detail.matches("<button").count(), 2);
        assert!(!detail.contains("<button>not") && !detail.contains('\u{200b}'));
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
            text: row.text.raw(),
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
            "approvals" if body["body"]["include_details"] == true => {
                "{\"v\":3,\"body\":{\"type\":\"approvals\",\"data\":[]}}\n"
            }
            "approvals" => "{\"v\":3,\"body\":{\"type\":\"approval_summaries\",\"data\":[]}}\n",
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
