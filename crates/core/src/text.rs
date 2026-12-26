//! Cleaning text an agent wrote before anyone else reads it.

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

/// Unicode's Default_Ignorable_Code_Point plus the annotation marks U+FFF9..FFFB. U+FE0F
/// stays: emoji need it to render.
fn is_invisible(ch: char) -> bool {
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
}
