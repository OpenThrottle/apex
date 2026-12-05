//! Issue trackers (OT plan 01a2344c): `issues.status`, tracker logins (`issues.setCredential`,
//! `issues.clearCredential`, kept in the secret store, never in the database) and Linear's team
//! list for binding one to a repository.

use std::path::Path;

use ot_agents::SecretError;
use ot_api::domain::{
    ChatId, ChatIssueLink, Issue, IssueComment, IssueFilter, IssueSummary, IssueTrackerKind,
    IssueTransition, JiraProject, LinearTeam, NewIssue, RepositoryId, SettingKey, SettingsScope,
    issue_key_from_url, jira_site_host, mask_secret,
};
use ot_api::{
    ApiError, IssueCredentialStatus, IssueCredentialUpdate, IssueList, IssuesStatus, Resolved,
    RpcResult,
};
use ot_issues::{IssueError, TrackerCredential, credential_ref, read_exact_credential};
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::rpc::store_error;

fn invalid<T>(why: impl Into<String>) -> RpcResult<T> {
    Err(ApiError::Invalid(why.into()).into())
}

fn secret_error(err: SecretError) -> jsonrpsee::types::ErrorObjectOwned {
    crate::mcp::secret_error(err)
}

/// A tracker's refusal as the API reports it: a missing issue is `NOT_FOUND`, anything else the
/// caller can act on is `INVALID` with the tracker's reason.
pub(crate) fn issue_error(err: IssueError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        IssueError::NotFound(key) => ApiError::NotFound(format!("issue {key}")).into(),
        IssueError::Cancelled => ApiError::Internal("cancelled".to_owned()).into(),
        IssueError::Unavailable(why) | IssueError::Invalid(why) | IssueError::Failed(why) => {
            ApiError::Invalid(why).into()
        }
    }
}

impl Service {
    /// The secret store a tracker login lives in.
    fn tracker_secrets(&self) -> &dyn ot_agents::secrets::SecretStore {
        self.issues.secrets().as_ref()
    }

    async fn ensure_repository(&self, repository_id: Option<RepositoryId>) -> RpcResult<()> {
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
        Ok(())
    }

    /// The site a login is filed under: Jira's normalized site, nothing for Linear; a forge's
    /// tracker takes no login.
    fn credential_site(kind: IssueTrackerKind, site: Option<&str>) -> RpcResult<String> {
        match kind {
            IssueTrackerKind::Linear => Ok(String::new()),
            IssueTrackerKind::Jira => site.and_then(jira_site_host).map_or_else(
                || invalid("a Jira login needs its site (acme.atlassian.net)"),
                Ok,
            ),
            other => invalid(format!(
                "{} does not take a saved login: it signs in through its CLI",
                other.display_name()
            )),
        }
    }

