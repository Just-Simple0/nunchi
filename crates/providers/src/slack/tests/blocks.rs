use serde_json::json;

use crate::slack::blocks::plain;

#[test]
fn blocks_keep_the_structure_that_text_flattens() {
    let text = |text: &str| json!({"type": "text", "text": text});
    let section = |elements| json!({"type": "rich_text_section", "elements": elements});
    let blocks = json!([
        {"type": "header", "text": {"type": "plain_text", "text": "Title"}},
        {"type": "rich_text", "elements": [
            section(json!([
                {"type": "text", "text": "bold", "style": {"bold": true}},
                text(" a < b &amp;\n\nsecond "),
                {"type": "text", "text": "code", "style": {"code": true}},
                text(" "),
                {"type": "link", "url": "https://x.example", "text": "site"},
                text(" "),
                {"type": "link", "url": "https://y.example"},
                {"type": "emoji", "name": "tada", "unicode": "1f389"},
                {"type": "emoji", "name": "custom"},
                {"type": "user", "user_id": "U1"}
            ])),
            {"type": "rich_text_list", "style": "ordered", "offset": 2, "elements": [section(json!([text("three")]))]},
            {"type": "rich_text_list", "style": "bullet", "indent": 1, "elements": [
                section(json!([text("one")])), section(json!([text("two")]))
            ]},
            {"type": "rich_text_quote", "elements": [text("q1\nq2")]},
            {"type": "rich_text_preformatted", "elements": [text("let a = 1;\nlet b = 2;")]},
        ]},
        {"type": "divider"},
        {"type": "section", "text": {"type": "mrkdwn", "text": "1 &lt; 2 &amp;gt;"}, "fields": [
            {"type": "mrkdwn", "text": "*Price*"}, {"type": "plain_text", "text": "42"}
        ]},
        {"type": "section", "fields": [{"type": "plain_text", "text": "only fields"}]},
    ]);
    assert_eq!(
        plain("flattened", blocks),
        "Title\nbold a < b &amp;\n\nsecond `code` site (https://x.example) https://y.example\u{1f389}:custom:<@U1>\n\
         3. three\n  - one\n  - two\n> q1\n> q2\n```\nlet a = 1;\nlet b = 2;\n```\n---\n1 < 2 &gt;\n*Price*\n42\nonly fields"
    );
}

#[test]
fn text_is_used_whole_when_any_block_is_not_understood() {
    let known = json!({"type": "markdown", "text": "part"});
    for blocks in [
        json!(null),
        json!([]),
        json!([known, {"type": "table", "rows": []}]),
        json!([known, {"type": "section", "text": {"type": "plain_text", "text": "Result"},
            "accessory": {"type": "button", "text": {"type": "plain_text", "text": "42"}}}]),
        json!([known, {"type": "rich_text", "elements": [
            {"type": "rich_text_section", "elements": [{"type": "new_kind"}]}
        ]}]),
    ] {
        assert_eq!(plain("all &amp;lt; of it", blocks), "all &lt; of it");
    }
}

#[test]
fn a_date_keeps_the_link_attached_to_it() {
    let date = |url: Option<&str>| {
        let mut date =
            json!({"type": "date", "timestamp": 0, "format": "{date}", "fallback": "Friday"});
        if let Some(url) = url {
            date["url"] = url.into();
        }
        json!([{"type": "rich_text", "elements": [
            {"type": "rich_text_section", "elements": [date]}
        ]}])
    };
    assert_eq!(
        plain("flattened", date(Some("https://x.example"))),
        "Friday (https://x.example)"
    );
    assert_eq!(plain("flattened", date(None)), "Friday");
}
