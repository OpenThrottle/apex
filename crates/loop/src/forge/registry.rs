//! Which forge a repository's run publishes to, decided at run time.
//!
//! [`ForgeRegistry::resolve`] settles, for one repository: the kind (the repository's `forge.kind`
//! override, else its remote's host through `forge.hostMappings` and the built-in hosts), whether
//! that forge is turned on, and the remote, draft and base-branch settings; then returns the
//! adapter. Anything it cannot do is a [`ForgeUnavailable`] with a reason naming the forge and the
//! fix. It never falls back to GitHub: a host nobody mapped is an error, not a guess.

use std::path::PathBuf;
use std::sync::Arc;

use ot_agents::secrets::{RefusingSecretStore, SecretStore};
use ot_store::Store;
use ot_store::domain::{ForgeKind, Repository, SettingKey, host_mappings, normalize_remote_url};
use serde_json::Value;

use super::credentials;
use super::{
    Auth, AzureForge, BitbucketForge, BoxFuture, FakeForge, Forge, ForgeAvailability, ForgejoForge,
    GhForge, GlabForge, Probe, probe,
};

/// Asks whether a forge's CLI is usable on this machine.
pub trait ForgeProbe: Send + Sync + std::fmt::Debug {
    fn probe(&self, kind: ForgeKind) -> BoxFuture<'_, ForgeAvailability>;
}

/// The real probe: the CLIs on the user's `PATH`, cached for a short while.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemProbe;

impl ForgeProbe for SystemProbe {
    fn probe(&self, kind: ForgeKind) -> BoxFuture<'_, ForgeAvailability> {
        Box::pin(probe(kind))
    }
}

impl ForgeProbe for Probe {
    fn probe(&self, kind: ForgeKind) -> BoxFuture<'_, ForgeAvailability> {
        Box::pin(Probe::probe(self, kind))
    }
}

/// Why a run cannot publish its branch; the text is shown to the user as the run's failure reason.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ForgeUnavailable(pub String);

impl From<ot_store::StoreError> for ForgeUnavailable {
    fn from(err: ot_store::StoreError) -> Self {
        Self(format!("could not read the source control settings: {err}"))
    }
}

/// A forge chosen for a repository, with the settings its pull request is opened under.
#[derive(Clone, Debug)]
pub struct ResolvedForge {
    pub kind: ForgeKind,
    /// The remote the branch is pushed to.
    pub remote: String,
    /// Whether pull requests open as drafts.
    pub draft: bool,
    /// The branch pull requests target, when `sourceControl.baseBranch` names one; otherwise the
    /// repository's default branch applies.
    pub base: Option<String>,
    pub forge: Arc<dyn Forge>,
}

/// Picks the [`Forge`] adapter for a repository.
#[derive(Clone, Debug)]
pub struct ForgeRegistry {
    store: Store,
    probe: Arc<dyn ForgeProbe>,
    github: Arc<GhForge>,
    /// Where forge logins (Bitbucket's API token) are kept.
    secrets: Arc<dyn SecretStore>,
    /// Test override: every kind maps to this one, and no CLI is probed.
    fake: Option<Arc<FakeForge>>,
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

/// The host of the repository's remote URL (`git.example.com`), when it has one.
fn remote_host(repository: &Repository) -> Option<String> {
    repository
        .remote_url
        .as_deref()
        .and_then(normalize_remote_url)
        .and_then(|url| {
            url.strip_prefix("https://")
                .and_then(|rest| rest.split('/').next().map(str::to_owned))
        })
}

impl ForgeRegistry {
    /// The real registry: adapters over the CLIs on the user's `PATH`, and over the REST APIs of
    /// forges without one, signed in with the logins in `secrets`.
    #[must_use]
    pub fn new(store: Store, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            store,
            probe: Arc::new(SystemProbe),
            github: Arc::new(GhForge::default()),
            secrets,
            fake: None,
        }
    }

    /// Every kind maps to one [`FakeForge`] (logging to `log` when given); no CLI is probed.
    #[must_use]
    pub fn fake(store: Store, log: Option<PathBuf>) -> Self {
        Self::fake_with(store, Arc::new(FakeForge::new(log)))
    }

    /// Every kind maps to `forge`; no CLI is probed.
    #[must_use]
    pub fn fake_with(store: Store, forge: Arc<FakeForge>) -> Self {
        Self {
            fake: Some(forge),
            ..Self::new(store, Arc::new(RefusingSecretStore))
        }
    }

