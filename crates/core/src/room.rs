//! A room: a named set of agents whose tasks are kept apart from the others inside nunchi.
//! Agents are never told about it.

use serde::{Deserialize, Serialize};

use crate::run::{Relay, Run};
use crate::text::is_hidden_in_name;
use crate::{Error, Result};

const MAX_NAME_CHARS: usize = 80;
/// Also the most agents one press of the dashboard sends to.
pub const MAX_AGENTS: usize = 10;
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
    #[serde(default, skip_serializing_if = "Relay::is_default")]
    pub relay: Relay,
    /// The latest run. Only read where one room is asked for, not in a list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<Run>,
}

/// The room a task was sent from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomRef {
    pub id: String,
    pub name: String,
    /// Current when read, not when the task was sent.
    #[serde(default)]
    pub archived: bool,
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomChange {
    pub room_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    /// This and the next two were added later: an older daemon refuses a request that has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_overs: Option<u8>,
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
        ch => !is_hidden_in_name(ch),
    }
}

/// The characters below U+10000 with `Emoji=Yes` in emoji-data.txt of Unicode 18.0, without the
/// keycap bases.
pub(crate) const SYMBOLS: &str = "\
    ©®‼⁉™ℹ↔↕↖↗↘↙↩↪⌚⌛⌨⏏⏩⏪⏫⏬⏭⏮⏯⏰⏱⏲⏳⏸⏹⏺Ⓜ▪▫▶\
    ◀◻◼◽◾☀☁☂☃☄☎☑☔☕☘☝☠☢☣☦☪☮☯☸☹☺♀♂♈♉♊♋♌♍♎♏\
    ♐♑♒♓♟♠♣♥♦♨♻♾♿⚒⚓⚔⚕⚖⚗⚙⚛⚜⚠⚡⚧⚪⚫⚰⚱⚽⚾⛄⛅⛈⛎⛏\
    ⛑⛓⛔⛩⛪⛰⛱⛲⛳⛴⛵⛷⛸⛹⛺⛽✂✅✈✉✊✋✌✍✏✒✔✖✝✡✨✳✴❄❇❌\
    ❎❓❔❕❗❣❤➕➖➗➡➰➿⤴⤵⬅⬆⬇⬛⬜⭐⭕〰〽㊗㊙";

/// The ones from U+10000 up, from the same file: the first and the last of each range.
const PICTURES: [u32; 120] = [
    0x1F004, 0x1F004, 0x1F0CF, 0x1F0CF, 0x1F170, 0x1F171, 0x1F17E, 0x1F17F, 0x1F18E, 0x1F18E,
    0x1F191, 0x1F19A, 0x1F1E6, 0x1F1FF, 0x1F201, 0x1F202, 0x1F21A, 0x1F21A, 0x1F22F, 0x1F22F,
    0x1F232, 0x1F23A, 0x1F250, 0x1F251, 0x1F300, 0x1F321, 0x1F324, 0x1F393, 0x1F396, 0x1F397,
    0x1F399, 0x1F39B, 0x1F39E, 0x1F3F0, 0x1F3F3, 0x1F3F5, 0x1F3F7, 0x1F4FD, 0x1F4FF, 0x1F53D,
    0x1F549, 0x1F54E, 0x1F550, 0x1F567, 0x1F56F, 0x1F570, 0x1F573, 0x1F57A, 0x1F587, 0x1F587,
    0x1F58A, 0x1F58D, 0x1F590, 0x1F590, 0x1F595, 0x1F596, 0x1F5A4, 0x1F5A5, 0x1F5A8, 0x1F5A8,
    0x1F5B1, 0x1F5B2, 0x1F5BC, 0x1F5BC, 0x1F5C2, 0x1F5C4, 0x1F5D1, 0x1F5D3, 0x1F5DC, 0x1F5DE,
    0x1F5E1, 0x1F5E1, 0x1F5E3, 0x1F5E3, 0x1F5E8, 0x1F5E8, 0x1F5EF, 0x1F5EF, 0x1F5F3, 0x1F5F3,
    0x1F5FA, 0x1F64F, 0x1F680, 0x1F6C5, 0x1F6CB, 0x1F6D2, 0x1F6D5, 0x1F6D9, 0x1F6DC, 0x1F6E5,
    0x1F6E9, 0x1F6E9, 0x1F6EB, 0x1F6EC, 0x1F6F0, 0x1F6F0, 0x1F6F3, 0x1F6FC, 0x1F7E0, 0x1F7EB,
    0x1F7F0, 0x1F7F0, 0x1F90C, 0x1F93A, 0x1F93C, 0x1F945, 0x1F947, 0x1F9FF, 0x1FA70, 0x1FA7C,
    0x1FA80, 0x1FAC6, 0x1FAC8, 0x1FAC8, 0x1FACC, 0x1FADD, 0x1FADF, 0x1FAEB, 0x1FAEF, 0x1FAFA,
];

fn is_emoji(ch: char) -> bool {
    let (ranges, _) = PICTURES.as_chunks::<2>();
    let within = |&[first, last]: &[u32; 2]| (first..=last).contains(&u32::from(ch));
    SYMBOLS.contains(ch) || ranges.iter().any(within)
}

pub(crate) fn check_agents(agents: &[String]) -> Result<()> {
    let repeated = |(index, agent)| agents[..index].contains(agent);
    if (1..=MAX_AGENTS).contains(&agents.len()) && !agents.iter().enumerate().any(repeated) {
        return Ok(());
    }
    Err(Error::InvalidRoomAgents)
}
