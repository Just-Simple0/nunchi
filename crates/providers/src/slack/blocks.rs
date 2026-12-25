//! Plain text of a received message. `text` can lose line breaks that `blocks` keep, so blocks win
//! when every one of them is understood; otherwise `text` is used, which leaves nothing out.

use serde::Deserialize;
use serde_json::Value;

use super::text::unescape;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    RichText {
        elements: Vec<Container>,
    },
    Markdown {
        text: String,
    },
    Header {
        text: TextObject,
    },
    Section {
        text: Option<TextObject>,
        #[serde(default)]
        fields: Vec<TextObject>,
    },
    Context {
        elements: Vec<TextObject>,
    },
    Divider,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TextObject {
    PlainText { text: String },
    Mrkdwn { text: String },
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum Container {
    #[serde(rename = "rich_text_section")]
    Section { elements: Vec<Inline> },
    #[serde(rename = "rich_text_quote")]
    Quote { elements: Vec<Inline> },
    #[serde(rename = "rich_text_preformatted")]
    Code { elements: Vec<Inline> },
    #[serde(rename = "rich_text_list")]
    List {
        style: ListStyle,
        elements: Vec<Container>,
        #[serde(default)]
        indent: usize,
        #[serde(default)]
        offset: usize,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ListStyle {
    Bullet,
    Ordered,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Inline {
    Text {
        text: String,
        #[serde(default)]
        style: Style,
    },
    Link {
        url: String,
        text: Option<String>,
    },
    Emoji {
        name: String,
        unicode: Option<String>,
    },
    User {
        user_id: String,
    },
    Channel {
        channel_id: String,
    },
    Usergroup {
        usergroup_id: String,
    },
    Broadcast {
        range: String,
    },
    Date {
        fallback: String,
        url: Option<String>,
    },
    Color {
        value: String,
    },
}

#[derive(Default, Deserialize)]
struct Style {
    #[serde(default)]
    code: bool,
}

/// Everything a block may carry that is read here or holds no content. A block with anything else,
/// such as a section's `accessory`, would lose it silently.
const KEYS: [&str; 6] = ["type", "block_id", "text", "fields", "elements", "expand"];

fn fully_read(block: &Value) -> bool {
    block
        .as_object()
        .is_some_and(|block| block.keys().all(|key| KEYS.contains(&key.as_str())))
}

pub(super) fn plain(text: &str, blocks: Value) -> String {
    let known = blocks
        .as_array()
        .is_some_and(|blocks| blocks.iter().all(fully_read));
    match serde_json::from_value::<Vec<Block>>(blocks) {
        Ok(blocks) if known && !blocks.is_empty() => lines(blocks.into_iter().map(|block| {
            match block {
                Block::RichText { elements } => lines(elements.into_iter().map(container)),
                Block::Markdown { text } => text,
                Block::Header { text } => object(text),
                Block::Section { text, fields } => {
                    lines(text.into_iter().chain(fields).map(object))
                }
                Block::Context { elements } => elements
                    .into_iter()
                    .map(object)
                    .collect::<Vec<_>>()
                    .join(" "),
                Block::Divider => "---".into(),
            }
        })),
        Ok(_) | Err(_) => unescape(text),
    }
}

fn object(object: TextObject) -> String {
    match object {
        TextObject::PlainText { text } => text,
        TextObject::Mrkdwn { text } => unescape(&text),
    }
}

/// Starts each piece on its own line without doubling a line break it already ends with.
fn lines(pieces: impl Iterator<Item = String>) -> String {
    let mut out = String::new();
    for piece in pieces {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&piece);
    }
    out
}

fn container(container: Container) -> String {
    match container {
        Container::Section { elements } => inline(elements),
        Container::Quote { elements } => {
            let text = inline(elements);
            lines(text.lines().map(|line| format!("> {line}")))
        }
        Container::Code { elements } => format!("```\n{}\n```", inline(elements).trim_end()),
        Container::List {
            style,
            elements,
            indent,
            offset,
        } => lines(elements.into_iter().enumerate().map(|(index, item)| {
            let bullet = match style {
                ListStyle::Bullet => "-".to_owned(),
                ListStyle::Ordered => format!("{}.", offset.saturating_add(index + 1)),
            };
            // Slack indents by at most 8 levels.
            format!(
                "{}{bullet} {}",
                "  ".repeat(indent.min(8)),
                self::container(item)
            )
        })),
    }
}

fn inline(elements: Vec<Inline>) -> String {
    elements
        .into_iter()
        .map(|element| match element {
            Inline::Text { text, style } if style.code => format!("`{text}`"),
            Inline::Text { text, .. } => text,
            Inline::Link { url, text } => link(url, text),
            Inline::Emoji { name, unicode } => unicode
                .and_then(|codes| {
                    codes
                        .split('-')
                        .map(|code| char::from_u32(u32::from_str_radix(code, 16).ok()?))
                        .collect::<Option<String>>()
                })
                .unwrap_or_else(|| format!(":{name}:")),
            Inline::User { user_id } => format!("<@{user_id}>"),
            Inline::Channel { channel_id } => format!("<#{channel_id}>"),
            Inline::Usergroup { usergroup_id } => format!("<!subteam^{usergroup_id}>"),
            Inline::Broadcast { range } => format!("@{range}"),
            Inline::Date { fallback, url } => match url {
                Some(url) => link(url, Some(fallback)),
                None => fallback,
            },
            Inline::Color { value } => value,
        })
        .collect()
}

fn link(url: String, text: Option<String>) -> String {
    match text {
        Some(text) if text != url && !text.is_empty() => format!("{text} ({url})"),
        _ => url,
    }
}
