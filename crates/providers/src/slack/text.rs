//! What a task looks like in Slack, and how to read text back.

use nunchi_core::provider::ProviderError;

/// Slack may split a longer `text` into several messages, and a task must be exactly one.
const MAX_CHARS: usize = 4_000;

pub(super) struct Outgoing {
    pub text: String,
    /// Fresh per task, so an answer to another task never completes this one.
    pub marker: String,
}

fn marker(value: u64) -> String {
    format!("[nunchi:done {value:016x}]")
}

fn render(address: &str, prompt: &str, marker: &str) -> String {
    format!(
        "{address} {}\n\n(nunchi 안내) 최종 답의 마지막 줄에 {marker} 를 그대로 붙여 줘. \
         중간 진행 메시지에는 붙이지 마. 답이 여러 메시지로 나뉘면 마지막 메시지에만 붙여 줘.",
        escape(prompt)
    )
}

pub(super) fn limit(address: &str) -> nunchi_core::provider::TaskLimit {
    nunchi_core::provider::TaskLimit {
        max: MAX_CHARS,
        overhead: render(address, "", &marker(0)).chars().count(),
        ampersand_extra: 4,
        angle_bracket_extra: 3,
    }
}

impl Outgoing {
    /// `address` is Slack markup that makes the assistant read the message.
    pub fn new(address: &str, prompt: &str) -> Result<Self, ProviderError> {
        let mut random = [0; 8];
        getrandom::fill(&mut random)
            .map_err(|_| ProviderError::Failed("cannot generate a completion marker".into()))?;
        let marker = marker(u64::from_be_bytes(random));
        let text = render(address, prompt, &marker);
        let length = text.chars().count();
        if length > MAX_CHARS {
            return Err(ProviderError::Failed(
                format!(
                    "the task is too long for one Slack message: {length} characters with escaping \
                 and nunchi's instructions, the limit is {MAX_CHARS}; nothing was sent"
                )
                .into(),
            ));
        }
        Ok(Self { text, marker })
    }
}

/// Keeps mentions and links in the text from being parsed by Slack.
pub(super) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Undoes Slack's three entities once; `&amp;` goes last so `&amp;lt;` becomes `&lt;`.
pub(super) fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The answer in front of the marker, or `None` without one. What follows is not the assistant's:
/// Slack appends a "sent using" footer to some apps' messages, on the same line in `text`.
pub(super) fn before_marker(text: &str, marker: &str) -> Option<String> {
    let (answer, rest) = text.rsplit_once(marker)?;
    // Formatting around the marker, e.g. backticks.
    let closing = rest.len() - rest.trim_start_matches(['*', '_', '~', '`']).len();
    let opening: String = rest[..closing].chars().rev().collect();
    let answer = answer.strip_suffix(opening.as_str()).unwrap_or(answer);
    Some(answer.replace(marker, "").trim().to_owned())
}
