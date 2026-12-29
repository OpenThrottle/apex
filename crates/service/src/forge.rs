//! Forge logins (`forge.setCredential`, `forge.clearCredential`): saved in the secret store under
//! `forge/<kind>/<host>` (or `.../repo/<repositoryId>`), never in the database. Only Bitbucket has
//! one today; the shape is general.

use ot_agents::SecretError;
use std::collections::BTreeMap;

use ot_api::domain::{
    ForgeKind, NewRemoteRepository, RemoteOwner, RemoteRepository, RepositoryId, ResolvedSetting,
    SettingKey, SettingsScope, host_mappings, mask_secret,
};
use ot_api::{
    ApiError, ForgeAuth, ForgeCredentialStatus, ForgeCredentialUpdate, ForgeRow, Resolved,
    RpcResult, SourceControlStatus, VcsRow, VcsState,
};
use ot_loop::{
    Auth, Forge, ForgeAvailability, ForgeCredential, ForgeError, credential_ref,
    read_exact_credential,
};
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::rpc::store_error;

fn invalid<T>(why: impl Into<String>) -> RpcResult<T> {
    Err(ApiError::Invalid(why.into()).into())
}

/// How many repositories `sourceControl.listRemoteRepositories` returns.
const REMOTE_REPOSITORY_LIMIT: usize = 50;

