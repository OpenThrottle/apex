//! What an agent's pull request write answers (plan 01a2a1b0).

use serde::{Deserialize, Serialize};

/// The outcome of `pullRequests.agentWrite`: the write was made, or the user (or the forge's
/// access rules) said no and nothing changed. A write that fails is an error instead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPullRequestWrite {
    /// Whether the forge was written to.
    pub done: bool,
    /// Why not, when `done` is false: what the agent is told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined: Option<String>,
}

impl AgentPullRequestWrite {
    /// The write was made.
    #[must_use]
    pub const fn made() -> Self {
        Self {
            done: true,
            declined: None,
        }
    }

    /// Nothing was written, for `why`.
    #[must_use]
    pub fn declined(why: impl Into<String>) -> Self {
        Self {
            done: false,
            declined: Some(why.into()),
        }
    }
}
