//! Which tracker a repository's issues live in, and the adapter that reads them.
//!
//! `issues.tracker` decides: unset follows the repository's forge (its `forge.kind`, else its
//! remote's host, through the forge registry), and a tracker kind forces one. Linear needs
//! `issues.linear.team` too; each needs its login (a forge's CLI, or a saved API key).

use std::path::Path;
use std::sync::Arc;

use ot_agents::secrets::SecretStore;
use ot_loop::ForgeRegistry;
use ot_store::Store;
use ot_store::domain::{
    ForgeKind, IssueTrackerKind, Repository, SettingKey, clone_url_host, remote_project_path,
};

use crate::forge::{AzureTracker, ForgejoTracker, GhTracker, GlabTracker};
use crate::jira::JiraTracker;
use crate::linear::{LINEAR_API_URL, LinearTracker};
use crate::{FakeTracker, IssueError, IssueTracker, PullRequestForge, PullRequestScope};

/// Chooses and builds the tracker for a repository.
#[derive(Debug)]
pub struct TrackerRegistry {
    store: Store,
    secrets: Arc<dyn SecretStore>,
    forges: Arc<ForgeRegistry>,
    /// The test override: every repository's issues are this fake's.
    fake: Option<Arc<FakeTracker>>,
    linear_endpoint: String,
    /// Where Jira is asked instead of the bound site (tests point it at a local server).
    jira_base_url: Option<String>,
}

