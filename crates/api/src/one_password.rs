//! How `otd` signs in to 1Password to read `op://` references (plan 01a2c5bb): the setting, where
//! its token comes from, and how the last read went.
//!
//! The choice is saved in the data folder (`one-password.json`); tokens are saved in the secret
//! store (the macOS Keychain) or come from `otd`'s own environment, and never come back over the
//! API.

use serde::{Deserialize, Serialize};

use crate::domain::UnixMillis;

/// How `op` signs in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnePasswordMode {
    /// Through the 1Password app on this computer, which asks the user.
    #[default]
    DesktopApp,
    /// With a service account's token.
    ServiceAccount,
    /// Through a 1Password Connect server, with its token.
    Connect,
}

impl OnePasswordMode {
    /// What the user reads.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::DesktopApp => "desktop app",
            Self::ServiceAccount => "service account",
            Self::Connect => "Connect server",
        }
    }
}

/// The saved choice. Fields that do not apply to `mode` are kept, so switching back restores them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OnePasswordConfig {
    pub mode: OnePasswordMode,
    /// Which account of the desktop app: its shorthand, sign-in address or id. Empty is the app's
    /// own choice.
    pub account: Option<String>,
    /// The Connect server's URL: `https://`, or `http://` on a loopback or private address.
    pub connect_host: Option<String>,
}

/// A token to save or delete.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnePasswordToken {
    /// Which mode it is for; the desktop app has none.
    pub mode: OnePasswordMode,
    /// The token; `None` or empty deletes the saved one.
    #[serde(default)]
    pub token: Option<String>,
}

impl std::fmt::Debug for OnePasswordToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnePasswordToken")
            .field("mode", &self.mode)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// What `secrets.set` changes: the choice, a token, or both.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OnePasswordUpdate {
    pub config: Option<OnePasswordConfig>,
    pub token: Option<OnePasswordToken>,
}

/// Where the token in use comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnePasswordTokenSource {
    /// Saved in the Keychain.
    Saved,
    /// `otd`'s own environment, which wins over the setting.
    Environment,
}

/// Why the last read failed. Never what `op` printed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnePasswordFailure {
    pub at: UnixMillis,
    pub message: String,
}

/// `secrets.status`: the setting and whether it can work, without reading a secret.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnePasswordStatus {
    /// The saved choice, whether or not the environment wins over it.
    pub config: OnePasswordConfig,
    /// The mode in use; `None` when `otd`'s environment sets two, which [`Self::problem`] tells.
    pub mode: Option<OnePasswordMode>,
    /// Whether the mode comes from `otd`'s environment, so changing [`Self::config`] has no effect.
    pub from_environment: bool,
    /// Where the token in use comes from; `None` when the mode needs none or has none.
    pub token_source: Option<OnePasswordTokenSource>,
    /// Whether a token is saved for each mode that takes one.
    pub service_account_token_saved: bool,
    pub connect_token_saved: bool,
    /// Whether `op` was found on the PATH agents get.
    pub op_installed: bool,
    /// Its version; `None` when it is not installed or did not say.
    pub op_version: Option<String>,
    /// How many credentials are saved as references.
    pub references: usize,
    /// Which those are, in the order of their settings pages.
    #[serde(default)]
    pub uses: Vec<SecretReferenceUse>,
    /// Whether 1Password is in use at all: a mode, an account or a credential was set.
    pub set_up: bool,
    /// Why no reference can be read as things are set; `None` when nothing is known to be wrong.
    pub problem: Option<String>,
    /// Why the last read failed; gone once one works or the setting changes.
    pub last_failure: Option<OnePasswordFailure>,
}

/// Which credential field holds a reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretField {
    /// A header or an environment variable of an MCP server.
    McpServer,
    /// The client secret of the user's own OAuth client for an MCP server.
    McpOAuthClient,
    /// A forge's login.
    Forge,
    /// An issue tracker's login.
    IssueTracker,
    /// A text generation provider's API key.
    TextGeneration,
    /// The local models endpoint's API key.
    LocalModels,
    /// One this version does not know by name.
    Other,
}

/// A credential saved as a reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretReferenceUse {
    pub field: SecretField,
    /// Whose it is: the MCP server, `Bitbucket`, `Jira`, `OpenAI`. Empty when there is only one.
    pub owner: String,
    /// Which of the owner's: a header's or variable's name, a host or a site.
    pub detail: Option<String>,
    /// The repository whose own login it is; `None` for everyone's.
    pub repository: Option<String>,
    pub reference: String,
}

/// What kept a reference from being read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretCheckProblem {
    /// It is not a well-formed reference, so it cannot be saved.
    Malformed,
    /// 1Password answered that it has no such field.
    NotFound,
    /// 1Password could not be asked, or gave no value: it may work later.
    Unavailable,
}

/// `secrets.check`: whether one reference can be read. Never its value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretCheck {
    pub ok: bool,
    /// Why not; `None` when it can.
    pub error: Option<String>,
    /// What kind of reason that is.
    #[serde(default)]
    pub problem: Option<SecretCheckProblem>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_never_prints() {
        let update = OnePasswordUpdate {
            token: Some(OnePasswordToken {
                mode: OnePasswordMode::ServiceAccount,
                token: Some("ops_secret".to_owned()),
            }),
            ..OnePasswordUpdate::default()
        };
        assert!(!format!("{update:?}").contains("ops_secret"));
    }
}
