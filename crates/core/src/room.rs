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
    let breaks = |ch: char| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}');
    if (1..=MAX_NAME_CHARS).contains(&name.chars().count()) && !name.contains(breaks) {
        return Ok(name);
    }
    Err(Error::InvalidRoomName)
}

pub(crate) fn check_agents(agents: &[String]) -> Result<()> {
    let repeated = |(index, agent)| agents[..index].contains(agent);
    if (1..=MAX_AGENTS).contains(&agents.len()) && !agents.iter().enumerate().any(repeated) {
        return Ok(());
    }
    Err(Error::InvalidRoomAgents)
}
