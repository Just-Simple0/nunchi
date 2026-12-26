//! Final replies passed on by the daemon itself, from agent to agent in an order the user set.

use serde::{Deserialize, Serialize};

use crate::model::TaskRef;
use crate::relay::Language;
use crate::{Error, Result};

const MAX_HAND_OVERS: u8 = 10;
const DEFAULT_HAND_OVERS: u8 = 3;

/// How a room passes replies on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relay {
    /// The daemon passes them on. Otherwise the user does, one at a time.
    pub automatic: bool,
    /// Agents of the room, each once. After the last one comes the first again.
    pub order: Vec<String>,
    /// How often a reply is passed on after one request.
    pub hand_overs: u8,
}

impl Default for Relay {
    fn default() -> Self {
        Self {
            automatic: false,
            order: Vec::new(),
            hand_overs: DEFAULT_HAND_OVERS,
        }
    }
}

impl Relay {
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Whether a room with these agents can pass replies on like this.
    pub fn check(&self, members: &[String]) -> Result<()> {
        let fits = |(index, agent)| members.contains(agent) && !self.order[..index].contains(agent);
        if (1..=MAX_HAND_OVERS).contains(&self.hand_overs)
            && self.order.iter().enumerate().all(fits)
            && (!self.automatic || self.order.len() >= 2)
        {
            return Ok(());
        }
        Err(Error::InvalidRelay)
    }

    /// Who has the reply after so many hand-overs.
    pub fn receiver(&self, step: u8) -> Option<&String> {
        self.order.iter().cycle().nth(step.into())
    }
}

/// Asks that the replies to a task are passed on the way the user was shown. The daemon
/// refuses it when the room does it another way by now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartRun {
    pub order: Vec<String>,
    pub hand_overs: u8,
    /// Of the words around each reply.
    pub language: Language,
}

/// One request of the user and the hand-overs that follow it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    /// Hand-overs made so far.
    pub step: u8,
    pub hand_overs: u8,
    /// The newest task.
    pub task: TaskRef,
    /// Why it stopped; `None` while it goes on. It never goes on again after that.
    pub stop: Option<RunStop>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStop {
    /// Every hand-over was made and the last reply is there.
    Done,
    /// The newest task failed.
    Failed,
    /// The newest task asked the user for an approval or a choice.
    Waiting,
    /// The route of the next agent is off.
    RouteOff,
    /// The daemon does not have the next agent.
    Refused,
    /// The text for the next agent would be over its limit.
    TooLong,
    /// Whether the next task was made could not be made sure of.
    Unknown,
    /// The room was archived.
    Archived,
    /// The agents, the order or the number of hand-overs changed.
    Changed,
    /// The user went back to passing replies on by hand.
    Switched,
    /// The user stopped it.
    Pressed,
    /// The daemon stopped.
    Restarted,
}

impl RunStop {
    const ALL: [Self; 12] = [
        Self::Done,
        Self::Failed,
        Self::Waiting,
        Self::RouteOff,
        Self::Refused,
        Self::TooLong,
        Self::Unknown,
        Self::Archived,
        Self::Changed,
        Self::Switched,
        Self::Pressed,
        Self::Restarted,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Waiting => "waiting",
            Self::RouteOff => "route_off",
            Self::Refused => "refused",
            Self::TooLong => "too_long",
            Self::Unknown => "unknown",
            Self::Archived => "archived",
            Self::Changed => "changed",
            Self::Switched => "switched",
            Self::Pressed => "pressed",
            Self::Restarted => "restarted",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|stop| stop.as_str() == text)
    }
}
