//! Forge logins (`forge.setCredential`, `forge.clearCredential`): saved in the secret store under
//! `forge/<kind>/<host>` (or `.../repo/<repositoryId>`), never in the database. Only Bitbucket has
//! one today; the shape is general.

use ot_agents::SecretError;
use std::collections::BTreeMap;

use ot_api::domain::{
    ForgeKind, RepositoryId, ResolvedSetting, SettingKey, SettingsScope, host_mappings, mask_secret,
};
use ot_api::{
    ApiError, ForgeAuth, ForgeCredentialStatus, ForgeCredentialUpdate, ForgeRow, Resolved,
    RpcResult, SourceControlStatus, VcsRow, VcsState,
};
use ot_loop::{Auth, ForgeAvailability, ForgeCredential, credential_ref, read_exact_credential};

use crate::Service;
use crate::rpc::store_error;

fn invalid<T>(why: impl Into<String>) -> RpcResult<T> {
    Err(ApiError::Invalid(why.into()).into())
}

fn secret_error(err: SecretError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        SecretError::Unsupported | SecretError::Empty => ApiError::Invalid(err.to_string()).into(),
        SecretError::Store(_) => {
            tracing::error!(%err, "secret store call failed");
            ApiError::Internal(err.to_string()).into()
        }
    }
}

/// The `forge.<kind>.enabled` key.
const fn enabled_key(kind: ForgeKind) -> SettingKey {
    match kind {
        ForgeKind::GitHub => SettingKey::ForgeGithubEnabled,
        ForgeKind::GitLab => SettingKey::ForgeGitlabEnabled,
        ForgeKind::Bitbucket => SettingKey::ForgeBitbucketEnabled,
        ForgeKind::Forgejo => SettingKey::ForgeForgejoEnabled,
        ForgeKind::AzureDevOps => SettingKey::ForgeAzureDevOpsEnabled,
    }
}

fn forge_row(found: ForgeAvailability, enabled: ResolvedSetting, credential_set: bool) -> ForgeRow {
    let (authenticated, account) = match found.authenticated {
        Auth::Yes { account } => (ForgeAuth::Yes, account),
        Auth::No => (ForgeAuth::No, None),
        Auth::Unknown => (ForgeAuth::Unknown, None),
    };
    ForgeRow {
        kind: found.kind,
        display_name: found.kind.display_name().to_owned(),
        cli: found.cli.as_ref().map(|cli| cli.name.clone()),
        version: found.cli.map(|cli| cli.version),
        authenticated,
        account,
        reason: found.reason,
        needs_credential: found.kind == ForgeKind::Bitbucket,
        credential_set,
        enabled: Resolved {
            value: enabled.value.as_bool().unwrap_or(true),
            source: enabled.source,
        },
    }
}

impl Service {
    /// `sourceControl.status`: the version control rows, each forge's probe and resolved
    /// `enabled`, and the scope's other source control settings.
    pub(crate) async fn source_control_status(
        &self,
        repository_id: Option<RepositoryId>,
        refresh: bool,
    ) -> RpcResult<SourceControlStatus> {
        if let Some(id) = repository_id
            && self
                .store
                .get_repository(id)
                .await
                .map_err(store_error)?
                .is_none()
        {
            return Err(ApiError::NotFound(format!("repository {id}")).into());
        }
        let resolve = |key: SettingKey| async move {
            self.store
                .resolve_setting(key, repository_id)
                .await
                .map_err(store_error)
        };
        let probes = if refresh {
            self.forge_probe.refresh_all().await
        } else {
            self.forge_probe.probe_all().await
        };
        let git = self.forge_probe.version_of("git").await;
        let mut forges = Vec::with_capacity(probes.len());
        for found in probes {
            let enabled = resolve(enabled_key(found.kind)).await?;
            let credential_set = found.kind == ForgeKind::Bitbucket
                && [None, repository_id].into_iter().any(|repository| {
                    matches!(
                        read_exact_credential(
                            self.mcp.secrets.as_ref(),
                            found.kind,
                            "bitbucket.org",
                            repository,
                        ),
                        Ok(Some(_))
                    )
                });
            forges.push(forge_row(found, enabled, credential_set));
        }
        let detected_kind = match repository_id {
            Some(id) => match self.store.get_repository(id).await.map_err(store_error)? {
                Some(repository) => self.forges.kind_of(&repository).await.ok(),
                None => None,
            },
            None => None,
        };
        let hosts = resolve(SettingKey::ForgeHostMappings).await?;
        let kind = resolve(SettingKey::ForgeKind).await?;
        let remote = resolve(SettingKey::SourceControlRemote).await?;
        let draft = resolve(SettingKey::SourceControlDraft).await?;
        let base = resolve(SettingKey::SourceControlBaseBranch).await?;
        let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
        Ok(SourceControlStatus {
            scope: repository_id.map_or(SettingsScope::Global, SettingsScope::Repository),
            version_control: vec![
                VcsRow {
                    name: "Git".to_owned(),
                    state: if git.is_some() {
                        VcsState::Available
                    } else {
                        VcsState::Unavailable
                    },
                    version: git.map(|info| info.version),
                },
                VcsRow {
                    name: "Jujutsu".to_owned(),
                    version: None,
                    state: VcsState::ComingSoon,
                },
            ],
            forges,
            host_mappings: Resolved {
                value: host_mappings(&hosts.value)
                    .into_iter()
                    .collect::<BTreeMap<_, _>>(),
                source: hosts.source,
            },
            forge_kind: Resolved {
                value: text(&kind.value).and_then(|name| name.parse().ok()),
                source: kind.source,
            },
            detected_kind,
            remote: Resolved {
                value: text(&remote.value).unwrap_or_else(|| "origin".to_owned()),
                source: remote.source,
            },
            draft: Resolved {
                value: draft.value.as_bool().unwrap_or(true),
                source: draft.source,
            },
            base_branch: Resolved {
                value: text(&base.value),
                source: base.source,
            },
        })
    }