    /// Whether a login is saved under exactly this scope's ref, masked.
    fn credential_status(
        &self,
        kind: IssueTrackerKind,
        site: &str,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<IssueCredentialStatus> {
        let saved = read_exact_credential(self.tracker_secrets(), kind, site, repository_id)
            .map_err(secret_error)?;
        Ok(IssueCredentialStatus {
            kind,
            site: (!site.is_empty()).then(|| site.to_owned()),
            repository_id,
            is_set: saved.is_some(),
            username: saved
                .as_ref()
                .map(|login| login.username.clone())
                .filter(|name| !name.is_empty()),
            hint: saved.map(|login| mask_secret(&login.token)),
        })
    }

    pub(crate) async fn issues_status(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<IssuesStatus> {
        self.ensure_repository(repository_id).await?;
        let scope = repository_id.map_or(SettingsScope::Global, SettingsScope::Repository);
        let tracker = self
            .store
            .resolve_setting(SettingKey::IssuesTracker, repository_id)
            .await
            .map_err(store_error)?;
        let linear_team = self
            .store
            .resolve_setting(SettingKey::IssuesLinearTeam, repository_id)
            .await
            .map_err(store_error)?;
        let jira_site = self
            .store
            .resolve_setting(SettingKey::IssuesJiraSite, repository_id)
            .await
            .map_err(store_error)?;
        let jira_project = self
            .store
            .resolve_setting(SettingKey::IssuesJiraProject, repository_id)
            .await
            .map_err(store_error)?;
        let site = jira_site.value.as_str().and_then(jira_site_host);
        let (mut resolved_kind, mut reason) = (None, None);
        if let Some(id) = repository_id
            && let Some(repository) = self.store.get_repository(id).await.map_err(store_error)?
        {
            match self.issues.resolve(&repository, Some(Path::new("."))).await {
                Ok(found) => {
                    let kind = found.kind();
                    resolved_kind = Some(kind);
                    let login_site = match kind {
                        IssueTrackerKind::Linear => Some(""),
                        IssueTrackerKind::Jira => site.as_deref(),
                        _ => None,
                    };
                    if let Some(login_site) = login_site
                        && ot_issues::read_credential(
                            self.tracker_secrets(),
                            kind,
                            login_site,
                            Some(id),
                        )
                        .map_err(secret_error)?
                        .is_none()
                    {
                        reason = Some(if kind == IssueTrackerKind::Jira {
                            "Jira is not connected: add your email and API token in Issues \
                             settings"
                                .to_owned()
                        } else {
                            "Linear is not connected: add an API key in Issues settings".to_owned()
                        });
                    }
                }
                Err(err) => {
                    resolved_kind = self.issues.kind_of(&repository).await.ok();
                    reason = Some(err.to_string());
                }
            }
        }
        Ok(IssuesStatus {
            scope,
            tracker: Resolved {
                value: tracker.value.as_str().and_then(|text| text.parse().ok()),
                source: tracker.source,
            },
            resolved_kind,
            reason,
            linear_team: Resolved {
                value: linear_team.value.as_str().map(str::to_owned),
                source: linear_team.source,
            },
            linear_credential: self.credential_status(
                IssueTrackerKind::Linear,
                "",
                repository_id,
            )?,
            jira_site: Resolved {
                value: jira_site.value.as_str().map(str::to_owned),
                source: jira_site.source,
            },
            jira_project: Resolved {
                value: jira_project.value.as_str().map(str::to_owned),
                source: jira_project.source,
            },
            jira_credential: site
                .as_deref()
                .map(|site| self.credential_status(IssueTrackerKind::Jira, site, repository_id))
                .transpose()?,
        })
    }

    pub(crate) async fn issues_set_credential(
        &self,
        update: IssueCredentialUpdate,
    ) -> RpcResult<IssueCredentialStatus> {
        self.local_only("save a tracker login")?;
        let IssueCredentialUpdate {
            kind,
            site,
            repository_id,
            username,
            secret,
        } = update;
        let site = Self::credential_site(kind, site.as_deref())?;
        self.ensure_repository(repository_id).await?;
        let token = secret.trim().to_owned();
        if token.is_empty() {
            return invalid(format!(
                "a {} login needs an API token",
                kind.display_name()
            ));
        }
        let username = username
            .map(|name| name.trim().to_owned())
            .unwrap_or_default();
        if kind == IssueTrackerKind::Jira && username.is_empty() {
            return invalid("a Jira login needs the email its API token belongs to");
        }
        let Some(reference) = credential_ref(kind, &site, repository_id) else {
            return invalid(format!("{} takes no saved login", kind.display_name()));
        };
        let login = TrackerCredential { username, token };
        self.tracker_secrets()
            .put(&reference, &login.to_secret().map_err(secret_error)?)
            .map_err(secret_error)?;
        self.credential_status(kind, &site, repository_id)
    }

    pub(crate) async fn issues_clear_credential(
        &self,
        kind: IssueTrackerKind,
        site: Option<String>,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<IssueCredentialStatus> {
        self.local_only("clear a tracker login")?;
        let site = Self::credential_site(kind, site.as_deref())?;
        self.ensure_repository(repository_id).await?;
        if let Some(reference) = credential_ref(kind, &site, repository_id) {
            self.tracker_secrets()
                .delete(&reference)
                .map_err(secret_error)?;
        }
        self.credential_status(kind, &site, repository_id)
    }

    /// The tracker `repository_id`'s issues live in. GitHub and GitLab name the repository from
    /// its remote, and Linear and Jira need no folder at all, so a repository with no checkout on
    /// this Mac (or a broken one) still lists its issues; Azure, Forgejo and a repository with no
    /// remote run their CLI in the primary checkout, which must be usable.
    async fn tracker_for(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<std::sync::Arc<dyn ot_issues::IssueTracker>> {
        let Some(repository) = self
            .store
            .get_repository(repository_id)
            .await
            .map_err(store_error)?
        else {
            return Err(ApiError::NotFound(format!("repository {repository_id}")).into());
        };
        let needs_checkout = self.issues.fake_tracker().is_none() && {
            let kind = self
                .issues
                .kind_of(&repository)
                .await
                .map_err(issue_error)?;
            ot_issues::TrackerRegistry::needs_checkout(kind, &repository)
        };
        let dir = if needs_checkout {
            Some(Path::new(&self.primary_checkout(&repository).await?.path).to_path_buf())
        } else {
            None
        };
        self.issues
            .resolve(&repository, dir.as_deref())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_list(
        &self,
        repository_id: RepositoryId,
        filter: Option<IssueFilter>,
    ) -> RpcResult<IssueList> {
        let tracker = self.tracker_for(repository_id).await?;
        let filter = filter.unwrap_or_default();
        let issues = tracker
            .list(&filter, &CancellationToken::new())
            .await
            .map_err(issue_error)?;
        Ok(IssueList {
            tracker: tracker.kind(),
            issues,
        })
    }

    pub(crate) async fn issues_get(
        &self,
        repository_id: RepositoryId,
        key: &str,
    ) -> RpcResult<Issue> {
        self.tracker_for(repository_id)
            .await?
            .get(key, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_comment(
        &self,
        repository_id: RepositoryId,
        key: &str,
        body: &str,
    ) -> RpcResult<IssueComment> {
        self.tracker_for(repository_id)
            .await?
            .comment(key, body, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_transitions(
        &self,
        repository_id: RepositoryId,
        key: &str,
    ) -> RpcResult<Vec<IssueTransition>> {
        self.tracker_for(repository_id)
            .await?
            .transitions(key, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_transition(
        &self,
        repository_id: RepositoryId,
        key: &str,
        transition: &str,
    ) -> RpcResult<IssueSummary> {
        self.tracker_for(repository_id)
            .await?
            .transition(key, transition, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_create(
        &self,
        repository_id: RepositoryId,
        issue: &NewIssue,
    ) -> RpcResult<IssueSummary> {
        self.tracker_for(repository_id)
            .await?
            .create(issue, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    /// An issue read for a turn's context: the tracker's refusal as the reason a person reads.
    pub(crate) async fn read_issue_for_context(
        &self,
        repository_id: RepositoryId,
        key: &str,
    ) -> Result<Issue, String> {
        self.issues_get(repository_id, key)
            .await
            .map_err(|err| err.message().to_owned())
    }

    /// The repository a chat's issues are read from: the one behind its first target.
    async fn chat_repository(&self, chat_id: ChatId) -> RpcResult<RepositoryId> {
        let chat = self.require_chat(chat_id).await?;
        let Some(first) = chat.targets.first() else {
            return invalid(
                "this chat has no working folder, so it has no repository to read issues from; \
                 pick a folder first",
            );
        };
        let checkout = self
            .store
            .get_checkout(*first)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::Invalid(format!("the chat's checkout {first} is gone")))?;
        Ok(checkout.repository_id)
    }

    pub(crate) async fn chat_link_issue(
        &self,
        chat_id: ChatId,
        reference: &str,
    ) -> RpcResult<Vec<ChatIssueLink>> {
        let reference = reference.trim();
        if reference.is_empty() {
            return invalid("name an issue: its key (42, #42, ENG-42) or its URL");
        }
        let key = match issue_key_from_url(reference) {
            Some(key) => key,
            None if reference.contains("://") => {
                return invalid(format!("{reference} is not an issue's URL"));
            }
            None => reference.to_owned(),
        };
        let repository_id = self.chat_repository(chat_id).await?;
        let issue = self.issues_get(repository_id, &key).await?;
        self.store
            .link_chat_issue(chat_id, repository_id, &issue.summary)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn chat_unlink_issue(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        key: &str,
    ) -> RpcResult<Vec<ChatIssueLink>> {
        self.require_chat(chat_id).await?;
        self.store
            .unlink_chat_issue(chat_id, repository_id, key)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn chat_issue_links(&self, chat_id: ChatId) -> RpcResult<Vec<ChatIssueLink>> {
        self.require_chat(chat_id).await?;
        self.store
            .chat_issue_links(chat_id)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn issues_jira_projects(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<Vec<JiraProject>> {
        self.ensure_repository(repository_id).await?;
        let site = self
            .store
            .resolve_setting(SettingKey::IssuesJiraSite, repository_id)
            .await
            .map_err(store_error)?
            .value;
        let Some(site) = site.as_str().and_then(jira_site_host) else {
            return invalid("Set the Jira site in Issues settings first");
        };
        self.issues
            .jira_account(&site, repository_id)
            .projects(&CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_linear_teams(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<Vec<LinearTeam>> {
        self.ensure_repository(repository_id).await?;
        self.issues
            .linear_account(repository_id)
            .teams(&CancellationToken::new())
            .await
            .map_err(issue_error)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use jsonrpsee::RpcModule;
    use jsonrpsee::core::params::ObjectParams;
    use ot_agents::secrets::{MemorySecretStore, SecretStore};
    use ot_api::OtApiServer as _;
    use serde_json::{Value, json};

    use crate::{Config, Service};
    use ot_api::domain::jira_site_host;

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

    async fn open(dir: &std::path::Path) -> anyhow::Result<(Service, Arc<MemorySecretStore>)> {
        let secrets = Arc::new(MemorySecretStore::new());
        let config = Config {
            model_dir: dir.join("no-model"),
            secrets: Some(Arc::clone(&secrets) as Arc<dyn SecretStore>),
            ..Config::default()
        };
        Ok((Service::open(&dir.join("otd.db"), config).await?, secrets))
    }

    #[tokio::test]
    async fn status_follows_the_forge_until_a_tracker_is_bound() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (service, _) = open(dir.path()).await?;
        let module = service.into_rpc();
        let repo = call(
            &module,
            "repository.register",
            json!({ "repository": { "name": "app", "remoteUrl": "git@github.com:acme/app.git" } }),
        )
        .await?;
        let id = repo["id"].clone();

        let global = call(&module, "issues.status", json!({})).await?;
        assert_eq!(
            global["tracker"],
            json!({ "value": null, "source": "default" })
        );
        assert_eq!(global["resolvedKind"], Value::Null);
        assert_eq!(global["linearCredential"]["isSet"], json!(false));

        let status = call(&module, "issues.status", json!({ "repositoryId": id })).await?;
        assert_eq!(status["resolvedKind"], json!("github"));
        assert_eq!(status["reason"], Value::Null);

        call(
            &module,
            "settings.set",
            json!({ "scope": { "kind": "repository", "id": id }, "key": "issues.tracker",
                    "value": "linear" }),
        )
        .await?;
        let status = call(&module, "issues.status", json!({ "repositoryId": id })).await?;
        assert_eq!(
            status["tracker"],
            json!({ "value": "linear", "source": "repository" })
        );
        assert_eq!(status["resolvedKind"], json!("linear"));
        assert!(
            status["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("Linear team"),
            "{status}"
        );

        call(
            &module,
            "settings.set",
            json!({ "scope": { "kind": "global" }, "key": "issues.linear.team", "value": "ENG" }),
        )
        .await?;
        let status = call(&module, "issues.status", json!({ "repositoryId": id })).await?;
        assert_eq!(
            status["linearTeam"],
            json!({ "value": "ENG", "source": "global" })
        );
        assert!(
            status["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("add an API key"),
            "{status}"
        );
        Ok(())
    }

    fn git(dir: &std::path::Path, args: &[&str]) -> anyhow::Result<()> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()?;
        anyhow::ensure!(out.status.success(), "git {args:?}: {out:?}");
        Ok(())
    }

    /// A repository registered with `path` as its primary checkout.
    async fn with_primary(
        service: &Service,
        name: &str,
        remote: &str,
        path: &std::path::Path,
    ) -> anyhow::Result<ot_api::domain::Repository> {
        use ot_api::domain::{CheckoutKind, NewCheckout, NewRepository};
        let repository = service
            .store
            .register_repository(NewRepository {
                name: name.to_owned(),
                remote_url: Some(remote.to_owned()),
                ..NewRepository::default()
            })
            .await?;
        service
            .store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: path.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok(repository)
    }

    fn unusable(err: &jsonrpsee::types::ErrorObjectOwned) -> Option<ot_api::CheckoutProblem> {
        match ot_api::Conflict::from_error(err)? {
            ot_api::Conflict::CheckoutUnusable { problem, .. } => Some(problem),
            _ => None,
        }
    }

    #[tokio::test]
    async fn a_primary_checkout_must_be_a_git_work_tree_with_the_repositorys_origin()
    -> anyhow::Result<()> {
        use ot_api::CheckoutProblem;
        let dir = tempfile::tempdir()?;
        let (service, _) = open(dir.path()).await?;
        let remote = "git@github.com:acme/app.git";

        // The parent folder of a clone: a directory, but not a git repository.
        let parent = dir.path().join("parent");
        std::fs::create_dir(&parent)?;
        let repository = with_primary(&service, "acme/app", remote, &parent).await?;
        let err = service.primary_checkout(&repository).await.err();
        let err = err.ok_or_else(|| anyhow::anyhow!("a plain folder was accepted"))?;
        assert_eq!(unusable(&err), Some(CheckoutProblem::NotGit));
        assert!(
            err.message().contains("acme/app") && err.message().contains("parent"),
            "{}",
            err.message()
        );

        // A folder that is gone.
        let gone = dir.path().join("gone");
        let repository =
            with_primary(&service, "acme/gone", "git@github.com:acme/gone.git", &gone).await?;
        let err = service.primary_checkout(&repository).await.err();
        assert_eq!(
            err.as_ref().and_then(unusable),
            Some(CheckoutProblem::Missing)
        );

        // A git repository whose origin is another repository.
        let other = dir.path().join("other");
        std::fs::create_dir(&other)?;
        git(&other, &["init", "-q"])?;
        git(
            &other,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/acme/else.git",
            ],
        )?;
        let repository = with_primary(
            &service,
            "acme/other",
            "git@github.com:acme/other.git",
            &other,
        )
        .await?;
        let err = service.primary_checkout(&repository).await.err();
        assert!(matches!(
            err.as_ref().and_then(unusable),
            Some(CheckoutProblem::OriginMismatch { .. })
        ));

        // The same remote spelled another way is the same repository.
        let clone = dir.path().join("clone");
        std::fs::create_dir(&clone)?;
        git(&clone, &["init", "-q"])?;
        git(
            &clone,
            &["remote", "add", "origin", "https://github.com/acme/ok.git"],
        )?;
        let repository =
            with_primary(&service, "acme/ok", "git@github.com:acme/ok.git", &clone).await?;
        let found = service.primary_checkout(&repository).await;
        assert!(found.is_ok(), "{:?}", found.err());
        Ok(())
    }

    #[tokio::test]
    async fn a_repository_without_a_primary_checkout_says_so() -> anyhow::Result<()> {
        use ot_api::CheckoutProblem;
        use ot_api::domain::NewRepository;
        let dir = tempfile::tempdir()?;
        let (service, _) = open(dir.path()).await?;
        let repository = service
            .store
            .register_repository(NewRepository {
                name: "acme/bare".to_owned(),
                remote_url: Some("git@github.com:acme/bare.git".to_owned()),
                ..NewRepository::default()
            })
            .await?;
        let err = service.primary_checkout(&repository).await.err();
        assert_eq!(
            err.as_ref().and_then(unusable),
            Some(CheckoutProblem::NoPrimary)
        );
        // GitHub needs no checkout to read issues: the tracker resolves anyway.
        let tracker = service.tracker_for(repository.id).await;
        assert_eq!(
            tracker.map(|t| t.kind()).ok(),
            Some(ot_api::domain::IssueTrackerKind::GitHub)
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_tracker_that_reads_the_checkout_refuses_a_bad_one_but_github_does_not()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (service, _) = open(dir.path()).await?;
        let parent = dir.path().join("parent");
        std::fs::create_dir(&parent)?;
        let forgejo = with_primary(
            &service,
            "acme/forgejo",
            "https://codeberg.org/acme/app.git",
            &parent,
        )
        .await?;
        let err = service.tracker_for(forgejo.id).await.err();
        assert!(err.as_ref().and_then(unusable).is_some(), "{err:?}");
        let also_plain = dir.path().join("also-plain");
        std::fs::create_dir(&also_plain)?;
        let github = with_primary(
            &service,
            "acme/github",
            "git@github.com:acme/gh.git",
            &also_plain,
        )
        .await?;
        let tracker = service.tracker_for(github.id).await;
        assert!(tracker.is_ok(), "{:?}", tracker.err());
        Ok(())
    }

    #[tokio::test]
    async fn logins_are_saved_masked_and_cleared() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (service, secrets) = open(dir.path()).await?;
        let module = service.into_rpc();
        let saved = call(
            &module,
            "issues.setCredential",
            json!({ "update": { "kind": "linear", "secret": " lin_api_abcdefgh1234 " } }),
        )
        .await?;
        assert_eq!(saved["isSet"], json!(true));
        let hint = saved["hint"].as_str().unwrap_or_default();
        assert!(!hint.contains("abcdefgh"), "{hint}");
        assert_eq!(secrets.refs(), vec!["issues/linear".to_owned()]);
        let status = call(&module, "issues.status", json!({})).await?;
        assert_eq!(status["linearCredential"]["isSet"], json!(true));

        let jira = call(
            &module,
            "issues.setCredential",
            json!({ "update": { "kind": "jira", "site": "https://Acme.atlassian.net/",
                    "username": "me@acme.com", "secret": "tok" } }),
        )
        .await?;
        assert_eq!(jira["site"], json!("acme.atlassian.net"));
        assert_eq!(jira["username"], json!("me@acme.com"));

        for refused in [
            json!({ "kind": "github", "secret": "x" }),
            json!({ "kind": "linear", "secret": "  " }),
            json!({ "kind": "jira", "secret": "x", "username": "me@acme.com" }),
            json!({ "kind": "jira", "site": "acme.atlassian.net", "secret": "x" }),
        ] {
            assert!(
                call(
                    &module,
                    "issues.setCredential",
                    json!({ "update": refused })
                )
                .await
                .is_err(),
                "{refused}"
            );
        }

        let cleared = call(
            &module,
            "issues.clearCredential",
            json!({ "kind": "linear" }),
        )
        .await?;
        assert_eq!(cleared["isSet"], json!(false));
        assert_eq!(
            secrets.refs(),
            vec!["issues/jira/acme.atlassian.net".to_owned()]
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_fake_tracker_lists_comments_moves_and_files() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: crate::ForgeChoice::Fake(None),
            ..Config::default()
        };
        let module = Service::open(&dir.path().join("otd.db"), config)
            .await?
            .into_rpc();
        let repo = call(
            &module,
            "repository.register",
            json!({ "repository": { "name": "app" } }),
        )
        .await?;
        let id = repo["id"].clone();
        let filed = call(
            &module,
            "issues.create",
            json!({ "repositoryId": id, "issue": { "title": "Crash", "labels": ["bug"] } }),
        )
        .await?;
        assert_eq!(filed["key"], json!("1"));
        let listed = call(&module, "issues.list", json!({ "repositoryId": id })).await?;
        assert_eq!(listed["tracker"], json!("github"));
        assert_eq!(listed["issues"][0]["title"], json!("Crash"));
        let none = call(
            &module,
            "issues.list",
            json!({ "repositoryId": id, "filter": { "labels": ["docs"] } }),
        )
        .await?;
        assert_eq!(none["issues"], json!([]));
        call(
            &module,
            "issues.comment",
            json!({ "repositoryId": id, "key": "1", "body": "Seen" }),
        )
        .await?;
        let issue = call(
            &module,
            "issues.get",
            json!({ "repositoryId": id, "key": "#1" }),
        )
        .await?;
        assert_eq!(issue["comments"][0]["body"], json!("Seen"));
        let moves = call(
            &module,
            "issues.transitions",
            json!({ "repositoryId": id, "key": "1" }),
        )
        .await?;
        assert_eq!(moves[0]["id"], json!("close"));
        let closed = call(
            &module,
            "issues.transition",
            json!({ "repositoryId": id, "key": "1", "transition": "close" }),
        )
        .await?;
        assert_eq!(closed["state"]["category"], json!("done"));
        let missing = call(
            &module,
            "issues.get",
            json!({ "repositoryId": id, "key": "9" }),
        )
        .await;
        assert!(missing.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn issues_link_to_a_chat_by_key_or_url() -> anyhow::Result<()> {
        use ot_api::domain::{CheckoutKind, NewCheckout, NewRepository};

        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: crate::ForgeChoice::Fake(None),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let module = service.clone().into_rpc();
        let repository = service
            .store
            .register_repository(NewRepository {
                name: "app".to_owned(),
                ..NewRepository::default()
            })
            .await?;
        let checkout = service
            .store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: dir.path().display().to_string(),
                branch: Some("main".to_owned()),
                display_name: Some("app".to_owned()),
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        call(
            &module,
            "issues.create",
            json!({ "repositoryId": repository.id, "issue": { "title": "Crash" } }),
        )
        .await?;
        let chat = call(&module, "chat.create", json!({ "targets": [checkout.id] })).await?;
        let chat_id = chat["id"].clone();

        let links = call(
            &module,
            "chat.linkIssue",
            json!({ "chatId": chat_id, "reference": "https://github.com/acme/app/issues/1" }),
        )
        .await?;
        assert_eq!(links.as_array().map(Vec::len), Some(1));
        assert_eq!(links[0]["key"], json!("1"));
        assert_eq!(links[0]["displayKey"], json!("#1"));
        assert_eq!(links[0]["title"], json!("Crash"));
        assert_eq!(links[0]["tracker"], json!("github"));
        assert_eq!(links[0]["sent"], json!(false));
        let again = call(
            &module,
            "chat.linkIssue",
            json!({ "chatId": chat_id, "reference": " #1 " }),
        )
        .await?;
        assert_eq!(again.as_array().map(Vec::len), Some(1));

        let missing = call(
            &module,
            "chat.linkIssue",
            json!({ "chatId": chat_id, "reference": "9" }),
        )
        .await;
        assert!(
            missing
                .as_ref()
                .is_err_and(|e| e.to_string().contains("issue 9")),
            "{missing:?}"
        );
        let pull = call(
            &module,
            "chat.linkIssue",
            json!({ "chatId": chat_id, "reference": "https://github.com/acme/app/pull/1" }),
        )
        .await;
        assert!(pull.is_err(), "{pull:?}");
        let bare = service
            .store
            .create_chat(ot_api::domain::NewChat {
                id: None,
                title: "bare".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ot_api::domain::ChatAccess::default(),
                targets: Vec::new(),
            })
            .await?;
        let refused = call(
            &module,
            "chat.linkIssue",
            json!({ "chatId": bare.id, "reference": "1" }),
        )
        .await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.to_string().contains("no working folder")),
            "{refused:?}"
        );

        // What a turn reads for its context, through the same tracker.
        let read = service
            .read_issue_for_context(repository.id, "1")
            .await
            .map_err(anyhow::Error::msg)?;
        assert_eq!(read.summary.title, "Crash");
        assert!(
            service
                .read_issue_for_context(repository.id, "9")
                .await
                .is_err()
        );

        let listed = call(&module, "chat.issueLinks", json!({ "chatId": chat_id })).await?;
        assert_eq!(listed, links);
        let left = call(
            &module,
            "chat.unlinkIssue",
            json!({ "chatId": chat_id, "repositoryId": repository.id, "key": "1" }),
        )
        .await?;
        assert_eq!(left, json!([]));
        Ok(())
    }

    #[tokio::test]
    async fn linear_teams_without_a_key_say_so() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (service, _) = open(dir.path()).await?;
        let module = service.into_rpc();
        let err = call(&module, "issues.linearTeams", json!({})).await;
        assert!(
            err.as_ref()
                .is_err_and(|e| e.to_string().contains("add an API key")),
            "{err:?}"
        );
        Ok(())
    }

    #[test]
    fn jira_sites_are_bare_hosts() {
        assert_eq!(
            jira_site_host(" https://Acme.atlassian.net/jira/ ").as_deref(),
            Some("acme.atlassian.net")
        );
        assert_eq!(
            jira_site_host("acme.atlassian.net").as_deref(),
            Some("acme.atlassian.net")
        );
        assert_eq!(jira_site_host(""), None);
        assert_eq!(jira_site_host("me@acme"), None);
    }
}