    /// The same registry asking `probe` instead of the system's CLIs.
    #[must_use]
    pub fn with_probe(mut self, probe: Arc<dyn ForgeProbe>) -> Self {
        self.probe = probe;
        self
    }

    /// The fake every kind maps to, when this registry is the test override.
    #[must_use]
    pub fn fake_forge(&self) -> Option<&Arc<FakeForge>> {
        self.fake.as_ref()
    }

    /// The kind of forge `repository` lives on: its `forge.kind` override, else its remote's host.
    pub async fn kind_of(&self, repository: &Repository) -> Result<ForgeKind, ForgeUnavailable> {
        let overridden = self
            .store
            .resolve_setting(SettingKey::ForgeKind, Some(repository.id))
            .await?
            .value;
        if let Some(text) = overridden.as_str() {
            return text.parse().map_err(|_| {
                ForgeUnavailable(format!(
                    "The forge override {text:?} is not a forge kind: fix it in Source control settings"
                ))
            });
        }
        let host = remote_host(repository);
        let Some(host) = host else {
            // A fake registry serves scratch repositories that have no remote at all.
            if self.fake.is_some() {
                return Ok(ForgeKind::GitHub);
            }
            return Err(ForgeUnavailable(format!(
                "Repository {} has no remote URL, so no forge can be chosen: add a remote, or set \
                 its forge in Source control settings",
                repository.name
            )));
        };
        let mappings = host_mappings(
            &self
                .store
                .resolve_setting(SettingKey::ForgeHostMappings, Some(repository.id))
                .await?
                .value,
        );
        ot_store::domain::forge_kind_for_host(&host, &mappings).ok_or_else(|| {
            ForgeUnavailable(format!(
                "No forge is known for host {host}: map it in Source control settings"
            ))
        })
    }

    /// Choose the forge for `repository`. `plan_remote` is the plan's own `run.remote`, which beats
    /// the `sourceControl.remote` setting.
    pub async fn resolve(
        &self,
        repository: &Repository,
        plan_remote: Option<&str>,
    ) -> Result<ResolvedForge, ForgeUnavailable> {
        let kind = self.kind_of(repository).await?;
        let name = kind.display_name();
        let id = Some(repository.id);
        let enabled = self
            .store
            .resolve_setting(enabled_key(kind), id)
            .await?
            .value
            .as_bool()
            .unwrap_or(true);
        if !enabled {
            return Err(ForgeUnavailable(format!(
                "{name} is turned off for this repository in Source control settings: turn it on \
                 to open pull requests"
            )));
        }
        let forge: Arc<dyn Forge> = if let Some(fake) = &self.fake {
            fake.clone()
        } else {
            let forge: Arc<dyn Forge> = match kind {
                ForgeKind::GitHub => self.github.clone(),
                ForgeKind::GitLab => {
                    Arc::new(GlabForge::for_host(remote_host(repository).as_deref()))
                }
                ForgeKind::Forgejo => {
                    let Some(host) = remote_host(repository) else {
                        return Err(ForgeUnavailable(format!(
                            "Repository {} has no remote host, so Forgejo cannot be reached: add \
                             a remote",
                            repository.name
                        )));
                    };
                    Arc::new(ForgejoForge::for_host(&host))
                }
                ForgeKind::Bitbucket => {
                    let Some(host) = remote_host(repository) else {
                        return Err(ForgeUnavailable(format!(
                            "Repository {} has no remote host, so Bitbucket cannot be reached: \
                             add a remote",
                            repository.name
                        )));
                    };
                    Arc::new(BitbucketForge::new(
                        Arc::clone(&self.secrets),
                        &host,
                        Some(repository.id),
                        repository.remote_url.as_deref(),
                    ))
                }
                ForgeKind::AzureDevOps => {
                    Arc::new(AzureForge::for_remote(repository.remote_url.as_deref()))
                }
            };
            self.check_ready(
                kind,
                &remote_host(repository).unwrap_or_default(),
                Some(repository.id),
            )
            .await?;
            forge
        };
        let remote = match plan_remote.map(str::trim).filter(|r| !r.is_empty()) {
            Some(remote) => remote.to_owned(),
            None => self
                .store
                .resolve_setting(SettingKey::SourceControlRemote, id)
                .await?
                .value
                .as_str()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .unwrap_or("origin")
                .to_owned(),
        };
        let draft = self
            .store
            .resolve_setting(SettingKey::SourceControlDraft, id)
            .await?
            .value
            .as_bool()
            .unwrap_or(true);
        let base = match self
            .store
            .resolve_setting(SettingKey::SourceControlBaseBranch, id)
            .await?
            .value
        {
            Value::String(branch) if !branch.trim().is_empty() => Some(branch.trim().to_owned()),
            _ => None,
        };
        Ok(ResolvedForge {
            kind,
            remote,
            draft,
            base,
            forge,
        })
    }

