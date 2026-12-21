//! The models the user adds to and renames in an agent's list (plan 01a29437, Settings › Models):
//! what `otd` saves, and what the settings page lists. `chat.capabilities` carries the merged
//! list, so nothing else needs these.

use serde::{Deserialize, Serialize};

/// The longest id a user may add.
pub const MAX_MODEL_ID: usize = 200;
/// The longest name a user may give a model.
pub const MAX_MODEL_NAME: usize = 80;

/// One change to an agent's list: a model added to it, or a listed one renamed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOverride {
    pub driver: String,
    /// The id the CLI takes. A rename never changes it.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
}

/// An added model that was removed. Settings that name it stay valid.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedModel {
    pub driver: String,
    pub id: String,
}

/// Every change the user made, as saved.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelOverrides {
    pub models: Vec<ModelOverride>,
    pub removed: Vec<RemovedModel>,
}

/// One model in Settings › Models.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentModel {
    pub id: String,
    pub name: String,
    /// The agent's own name for it, when the user renamed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_in_name: Option<String>,
    /// The user added it.
    pub added: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
}

/// One agent's list in Settings › Models.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentModels {
    pub driver: String,
    pub driver_name: String,
    pub models: Vec<AgentModel>,
}

/// Why `id` cannot be added: it reaches a CLI as an argument, so it must not read as a flag or
/// hold anything a command line would not show.
///
/// # Errors
/// The reason, for the user.
pub fn check_model_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        Err("Enter a model id".to_owned())
    } else if id.starts_with('-') {
        Err("A model id cannot start with \"-\"".to_owned())
    } else if id.chars().any(|c| c.is_whitespace() || c.is_control()) {
        Err("A model id cannot contain spaces or control characters".to_owned())
    } else if id.len() > MAX_MODEL_ID {
        Err(format!("A model id is at most {MAX_MODEL_ID} characters"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::check_model_id;

    #[test]
    fn a_flag_or_a_spaced_id_is_refused() {
        for bad in ["", "-x", "--model", "a b", "a\nb", "a\tb", "a\u{0}b"] {
            assert!(check_model_id(bad).is_err(), "{bad:?}");
        }
        for good in ["opus", "openai/gpt-6-luna", "qwen3:8b", "claude-x[1m]"] {
            assert!(check_model_id(good).is_ok(), "{good:?}");
        }
    }
}