/// A trimmed, non-empty string setting.
fn text_setting(value: &serde_json::Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

impl TrackerRegistry {
    /// The real registry, asking `forges` which forge a repository is on.
    #[must_use]
    pub fn new(store: Store, secrets: Arc<dyn SecretStore>, forges: Arc<ForgeRegistry>) -> Self {
        Self {
            store,
            secrets,
            forges,
            fake: None,
            linear_endpoint: LINEAR_API_URL.to_owned(),
            jira_base_url: None,
        }
    }

    /// Every repository's issues are `fake`'s, whatever its settings say. For tests and local
    /// checks.
    #[must_use]
    pub fn fake(
        store: Store,
        secrets: Arc<dyn SecretStore>,
        forges: Arc<ForgeRegistry>,
        fake: Arc<FakeTracker>,
    ) -> Self {
        Self {
            fake: Some(fake),
            ..Self::new(store, secrets, forges)
        }
    }

    /// Talk to Linear at `endpoint` (tests point it at a local server).
    #[must_use]
    pub fn with_linear_endpoint(mut self, endpoint: &str) -> Self {
        endpoint.clone_into(&mut self.linear_endpoint);
        self
    }

    /// Talk to Jira at `base_url` whatever site is bound (tests point it at a local server).
    #[must_use]
    pub fn with_jira_base_url(mut self, base_url: &str) -> Self {
        self.jira_base_url = Some(base_url.to_owned());
        self
    }

    /// The fake every repository maps to, when this registry is the test override.
    #[must_use]
    pub fn fake_tracker(&self) -> Option<&Arc<FakeTracker>> {
        self.fake.as_ref()
    }

    /// The tracker for `owner/name` on github.com, with no registered repository behind it: where
    /// apex's own feedback is filed. The test override's fake answers instead when set.
    #[must_use]
    pub fn github_tracker_for(&self, repo: &str) -> Arc<dyn IssueTracker> {
        match &self.fake {
            Some(fake) => fake.clone(),
            None => Arc::new(GhTracker::new(std::env::temp_dir(), None).with_repo(repo)),
        }
    }

    /// The secret store tracker logins are kept in.
    #[must_use]
    pub fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }

    /// The tracker `repository`'s issues live in: its `issues.tracker`, else its forge's.
    ///
    /// # Errors
    /// The setting cannot be read, the forge cannot be told (no remote, an unmapped host), or
    /// the forge has no tracker apex reads (Bitbucket).
    pub async fn kind_of(&self, repository: &Repository) -> Result<IssueTrackerKind, IssueError> {
        if let Some(fake) = &self.fake {
            return Ok(fake.kind());
        }
        let chosen = self
            .store
            .resolve_setting(SettingKey::IssuesTracker, Some(repository.id))
            .await
            .map_err(|err| IssueError::Failed(format!("could not read issues.tracker: {err}")))?
            .value;
        if let Some(text) = text_setting(&chosen) {
            return text.parse().map_err(|_| {
                IssueError::Unavailable(format!(
                    "The issue tracker {text:?} is not one apex knows: fix it in Issues settings"
                ))
            });
        }
        let forge = self
            .forges
            .kind_of(repository)
            .await
            .map_err(|err| IssueError::Unavailable(err.0))?;
        IssueTrackerKind::for_forge(forge).ok_or_else(|| {
            IssueError::Unavailable(format!(
                "{} has no issue tracker apex reads: bind Linear or Jira to this repository in \
                 Issues settings",
                forge.display_name()
            ))
        })
    }

    /// Which tracker, and which team, project or remote of it, `repository`'s issues live in, as text: what was
    /// read for one identity is not another's. It names no login.
    ///
    /// # Errors
    /// As [`Self::kind_of`], or a setting that cannot be read.
    pub async fn identity(&self, repository: &Repository) -> Result<String, IssueError> {
        let kind = self.kind_of(repository).await?;
        let part = async |key| {
            self.text(key, repository)
                .await
                .map(Option::unwrap_or_default)
        };
        let place = match kind {
            _ if self.fake.is_some() => String::new(),
            IssueTrackerKind::Linear => part(SettingKey::IssuesLinearTeam).await?,
            IssueTrackerKind::Jira => format!(
                "{} {}",
                part(SettingKey::IssuesJiraSite).await?,
                part(SettingKey::IssuesJiraProject).await?
            ),
            IssueTrackerKind::GitHub
            | IssueTrackerKind::GitLab
            | IssueTrackerKind::AzureDevOps
            | IssueTrackerKind::Forgejo => {
                let remote = repository.remote_url.as_deref();
                format!(
                    "{} {}",
                    remote.and_then(clone_url_host).unwrap_or_default(),
                    remote.and_then(remote_project_path).unwrap_or_default()
                )
            }
        };
        Ok(format!("{} {place}", kind.as_str()))
    }

    /// Whether `kind`'s adapter for `repository` has to run in a checkout. GitHub and GitLab name
    /// the repository from its remote (`--repo`, the project path), so they need none; Azure and
    /// Forgejo read the checkout, and so does a GitHub or GitLab repository with no usable remote.
    /// Linear and Jira never do.
    #[must_use]
    pub fn needs_checkout(kind: IssueTrackerKind, repository: &Repository) -> bool {
        let has_project = repository
            .remote_url
            .as_deref()
            .and_then(remote_project_path)
            .is_some();
        match kind {
            IssueTrackerKind::GitHub | IssueTrackerKind::GitLab => !has_project,
            IssueTrackerKind::AzureDevOps | IssueTrackerKind::Forgejo => true,
            IssueTrackerKind::Linear | IssueTrackerKind::Jira => false,
        }
    }

    /// Whether `repository`'s pull requests are listed from a checkout ([`Self::needs_checkout`],
    /// for the forge rather than the tracker: they are the forge's whatever its issues are in).
    ///
    /// # Errors
    /// As [`Self::pull_requests`].
    pub async fn pull_requests_need_checkout(
        &self,
        repository: &Repository,
    ) -> Result<bool, IssueError> {
        if self.fake.is_some() {
            return Ok(false);
        }
        let kind = self.forge_tracker_kind(repository).await?;
        Ok(Self::needs_checkout(kind, repository))
    }

    async fn forge_tracker_kind(
        &self,
        repository: &Repository,
    ) -> Result<IssueTrackerKind, IssueError> {
        let forge: ForgeKind = self
            .forges
            .kind_of(repository)
            .await
            .map_err(|err| IssueError::Unavailable(err.0))?;
        IssueTrackerKind::for_forge(forge).ok_or_else(|| {
            IssueError::Unavailable(format!(
                "{} pull requests cannot be listed yet, only those on GitHub, GitLab, Azure \
                 DevOps and Forgejo or Gitea",
                forge.display_name()
            ))
        })
    }

    /// Where `repository`'s pull requests are, so those of one host can be asked for together
    /// ([`PullRequestScope::searches_many`]). `None` for a repository whose remote names no
    /// project: it is listed on its own.
    ///
    /// # Errors
    /// As [`Self::pull_requests`].
    pub async fn pull_request_scope(
        &self,
        repository: &Repository,
    ) -> Result<Option<PullRequestScope>, IssueError> {
        let kind = match &self.fake {
            Some(fake) => fake.kind(),
            None => self.forge_tracker_kind(repository).await?,
        };
        let remote = repository.remote_url.as_deref();
        Ok(kind
            .forge()
            .zip(remote.and_then(clone_url_host))
            .zip(remote.and_then(remote_project_path))
            .map(|((forge, host), repository)| PullRequestScope {
                forge,
                host: host.to_lowercase(),
                repository,
            }))
    }

    /// The listing of `repository`'s pull requests, from its forge whatever `issues.tracker`
    /// says.
    ///
    /// # Errors
    /// The forge cannot be told or is one apex lists nothing from (Bitbucket), or what its CLI
    /// needs is missing (a remote, a checkout).
    pub async fn pull_requests(
        &self,
        repository: &Repository,
        checkout: Option<&Path>,
    ) -> Result<Arc<dyn PullRequestForge>, IssueError> {
        if let Some(fake) = &self.fake {
            return Ok(Arc::clone(fake) as Arc<dyn PullRequestForge>);
        }
        let kind = self.forge_tracker_kind(repository).await?;
        let remote = repository.remote_url.as_deref();
        let host = remote.and_then(clone_url_host);
        let project = remote.and_then(remote_project_path);
        let unreadable = || {
            IssueError::Unavailable(format!(
                "Repository {} has no {} remote: add one with `git remote add origin <url>`",
                repository.name,
                kind.display_name()
            ))
        };
        let dir = match checkout {
            Some(checkout) => checkout.to_path_buf(),
            None if Self::needs_checkout(kind, repository) => {
                return Err(IssueError::Unavailable(format!(
                    "{} has no checkout on this Mac, and {} needs one",
                    repository.name,
                    kind.display_name()
                )));
            }
            None => std::env::temp_dir(),
        };
        Ok(match kind {
            IssueTrackerKind::GitHub => {
                let tracker = GhTracker::new(dir, host.as_deref());
                Arc::new(match project.as_deref() {
                    Some(project) => tracker.with_repo(project),
                    None => tracker,
                })
            }
            IssueTrackerKind::GitLab => {
                let tracker = GlabTracker::new(dir, host.as_deref());
                Arc::new(match project.as_deref() {
                    Some(project) => tracker.with_project(project),
                    None => tracker,
                })
            }
            IssueTrackerKind::AzureDevOps => Arc::new(
                remote
                    .and_then(|remote| AzureTracker::for_remote(dir, remote))
                    .ok_or_else(unreadable)?,
            ),
            IssueTrackerKind::Forgejo => Arc::new(
                remote
                    .and_then(|remote| ForgejoTracker::for_remote(dir, remote))
                    .ok_or_else(unreadable)?,
            ),
            IssueTrackerKind::Linear | IssueTrackerKind::Jira => return Err(unreadable()),
        })
    }

    /// The adapter for `repository`'s issues. `checkout` (the repository's primary checkout) is
    /// where a forge's CLI runs; see [`Self::needs_checkout`] for who needs one.
    ///
    /// # Errors
    /// As [`Self::kind_of`], or a binding that is missing (no Linear team, no remote for a
    /// forge that needs one, no checkout for a CLI that reads one).
    pub async fn resolve(
        &self,
        repository: &Repository,
        checkout: Option<&Path>,
    ) -> Result<Arc<dyn IssueTracker>, IssueError> {
        if let Some(fake) = &self.fake {
            return Ok(Arc::clone(fake) as Arc<dyn IssueTracker>);
        }
        let kind = self.kind_of(repository).await?;
        let remote = repository.remote_url.as_deref();
        let host = remote.and_then(clone_url_host);
        let no_remote = || {
            IssueError::Unavailable(format!(
                "Repository {} has no remote {} can be read from: add a remote, or bind another \
                 tracker in Issues settings",
                repository.name,
                kind.display_name()
            ))
        };
        let project = remote.and_then(remote_project_path);
        let no_checkout = || {
            IssueError::Unavailable(format!(
                "{} has no checkout on this Mac, and {} needs one to find the repository",
                repository.name,
                kind.display_name()
            ))
        };
        // Where a CLI that names its repository runs: anywhere will do.
        let dir = match checkout {
            Some(checkout) => checkout.to_path_buf(),
            None if Self::needs_checkout(kind, repository) => return Err(no_checkout()),
            None => std::env::temp_dir(),
        };
        Ok(match kind {
            IssueTrackerKind::GitHub => {
                let tracker = GhTracker::new(dir, host.as_deref());
                Arc::new(match project.as_deref() {
                    Some(project) => tracker.with_repo(project),
                    None => tracker,
                })
            }
            IssueTrackerKind::GitLab => {
                let tracker = GlabTracker::new(dir, host.as_deref());
                Arc::new(match project.as_deref() {
                    Some(project) => tracker.with_project(project),
                    None => tracker,
                })
            }
            IssueTrackerKind::AzureDevOps => Arc::new(
                AzureTracker::for_remote(dir, remote.ok_or_else(no_remote)?)
                    .ok_or_else(no_remote)?,
            ),
            IssueTrackerKind::Forgejo => Arc::new(
                ForgejoTracker::for_remote(dir, remote.ok_or_else(no_remote)?)
                    .ok_or_else(no_remote)?,
            ),
            IssueTrackerKind::Linear => {
                let team = self
                    .text(SettingKey::IssuesLinearTeam, repository)
                    .await?
                    .ok_or_else(|| {
                        IssueError::Unavailable(format!(
                            "Choose the Linear team for {} in Issues settings",
                            repository.name
                        ))
                    })?;
                Arc::new(
                    LinearTracker::new(Arc::clone(&self.secrets), Some(repository.id), &team)
                        .with_endpoint(&self.linear_endpoint),
                )
            }
            IssueTrackerKind::Jira => {
                let site = self.text(SettingKey::IssuesJiraSite, repository).await?;
                let project = self.text(SettingKey::IssuesJiraProject, repository).await?;
                let (Some(site), Some(project)) = (site, project) else {
                    return Err(IssueError::Unavailable(format!(
                        "Choose the Jira site and project for {} in Issues settings",
                        repository.name
                    )));
                };
                let mut jira = JiraTracker::new(
                    Arc::clone(&self.secrets),
                    Some(repository.id),
                    &site,
                    &project,
                );
                if let Some(base) = &self.jira_base_url {
                    jira = jira.with_base_url(base);
                }
                Arc::new(jira)
            }
        })
    }

    /// A Jira adapter for `site`, signed in with the saved login (`repository`'s own, else the
    /// site's), for work about the account rather than a project: listing the projects to bind.
    #[must_use]
    pub fn jira_account(
        &self,
        site: &str,
        repository: Option<ot_store::domain::RepositoryId>,
    ) -> JiraTracker {
        let jira = JiraTracker::new(Arc::clone(&self.secrets), repository, site, "");
        match &self.jira_base_url {
            Some(base) => jira.with_base_url(base),
            None => jira,
        }
    }

    /// A string setting for `repository`, trimmed; `None` when unset or blank.
    async fn text(
        &self,
        key: SettingKey,
        repository: &Repository,
    ) -> Result<Option<String>, IssueError> {
        let value = self
            .store
            .resolve_setting(key, Some(repository.id))
            .await
            .map_err(|err| IssueError::Failed(format!("could not read {}: {err}", key.as_str())))?
            .value;
        Ok(text_setting(&value))
    }

    /// A Linear adapter signed in with the saved key (`repository`'s own, else the account's),
    /// for work that is about the account rather than a team: listing the teams to bind.
    #[must_use]
    pub fn linear_account(
        &self,
        repository: Option<ot_store::domain::RepositoryId>,
    ) -> LinearTracker {
        LinearTracker::new(Arc::clone(&self.secrets), repository, "")
            .with_endpoint(&self.linear_endpoint)
    }
}

