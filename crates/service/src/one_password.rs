//! How `otd` signs in to 1Password (plan 01a2c5bb): the saved choice (`one-password.json`) and
//! `secrets.status` / `secrets.set` / `secrets.check`. The store the setting drives is
//! [`OnePasswordStore`]; its tokens are in the platform's secret store and never in the file.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use ot_agents::secrets::OnePasswordStore;
use ot_agents::{SecretError, SecretValue};
use ot_api::domain::{ForgeKind, IssueTrackerKind, RepositoryId};
use ot_api::{
    ApiError, OnePasswordStatus, OnePasswordUpdate, SecretCheck, SecretField, SecretReferenceUse,
};
use ot_textgen::Provider;

use crate::Service;
use crate::settings_file::{load_json, save_json};

/// The file's name, in the data folder.
pub(crate) const FILE: &str = "one-password.json";

/// The setting's file and the store it drives.
#[derive(Debug)]
pub(crate) struct OnePasswordSettings {
    file: PathBuf,
    store: Arc<OnePasswordStore>,
    /// Held over a change, so two at once leave the file and the store saying the same.
    changing: Mutex<()>,
}

fn api_error(err: SecretError) -> ApiError {
    match err {
        SecretError::Store(_) => ApiError::Internal(err.to_string()),
        _ => ApiError::Invalid(err.to_string()),
    }
}

impl OnePasswordSettings {
    /// Apply the saved choice to `store`.
    pub(crate) fn load(file: PathBuf, store: Arc<OnePasswordStore>) -> Self {
        store.set_config(load_json(&file, "1Password settings file"));
        Self {
            file,
            store,
            changing: Mutex::new(()),
        }
    }

    /// Run `f` on a thread that may block: the Keychain and `op` do.
    async fn blocking<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&Self) -> T + Send + 'static,
    ) -> Result<T, ApiError> {
        let settings = Arc::clone(self);
        tokio::task::spawn_blocking(move || f(&settings))
            .await
            .map_err(|_| ApiError::Internal("the 1Password call did not finish".to_owned()))
    }

    /// `secrets.status`.
    pub(crate) async fn status(self: &Arc<Self>) -> Result<OnePasswordStatus, ApiError> {
        self.blocking(|settings| settings.store.connection_status())
            .await
    }

    /// The value `reference` names, for a thread's secret file.
    pub(crate) async fn read(self: &Arc<Self>, reference: String) -> Result<SecretValue, ApiError> {
        self.blocking(move |settings| settings.store.read_reference(&reference))
            .await?
            .map_err(api_error)
    }

    /// `secrets.set`. Nothing is changed unless both parts can be taken.
    pub(crate) async fn update(
        self: &Arc<Self>,
        update: OnePasswordUpdate,
    ) -> Result<OnePasswordStatus, ApiError> {
        self.blocking(|settings| {
            settings.apply(update)?;
            Ok(settings.store.connection_status())
        })
        .await?
    }

    fn apply(&self, update: OnePasswordUpdate) -> Result<(), ApiError> {
        let config = update
            .config
            .map(OnePasswordStore::check_config)
            .transpose()
            .map_err(api_error)?;
        if let Some(token) = &update.token {
            OnePasswordStore::check_token(token.mode, token.token.as_deref()).map_err(api_error)?;
        }
        let _held = self.changing.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(token) = update.token {
            self.store
                .set_token(token.mode, token.token.as_deref())
                .map_err(api_error)?;
        }
        if let Some(config) = config {
            save_json(&self.file, &config)
                .map_err(|err| ApiError::Internal(format!("cannot save the setting: {err}")))?;
            self.store.set_config(config);
        }
        Ok(())
    }

    /// `secrets.check`.
    pub(crate) async fn check(
        self: &Arc<Self>,
        reference: String,
    ) -> Result<SecretCheck, ApiError> {
        let failed = self
            .blocking(move |settings| settings.store.check(&reference))
            .await?
            .err();
        Ok(SecretCheck {
            ok: failed.is_none(),
            problem: failed.as_ref().map(SecretError::check_problem),
            error: failed.map(|err| err.to_string()),
        })
    }

    /// The saved references by secret ref. One that cannot be read is given as none: the status
    /// names that problem.
    async fn references(self: &Arc<Self>) -> Vec<(String, String)> {
        self.blocking(|settings| settings.store.references().unwrap_or_default())
            .await
            .unwrap_or_default()
    }
}

