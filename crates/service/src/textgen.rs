//! Background text generation (plan 01a23a7f): the saved choice of generator (`textgen.json`),
//! building it, and `textgen.get` / `textgen.set` / `textgen.test`.
//!
//! One [`TextGen`] is shared by the chat and plan runners; changing the setting swaps its
//! generator in place, so the change applies to the next generation without a restart. An
//! automatic choice is resolved again whenever settings are read and nothing was found, so
//! signing in to an agent CLI later is picked up.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ot_agents::SecretValue;
use ot_api::{
    ApiError, TextGenConfig, TextGenMode, TextGenProvider, TextGenState, TextGenTest,
    TextGenUpdate, TextGeneration,
};
use ot_textgen::{
    CliGenerator, GenError, Generation, Generator, HttpGenerator, Provider, TextContext, TextGen,
    TextKind, key_ref,
};

use crate::Service;
use crate::settings_file::{load_json, save_json};

/// The file's name, in the data folder.
pub(crate) const FILE: &str = "textgen.json";

/// Why nothing is generated while the setting is Off.
pub(crate) const TEXTGEN_OFF: &str = "text generation is off";

/// The prompt `textgen.test` names.
const TEST_PROMPT: &str = "Why does the daemon refuse to start after I moved the data folder?";

/// The setting, the service it drives, and what the setting resolved to.
#[derive(Debug)]
pub(crate) struct TextGenSettings {
    file: PathBuf,
    pub(crate) textgen: TextGen,
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    config: TextGenConfig,
    /// Why the saved choice could not be set up, when it could not.
    error: Option<String>,
}

impl TextGenSettings {
    /// The saved choice, or one in `default` mode when nothing is saved.
    pub(crate) fn load(file: PathBuf, default: TextGenMode) -> Self {
        let config = if file.exists() {
            load_json(&file, "text generation file")
        } else {
            TextGenConfig {
                mode: default,
                ..TextGenConfig::default()
            }
        };
        Self {
            file,
            textgen: TextGen::disabled(),
            inner: Mutex::new(Inner {
                config,
                error: None,
            }),
        }
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn config(&self) -> TextGenConfig {
        self.inner().config.clone()
    }
}

fn trimmed(value: Option<&String>) -> Option<&str> {
    value.map(|v| v.trim()).filter(|v| !v.is_empty())
}

fn provider_of(config: &TextGenConfig) -> Result<Provider, String> {
    let id = trimmed(config.provider.as_ref()).ok_or("pick a provider")?;
    Provider::parse(id).ok_or_else(|| format!("{id} is not a provider"))
}

fn generation(g: Generation) -> TextGeneration {
    TextGeneration {
        kind: g.kind.as_str().to_owned(),
        generator: g.generator,
        at: g.at,
        elapsed_ms: g.elapsed_ms,
        output: g.output,
        error: g.error,
    }
}

impl Service {
    /// The generator `config` asks for; `Ok(None)` when it is off.
    async fn build_generator(
        &self,
        config: &TextGenConfig,
    ) -> Result<Option<Arc<dyn Generator>>, String> {
        let model = trimmed(config.model.as_ref()).map(str::to_owned);
        match config.mode {
            TextGenMode::Off => Ok(None),
            TextGenMode::Automatic => CliGenerator::automatic(&self.drivers)
                .await
                .map(|g| Some(Arc::new(g) as Arc<dyn Generator>))
                .ok_or_else(|| "no agent CLI is installed and signed in".to_owned()),
            TextGenMode::Agent => {
                let driver = trimmed(config.driver.as_ref()).ok_or("pick an agent")?;
                if self.drivers.get(driver).is_none() {
                    return Err(format!("there is no agent named {driver}"));
                }
                if !self.drivers.available(driver) {
                    return Err(format!("{driver} is not installed"));
                }
                Ok(Some(Arc::new(CliGenerator::new(
                    self.drivers.clone(),
                    driver,
                    model,
                ))))
            }
            TextGenMode::Api => {
                let provider = provider_of(config)?;
                let generator = HttpGenerator::new(
                    provider,
                    trimmed(config.base_url.as_ref()),
                    model.as_deref(),
                    Arc::clone(&self.mcp.secrets),
                )
                .map_err(|err| err.to_string())?;
                if provider.needs_key()
                    && self
                        .mcp
                        .secrets
                        .get(&key_ref(provider))
                        .map_err(|err| err.to_string())?
                        .is_none()
                {
                    return Err(format!("no {provider} API key is saved"));
                }
                Ok(Some(Arc::new(generator)))
            }
        }
    }

    /// Build the saved choice's generator and hand it to the shared service.
    pub(crate) async fn apply_textgen(&self) {
        let config = self.textgen_settings.config();
        let (generator, error) = match self.build_generator(&config).await {
            Ok(generator) => (generator, None),
            Err(error) => (None, Some(error)),
        };
        if let Some(error) = &error {
            tracing::info!(%error, "text generation is unavailable");
        }
        self.textgen_settings.textgen.set_generator(generator);
        self.textgen_settings.inner().error = error;
    }

    /// The service every runner writes its text through.
    pub(crate) fn textgen(&self) -> TextGen {
        self.textgen_settings.textgen.clone()
    }