    /// Whether `kind`'s CLI is installed and signed in, or Bitbucket's login is saved for `host`
    /// (and `repository`), as a [`ForgeUnavailable`] with the probe's reason when not.
    async fn check_ready(
        &self,
        kind: ForgeKind,
        host: &str,
        repository: Option<ot_store::domain::RepositoryId>,
    ) -> Result<(), ForgeUnavailable> {
        if kind == ForgeKind::Bitbucket {
            // No CLI to probe: signed in means a credential is saved, with no network call.
            return match credentials::saved(self.secrets.as_ref(), kind, host, repository) {
                Ok(Some(_)) => Ok(()),
                Ok(None) => Err(ForgeUnavailable(
                    "Bitbucket is not authenticated: add an API token in Source control settings"
                        .to_owned(),
                )),
                Err(err) => Err(ForgeUnavailable(format!(
                    "could not read the Bitbucket credential: {err}"
                ))),
            };
        }
        let found = self.probe.probe(kind).await;
        if found.cli.is_none() || found.authenticated == Auth::No {
            return Err(ForgeUnavailable(found.reason.unwrap_or_else(|| {
                format!(
                    "{} is not available: install its CLI and sign in",
                    kind.display_name()
                )
            })));
        }
        Ok(())
    }

    /// The adapter for the forge of `kind` at `host` (`None` is the forge's public host), for
    /// work that belongs to no repository: listing the account's repositories and owners, and
    /// creating a repository. Checked like [`Self::resolve`]: the forge must be turned on
    /// globally, its CLI installed and signed in (Bitbucket: a saved login). An unavailable forge
    /// is a [`ForgeUnavailable`] with the probe's reason; it never falls back to GitHub.
    pub async fn for_host(
        &self,
        kind: ForgeKind,
        host: Option<&str>,
    ) -> Result<Arc<dyn Forge>, ForgeUnavailable> {
        let enabled = self
            .store
            .resolve_setting(enabled_key(kind), None)
            .await?
            .value
            .as_bool()
            .unwrap_or(true);
        if !enabled {
            return Err(ForgeUnavailable(format!(
                "{} is turned off in Source control settings: turn it on to use it",
                kind.display_name()
            )));
        }
        if let Some(fake) = &self.fake {
            return Ok(fake.clone());
        }
        let host = host.map(str::trim).filter(|host| !host.is_empty());
        let forge: Arc<dyn Forge> = match kind {
            ForgeKind::GitHub => match host {
                Some(host) if !host.eq_ignore_ascii_case("github.com") => {
                    Arc::new(GhForge::for_host(Some(host)))
                }
                _ => self.github.clone(),
            },
            ForgeKind::GitLab => Arc::new(GlabForge::for_host(host)),
            ForgeKind::Forgejo => Arc::new(ForgejoForge::for_host(host.unwrap_or("codeberg.org"))),
            ForgeKind::Bitbucket => Arc::new(BitbucketForge::new(
                Arc::clone(&self.secrets),
                host.unwrap_or("bitbucket.org"),
                None,
                None,
            )),
            ForgeKind::AzureDevOps => Arc::new(AzureForge::for_organization(host)),
        };
        let credential_host = host.unwrap_or("bitbucket.org");
        self.check_ready(kind, credential_host, None).await?;
        Ok(forge)
    }

    /// The kind of forge whose squash-commit form to read for `repository`: [`Self::kind_of`] plus
    /// the `forge.<kind>.enabled` check. It runs no CLI and makes no network call, so the footer
    /// harvest can use it. Parse a commit message with [`Self::parse_squash`].
    pub async fn squash_kind(
        &self,
        repository: &Repository,
    ) -> Result<ForgeKind, ForgeUnavailable> {
        let kind = self.kind_of(repository).await?;
        let enabled = self
            .store
            .resolve_setting(enabled_key(kind), Some(repository.id))
            .await?
            .value
            .as_bool()
            .unwrap_or(true);
        if enabled {
            Ok(kind)
        } else {
            Err(ForgeUnavailable(format!(
                "{} is turned off for this repository in Source control settings",
                kind.display_name()
            )))
        }
    }

