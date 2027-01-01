//! A secret an agent asked its user for (plan 01a2c5bb): what it needs, where the value goes, and
//! how the request ended. The value itself is in none of these types.

use serde::{Deserialize, Serialize};

use crate::{ChatSecretId, McpField, McpInstanceId, PermissionAnswer, PermissionResolvedBy};

/// The tool an agent asks for a secret with, and the `tool` of the stored request.
pub const SECRET_TOOL: &str = "request_secret";

/// The longest reason an agent may give, in characters.
pub const MAX_SECRET_REASON: usize = 500;

/// The longest note a user may decline with, in characters.
pub const MAX_SECRET_NOTE: usize = 4000;

/// Where the value of a requested secret goes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SecretDestination {
    /// A private file that the thread's shell commands read.
    #[default]
    File,
    /// A secret field of a configured MCP server. The agent never gets the value.
    McpServer {
        server_id: McpInstanceId,
        /// The server's name when the agent asked.
        server: String,
        field: McpField,
    },
}

/// What an agent asks for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretAsk {
    /// Also the file's name.
    pub name: String,
    /// Why the agent needs it, in its own words.
    pub reason: String,
    #[serde(default)]
    pub destination: SecretDestination,
}

/// How a secret request ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SecretOutcome {
    /// The user gave it, and it was saved where the request said.
    Saved {
        /// The file it went to, for [`SecretDestination::File`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_id: Option<ChatSecretId>,
    },
    /// The user will not give it.
    Declined {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// The turn ended, or nobody answered an unattended one.
    Canceled,
}

impl SecretOutcome {
    /// The outcome of a stored request that was answered with `answer` by `by`.
    #[must_use]
    pub fn of(
        answer: &PermissionAnswer,
        by: PermissionResolvedBy,
        file_id: Option<ChatSecretId>,
    ) -> Self {
        match answer {
            PermissionAnswer::Allow => Self::Saved { file_id },
            PermissionAnswer::Deny { message } if by == PermissionResolvedBy::User => {
                Self::Declined {
                    note: message.clone(),
                }
            }
            PermissionAnswer::Deny { .. } => Self::Canceled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_user_declines() {
        let no = PermissionAnswer::Deny {
            message: Some("not today".to_owned()),
        };
        assert_eq!(
            SecretOutcome::of(&no, PermissionResolvedBy::User, None),
            SecretOutcome::Declined {
                note: Some("not today".to_owned())
            }
        );
        for by in [
            PermissionResolvedBy::Cancel,
            PermissionResolvedBy::Interrupted,
            PermissionResolvedBy::Unanswered,
        ] {
            assert_eq!(SecretOutcome::of(&no, by, None), SecretOutcome::Canceled);
        }
    }
}