/// `secret_ref` with the repository of a login of its own split off.
fn split_repository(secret_ref: &str) -> (&str, Option<RepositoryId>) {
    match secret_ref.rsplit_once("/repo/") {
        Some((base, id)) => (base, id.parse().ok()),
        None => (secret_ref, None),
    }
}

/// The header or variable `field` names, which is `env:NAME` or `header:Name`.
fn field_name(field: &str) -> &str {
    field.split_once(':').map_or(field, |(_, name)| name)
}

impl Service {
    /// `secrets.status`, with the credentials saved as references by the names the user gave them.
    pub(crate) async fn secrets_state(&self) -> Result<OnePasswordStatus, ApiError> {
        let status = self.one_password.status().await?;
        self.with_uses(status).await
    }

    /// `secrets.set`.
    pub(crate) async fn secrets_update(
        &self,
        update: OnePasswordUpdate,
    ) -> Result<OnePasswordStatus, ApiError> {
        let status = self.one_password.update(update).await?;
        self.with_uses(status).await
    }

    /// `secrets.refresh`: forget what was read, so the next use of each reference asks again.
    pub(crate) async fn secrets_reread(&self) -> Result<OnePasswordStatus, ApiError> {
        self.one_password.store.forget_resolved();
        self.secrets_state().await
    }

    async fn with_uses(&self, status: OnePasswordStatus) -> Result<OnePasswordStatus, ApiError> {
        let saved = self.one_password.references().await;
        let failed = |err: ot_store::StoreError| ApiError::Internal(err.to_string());
        let mut servers = HashMap::new();
        if saved.iter().any(|(at, _)| at.starts_with("mcp/")) {
            for (instance, _) in self.store.list_mcp_instances().await.map_err(failed)? {
                servers.insert(instance.id.to_string(), instance.name.to_string());
            }
        }
        let mut sources = HashMap::new();
        if saved
            .iter()
            .any(|(at, _)| at.starts_with(crate::usage_sources::REF_PREFIX))
        {
            for row in self.store.usage_sources().await.map_err(failed)? {
                if let Some(token_ref) = row.token_ref {
                    sources.insert(token_ref, row.source.label);
                }
            }
        }
        let mut uses = Vec::with_capacity(saved.len());
        for (secret_ref, reference) in saved {
            let (base, repository) = split_repository(&secret_ref);
            let repository = match repository {
                Some(id) => self
                    .store
                    .get_repository(id)
                    .await
                    .map_err(failed)?
                    .map(|repository| repository.name),
                None => None,
            };
            let parts: Vec<&str> = base.splitn(3, '/').collect();
            let (field, owner, detail) = match parts.as_slice() {
                ["mcp", id, field] => {
                    let owner = servers.get(*id).cloned().unwrap_or_default();
                    match field.strip_prefix("oauth:") {
                        Some(_) => (SecretField::McpOAuthClient, owner, None),
                        None => (SecretField::McpServer, owner, Some(field_name(field))),
                    }
                }
                ["forge", kind, host] => (
                    SecretField::Forge,
                    kind.parse::<ForgeKind>().map_or_else(
                        |_| (*kind).to_owned(),
                        |kind| kind.display_name().to_owned(),
                    ),
                    Some(*host),
                ),
                ["issues", kind, rest @ ..] => (
                    SecretField::IssueTracker,
                    kind.parse::<IssueTrackerKind>().map_or_else(
                        |_| (*kind).to_owned(),
                        |kind| kind.display_name().to_owned(),
                    ),
                    rest.first().copied(),
                ),
                ["textgen", provider, _] => (
                    SecretField::TextGeneration,
                    Provider::parse(provider)
                        .map_or_else(|| (*provider).to_owned(), |p| p.name().to_owned()),
                    None,
                ),
                _ if base == crate::local_models::KEY_REF => {
                    (SecretField::LocalModels, String::new(), None)
                }
                // Not a field of its own: an older app could not read the list with a new one in it.
                _ if let Some(label) = sources.get(base) => {
                    (SecretField::Other, format!("Usage source {label}"), None)
                }
                _ => (SecretField::Other, base.to_owned(), None),
            };
            uses.push(SecretReferenceUse {
                field,
                owner,
                detail: detail.map(str::to_owned),
                repository,
                reference,
            });
        }
        uses.sort_by(|a, b| {
            (a.field as u8, &a.owner, &a.detail, &a.repository).cmp(&(
                b.field as u8,
                &b.owner,
                &b.detail,
                &b.repository,
            ))
        });
        Ok(OnePasswordStatus { uses, ..status })
    }
}