    /// The pull request number a squash commit of `kind` carries in its `message` (the whole
    /// commit message: GitLab also writes it in the body). The same parser each adapter's
    /// `squash_pr_number` uses, without building the adapter.
    #[must_use]
    pub fn parse_squash(kind: ForgeKind, message: &str) -> Option<i64> {
        match kind {
            ForgeKind::GitHub => GhForge::parse_squash_subject(message.lines().next()?),
            ForgeKind::GitLab => GlabForge::parse_squash_subject(message),
            ForgeKind::Forgejo => ForgejoForge::parse_squash_subject(message.lines().next()?),
            ForgeKind::Bitbucket => BitbucketForge::parse_squash_subject(message),
            ForgeKind::AzureDevOps => AzureForge::parse_squash_subject(message),
        }
    }

    /// The adapter to ask about a repository's pull requests (worktree cleanup), without checking
    /// that it is turned on or signed in: `None` when no adapter fits, which callers treat as no
    /// proof either way.
    pub async fn for_status(&self, repository: &Repository) -> Option<Arc<dyn Forge>> {
        if let Some(fake) = &self.fake {
            return Some(fake.clone());
        }
        match self.kind_of(repository).await {
            Ok(ForgeKind::GitHub) => Some(self.github.clone()),
            Ok(ForgeKind::GitLab) => Some(Arc::new(GlabForge::for_host(
                remote_host(repository).as_deref(),
            ))),
            Ok(ForgeKind::Forgejo) => remote_host(repository)
                .map(|host| Arc::new(ForgejoForge::for_host(&host)) as Arc<dyn Forge>),
            Ok(ForgeKind::Bitbucket) => remote_host(repository).map(|host| {
                Arc::new(BitbucketForge::new(
                    Arc::clone(&self.secrets),
                    &host,
                    Some(repository.id),
                    repository.remote_url.as_deref(),
                )) as Arc<dyn Forge>
            }),
            Ok(ForgeKind::AzureDevOps) => Some(Arc::new(AzureForge::for_remote(
                repository.remote_url.as_deref(),
            ))),
            Err(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use ot_agents::secrets::MemorySecretStore;
    use ot_store::domain::{NewRepository, SettingsScope};
    use serde_json::json;

    use super::*;
    use crate::forge::CliInfo;

    /// Answers each kind from a table; counts nothing, runs no CLI. A kind not in the table has no
    /// CLI.
    #[derive(Debug, Default)]
    struct Stub(HashMap<ForgeKind, ForgeAvailability>);

    impl Stub {
        fn with(kind: ForgeKind, cli: bool, authenticated: Auth, reason: Option<&str>) -> Self {
            let found = ForgeAvailability {
                kind,
                cli: cli.then(|| CliInfo {
                    name: "gh".to_owned(),
                    version: "2.0.0".to_owned(),
                }),
                authenticated,
                reason: reason.map(str::to_owned),
            };
            Self(HashMap::from([(kind, found)]))
        }

        fn ready() -> Self {
            Self::with(ForgeKind::GitHub, true, Auth::Yes { account: None }, None)
        }
    }

    impl ForgeProbe for Stub {
        fn probe(&self, kind: ForgeKind) -> BoxFuture<'_, ForgeAvailability> {
            let found = self.0.get(&kind).cloned().unwrap_or(ForgeAvailability {
                kind,
                cli: None,
                authenticated: Auth::Unknown,
                reason: Some(format!("Not available: install the {kind} CLI")),
            });
            Box::pin(async move { found })
        }
    }

    struct World {
        _dir: tempfile::TempDir,
        store: Store,
    }

    impl World {
        async fn new() -> anyhow::Result<Self> {
            let dir = tempfile::tempdir()?;
            let store = Store::open(&dir.path().join("otd.db")).await?;
            Ok(Self { _dir: dir, store })
        }

        async fn repo(&self, remote_url: Option<&str>) -> anyhow::Result<Repository> {
            Ok(self
                .store
                .register_repository(NewRepository {
                    name: "app".to_owned(),
                    remote_url: remote_url.map(str::to_owned),
                    ..NewRepository::default()
                })
                .await?)
        }

        async fn set(
            &self,
            repo: Option<&Repository>,
            key: SettingKey,
            value: Value,
        ) -> anyhow::Result<()> {
            let scope = repo.map_or(SettingsScope::Global, |r| SettingsScope::Repository(r.id));
            self.store.set_setting(scope, key, &value).await?;
            Ok(())
        }

        fn registry(&self, probe: Stub) -> ForgeRegistry {
            ForgeRegistry::new(self.store.clone(), Arc::new(MemorySecretStore::new()))
                .with_probe(Arc::new(probe))
        }
    }

    async fn refusal(registry: &ForgeRegistry, repo: &Repository) -> String {
        match registry.resolve(repo, None).await {
            Ok(found) => panic!("expected a refusal, got {found:?}"),
            Err(err) => err.0,
        }
    }

    #[tokio::test]
    async fn a_known_host_picks_its_forge_and_the_default_settings() -> anyhow::Result<()> {
        let world = World::new().await?;
        let repo = world.repo(Some("git@github.com:acme/app.git")).await?;
        let found = world.registry(Stub::ready()).resolve(&repo, None).await?;
        assert_eq!(found.kind, ForgeKind::GitHub);
        assert_eq!(found.forge.kind(), ForgeKind::GitHub);
        assert_eq!(found.remote, "origin");
        assert!(found.draft);
        assert_eq!(found.base, None);
        Ok(())
    }

    #[tokio::test]
    async fn the_repository_override_beats_the_host() -> anyhow::Result<()> {
        let world = World::new().await?;
        let repo = world.repo(Some("https://github.com/acme/app.git")).await?;
        world
            .set(Some(&repo), SettingKey::ForgeKind, json!("azureDevOps"))
            .await?;
        // The override wins over the host: Azure DevOps is chosen, not GitHub.
        let azure = Stub::with(
            ForgeKind::AzureDevOps,
            true,
            Auth::Yes { account: None },
            None,
        );
        let found = world.registry(azure).resolve(&repo, None).await?;
        assert_eq!(found.kind, ForgeKind::AzureDevOps);
        Ok(())
    }

    #[tokio::test]
    async fn a_host_mapping_adds_a_self_hosted_host_for_that_repository_only() -> anyhow::Result<()>
    {
        let world = World::new().await?;
        let mapped = world.repo(Some("https://git.example.com/a/b.git")).await?;
        world
            .set(
                Some(&mapped),
                SettingKey::ForgeHostMappings,
                json!({"git.example.com": "github"}),
            )
            .await?;
        let found = world.registry(Stub::ready()).resolve(&mapped, None).await?;
        assert_eq!(found.kind, ForgeKind::GitHub);

        let unmapped = world
            .store
            .register_repository(NewRepository {
                name: "other".to_owned(),
                remote_url: Some("https://git.example.com/c/d.git".to_owned()),
                ..NewRepository::default()
            })
            .await?;
        let reason = refusal(&world.registry(Stub::ready()), &unmapped).await;
        assert_eq!(
            reason,
            "No forge is known for host git.example.com: map it in Source control settings"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_repository_without_a_remote_is_refused_not_guessed() -> anyhow::Result<()> {
        let world = World::new().await?;
        let repo = world.repo(None).await?;
        let reason = refusal(&world.registry(Stub::ready()), &repo).await;
        assert!(reason.contains("no remote URL"), "{reason}");
        Ok(())
    }

    #[tokio::test]
    async fn a_disabled_forge_is_refused_by_name() -> anyhow::Result<()> {
        let world = World::new().await?;
        let repo = world.repo(Some("https://github.com/acme/app.git")).await?;
        world
            .set(None, SettingKey::ForgeGithubEnabled, json!(false))
            .await?;
        let reason = refusal(&world.registry(Stub::ready()), &repo).await;
        assert!(
            reason
                .starts_with("GitHub is turned off for this repository in Source control settings"),
            "{reason}"
        );
        // A repository can turn it back on.
        world
            .set(Some(&repo), SettingKey::ForgeGithubEnabled, json!(true))
            .await?;
        assert!(
            world
                .registry(Stub::ready())
                .resolve(&repo, None)
                .await
                .is_ok()
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_or_signed_out_cli_is_refused_with_the_probes_reason() -> anyhow::Result<()> {
        let world = World::new().await?;
        let repo = world.repo(Some("https://github.com/acme/app.git")).await?;
        let missing = Stub::with(
            ForgeKind::GitHub,
            false,
            Auth::Unknown,
            Some("Not available: install `gh`"),
        );
        assert_eq!(
            refusal(&world.registry(missing), &repo).await,
            "Not available: install `gh`"
        );
        let signed_out = Stub::with(
            ForgeKind::GitHub,
            true,
            Auth::No,
            Some("Not authenticated: run `gh auth login`"),
        );
        assert_eq!(
            refusal(&world.registry(signed_out), &repo).await,
            "Not authenticated: run `gh auth login`"
        );
        Ok(())
    }

    #[tokio::test]
    async fn unknown_authentication_is_not_a_failure() -> anyhow::Result<()> {
        let world = World::new().await?;
        let repo = world.repo(Some("https://github.com/acme/app.git")).await?;
        let unknown = Stub::with(ForgeKind::GitHub, true, Auth::Unknown, None);
        assert!(world.registry(unknown).resolve(&repo, None).await.is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn azure_resolves_to_its_adapter_for_both_host_forms() -> anyhow::Result<()> {
        let world = World::new().await?;
        let stub = || {
            Stub::with(
                ForgeKind::AzureDevOps,
                true,
                Auth::Yes { account: None },
                None,
            )
        };
        for url in [
            "https://dev.azure.com/acme/proj/_git/app",
            "git@ssh.dev.azure.com:v3/acme/proj/app",
            "https://acme.visualstudio.com/proj/_git/app",
        ] {
            let repo = world.repo(Some(url)).await?;
            let found = world.registry(stub()).resolve(&repo, None).await?;
            assert_eq!(found.forge.kind(), ForgeKind::AzureDevOps, "{url}");
            let status = world.registry(stub()).for_status(&repo).await;
            assert_eq!(status.map(|f| f.kind()), Some(ForgeKind::AzureDevOps));
        }
        let repo = world
            .repo(Some("https://dev.azure.com/acme/proj/_git/app"))
            .await?;
        let missing = Stub::with(
            ForgeKind::AzureDevOps,
            false,
            Auth::Unknown,
            Some("Not available: install the Azure CLI (`az`)"),
        );
        assert_eq!(
            refusal(&world.registry(missing), &repo).await,
            "Not available: install the Azure CLI (`az`)"
        );
        Ok(())
    }

    #[tokio::test]
    async fn gitlab_resolves_to_its_adapter_for_a_self_hosted_host() -> anyhow::Result<()> {
        let world = World::new().await?;
        let stub = || Stub::with(ForgeKind::GitLab, true, Auth::Yes { account: None }, None);
        let repo = world.repo(Some("https://gitlab.com/acme/app.git")).await?;
        let found = world.registry(stub()).resolve(&repo, None).await?;
        assert_eq!(found.forge.kind(), ForgeKind::GitLab);

        let hosted = world
            .store
            .register_repository(NewRepository {
                name: "hosted".to_owned(),
                remote_url: Some("https://git.example.com/a/b.git".to_owned()),
                ..NewRepository::default()
            })
            .await?;
        world
            .set(
                Some(&hosted),
                SettingKey::ForgeHostMappings,
                json!({"git.example.com": "gitlab"}),
            )
            .await?;
        let found = world.registry(stub()).resolve(&hosted, None).await?;
        assert_eq!(found.forge.kind(), ForgeKind::GitLab);
        assert!(world.registry(stub()).for_status(&hosted).await.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn forgejo_resolves_to_its_adapter_for_codeberg_and_a_mapped_host() -> anyhow::Result<()>
    {
        let world = World::new().await?;
        let stub = || Stub::with(ForgeKind::Forgejo, true, Auth::Yes { account: None }, None);
        let repo = world
            .repo(Some("https://codeberg.org/acme/app.git"))
            .await?;
        let found = world.registry(stub()).resolve(&repo, None).await?;
        assert_eq!(found.forge.kind(), ForgeKind::Forgejo);

        let hosted = world
            .store
            .register_repository(NewRepository {
                name: "hosted".to_owned(),
                remote_url: Some("git@git.example.com:a/b.git".to_owned()),
                ..NewRepository::default()
            })
            .await?;
        world
            .set(
                Some(&hosted),
                SettingKey::ForgeHostMappings,
                json!({"git.example.com": "forgejo"}),
            )
            .await?;
        let found = world.registry(stub()).resolve(&hosted, None).await?;
        assert_eq!(found.forge.kind(), ForgeKind::Forgejo);
        let status = world.registry(stub()).for_status(&hosted).await;
        assert_eq!(status.map(|forge| forge.kind()), Some(ForgeKind::Forgejo));
        Ok(())
    }

    #[tokio::test]
    async fn the_plans_remote_beats_the_setting_which_beats_the_default() -> anyhow::Result<()> {
        let world = World::new().await?;
        let repo = world.repo(Some("https://github.com/acme/app.git")).await?;
        let registry = world.registry(Stub::ready());
        world
            .set(None, SettingKey::SourceControlRemote, json!("mirror"))
            .await?;
        assert_eq!(registry.resolve(&repo, None).await?.remote, "mirror");
        world
            .set(
                Some(&repo),
                SettingKey::SourceControlRemote,
                json!("upstream"),
            )
            .await?;
        assert_eq!(registry.resolve(&repo, None).await?.remote, "upstream");
        assert_eq!(registry.resolve(&repo, Some("fork")).await?.remote, "fork");
        Ok(())
    }

    #[tokio::test]
    async fn draft_and_base_come_from_the_settings() -> anyhow::Result<()> {
        let world = World::new().await?;
        let repo = world.repo(Some("https://github.com/acme/app.git")).await?;
        world
            .set(Some(&repo), SettingKey::SourceControlDraft, json!(false))
            .await?;
        world
            .set(
                Some(&repo),
                SettingKey::SourceControlBaseBranch,
                json!("develop"),
            )
            .await?;
        let found = world.registry(Stub::ready()).resolve(&repo, None).await?;
        assert!(!found.draft);
        assert_eq!(found.base.as_deref(), Some("develop"));
        Ok(())
    }

    #[tokio::test]
    async fn the_fake_override_maps_every_kind_without_probing() -> anyhow::Result<()> {
        let world = World::new().await?;
        let registry = ForgeRegistry::fake(world.store.clone(), None);
        for (url, kind) in [
            ("https://gitlab.com/a/b.git", ForgeKind::GitLab),
            ("https://dev.azure.com/o/p/_git/r", ForgeKind::AzureDevOps),
            ("https://bitbucket.org/a/b.git", ForgeKind::Bitbucket),
        ] {
            let repo = world
                .store
                .register_repository(NewRepository {
                    name: kind.to_string(),
                    remote_url: Some(url.to_owned()),
                    ..NewRepository::default()
                })
                .await?;
            let found = registry.resolve(&repo, None).await?;
            assert_eq!(found.kind, kind);
        }
        // An unknown host still fails, and so does a disabled forge.
        let unknown = world.repo(Some("https://git.example.com/a/b.git")).await?;
        assert!(
            refusal(&registry, &unknown)
                .await
                .contains("git.example.com")
        );
        Ok(())
    }

    #[tokio::test]
    async fn bitbucket_needs_a_saved_credential_but_no_cli() -> anyhow::Result<()> {
        use crate::forge::{ForgeCredential, credential_ref};
        let world = World::new().await?;
        let repo = world
            .repo(Some("https://bitbucket.org/acme/app.git"))
            .await?;
        let secrets = Arc::new(MemorySecretStore::new());
        let registry = ForgeRegistry::new(world.store.clone(), secrets.clone())
            .with_probe(Arc::new(Stub::default()));
        assert_eq!(
            refusal(&registry, &repo).await,
            "Bitbucket is not authenticated: add an API token in Source control settings"
        );
        let login = ForgeCredential {
            username: "me@example.com".to_owned(),
            token: "tok".to_owned(),
        };
        // The repository's own credential counts, and so does the host's.
        let own = credential_ref(ForgeKind::Bitbucket, "bitbucket.org", Some(repo.id));
        secrets.put(&own, &login.to_secret()?)?;
        let found = registry.resolve(&repo, None).await?;
        assert_eq!(found.forge.kind(), ForgeKind::Bitbucket);
        secrets.delete(&own)?;
        assert!(registry.resolve(&repo, None).await.is_err());
        let host = credential_ref(ForgeKind::Bitbucket, "bitbucket.org", None);
        secrets.put(&host, &login.to_secret()?)?;
        assert!(registry.resolve(&repo, None).await.is_ok());
        let status = registry.for_status(&repo).await;
        assert_eq!(status.map(|f| f.kind()), Some(ForgeKind::Bitbucket));
        Ok(())
    }
}
