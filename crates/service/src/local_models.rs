//! Local models (plan 22da6d99): the saved endpoint (`local-models.json`) the `local` agent driver
//! runs open models on, and `localModels.get` / `localModels.set`.
//!
//! The endpoint's optional API key lives in the secret store under [`KEY_REF`]: it is never
//! written to the file, returned by a method or logged.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ot_agents::local::{self, KeySource};
use ot_agents::{SecretStatus, SecretValue};
use ot_api::{
    ApiError, LocalEndpointConfig, LocalEndpointKind, LocalEndpointPreset, LocalEndpointState,
    LocalEndpointUpdate, LocalModelsTest,
};

use crate::Service;
use crate::settings_file::{load_json, save_json};

/// The file's name, in the data folder.
pub(crate) const FILE: &str = "local-models.json";

/// The secret-store ref of the endpoint's API key.
pub const KEY_REF: &str = "local-models/api-key";

/// How long `chat.capabilities` waits for the endpoint before it answers with the models last
/// seen: a server on this machine answers in milliseconds, and the composer must not wait out a
/// dead one. The ask goes on in the background.
const CAPABILITIES_WAIT: Duration = Duration::from_millis(1_500);

/// The saved endpoint.
#[derive(Debug)]
pub(crate) struct LocalModelSettings {
    file: PathBuf,
    config: Mutex<LocalEndpointConfig>,
}

impl LocalModelSettings {
    /// The saved endpoint, or none when nothing is saved.
    pub(crate) fn load(file: PathBuf) -> Self {
        let config = load_json(&file, "local models file");
        Self {
            file,
            config: Mutex::new(config),
        }
    }

    pub(crate) fn config(&self) -> LocalEndpointConfig {
        self.config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set(&self, config: LocalEndpointConfig) {
        *self
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config;
    }
}

/// Whether an ask of the endpoint may read a key that is a 1Password reference, which can prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyUse {
    /// For a run, or because the user pressed Test.
    Read,
    /// For a list being shown: only a key some run already read.
    NoPrompt,
}

impl Service {
    /// `localModels.get`.
    pub(crate) fn local_models_state(&self) -> LocalEndpointState {
        let config = self.local_models.config();
        let (base_url, error) = match config.resolved_base_url() {
            Ok(url) => (url, None),
            Err(error) => (None, Some(error)),
        };
        let key = self
            .mcp
            .secrets
            .status(KEY_REF)
            .unwrap_or(SecretStatus::Missing);
        LocalEndpointState {
            config,
            base_url,
            has_key: key.is_saved(),
            key_reference: key.reference().map(str::to_owned),
            error,
            presets: LocalEndpointKind::ALL
                .into_iter()
                .map(|kind| LocalEndpointPreset {
                    kind,
                    name: kind.name().to_owned(),
                    default_base_url: kind.default_base_url().map(str::to_owned),
                })
                .collect(),
        }
    }

