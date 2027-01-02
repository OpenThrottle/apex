//! Reports an agent writes about OpenThrottle itself (OT plan 01a2d21b), held until the user
//! approves filing them as a public issue.

use serde::{Deserialize, Serialize};

use crate::{AgentFeedbackId, ChatId, ChatTurnId, RunId, UnixMillis};

/// The longest `expected`, `actual` and `workaround`, in characters.
pub const AGENT_FEEDBACK_TEXT_MAX: usize = 300;

/// The longest `subject`, in characters.
pub const AGENT_FEEDBACK_SUBJECT_MAX: usize = 80;

/// The most reports one turn may make.
pub const AGENT_FEEDBACK_PER_TURN: usize = 3;

/// Whether agents may write reports (`feedback.agents`). Every report needs the user's approval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentFeedbackMode {
    Off,
    /// When the user asks for one.
    #[default]
    WhenAsked,
    /// Also when an agent hits a problem.
    OnProblems,
}

impl AgentFeedbackMode {
    pub const ALL: [Self; 3] = [Self::Off, Self::WhenAsked, Self::OnProblems];

    /// The stored and wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::WhenAsked => "whenAsked",
            Self::OnProblems => "onProblems",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentFeedbackKind {
    Bug,
    Confusing,
    Missing,
    Other,
}

impl AgentFeedbackKind {
    pub const ALL: [Self; 4] = [Self::Bug, Self::Confusing, Self::Missing, Self::Other];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bug => "bug",
            Self::Confusing => "confusing",
            Self::Missing => "missing",
            Self::Other => "other",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    /// The label the issue carries on GitHub.
    #[must_use]
    pub const fn label(self) -> Option<&'static str> {
        match self {
            Self::Bug | Self::Confusing => Some("bug"),
            Self::Missing => Some("enhancement"),
            Self::Other => None,
        }
    }
}

/// A report as it is submitted (`agentFeedback.submit`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewAgentFeedback {
    pub kind: AgentFeedbackKind,
    /// A tool, an `ot` command or `general`.
    pub subject: String,
    pub expected: String,
    pub actual: String,
    #[serde(default)]
    pub workaround: String,
    /// Whether the user asked for the report.
    #[serde(default)]
    pub user_asked: bool,
    /// The turn's grant (`OT_TURN_GRANT`), which names the chat and turn.
    #[serde(default)]
    pub grant: Option<String>,
    #[serde(default)]
    pub chat_id: Option<ChatId>,
    #[serde(default)]
    pub turn_id: Option<ChatTurnId>,
    #[serde(default)]
    pub run_id: Option<RunId>,
    /// The agent's driver, used only when neither the chat nor the run says.
    #[serde(default)]
    pub driver: Option<String>,
}

/// Where a report stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AgentFeedbackState {
    /// Waits for the user.
    Pending,
    /// Approved, and being filed now.
    Filing,
    Filed {
        number: u64,
        url: String,
    },
    Declined,
    /// Filing failed; approving again retries.
    Failed {
        reason: String,
    },
}

/// A kept report. Its text is scrubbed, and `title` and `body` are exactly what approving files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFeedback {
    pub id: AgentFeedbackId,
    pub kind: AgentFeedbackKind,
    pub subject: String,
    pub expected: String,
    pub actual: String,
    pub workaround: String,
    pub user_asked: bool,
    pub chat_id: Option<ChatId>,
    pub turn_id: Option<ChatTurnId>,
    pub run_id: Option<RunId>,
    pub driver: Option<String>,
    /// The `otd` version that took the report.
    pub version: String,
    pub title: String,
    pub body: String,
    pub created_at: UnixMillis,
    pub state: AgentFeedbackState,
}
