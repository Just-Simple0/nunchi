//! Characters a reader cannot see. Text an agent wrote loses them before anyone else reads it
//! or, where it is only shown, has them written out; a room name that has one is refused.

use std::borrow::Cow;

use crate::room::SYMBOLS;

/// Text from a client or agent. Serialization preserves the original, never the display form.
#[derive(Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct ExternalText(String);

impl ExternalText {
    /// For people. The output medium still handles its own escaping.
    pub fn shown(&self) -> Cow<'_, str> {
        reveal(&self.0)
    }

    /// For storage, delivery and matching, not for display.
    pub fn raw(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ExternalText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExternalText(..)")
    }
}

impl From<String> for ExternalText {
    fn from(text: String) -> Self {
        Self(text)
    }
}

impl From<&str> for ExternalText {
    fn from(text: &str) -> Self {
        Self(text.to_owned())
    }
}

impl PartialEq<String> for ExternalText {
    fn eq(&self, other: &String) -> bool {
        &self.0 == other
    }
}

impl PartialEq<&str> for ExternalText {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// The tags after U+1F3F4 in the flags of England, Scotland and Wales.
const FLAG_TAGS: [&str; 3] = [
    "\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}",
    "\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}",
    "\u{E0067}\u{E0062}\u{E0077}\u{E006C}\u{E0073}\u{E007F}",
];

/// Drops control characters except line feed and tab, plus bidi controls, invisible and
/// tag characters that can hide or reorder text in the reader's view. Unicode line
/// separators become line feeds and hyphen look-alikes become '-', so a check for a marker
/// also catches spellings that use them.
pub fn sanitize(text: &str) -> String {
    text.chars()
        .filter_map(|ch| match ch {
            '\n' | '\t' => Some(ch),
            '\u{2028}' | '\u{2029}' => Some('\n'),
            '\u{2010}'..='\u{2013}' | '\u{2212}' | '\u{FE63}' | '\u{FF0D}' => Some('-'),
            _ if ch.is_control() || is_invisible(ch) => None,
            _ => Some(ch),
        })
        .collect()
}

/// `text` as it is shown to a person: invisible characters, which can also turn the reading
/// direction, and Unicode's line and paragraph separators are written out as `\u{..}`.
/// What ordinary text has stays: U+200C and U+200D, which emoji and some scripts need; a
/// selector directly after a character it can change (see [`selects`]); and the tags of the
/// three flags. None of these reorder text.
pub fn reveal(text: &str) -> Cow<'_, str> {
    let hidden = |ch: char| {
        matches!(ch, '\u{2028}' | '\u{2029}')
            || (is_invisible(ch) && !matches!(ch, '\u{200C}' | '\u{200D}'))
    };
    let mut output = String::new();
    // How much of `text` is in `output`; nothing until something is written out.
    let mut copied = 0;
    let mut before = None;
    let mut chars = text.char_indices();
    while let Some((at, ch)) = chars.next() {
        if hidden(ch) && !before.is_some_and(|base| selects(base, ch)) {
            output.push_str(&text[copied..at]);
            output.extend(ch.escape_unicode());
            copied = at + ch.len_utf8();
        }
        before = Some(ch);
        let rest = chars.as_str();
        if ch == '\u{1F3F4}'
            && let Some(tags) = FLAG_TAGS.iter().find(|tags| rest.starts_with(*tags))
        {
            before = tags.chars().next_back();
            chars.nth(tags.chars().count() - 1);
        }
    }
    if copied == 0 {
        return Cow::Borrowed(text);
    }
    output.push_str(&text[copied..]);
    Cow::Owned(output)
}

/// Whether `selector` right after `base` is part of ordinary text: the text style after a digit,
/// `#`, `*` or an emoji below U+10000, which all have one (above it, which do is not listed here,
/// so it is written out); a variation selector after a Han ideograph; a Mongolian selector after
/// a Mongolian letter.
fn selects(base: char, selector: char) -> bool {
    match selector {
        '\u{FE0E}' => matches!(base, '0'..='9' | '#' | '*') || SYMBOLS.contains(base),
        '\u{FE00}'..='\u{FE02}' | '\u{E0100}'..='\u{E01EF}' => matches!(
            base,
            '\u{3400}'..='\u{4DBF}'
                | '\u{4E00}'..='\u{9FFF}'
                | '\u{F900}'..='\u{FAD9}'
                | '\u{20000}'..='\u{2A6DF}'
                | '\u{2A700}'..='\u{2EE5D}'
                | '\u{2F800}'..='\u{2FA1D}'
                | '\u{30000}'..='\u{33479}'
        ),
        '\u{180B}'..='\u{180D}' | '\u{180F}' => matches!(
            base,
            '\u{1820}'..='\u{1878}'
                | '\u{1880}'..='\u{1884}'
                | '\u{1887}'..='\u{18A8}'
                | '\u{18AA}'
        ),
        _ => false,
    }
}

/// Whether a name may not have this character. Differs from what [`sanitize`] drops in two
/// ways: line feeds, tabs and line separators are refused, and so is the blank U+2800. The
/// emoji characters U+200D and U+FE0F are not judged alone: the name looks at what is around
/// them first.
pub(crate) fn is_hidden_in_name(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}' | '\u{2800}') || is_invisible(ch)
}

