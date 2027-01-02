//! Local models (plan 22da6d99): the OpenAI-compatible endpoint the `local` agent driver runs
//! open models on, served by Ollama, LM Studio or anything else that speaks the same API.
//!
//! The choice is saved in the data folder (`local-models.json`). An endpoint's optional API key is
//! saved in the secret store (the macOS Keychain) and never comes back over the API:
//! [`LocalEndpointState::has_key`] says only whether one is saved.

use serde::{Deserialize, Serialize};

/// `url` as a base URL every HTTP client here takes: trimmed, without a trailing slash, and
/// `http://` or `https://`.
///
/// # Errors
/// A message for the user when it is neither `http://` nor `https://`.
pub fn normalize_base_url(url: &str) -> Result<String, String> {
    let url = url.trim().trim_end_matches('/');
    if url.starts_with("https://") || url.starts_with("http://") {
        Ok(url.to_owned())
    } else {
        Err(format!(
            "the base URL must start with https:// or http:// (got {url})"
        ))
    }
}

/// Which server answers at the endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalEndpointKind {
    Ollama,
    LmStudio,
    /// Any other OpenAI-compatible server (vLLM, llama.cpp): the base URL must be given.
    Custom,
}

impl LocalEndpointKind {
    pub const ALL: [Self; 3] = [Self::Ollama, Self::LmStudio, Self::Custom];

    /// The wire name (`lm_studio`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::LmStudio => "lm_studio",
            Self::Custom => "custom",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }

    /// What settings shows.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama",
            Self::LmStudio => "LM Studio",
            Self::Custom => "Custom",
        }
    }

    /// Where the server listens out of the box; `None` for [`Self::Custom`], which must say.
    #[must_use]
    pub const fn default_base_url(self) -> Option<&'static str> {
        match self {
            Self::Ollama => Some("http://localhost:11434/v1"),
            Self::LmStudio => Some("http://localhost:1234/v1"),
            Self::Custom => None,
        }
    }
}

/// The saved endpoint. With no `kind` nothing is configured and the `local` driver is unavailable.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LocalEndpointConfig {
    pub kind: Option<LocalEndpointKind>,
    /// The endpoint's base URL (`http://host:port/v1`). Empty is the preset's own; required for
    /// [`LocalEndpointKind::Custom`]. Kept when the kind changes, so switching back restores it.
    pub base_url: Option<String>,
}

impl LocalEndpointConfig {
    /// The base URL requests go to: the one given, else the preset's. `Ok(None)` when no endpoint
    /// is configured.
    ///
    /// # Errors
    /// A message for the user when a custom endpoint names no URL, or the URL is not `http(s)://`.
    pub fn resolved_base_url(&self) -> Result<Option<String>, String> {
        let Some(kind) = self.kind else {
            return Ok(None);
        };
        let given = self
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty());
        match given.or(kind.default_base_url()) {
            Some(url) => normalize_base_url(url).map(Some),
            None => Err("a custom endpoint needs a base URL".to_owned()),
        }
    }
}

/// One kind of endpoint, as settings lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalEndpointPreset {
    pub kind: LocalEndpointKind,
    /// What settings shows (`LM Studio`).
    pub name: String,
    /// The base URL used when none is set; `None` when one must be set.
    pub default_base_url: Option<String>,
}

/// `localModels.get`: the saved endpoint and what it resolves to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalEndpointState {
    pub config: LocalEndpointConfig,
    /// The base URL in use; `None` when nothing is configured or it cannot be used (see
    /// [`Self::error`]).
    pub base_url: Option<String>,
    /// Whether an API key is saved for the endpoint.
    pub has_key: bool,
    /// The 1Password reference the key is saved as; `None` for a key itself, or none.
    #[serde(default)]
    pub key_reference: Option<String>,
    /// Why the saved endpoint cannot be used.
    pub error: Option<String>,
    pub presets: Vec<LocalEndpointPreset>,
}

/// The endpoint's API key to save or delete.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalEndpointKey {
    /// The key; `None` or empty deletes the saved one.
    #[serde(default)]
    pub key: Option<String>,
}

impl std::fmt::Debug for LocalEndpointKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalEndpointKey")
            .field("key", &self.key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// What `localModels.set` changes: the endpoint, its key, or both.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LocalEndpointUpdate {
    pub config: Option<LocalEndpointConfig>,
    pub key: Option<LocalEndpointKey>,
}

/// `localModels.test`: the models an endpoint serves, asked now, or why it could not be asked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModelsTest {
    /// The base URL asked; `None` when the endpoint names none.
    pub base_url: Option<String>,
    /// The model ids the endpoint lists, in its order.
    pub models: Vec<String>,
    pub error: Option<String>,
    pub elapsed_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(kind: Option<LocalEndpointKind>, base_url: Option<&str>) -> LocalEndpointConfig {
        LocalEndpointConfig {
            kind,
            base_url: base_url.map(str::to_owned),
        }
    }

    #[test]
    fn a_key_never_prints() {
        let update = LocalEndpointUpdate {
            config: None,
            key: Some(LocalEndpointKey {
                key: Some("sk-secret".to_owned()),
            }),
        };
        assert!(!format!("{update:?}").contains("sk-secret"));
    }

    #[test]
    fn kinds_round_trip_and_presets_name_their_url() {
        for kind in LocalEndpointKind::ALL {
            assert_eq!(LocalEndpointKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(
            config(Some(LocalEndpointKind::Ollama), None).resolved_base_url(),
            Ok(Some("http://localhost:11434/v1".to_owned()))
        );
        assert_eq!(
            config(Some(LocalEndpointKind::LmStudio), Some("  ")).resolved_base_url(),
            Ok(Some("http://localhost:1234/v1".to_owned()))
        );
    }

    #[test]
    fn a_given_url_wins_and_is_normalized() {
        assert_eq!(
            config(
                Some(LocalEndpointKind::Ollama),
                Some(" http://gpu:11434/v1/ ")
            )
            .resolved_base_url(),
            Ok(Some("http://gpu:11434/v1".to_owned()))
        );
        assert_eq!(
            config(
                Some(LocalEndpointKind::Custom),
                Some("https://llm.example/v1")
            )
            .resolved_base_url(),
            Ok(Some("https://llm.example/v1".to_owned()))
        );
    }

    #[test]
    fn nothing_configured_is_not_an_error_but_a_bad_custom_url_is() {
        assert_eq!(config(None, Some("http://x")).resolved_base_url(), Ok(None));
        assert!(
            config(Some(LocalEndpointKind::Custom), None)
                .resolved_base_url()
                .is_err()
        );
        assert!(
            config(Some(LocalEndpointKind::Custom), Some("localhost:8080"))
                .resolved_base_url()
                .is_err()
        );
    }

    #[test]
    fn the_config_reads_leniently() -> Result<(), serde_json::Error> {
        let empty: LocalEndpointConfig = serde_json::from_str("{}")?;
        assert_eq!(empty, LocalEndpointConfig::default());
        let saved: LocalEndpointConfig =
            serde_json::from_str(r#"{"kind":"lm_studio","baseUrl":""}"#)?;
        assert_eq!(saved.kind, Some(LocalEndpointKind::LmStudio));
        Ok(())
    }
}