    /// Check the target of a credential call: a kind that takes one, a plain host, a repository
    /// that exists. Returns the lower-cased host.
    async fn forge_credential_target(
        &self,
        kind: ForgeKind,
        host: &str,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<String> {
        if kind != ForgeKind::Bitbucket {
            return invalid(format!(
                "{} does not take a saved credential: it signs in through its CLI",
                kind.display_name()
            ));
        }
        let host = host.trim().to_lowercase();
        if host.is_empty() || host.contains(|c: char| c == '/' || c.is_whitespace()) {
            return invalid(format!("{host:?} is not a forge host"));
        }
        if let Some(id) = repository_id
            && self
                .store
                .get_repository(id)
                .await
                .map_err(store_error)?
                .is_none()
        {
            return Err(ApiError::NotFound(format!("repository {id}")).into());
        }
        Ok(host)
    }

    pub(crate) async fn forge_set_credential(
        &self,
        update: ForgeCredentialUpdate,
    ) -> RpcResult<ForgeCredentialStatus> {
        self.local_only("save a forge credential")?;
        let ForgeCredentialUpdate {
            kind,
            host,
            repository_id,
            username,
            secret,
        } = update;
        let host = self
            .forge_credential_target(kind, &host, repository_id)
            .await?;
        let (username, token) = (username.trim().to_owned(), secret.trim().to_owned());
        if username.is_empty() || token.is_empty() {
            return invalid("a forge credential needs a username and a secret");
        }
        let login = ForgeCredential {
            username: username.clone(),
            token,
        };
        self.mcp
            .secrets
            .put(
                &credential_ref(kind, &host, repository_id),
                &login.to_secret().map_err(secret_error)?,
            )
            .map_err(secret_error)?;
        Ok(ForgeCredentialStatus {
            kind,
            host,
            repository_id,
            is_set: true,
            username: Some(username),
            hint: Some(mask_secret(&login.token)),
        })
    }

    pub(crate) async fn forge_clear_credential(
        &self,
        kind: ForgeKind,
        host: String,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<ForgeCredentialStatus> {
        self.local_only("clear a forge credential")?;
        let host = self
            .forge_credential_target(kind, &host, repository_id)
            .await?;
        self.mcp
            .secrets
            .delete(&credential_ref(kind, &host, repository_id))
            .map_err(secret_error)?;
        Ok(ForgeCredentialStatus {
            kind,
            host,
            repository_id,
            is_set: false,
            username: None,
            hint: None,
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::Arc;

    use jsonrpsee::RpcModule;
    use jsonrpsee::core::params::ObjectParams;
    use ot_agents::secrets::{MemorySecretStore, SecretStore};
    use ot_api::OtApiServer as _;
    use ot_api::domain::DeviceId;
    use serde_json::{Value, json};

    use crate::{Caller, Config, Service};

    async fn call(
        module: &RpcModule<Service>,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        let mut object = ObjectParams::new();
        if let Value::Object(map) = params {
            for (name, value) in map {
                object.insert(&name, value)?;
            }
        }
        Ok(module.call(method, object).await?)
    }

    fn stub(dir: &std::path::Path, name: &str, script: &str) -> anyhow::Result<()> {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n"))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        Ok(())
    }

    async fn open(dir: &std::path::Path) -> anyhow::Result<Service> {
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin)?;
        stub(&bin, "git", r#"echo "git version 2.43.0""#)?;
        stub(
            &bin,
            "gh",
            r#"if [ "$1" = "--version" ]; then echo "gh version 2.60.1"; else echo "Logged in to github.com account octo (keyring)"; fi"#,
        )?;
        let config = Config {
            model_dir: dir.join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge_probe_path: Some(bin.into_os_string()),
            ..Config::default()
        };
        Ok(Service::open(&dir.join("otd.db"), config).await?)
    }

    #[tokio::test]
    async fn status_lists_every_forge_with_resolved_enabled_and_sources() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let module = service.clone().into_rpc();
        let repo = call(
            &module,
            "repository.register",
            json!({ "repository": { "name": "app" } }),
        )
        .await?;
        let id = repo["id"].as_str().unwrap_or_default().to_owned();

        let global = call(&module, "sourceControl.status", json!({})).await?;
        assert_eq!(global["scope"], json!({ "kind": "global" }));
        assert_eq!(
            global["versionControl"],
            json!([
                { "name": "Git", "version": "2.43.0", "state": "available" },
                { "name": "Jujutsu", "version": null, "state": "comingSoon" }
            ])
        );
        let forges = global["forges"].as_array().cloned().unwrap_or_default();
        let kinds: Vec<_> = forges.iter().map(|f| f["kind"].clone()).collect();
        assert_eq!(forges.len(), 5, "{kinds:?}");
        let github = &forges[0];
        assert_eq!(github["displayName"], json!("GitHub"));
        assert_eq!(github["cli"], json!("gh"));
        assert_eq!(github["version"], json!("2.60.1"));
        assert_eq!(github["authenticated"], json!("yes"));
        assert_eq!(github["account"], json!("octo"));
        assert_eq!(
            github["enabled"],
            json!({ "value": true, "source": "default" })
        );
        let bitbucket = forges
            .iter()
            .find(|f| f["kind"] == json!("bitbucket"))
            .cloned()
            .unwrap_or_default();
        assert_eq!(bitbucket["needsCredential"], json!(true));
        assert_eq!(bitbucket["credentialSet"], json!(false));
        assert_eq!(
            global["remote"],
            json!({ "value": "origin", "source": "default" })
        );

        // A global override reads as Global; a repository override on top reads as Repository.
        call(
            &module,
            "settings.set",
            json!({ "scope": { "kind": "global" }, "key": "forge.github.enabled", "value": false }),
        )
        .await?;
        let inherited = call(
            &module,
            "sourceControl.status",
            json!({ "repositoryId": id }),
        )
        .await?;
        assert_eq!(
            inherited["forges"][0]["enabled"],
            json!({ "value": false, "source": "global" })
        );
        call(
            &module,
            "settings.set",
            json!({
                "scope": { "kind": "repository", "id": id },
                "key": "forge.github.enabled",
                "value": true
            }),
        )
        .await?;
        let overridden = call(
            &module,
            "sourceControl.status",
            json!({ "repositoryId": id }),
        )
        .await?;
        assert_eq!(
            overridden["forges"][0]["enabled"],
            json!({ "value": true, "source": "repository" })
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_phone_can_read_status_and_unknown_repositories_are_not_found() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let phone = service.as_caller(Caller::Device(DeviceId::new_v7()));
        let module = phone.into_rpc();
        let status = call(&module, "sourceControl.status", json!({ "refresh": true })).await?;
        assert_eq!(status["forges"].as_array().map(Vec::len), Some(5));
        let write = call(
            &module,
            "settings.set",
            json!({ "scope": { "kind": "global" }, "key": "forge.github.enabled", "value": false }),
        )
        .await;
        assert!(write.is_err(), "a phone must not write settings");
        let missing = call(
            &service.into_rpc(),
            "sourceControl.status",
            json!({ "repositoryId": "018f0000-0000-7000-8000-000000000000" }),
        )
        .await;
        assert!(missing.is_err());
        Ok(())
    }
}