    /// `textgen.get`.
    pub(crate) async fn textgen_state(&self) -> TextGenState {
        let settings = &self.textgen_settings;
        if settings.config().mode == TextGenMode::Automatic
            && settings.textgen.generator().is_none()
        {
            self.apply_textgen().await;
        }
        let (config, error) = {
            let inner = settings.inner();
            (inner.config.clone(), inner.error.clone())
        };
        let providers = Provider::ALL
            .into_iter()
            .map(|provider| TextGenProvider {
                id: provider.as_str().to_owned(),
                name: provider.name().to_owned(),
                has_key: matches!(self.mcp.secrets.get(&key_ref(provider)), Ok(Some(_))),
                needs_key: provider.needs_key(),
                default_base_url: provider.default_base_url().map(str::to_owned),
                default_model: provider.default_model().map(str::to_owned),
            })
            .collect();
        TextGenState {
            active: settings.textgen.generator().map(|g| g.label()),
            error: (config.mode != TextGenMode::Off).then_some(error).flatten(),
            config,
            providers,
            recent: settings
                .textgen
                .recent()
                .into_iter()
                .map(generation)
                .collect(),
        }
    }

    /// `textgen.set`: save a key and/or the choice, then apply it.
    pub(crate) async fn textgen_update(
        &self,
        update: TextGenUpdate,
    ) -> Result<TextGenState, ApiError> {
        if let Some(key) = update.key {
            let provider = Provider::parse(key.provider.trim())
                .ok_or_else(|| ApiError::Invalid(format!("{} is not a provider", key.provider)))?;
            let secret_ref = key_ref(provider);
            match key.key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
                Some(value) => self
                    .mcp
                    .secrets
                    .put(&secret_ref, &SecretValue::new(value))
                    .map_err(|err| ApiError::Invalid(err.to_string()))?,
                None => self
                    .mcp
                    .secrets
                    .delete(&secret_ref)
                    .map_err(|err| ApiError::Internal(err.to_string()))?,
            }
        }
        if let Some(config) = update.config {
            if config.mode == TextGenMode::Api {
                provider_of(&config).map_err(ApiError::Invalid)?;
            }
            if let Some(url) = trimmed(config.base_url.as_ref()) {
                ot_api::normalize_base_url(url).map_err(ApiError::Invalid)?;
            }
            save_json(&self.textgen_settings.file, &config)
                .map_err(|err| ApiError::Internal(format!("cannot save the setting: {err}")))?;
            self.textgen_settings.inner().config = config;
        }
        self.apply_textgen().await;
        Ok(self.textgen_state().await)
    }

    /// The saved choice's generator, or why there is none: off, or it could not be set up. An
    /// automatic choice that found nothing is resolved again first.
    pub(crate) async fn saved_generator(&self) -> Result<Arc<dyn Generator>, String> {
        let textgen = self.textgen();
        if textgen.generator().is_none() && self.textgen_settings.config().mode != TextGenMode::Off
        {
            self.apply_textgen().await;
        }
        textgen.generator().ok_or_else(|| {
            let error = self.textgen_settings.inner().error.clone();
            error.unwrap_or_else(|| TEXTGEN_OFF.to_owned())
        })
    }

    /// `textgen.draftIssue`: an issue about `summary`, from `report`, with the saved generator.
    pub(crate) async fn textgen_draft_issue(&self, summary: &str, report: &str) -> TextGenTest {
        let textgen = self.textgen();
        let generator = match self.saved_generator().await {
            Ok(generator) => generator,
            Err(error) => {
                return TextGenTest {
                    error: Some(error),
                    ..TextGenTest::default()
                };
            }
        };
        let summary = summary.trim();
        let subject = if summary.is_empty() {
            "The user gave no summary: infer the problem from the report."
        } else {
            summary
        };
        let started = Instant::now();
        let result = textgen
            .test(
                generator.as_ref(),
                TextKind::Issue,
                &TextContext::new(subject).with_details(report),
            )
            .await;
        TextGenTest {
            generator: generator.label(),
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            output: result.as_ref().ok().cloned(),
            error: result.err().map(|err: GenError| err.to_string()),
        }
    }

    /// `textgen.test`: one title from `config` (the saved choice when `None`).
    pub(crate) async fn textgen_try(&self, config: Option<TextGenConfig>) -> TextGenTest {
        let config = config.unwrap_or_else(|| self.textgen_settings.config());
        let started = Instant::now();
        let generator = match self.build_generator(&config).await {
            Ok(Some(generator)) => generator,
            Ok(None) => {
                return TextGenTest {
                    error: Some(TEXTGEN_OFF.to_owned()),
                    ..TextGenTest::default()
                };
            }
            Err(error) => {
                return TextGenTest {
                    error: Some(error),
                    ..TextGenTest::default()
                };
            }
        };
        let result = self
            .textgen_settings
            .textgen
            .test(
                generator.as_ref(),
                TextKind::Title,
                &TextContext::new(TEST_PROMPT),
            )
            .await;
        TextGenTest {
            generator: generator.label(),
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            output: result.as_ref().ok().cloned(),
            error: result.err().map(|err: GenError| err.to_string()),
        }
    }
}