#[cfg(test)]
mod tests {
    use ot_agents::secrets::MemorySecretStore;
    use ot_store::domain::{NewRepository, SettingsScope};
    use serde_json::json;

    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        store: Store,
    }

    impl Fixture {
        async fn new() -> anyhow::Result<Self> {
            let dir = tempfile::tempdir()?;
            let store = Store::open(&dir.path().join("ot.db")).await?;
            Ok(Self { _dir: dir, store })
        }

        async fn repo(&self, remote_url: Option<&str>) -> anyhow::Result<Repository> {
            Ok(self
                .store
                .register_repository(NewRepository {
                    name: remote_url.unwrap_or("local").to_owned(),
                    remote_url: remote_url.map(str::to_owned),
                    ..NewRepository::default()
                })
                .await?)
        }

        fn registry(&self) -> TrackerRegistry {
            let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
            let forges = Arc::new(ForgeRegistry::new(self.store.clone(), Arc::clone(&secrets)));
            TrackerRegistry::new(self.store.clone(), secrets, forges)
        }

        async fn set(
            &self,
            repo: &Repository,
            key: SettingKey,
            value: serde_json::Value,
        ) -> anyhow::Result<()> {
            self.store
                .set_setting(SettingsScope::Repository(repo.id), key, &value)
                .await?;
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_scope_names_the_host_and_the_repository() -> anyhow::Result<()> {
        let fx = Fixture::new().await?;
        let registry = fx.registry();
        let github = fx.repo(Some("git@github.com:acme/app.git")).await?;
        let gitlab = fx.repo(Some("https://gitlab.com/acme/sub/app.git")).await?;
        for (repository, forge, host, path) in [
            (&github, ForgeKind::GitHub, "github.com", "acme/app"),
            (&gitlab, ForgeKind::GitLab, "gitlab.com", "acme/sub/app"),
        ] {
            let scope = registry.pull_request_scope(repository).await?;
            assert_eq!(
                scope,
                Some(PullRequestScope {
                    forge,
                    host: host.to_owned(),
                    repository: path.to_owned(),
                })
            );
            assert_eq!(
                scope.is_some_and(|scope| scope.searches_many()),
                forge == ForgeKind::GitHub
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_repository_follows_its_forge() -> anyhow::Result<()> {
        let fx = Fixture::new().await?;
        let registry = fx.registry();
        for (remote, want) in [
            ("git@github.com:acme/app.git", IssueTrackerKind::GitHub),
            ("https://gitlab.com/acme/app.git", IssueTrackerKind::GitLab),
            (
                "https://codeberg.org/acme/app.git",
                IssueTrackerKind::Forgejo,
            ),
            (
                "https://dev.azure.com/acme/proj/_git/app",
                IssueTrackerKind::AzureDevOps,
            ),
        ] {
            let repo = fx.repo(Some(remote)).await?;
            assert_eq!(registry.kind_of(&repo).await?, want, "{remote}");
            let tracker = registry.resolve(&repo, Some(Path::new("/tmp"))).await?;
            assert_eq!(tracker.kind(), want);
        }
        Ok(())
    }

    #[tokio::test]
    async fn github_and_gitlab_need_no_checkout_but_azure_and_forgejo_do() -> anyhow::Result<()> {
        let fx = Fixture::new().await?;
        let registry = fx.registry();
        for (remote, needs) in [
            ("git@github.com:acme/app.git", false),
            ("https://gitlab.com/acme/sub/app.git", false),
            ("https://codeberg.org/acme/app.git", true),
            ("https://dev.azure.com/acme/proj/_git/app", true),
        ] {
            let repo = fx.repo(Some(remote)).await?;
            let kind = registry.kind_of(&repo).await?;
            assert_eq!(
                TrackerRegistry::needs_checkout(kind, &repo),
                needs,
                "{remote}"
            );
            let resolved = registry.resolve(&repo, None).await;
            assert_eq!(resolved.is_err(), needs, "{remote}");
            if needs {
                assert!(matches!(
                    resolved,
                    Err(IssueError::Unavailable(why)) if why.contains("no checkout")
                ));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn bitbucket_and_no_remote_say_what_to_do() -> anyhow::Result<()> {
        let fx = Fixture::new().await?;
        let registry = fx.registry();
        let bitbucket = fx.repo(Some("git@bitbucket.org:acme/app.git")).await?;
        assert!(matches!(
            registry.kind_of(&bitbucket).await,
            Err(IssueError::Unavailable(why)) if why.contains("bind Linear or Jira")
        ));
        // Whatever its issues are in, its pull requests are Bitbucket's.
        fx.set(&bitbucket, SettingKey::IssuesTracker, json!("linear"))
            .await?;
        let refused = registry.pull_requests(&bitbucket, None).await.err();
        assert_eq!(
            refused.map(|err| err.to_string()).as_deref(),
            Some(
                "Bitbucket pull requests cannot be listed yet, only those on GitHub, GitLab, Azure \
                 DevOps and Forgejo or Gitea"
            )
        );
        let local = fx.repo(None).await?;
        assert!(matches!(
            registry.kind_of(&local).await,
            Err(IssueError::Unavailable(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn linear_needs_a_team() -> anyhow::Result<()> {
        let fx = Fixture::new().await?;
        let registry = fx.registry();
        let repo = fx.repo(Some("git@bitbucket.org:acme/app.git")).await?;
        fx.set(&repo, SettingKey::IssuesTracker, json!("linear"))
            .await?;
        assert_eq!(registry.kind_of(&repo).await?, IssueTrackerKind::Linear);
        assert!(matches!(
            registry.resolve(&repo, Some(Path::new("/tmp"))).await,
            Err(IssueError::Unavailable(why)) if why.contains("Linear team")
        ));
        fx.set(&repo, SettingKey::IssuesLinearTeam, json!("ENG"))
            .await?;
        let tracker = registry.resolve(&repo, Some(Path::new("/tmp"))).await?;
        assert_eq!(tracker.kind(), IssueTrackerKind::Linear);
        Ok(())
    }

    #[tokio::test]
    async fn jira_needs_a_site_and_a_project() -> anyhow::Result<()> {
        let fx = Fixture::new().await?;
        let registry = fx.registry();
        let repo = fx.repo(Some("git@github.com:acme/app.git")).await?;
        fx.set(&repo, SettingKey::IssuesTracker, json!("jira"))
            .await?;
        fx.set(
            &repo,
            SettingKey::IssuesJiraSite,
            json!("acme.atlassian.net"),
        )
        .await?;
        assert!(matches!(
            registry.resolve(&repo, Some(Path::new("/tmp"))).await,
            Err(IssueError::Unavailable(why)) if why.contains("Jira site and project")
        ));
        fx.set(&repo, SettingKey::IssuesJiraProject, json!("OPS"))
            .await?;
        let tracker = registry.resolve(&repo, Some(Path::new("/tmp"))).await?;
        assert_eq!(tracker.kind(), IssueTrackerKind::Jira);
        Ok(())
    }

    #[tokio::test]
    async fn the_fake_serves_every_repository() -> anyhow::Result<()> {
        let fx = Fixture::new().await?;
        let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
        let forges = Arc::new(ForgeRegistry::new(fx.store.clone(), Arc::clone(&secrets)));
        let fake = Arc::new(FakeTracker::new(IssueTrackerKind::GitHub));
        let registry = TrackerRegistry::fake(fx.store.clone(), secrets, forges, Arc::clone(&fake));
        let repo = fx.repo(None).await?;
        assert_eq!(
            registry
                .resolve(&repo, Some(Path::new("/tmp")))
                .await?
                .kind(),
            IssueTrackerKind::GitHub
        );
        assert!(registry.fake_tracker().is_some());
        Ok(())
    }
}