/// A forge call that failed, as the caller's `INVALID` with the CLI's or API's own words.
fn forge_error(err: ForgeError) -> jsonrpsee::types::ErrorObjectOwned {
    ApiError::Invalid(err.to_string()).into()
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
    /// The adapter for the forge of `kind` at `host`, or why it is unavailable (turned off, no
    /// CLI, not signed in) as `INVALID`. Never another forge.
    async fn remote_forge(
        &self,
        kind: ForgeKind,
        host: Option<&str>,
    ) -> RpcResult<std::sync::Arc<dyn Forge>> {
        self.forges
            .for_host(kind, host)
            .await
            .map_err(|unavailable| ApiError::Invalid(unavailable.0).into())
    }

    /// `sourceControl.listRemoteRepositories`: the account's repositories on a forge, or one
    /// owner's, matching `query`.
    pub(crate) async fn list_remote_repositories(
        &self,
        kind: ForgeKind,
        host: Option<&str>,
        owner: Option<&str>,
        query: Option<&str>,
    ) -> RpcResult<Vec<RemoteRepository>> {
        let forge = self.remote_forge(kind, host).await?;
        forge
            .list_repositories(
                owner.map(str::trim).filter(|owner| !owner.is_empty()),
                query.unwrap_or_default().trim(),
                REMOTE_REPOSITORY_LIMIT,
                &CancellationToken::new(),
            )
            .await
            .map_err(forge_error)
    }

    /// `sourceControl.listOwners`: where the account can create repositories on a forge.
    pub(crate) async fn list_remote_owners(
        &self,
        kind: ForgeKind,
        host: Option<&str>,
    ) -> RpcResult<Vec<RemoteOwner>> {
        let forge = self.remote_forge(kind, host).await?;
        forge
            .list_owners(&CancellationToken::new())
            .await
            .map_err(forge_error)
    }

    /// Create a repository on the forge of `kind` at `host` and return it. There is no RPC for
    /// this: Publish and New project reach it through the service. Errors as
    /// [`Self::list_remote_repositories`].
    ///
    /// # Errors
    /// `INVALID` with the forge's reason when it is unavailable or refuses the repository.
    pub async fn create_remote_repository(
        &self,
        kind: ForgeKind,
        host: Option<&str>,
        request: NewRemoteRepository,
    ) -> RpcResult<RemoteRepository> {
        let forge = self.remote_forge(kind, host).await?;
        forge
            .create_repository(&request, &CancellationToken::new())
            .await
            .map_err(forge_error)
    }

    /// `sourceControl.status`: the version control rows, each forge's probe and resolved
    /// `enabled`, and the scope's other source control settings. The caller has checked that the
    /// scope exists.
    pub(crate) async fn source_control_status(
        &self,
        scope: SettingsScope,
        refresh: bool,
    ) -> RpcResult<SourceControlStatus> {
        let repository_id = match scope {
            SettingsScope::Global | SettingsScope::Project(_) => None,
            SettingsScope::Repository(id) => Some(id),
        };
        let resolve = |key: SettingKey| async move {
            self.store
                .resolve_setting_at(scope, key)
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
        let auto_pull = resolve(SettingKey::SourceControlAutoPull).await?;
        let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
        Ok(SourceControlStatus {
            scope,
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
            auto_pull: Resolved {
                value: auto_pull.value.as_bool().unwrap_or(false),
                source: auto_pull.source,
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

        // A project's own view, and what a repository in it inherits.
        let project = call(
            &module,
            "project.create",
            json!({ "project": { "name": "Apex" } }),
        )
        .await?["project"]["id"]
            .clone();
        call(
            &module,
            "project.linkRepository",
            json!({ "projectId": project, "repositoryId": id }),
        )
        .await?;
        let scope = json!({ "kind": "project", "id": project });
        call(
            &module,
            "settings.set",
            json!({ "scope": scope, "key": "sourceControl.remote", "value": "upstream" }),
        )
        .await?;
        let upstream = json!({ "value": "upstream", "source": "project" });
        let own = call(
            &module,
            "sourceControl.status",
            json!({ "projectId": project }),
        )
        .await?;
        assert_eq!((&own["scope"], &own["remote"]), (&scope, &upstream));
        assert_eq!(
            own["forges"][0]["enabled"],
            json!({ "value": false, "source": "global" })
        );
        let follows = call(
            &module,
            "sourceControl.status",
            json!({ "repositoryId": id }),
        )
        .await?;
        assert_eq!(follows["remote"], upstream);
        for params in [
            json!({ "repositoryId": id, "projectId": project }),
            json!({ "projectId": "018f0000-0000-7000-8000-000000000000" }),
        ] {
            assert!(call(&module, "sourceControl.status", params).await.is_err());
        }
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
            json!({ "scope": { "kind": "global" }, "key": "terminal.shell", "value": "/bin/sh" }),
        )
        .await;
        assert!(write.is_err(), "a phone must not choose a program");
        let missing = call(
            &service.into_rpc(),
            "sourceControl.status",
            json!({ "repositoryId": "018f0000-0000-7000-8000-000000000000" }),
        )
        .await;
        assert!(missing.is_err());
        Ok(())
    }

    async fn open_fake(dir: &std::path::Path) -> anyhow::Result<Service> {
        let config = Config {
            model_dir: dir.join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: crate::ForgeChoice::Fake(None),
            ..Config::default()
        };
        Ok(Service::open(&dir.join("otd.db"), config).await?)
    }

    fn repository(owner: &str, name: &str) -> ot_api::domain::RemoteRepository {
        ot_api::domain::RemoteRepository {
            owner: owner.to_owned(),
            name: name.to_owned(),
            clone_url_ssh: format!("git@example.com:{owner}/{name}.git"),
            clone_url_https: format!("https://example.com/{owner}/{name}.git"),
            web_url: format!("https://example.com/{owner}/{name}"),
            private: false,
            default_branch: "main".to_owned(),
        }
    }

    #[tokio::test]
    async fn the_two_listing_rpcs_ask_the_forge_and_a_phone_may_call_them() -> anyhow::Result<()> {
        use ot_loop::FakeForgeCall;
        let dir = tempfile::tempdir()?;
        let service = open_fake(dir.path()).await?;
        let fake = service
            .forges
            .fake_forge()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no fake forge"))?;
        fake.set_repositories(vec![
            repository("octo", "app"),
            repository("octo", "site"),
            repository("acme", "app"),
        ]);
        let phone = service.as_caller(Caller::Device(DeviceId::new_v7()));
        let module = phone.into_rpc();

        let all = call(
            &module,
            "sourceControl.listRemoteRepositories",
            json!({ "kind": "gitlab", "host": "git.example.com" }),
        )
        .await?;
        assert_eq!(all.as_array().map(Vec::len), Some(3));
        assert_eq!(all[0]["cloneUrlSsh"], json!("git@example.com:octo/app.git"));
        assert_eq!(all[0]["defaultBranch"], json!("main"));
        let narrowed = call(
            &module,
            "sourceControl.listRemoteRepositories",
            json!({ "kind": "github", "owner": "octo", "query": "app" }),
        )
        .await?;
        assert_eq!(narrowed.as_array().map(Vec::len), Some(1));
        assert_eq!(narrowed[0]["owner"], json!("octo"));

        let owners = call(
            &module,
            "sourceControl.listOwners",
            json!({ "kind": "bitbucket" }),
        )
        .await?;
        assert_eq!(
            owners,
            json!([{ "id": "fake-user", "display": "fake-user", "kind": "personal" }])
        );

        assert_eq!(
            fake.calls(),
            vec![
                FakeForgeCall::ListRepositories {
                    owner: None,
                    query: String::new(),
                    limit: 50
                },
                FakeForgeCall::ListRepositories {
                    owner: Some("octo".to_owned()),
                    query: "app".to_owned(),
                    limit: 50
                },
                FakeForgeCall::ListOwners,
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_created_repository_goes_through_the_forge_and_is_then_listed() -> anyhow::Result<()>
    {
        use ot_api::domain::{ForgeKind, NewRemoteRepository};
        use ot_loop::FakeForgeCall;
        let dir = tempfile::tempdir()?;
        let service = open_fake(dir.path()).await?;
        let request = NewRemoteRepository {
            owner: Some("acme".to_owned()),
            name: "fresh".to_owned(),
            private: true,
            description: "New".to_owned(),
        };
        let created = service
            .create_remote_repository(ForgeKind::Forgejo, Some("git.example.com"), request.clone())
            .await
            .map_err(|err| anyhow::anyhow!("{err:?}"))?;
        assert_eq!(
            (created.owner.as_str(), created.name.as_str()),
            ("acme", "fresh")
        );
        assert!(created.private);
        let fake = service
            .forges
            .fake_forge()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no fake forge"))?;
        assert_eq!(fake.calls(), vec![FakeForgeCall::CreateRepository(request)]);
        let module = service.into_rpc();
        let listed = call(
            &module,
            "sourceControl.listRemoteRepositories",
            json!({ "kind": "forgejo", "owner": "acme" }),
        )
        .await?;
        assert_eq!(listed[0]["name"], json!("fresh"));
        Ok(())
    }

    #[tokio::test]
    async fn an_unavailable_forge_answers_with_the_probes_reason_and_never_github()
    -> anyhow::Result<()> {
        use ot_api::domain::{ForgeKind, NewRemoteRepository};
        let dir = tempfile::tempdir()?;
        // `open` has a signed-in `gh` and nothing else on its PATH.
        let service = open(dir.path()).await?;
        let module = service.clone().into_rpc();
        for (method, params) in [
            (
                "sourceControl.listRemoteRepositories",
                json!({ "kind": "gitlab" }),
            ),
            ("sourceControl.listOwners", json!({ "kind": "gitlab" })),
        ] {
            let err = call(&module, method, params)
                .await
                .err()
                .map(|err| err.to_string())
                .unwrap_or_default();
            assert!(err.contains("INVALID") || err.contains("invalid"), "{err}");
            assert!(
                err.contains("glab"),
                "the probe's reason names the CLI: {err}"
            );
        }
        // Bitbucket has no saved login.
        let err = call(
            &module,
            "sourceControl.listOwners",
            json!({ "kind": "bitbucket" }),
        )
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
        assert!(err.contains("not authenticated"), "{err}");
        // So does creating one.
        let refused = service
            .create_remote_repository(
                ForgeKind::GitLab,
                None,
                NewRemoteRepository {
                    owner: None,
                    name: "x".to_owned(),
                    private: true,
                    description: String::new(),
                },
            )
            .await;
        assert!(refused.is_err());
        // A forge that is turned off says that instead.
        call(
            &module,
            "settings.set",
            json!({ "scope": { "kind": "global" }, "key": "forge.github.enabled", "value": false }),
        )
        .await?;
        let err = call(
            &module,
            "sourceControl.listOwners",
            json!({ "kind": "github" }),
        )
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
        assert!(err.contains("turned off"), "{err}");
        Ok(())
    }
}