/// Unicode's Default_Ignorable_Code_Point plus the annotation marks U+FFF9..FFFB. U+FE0F
/// stays: emoji need it to render.
pub fn is_invisible(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0E}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFFB}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_text_keeps_wire_bytes_but_hides_content_in_debug() {
        let original = "marker\u{202e}한글\n\"";
        let bytes = serde_json::to_vec(original).unwrap();
        let text: ExternalText = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(text.raw(), original);
        assert_eq!(serde_json::to_vec(&text).unwrap(), bytes);
        assert_eq!(text.shown(), "marker\\u{202e}한글\n\"");
        assert_eq!(format!("{text:?}"), "ExternalText(..)");
    }

    #[test]
    fn sanitize_strips_controls_bidi_and_zero_width_but_keeps_newline_tab_and_unicode() {
        assert_eq!(
            sanitize(
                "안녕\x1b[31m\r\x07\x7f\u{9b}\n\t🌊\u{202E}evil\u{2066}\u{200B}\u{FEFF}\u{061C}"
            ),
            "안녕[31m\n\t🌊evil"
        );
        let hidden = "a\u{AD}\u{34F}\u{115F}\u{1160}\u{180B}\u{180E}\u{180F}\u{206A}\u{206F}\u{3164}\
                      \u{FE00}\u{FE0E}\u{FFA0}\u{FFF9}\u{FFFB}\u{E0001}\u{E0041}\u{E007F}\u{E0100}\u{E01EF}b";
        assert_eq!(sanitize(hidden), "ab");
        let ignorable =
            "a\u{17B4}\u{17B5}\u{2065}\u{FFF0}\u{FFF8}\u{1BCA0}\u{1BCA3}\u{1D173}\u{1D17A}b";
        assert_eq!(sanitize(ignorable), "ab");
        assert_eq!(sanitize("❤\u{FE0F}"), "❤\u{FE0F}");
        assert_eq!(sanitize("1\u{2028}2\u{2029}3"), "1\n2\n3");
        assert_eq!(
            sanitize("a\u{2010}b\u{2011}c\u{2012}d\u{2013}e\u{2212}f\u{FE63}g\u{FF0D}h"),
            "a-b-c-d-e-f-g-h"
        );
    }

    #[test]
    fn reveal_writes_out_what_cannot_be_seen_and_keeps_the_rest() {
        assert_eq!(
            reveal("a\u{202E}b\u{2066}\u{200B}\u{2028}\u{2029}\u{E0041}"),
            r"a\u{202e}b\u{2066}\u{200b}\u{2028}\u{2029}\u{e0041}"
        );
        let kept = "한글\n\t👩\u{200D}❤\u{FE0F}\u{200C} שלום";
        assert_eq!(reveal(kept), kept);
    }

    #[test]
    fn reveal_keeps_a_selector_or_tags_only_where_ordinary_text_has_them() {
        let kept = [
            "\u{2764}\u{FE0E}",
            "\u{2705}\u{FE0E}",
            "1\u{FE0E}",
            "漢\u{FE00}",
            "葛\u{E0100}",
            "\u{F900}\u{FE02}",
            "𠮷\u{E01EF}",
            "ᠠ\u{180B}",
            "ᠠ\u{180F}",
            "🏴\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}",
            "🏴\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}",
            "🏴\u{E0067}\u{E0062}\u{E0077}\u{E006C}\u{E0073}\u{E007F}!",
        ];
        for text in kept {
            assert!(
                matches!(reveal(text), Cow::Borrowed(same) if same == text),
                "{text:?}"
            );
        }
        let written = [
            ("\u{FE0E}", r"\u{fe0e}"),
            (" \u{FE0E}", r" \u{fe0e}"),
            ("a\u{FE0E}", r"a\u{fe0e}"),
            ("가\u{FE00}", r"가\u{fe00}"),
            ("😀\u{FE0E}", r"😀\u{fe0e}"),
            ("\u{2764}\u{FE00}", "\u{2764}\\u{fe00}"),
            ("\u{2764}\u{FE0F}\u{FE0E}", "\u{2764}\u{FE0F}\\u{fe0e}"),
            ("\u{2764}\u{FE0E}\u{FE0E}", "\u{2764}\u{FE0E}\\u{fe0e}"),
            ("漢\u{FE03}", r"漢\u{fe03}"),
            ("漢\u{FE0E}", r"漢\u{fe0e}"),
            ("漢\u{180B}", r"漢\u{180b}"),
            ("ᠠ\u{180E}", r"ᠠ\u{180e}"),
            ("ᠠ\u{FE00}", r"ᠠ\u{fe00}"),
            (
                "🏴\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}",
                r"🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}",
            ),
            (
                "🏴\u{E0075}\u{E0073}\u{E007F}",
                r"🏴\u{e0075}\u{e0073}\u{e007f}",
            ),
            (
                "a\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}",
                r"a\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
            ),
        ];
        for (text, shown) in written {
            assert_eq!(reveal(text), shown, "{text:?}");
        }
        let run = format!("漢{}", "\u{E0100}".repeat(1000));
        let shown = format!("漢\u{E0100}{}", r"\u{e0100}".repeat(999));
        assert_eq!(reveal(&run), shown);
    }

    #[test]
    fn names_and_text_differ_only_where_they_say_so() {
        for ch in '\0'..=char::MAX {
            let dropped = sanitize(&ch.to_string()).is_empty();
            let refused_only = matches!(ch, '\n' | '\t' | '\u{2028}' | '\u{2029}' | '\u{2800}');
            assert_eq!(is_hidden_in_name(ch), dropped || refused_only, "{ch:?}");
            assert!(!(dropped && refused_only), "{ch:?}");
        }
    }
}
