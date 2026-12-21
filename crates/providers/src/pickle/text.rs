//! Untrusted text handling: strip terminal controls and mask secrets before anything
//! reaches the ledger, a log line or the terminal.
//!
//! Ported from oheasy `rust/src/secret.rs` and `rust/src/core.rs` (`clean`) at commit
//! 90356628. MIT License, Copyright (c) 2026 fivetaku; see THIRD_PARTY_NOTICES.md.

use std::sync::LazyLock;

use regex::Regex;

const MASK: &str = "[masked]";

/// Token rules first, then phone numbers; [`scrub_tokens`] applies only the token rules.
static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        // JWT (header.payload.signature)
        (
            r"eyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}",
            MASK,
        ),
        (r"(?i)(bearer\s+)[A-Za-z0-9._~+/=-]{8,}", "${1}[masked]"),
        (
            r#"(?i)(hatch_sess["']?\s*[:=]\s*["']?)[^\s"';,}]+"#,
            "${1}[masked]",
        ),
        (
            r#"(?i)((?:auth_token|access_token|refresh_token|login_session_token|login_session_jwt|session_token|id_token|cookie|set-cookie|token|jwt|secret|password|api_key|apikey|code_verifier)["']?\s*[:=]\s*["']?)[^\s"'&;,}{]{6,}"#,
            "${1}[masked]",
        ),
        (r"\bsk-[A-Za-z0-9_-]{10,}", MASK),
        // International and Korean mobile phone numbers.
        (r"\+\d{1,3}[\s-]?\d{2,4}[\s-]?\d{3,4}[\s-]?\d{4}\b", MASK),
        (r"\b01[016789][\s-]?\d{3,4}[\s-]?\d{4}\b", MASK),
    ]
    .into_iter()
    .map(|(pattern, replacement)| (Regex::new(pattern).expect("scrub rule"), replacement))
    .collect()
});
const TOKEN_RULES: usize = 5;

/// Masks tokens, keys and phone numbers; for log lines and error messages.
pub fn scrub(text: &str) -> String {
    scrub_with(text, RULES.len())
}

/// Masks tokens and keys but keeps phone numbers, which a reply may legitimately
/// contain (a restaurant's number); for agent replies shown to the user.
pub fn scrub_tokens(text: &str) -> String {
    scrub_with(text, TOKEN_RULES)
}

fn scrub_with(text: &str, rules: usize) -> String {
    RULES[..rules]
        .iter()
        .fold(text.to_owned(), |text, (rule, replacement)| {
            rule.replace_all(&text, *replacement).into_owned()
        })
}

/// Removes escape sequences, C0/C1 controls, bidi overrides and zero-width characters,
/// keeping newlines and tabs.
pub fn sanitize(text: &str) -> String {
    static ANSI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-_]")
            .expect("ansi rule")
    });
    ANSI.replace_all(text, "")
        .chars()
        .filter(|&ch| {
            let code = ch as u32;
            !((ch.is_control() && ch != '\n' && ch != '\t')
                || (0x200b..=0x200f).contains(&code)
                || (0x202a..=0x202e).contains(&code)
                || (0x2060..=0x2064).contains(&code)
                || (0x2066..=0x2069).contains(&code)
                || code == 0xfeff)
        })
        .collect()
}

/// Turns a Pickle message body into plain text: decodes entities, drops private-use
/// glyphs, turns `<br>` and `<bubble>` into line breaks and squeezes blank lines.
pub fn clean(text: &str) -> String {
    static PRIVATE_USE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\x{e000}-\x{f8ff}]").expect("pua rule"));
    static BREAK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<br\s*/?>|</?bubble>").expect("break rule"));
    static BLANKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").expect("blank rule"));
    let decoded = html_escape::decode_html_entities(text);
    let text = sanitize(&decoded);
    let text = PRIVATE_USE.replace_all(&text, "");
    let text = BREAK.replace_all(&text, "\n");
    BLANKS.replace_all(&text, "\n\n").trim().to_owned()
}

/// What may leave the adapter as event text: cleaned, with tokens masked.
pub fn untrusted(text: &str) -> String {
    scrub_tokens(&clean(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAKE_JWT: &str = "eyJhbGciOiJIUzI1NiJ9.eyJmYWtlIjoieWVzIn0.ZmFrZXNpZ25hdHVyZQ";

    #[test]
    fn scrub_masks_tokens_keys_and_phone_numbers() {
        for (input, secret) in [
            (format!("token {FAKE_JWT} end"), FAKE_JWT),
            (
                "Authorization: Bearer fakebearer123".into(),
                "fakebearer123",
            ),
            (
                r#"{"login_session_token":"fake-session-1"}"#.into(),
                "fake-session-1",
            ),
            ("key sk-fake-abcdefghijk".into(), "sk-fake-abcdefghijk"),
            ("call 010-0000-0000 now".into(), "010-0000-0000"),
            ("intl +82 10 0000 0000 x".into(), "+82 10 0000 0000"),
        ] {
            let out = scrub(&input);
            assert!(!out.contains(secret), "{input} -> {out}");
        }
        assert_eq!(
            scrub("식당 6곳 중 3번. seq 12345"),
            "식당 6곳 중 3번. seq 12345"
        );
        let reply = scrub_tokens(&format!("가게 010-0000-0000 {FAKE_JWT}"));
        assert!(reply.contains("010-0000-0000") && !reply.contains(FAKE_JWT));
    }

    #[test]
    fn untrusted_masks_normalized_session_cookie() {
        assert_eq!(
            untrusted("hatch_\u{200b}sess=test&#45;cookie"),
            "hatch_sess=[masked]"
        );
    }

    #[test]
    fn clean_strips_markup_and_controls() {
        assert_eq!(
            clean("<bubble>안녕&amp;하세요</bubble>\u{f8ff}<br/>끝"),
            "안녕&하세요\n\n끝"
        );
        assert_eq!(
            sanitize("a\x1b[31mred\x1b[0m\u{202e}rev\u{200b}zw\u{7}bell\u{9b}\nline\tok"),
            "aredrevzwbell\nline\tok"
        );
        let decoded = clean("&lt;b&gt;&#x1b;[2J&#x202e;&#27;x");
        assert!(decoded.starts_with("<b>"), "{decoded}");
        assert!(
            !decoded.chars().any(|ch| ch == '\x1b' || ch == '\u{202e}'),
            "entity-encoded controls survive: {decoded:?}"
        );
    }
}
