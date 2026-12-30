use super::{AgentRequest, Lang, RequestState, timing};

#[test]
fn remaining_time_counts_down_to_expiry_not_filing() {
    let row = AgentRequest {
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
    };
    for (now, ko, en) in [
        (3_800_000, "1시간 10분 남음", "1 hr 10 min left"),
        (7_880_000, "2분 남음", "2 min left"),
        (7_999_999, "1분 미만 남음", "Less than 1 min left"),
    ] {
        assert!(timing(Lang::Ko, &row, now).into_string().contains(ko));
        assert!(timing(Lang::En, &row, now).into_string().contains(en));
    }
}
