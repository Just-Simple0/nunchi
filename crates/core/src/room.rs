//! A room: a named set of agents whose tasks are kept apart from the others inside nunchi.
//! Agents are never told about it.

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

const MAX_NAME_CHARS: usize = 80;
const MAX_AGENTS: usize = 10;
const MAX_ID_CHARS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub id: String,
    pub name: String,
    /// In the order the user gave them.
    pub agents: Vec<String>,
    pub created_ms: i64,
    /// Set while the room is archived: it can be read, and takes no new tasks.
    pub archived_ms: Option<i64>,
}

/// The room a task was sent from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomRef {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewRoom {
    /// Chosen by the caller, so that repeating the request never makes a second room.
    pub id: String,
    pub name: String,
    pub agents: Vec<String>,
}

/// What to change about a room; an unset field stays as it is.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomChange {
    pub room_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
}

/// Which rooms to list, newest first. A page holds every open room there can be.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomQuery {
    /// The archived rooms instead of the open ones.
    pub archived: bool,
    /// Only this room, whether it is archived or not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<String>,
    /// The `next` cursor of the previous page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomPage {
    pub rooms: Vec<Room>,
    /// Pass as `before` to get older rooms; `None` on the last page.
    pub next: Option<String>,
}

pub(crate) fn check_id(id: &str) -> Result<()> {
    let allowed = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    if (1..=MAX_ID_CHARS).contains(&id.len()) && id.bytes().all(allowed) {
        return Ok(());
    }
    Err(Error::InvalidRoomId)
}

/// The name as it is stored.
pub(crate) fn clean_name(name: &str) -> Result<&str> {
    let name = name.trim();
    let chars: Vec<char> = name.chars().collect();
    if (1..=MAX_NAME_CHARS).contains(&chars.len()) && (0..chars.len()).all(|at| shows(&chars, at)) {
        return Ok(name);
    }
    Err(Error::InvalidRoomName)
}

/// Whether the reader can see the character. The emoji style U+FE0F and the joiner U+200D
/// cannot be seen, and count only where an emoji is written with them.
fn shows(name: &[char], at: usize) -> bool {
    let before = at.checked_sub(1).map(|at| name[at]);
    let after = name.get(at + 1).copied();
    match name[at] {
        '\u{FE0F}' => match before {
            Some('0'..='9' | '#' | '*') => after == Some('\u{20E3}'),
            Some('\u{1F3FB}'..='\u{1F3FF}') | None => false,
            Some(ch) => is_emoji(ch),
        },
        '\u{200D}' => {
            before.is_some_and(|ch| ch == '\u{FE0F}' || is_emoji(ch)) && after.is_some_and(is_emoji)
        }
        ch => !is_hidden(ch),
    }
}

/// The emoji below U+10000, from the Unicode property `Emoji` without the keycap bases.
const SYMBOLS: &str = "\
    ©®‼⁉™ℹ↔↕↖↗↘↙↩↪⌚⌛⌨⏏⏩⏪⏫⏬⏭⏮⏯⏰⏱⏲⏳⏸⏹⏺Ⓜ▪▫▶\
    ◀◻◼◽◾☀☁☂☃☄☎☑☔☕☘☝☠☢☣☦☪☮☯☸☹☺♀♂♈♉♊♋♌♍♎♏\
    ♐♑♒♓♟♠♣♥♦♨♻♾♿⚒⚓⚔⚕⚖⚗⚙⚛⚜⚠⚡⚧⚪⚫⚰⚱⚽⚾⛄⛅⛈⛎⛏\
    ⛑⛓⛔⛩⛪⛰⛱⛲⛳⛴⛵⛷⛸⛹⛺⛽✂✅✈✉✊✋✌✍✏✒✔✖✝✡✨✳✴❄❇❌\
    ❎❓❔❕❗❣❤➕➖➗➡➰➿⤴⤵⬅⬆⬇⬛⬜⭐⭕〰〽㊗㊙";

/// Above U+10000 whole blocks of pictures, so a few that are not emoji are let through.
fn is_emoji(ch: char) -> bool {
    SYMBOLS.contains(ch)
        || matches!(
            ch,
            '\u{1F004}'
                | '\u{1F0CF}'
                | '\u{1F170}'..='\u{1F19A}'
                | '\u{1F201}'..='\u{1F251}'
                | '\u{1F300}'..='\u{1F6FF}'
                | '\u{1F7E0}'..='\u{1F7F0}'
                | '\u{1F90C}'..='\u{1F9FF}'
                | '\u{1FA70}'..='\u{1FAFF}'
        )
}

/// Line breaks, controls, and characters that reorder the text or cannot be seen.
fn is_hidden(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{115F}'..='\u{1160}'
                | '\u{17B4}'..='\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200C}'
                | '\u{200E}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{2800}'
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

pub(crate) fn check_agents(agents: &[String]) -> Result<()> {
    let repeated = |(index, agent)| agents[..index].contains(agent);
    if (1..=MAX_AGENTS).contains(&agents.len()) && !agents.iter().enumerate().any(repeated) {
        return Ok(());
    }
    Err(Error::InvalidRoomAgents)
}
