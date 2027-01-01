//! Background text generation (plan 01a23a7f): which generator writes chat titles, branch names,
//! commit messages and pull requests, a test of it, and what it wrote lately.
//!
//! The choice is saved in the data folder (`textgen.json`); API keys are saved in the secret store
//! (the macOS Keychain) and never come back over the API: [`TextGenProvider::has_key`] says only
//! whether one is saved.

use serde::{Deserialize, Serialize};

/// Which generator writes the text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextGenMode {
    /// Nothing is generated: titles come from the first prompt, branches from the plan title.
    Off,
    /// The first signed-in agent CLI, on its cheapest fast model.
    #[default]
    Automatic,
    /// The agent CLI named in [`TextGenConfig::driver`].
    Agent,
    /// The HTTP API named in [`TextGenConfig::provider`].
    Api,
}

/// The saved choice. Fields that do not apply to `mode` are kept, so switching back restores them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TextGenConfig {
    pub mode: TextGenMode,
    /// The agent driver id (`claude`), for [`TextGenMode::Agent`].
    pub driver: Option<String>,
    /// The provider id (`open_ai`, `anthropic`, `open_router`, `compatible`), for
    /// [`TextGenMode::Api`].
    pub provider: Option<String>,
    /// The API's base URL; empty is the provider's own (required for `compatible`).
    pub base_url: Option<String>,
    /// The model; empty is the driver's fast model or the provider's default.
    pub model: Option<String>,
    /// A short instruction for how generated thread titles read, such as "start with the ticket
    /// number" (at most `MAX_TITLE_STYLE` characters). A project's own style replaces
    /// it for that project's threads.
    pub title_style: Option<String>,
    /// What the user wants in generated commit messages and pull request text, such as "mention
    /// the ticket in the body" (at most `MAX_COMMIT_INSTRUCTIONS` characters). A project's own
    /// instructions replace it. The repository's commit style and commit-msg hook still apply.
    #[serde(default)]
    pub commit_instructions: Option<String>,
}

/// One HTTP provider, as settings lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextGenProvider {
    /// `open_ai`, `anthropic`, `open_router` or `compatible`.
    pub id: String,
    /// What settings shows (`OpenAI`).
    pub name: String,
    /// Whether an API key is saved for it.
    pub has_key: bool,
    /// The 1Password reference the key is saved as; `None` for a key itself, or none.
    #[serde(default)]
    pub key_reference: Option<String>,
    /// Whether a request needs a key (`compatible` does not).
    pub needs_key: bool,
    /// The base URL used when none is set; `None` when one must be set.
    pub default_base_url: Option<String>,
    /// The model used when none is set; `None` when one must be set.
    pub default_model: Option<String>,
}

/// One generation, newest first in [`TextGenState::recent`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextGeneration {
    /// `title`, `branch_name`, `commit_message` or `pull_request`.
    pub kind: String,
    /// What generated it (`claude · haiku`).
    pub generator: String,
    /// When it finished, Unix milliseconds.
    pub at: i64,
    pub elapsed_ms: u64,
    /// The text; `None` when it failed.
    pub output: Option<String>,
    /// Why it failed; `None` on success.
    pub error: Option<String>,
}

/// `textgen.get`: the setting, what it resolves to now, the providers and recent generations.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextGenState {
    pub config: TextGenConfig,
    /// The generator in use (`claude · haiku`); `None` when off, or when nothing could be set up
    /// (see [`Self::error`]).
    pub active: Option<String>,
    /// Why the chosen generator cannot be used: no agent signed in, no key saved, no model.
    pub error: Option<String>,
    pub providers: Vec<TextGenProvider>,
    /// The last generations since `otd` started, newest first.
    pub recent: Vec<TextGeneration>,
}

/// An API key to save or delete for a provider.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextGenKey {
    pub provider: String,
    /// The key; `None` or empty deletes the saved one.
    #[serde(default)]
    pub key: Option<String>,
}

impl std::fmt::Debug for TextGenKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextGenKey")
            .field("provider", &self.provider)
            .field("key", &self.key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// What `textgen.set` changes: the choice, a key, or both.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TextGenUpdate {
    pub config: Option<TextGenConfig>,
    pub key: Option<TextGenKey>,
}

/// `textgen.test`: one title generated by a generator, with how it went.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextGenTest {
    /// What ran; empty when nothing could be set up.
    pub generator: String,
    pub output: Option<String>,
    pub error: Option<String>,
    pub elapsed_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_never_prints() {
        let key = TextGenKey {
            provider: "open_ai".to_owned(),
            key: Some("sk-secret".to_owned()),
        };
        assert!(!format!("{key:?}").contains("sk-secret"));
    }

    #[test]
    fn the_config_defaults_to_automatic_and_reads_leniently() -> Result<(), serde_json::Error> {
        let config: TextGenConfig = serde_json::from_str("{}")?;
        assert_eq!(config.mode, TextGenMode::Automatic);
        let config: TextGenConfig =
            serde_json::from_str(r#"{"mode":"api","provider":"anthropic","baseUrl":""}"#)?;
        assert_eq!(config.mode, TextGenMode::Api);
        assert_eq!(config.provider.as_deref(), Some("anthropic"));
        Ok(())
    }
}
