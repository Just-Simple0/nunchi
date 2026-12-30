use super::{AgentRequest, AgentRequests, App, Lang, RequestState, View, decision, list};
use nunchi_core::{ipc::Client, request::RequestPage};

fn waiting() -> AgentRequest {
    AgentRequest {
        id: "id".into(),
        requester: "sender".into(),
        recipient: "receiver".into(),
        text: String::new(),
        cleaned: false,
        nonce: String::new(),
        state: RequestState::Pending,
        created_ms: 60_000,
        expires_ms: 8_000_000,
        decided_ms: None,
        task_id: None,
    }
}

#[test]
fn remaining_time_counts_down_to_expiry_not_filing() {
    let row = waiting();
    for (now, ko, en) in [
        (3_800_000, "1시간 10분 남음", "1 hr 10 min left"),
        (7_880_000, "2분 남음", "2 min left"),
        (7_999_999, "1분 미만 남음", "Less than 1 min left"),
    ] {
        for (lang, label) in [(Lang::Ko, ko), (Lang::En, en)] {
            let view = View { lang, now };
            assert!(view.timing(&row).into_string().contains(label));
        }
    }
}

#[tokio::test]
async fn a_minute_changes_only_the_fallback_labels_in_the_list_and_detail() {
    let home = tempfile::tempdir().unwrap();
    let client = Client::new(home.path().join("absent.sock"));
    let (app, _) = App::new(client, 0, None).unwrap();
    let decided = AgentRequest {
        id: "other".into(),
        state: RequestState::Declined,
        decided_ms: Some(100_000),
        ..waiting()
    };
    let data = AgentRequests {
        page: RequestPage {
            requests: vec![waiting(), decided],
            more: false,
        },
        requesters: Default::default(),
    };
    for lang in [Lang::Ko, Lang::En] {
        let poll = |now| View { lang, now };
        let rows = |now| list(poll(now), &app, &data).into_string();
        let detail = async |now| {
            decision::render(poll(now), &app, &data.page.requests[0])
                .await
                .into_string()
        };
        let before = lang.t("2시간 11분 남음", "2 hr 11 min left");
        let after = lang.t("2시간 10분 남음", "2 hr 10 min left");
        let recent = lang.t("방금", "Just now");
        let older = lang.t("1분 전", "1 min ago");
        let list = rows(100_000);
        assert!(list.contains(&format!("data-ms=\"100000\">{recent}</time>")));
        assert!(list.contains(&format!("data-remaining=\"8000000\">{before}</time>")));
        assert_eq!(
            list.replace(before, after).replace(recent, older),
            rows(160_000)
        );
        let first = detail(100_000).await;
        assert!(first.contains("id=\"deliver\"") && first.contains(before));
        assert!(first.replace(before, after) == detail(160_000).await);
    }
}
