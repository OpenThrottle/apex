//! The agent new threads of a project or repository start on (`chat.defaultAgent`, OT plan
//! 01a2bf4f, decision 7). It beats the device's own choice; a pick in the composer beats both.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::RepositoryId;

/// An agent with, when set, its model and effort: a `chat.defaultAgent` value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DefaultAgent {
    /// The driver's id, such as `codex`.
    pub driver: String,
    /// `None` is the agent's own default model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `None` is the agent's own default effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl DefaultAgent {
    /// Read a stored value; `null` (each device's own choice) and anything malformed are `None`.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        Self::deserialize(value).ok()
    }

    /// The value with its text trimmed, or why it is refused.
    pub(crate) fn normalized(value: &Value) -> Result<Self, &'static str> {
        let trimmed = |text: String| {
            let text = text.trim();
            if text.is_empty() {
                Err("must not name an empty driver, model or effort")
            } else {
                Ok(text.to_owned())
            }
        };
        let agent = Self::deserialize(value)
            .map_err(|_| "must be null, or an object of driver and optionally model and effort")?;
        Ok(Self {
            driver: trimmed(agent.driver)?,
            model: agent.model.map(trimmed).transpose()?,
            effort: agent.effort.map(trimmed).transpose()?,
        })
    }
}

/// The default agents of new threads: only the repositories with one, their own or their
/// project's. There is no global one: without either, the device's choice stands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDefaults {
    pub repositories: Vec<RepositoryAgentDefault>,
}

/// A repository's default agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryAgentDefault {
    pub repository_id: RepositoryId,
    pub agent: DefaultAgent,
    /// The repository stores none itself: this is the value of the project it follows.
    #[serde(default)]
    pub from_project: bool,
}

impl AgentDefaults {
    /// The default of a new thread whose first repository is `repository`.
    #[must_use]
    pub fn of(&self, repository: RepositoryId) -> Option<&RepositoryAgentDefault> {
        self.repositories
            .iter()
            .find(|default| default.repository_id == repository)
    }
}
