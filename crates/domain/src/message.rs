//! Plan messages: what a human tells a running plan.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{MessageId, PlanId, RunId, StatusParseError, TaskId, UnixMillis};

/// How urgently a message applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MessageKind {
    /// A correction that overrides the task description where they conflict. Delivered first.
    Steer,
    /// An extra requirement for upcoming work. Delivered after the steers.
    Queue,
}

impl MessageKind {
    pub const ALL: [Self; 2] = [Self::Steer, Self::Queue];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Steer => "STEER",
            Self::Queue => "QUEUE",
        }
    }
}

impl FromStr for MessageKind {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

impl fmt::Display for MessageKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Whether a message has reached a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MessageStatus {
    Pending,
    Delivered,
}

impl MessageStatus {
    pub const ALL: [Self; 2] = [Self::Pending, Self::Delivered];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Delivered => "DELIVERED",
        }
    }
}

impl FromStr for MessageStatus {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

impl fmt::Display for MessageStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A message to a plan. It belongs to the plan, not to a run: one left pending when a run stops is
/// delivered to the plan's next run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanMessage {
    pub id: MessageId,
    pub plan_id: PlanId,
    pub kind: MessageKind,
    pub body: String,
    /// The one task it is for (plan 01a263bd); none is for whichever task claims next.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    pub status: MessageStatus,
    pub delivered_to_run_id: Option<RunId>,
    pub delivered_to_task_id: Option<TaskId>,
    pub created_at: UnixMillis,
    pub delivered_at: Option<UnixMillis>,
}