    /// `localModels.set`: save the key and/or the endpoint. An endpoint that cannot be used (a
    /// custom one with no URL, a URL that is not `http(s)://`) is refused and nothing is saved.
    pub(crate) fn local_models_update(
        &self,
        update: LocalEndpointUpdate,
    ) -> Result<LocalEndpointState, ApiError> {
        if let Some(config) = &update.config {
            config.resolved_base_url().map_err(ApiError::Invalid)?;
        }
        if let Some(key) = update.key {
            match key.key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
                Some(value) => self
                    .mcp
                    .secrets
                    .put(KEY_REF, &SecretValue::new(value))
                    .map_err(|err| ApiError::Invalid(err.to_string()))?,
                None => self
                    .mcp
                    .secrets
                    .delete(KEY_REF)
                    .map_err(|err| ApiError::Internal(err.to_string()))?,
            }
        }
        if let Some(config) = update.config {
            save_json(&self.local_models.file, &config)
                .map_err(|err| ApiError::Internal(format!("cannot save the setting: {err}")))?;
            self.local_models.set(config);
        }
        self.local_discovery.clear();
        // Forgets the key it was using too.
        self.drivers.local().set_endpoint(None);
        self.sync_local_endpoint();
        Ok(self.local_models_state())
    }

    /// Tell the `local` driver the saved endpoint and where its key is, so a run uses them at once
    /// ([`ot_agents::AgentDriver::before_run`] reads the key). Asks nothing of the endpoint or of
    /// 1Password.
    pub(crate) fn sync_local_endpoint(&self) {
        let base_url = self.local_models.config().resolved_base_url();
        self.drivers.local().set_source(
            base_url.ok().flatten(),
            KeySource {
                store: Arc::clone(&self.mcp.secrets),
                secret_ref: KEY_REF.to_owned(),
            },
        );
    }

    /// Bring the `local` driver's models, and why it cannot run when it cannot, up to date with
    /// the endpoint: the last answer while it is fresh, asked now otherwise or when `refresh`.
    pub(crate) async fn refresh_local_models(&self, refresh: bool, key: KeyUse) {
        self.sync_local_endpoint();
        let local = self.drivers.local();
        let base_url = match self.local_models.config().resolved_base_url() {
            Ok(Some(base_url)) => base_url,
            // No endpoint: the driver says so itself.
            Ok(None) => return local.set_models(Vec::new(), None),
            Err(error) => return local.set_models(Vec::new(), Some(error)),
        };
        let held = local.endpoint().and_then(|endpoint| endpoint.api_key);
        let referenced = matches!(
            self.mcp.secrets.status(KEY_REF),
            Ok(SecretStatus::Reference(_))
        );
        let key = if key == KeyUse::NoPrompt && referenced {
            // Not read for a run yet: the models stay as they are until one is, or a Test.
            let Some(held) = held else { return };
            Some(held)
        } else {
            match local.read_key().await {
                Ok(key) => key,
                Err(error) => return local.set_models(Vec::new(), Some(error)),
            }
        };
        let found = self
            .local_discovery
            .models(&base_url, key.as_ref(), refresh)
            .await;
        match found {
            Ok(models) if models.is_empty() => {
                local.set_models(Vec::new(), Some(format!("{base_url} lists no models")));
            }
            Ok(models) => local.set_models(models, None),
            Err(error) => local.set_models(Vec::new(), Some(error.to_string())),
        }
    }

    /// [`Self::refresh_local_models`], waited on for at most [`CAPABILITIES_WAIT`]; a slower ask
    /// finishes in the background and the next caller sees its answer.
    pub(crate) async fn refresh_local_models_briefly(&self) {
        if self.drivers.get(local::ID).is_none() {
            return;
        }
        let service = self.clone();
        let refresh =
            tokio::spawn(
                async move { service.refresh_local_models(false, KeyUse::NoPrompt).await },
            );
        let _ = tokio::time::timeout(CAPABILITIES_WAIT, refresh).await;
    }

    /// Have a driver that asks its CLI for its models ([`ot_agents::AgentDriver::models_command`])
    /// do so now if it has not yet, waiting at most [`CAPABILITIES_WAIT`]: the models it lists are
    /// what a chat's settings are checked against. From then on every status probe asks again.
    pub(crate) async fn discover_models_briefly(&self, driver: &str) {
        let Some(found) = self.drivers.get(driver) else {
            return;
        };
        if found.models_command().is_empty() || found.capabilities().models.len() > 1 {
            return;
        }
        let drivers = self.drivers.clone();
        let id = driver.to_owned();
        let probe = tokio::spawn(async move { drivers.status(&id).await });
        let _ = tokio::time::timeout(CAPABILITIES_WAIT, probe).await;
    }

    /// `localModels.test`: the models `config`'s endpoint serves, asked now with the saved key.
    /// With no `config` it is the saved endpoint, and the `local` driver gets the answer too.
    pub(crate) async fn local_models_try(
        &self,
        config: Option<LocalEndpointConfig>,
    ) -> LocalModelsTest {
        let started = Instant::now();
        let elapsed = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let Some(config) = config else {
            self.refresh_local_models(true, KeyUse::Read).await;
            let local = self.drivers.local();
            return LocalModelsTest {
                base_url: local.endpoint().map(|endpoint| endpoint.base_url),
                models: local.models().into_iter().map(|model| model.id).collect(),
                error: local.unavailable(),
                elapsed_ms: elapsed(),
            };
        };
        let base_url = match config.resolved_base_url() {
            Ok(Some(url)) => url,
            Ok(None) => {
                return LocalModelsTest {
                    error: Some(local::NOT_CONFIGURED.to_owned()),
                    ..LocalModelsTest::default()
                };
            }
            Err(error) => {
                return LocalModelsTest {
                    error: Some(error),
                    ..LocalModelsTest::default()
                };
            }
        };
        let key = match ot_agents::secrets::get(&self.mcp.secrets, KEY_REF).await {
            Ok(key) => key,
            Err(error) => {
                return LocalModelsTest {
                    base_url: Some(base_url),
                    error: Some(error.to_string()),
                    elapsed_ms: elapsed(),
                    ..LocalModelsTest::default()
                };
            }
        };
        // A draft's answer is not kept: it must not show up in the composer.
        let result = crate::local_discovery::ModelDiscovery::default()
            .models(&base_url, key.as_ref(), true)
            .await;
        match result {
            Ok(models) => LocalModelsTest {
                base_url: Some(base_url),
                models: models.into_iter().map(|model| model.id).collect(),
                error: None,
                elapsed_ms: elapsed(),
            },
            Err(error) => LocalModelsTest {
                base_url: Some(base_url),
                models: Vec::new(),
                error: Some(error.to_string()),
                elapsed_ms: elapsed(),
            },
        }
    }
}

/// The run-start check for plan runs: the registry's, after the `local` driver's models and
/// reason were brought up to date, so a server started since the last ask is found and one that
/// went away fails the run before it gets a worktree.
#[derive(Debug)]
pub(crate) struct LocalAwareCheck {
    pub(crate) service: Service,
    pub(crate) registry: ot_loop::RegistryCheck,
}

impl ot_loop::DriverCheck for LocalAwareCheck {
    fn check<'a>(
        &'a self,
        id: &'a str,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            if id == local::ID {
                self.service.refresh_local_models(false, KeyUse::Read).await;
            }
            self.registry.check(id).await
        })
    }
}
