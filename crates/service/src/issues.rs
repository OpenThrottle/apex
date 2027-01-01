//! Issue trackers (OT plan 01a2344c): `issues.status`, tracker logins (`issues.setCredential`,
//! `issues.clearCredential`, kept in the secret store, never in the database) and Linear's team
//! list for binding one to a repository.

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use ot_agents::SecretError;
use ot_api::domain::secret_reference::credential_hint;
use ot_api::domain::{
    ChatId, ChatIssueLink, HideReason, Issue, IssueComment, IssueCounts, IssueFilter, IssueLabel,
    IssueMilestone, IssuePriority, IssueStateReason, IssueSummary, IssueTrackerKind,
    IssueTransition, IssueType, IssueUser, JiraProject, LINKED_WORK_KEYS_MAX, LinearTeam,
    LinkedWork, NewIssue, PlanId, PlanIssueLink, RepositoryId, SettingKey, SettingsScope,
    UnixMillis, issue_key_from_url, jira_site_host,
};
use ot_api::{
    ApiError, IssueCredentialStatus, IssueCredentialUpdate, IssueList, IssuesStatus, Resolved,
    RpcResult,
};
use ot_issues::{
    IssueError, IssueTracker, TrackerCredential, credential_ref, saved_exact_credential,
};
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::rpc::store_error;
use ot_store::{Refusal, StoreError};

/// The tracker key a link names: `reference` is a key (`42`, `#42`, `ENG-42`) or an issue's URL.
fn issue_reference_key(reference: &str) -> RpcResult<String> {
    let reference = reference.trim();
    if reference.is_empty() {
        return invalid("name an issue: its key (42, #42, ENG-42) or its URL");
    }
    match issue_key_from_url(reference) {
        Some(key) => Ok(key),
        None if reference.contains("://") => invalid(format!("{reference} is not an issue's URL")),
        None => Ok(reference.to_owned()),
    }
}

fn invalid<T>(why: impl Into<String>) -> RpcResult<T> {
    Err(ApiError::Invalid(why.into()).into())
}

/// How long a kept candidate list is served before the tracker is asked again (plan 389a511d).
pub(crate) const CANDIDATE_TTL_MS: i64 = 5 * 60 * 1000;

/// Which candidate list a cache entry holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CandidateList {
    Labels,
    Users,
    Milestones,
    Types,
    Priorities,
}

type CandidateKey = (RepositoryId, CandidateList);
type Kept = (UnixMillis, Box<dyn Any + Send + Sync>);

/// The lists the pickers offer (labels, assignable users, milestones, types), kept in memory per
/// repository for [`CANDIDATE_TTL_MS`]. A tracker change on the repository, a new login and a
/// label the cached list lacked all drop what is kept.
#[derive(Default)]
pub(crate) struct CandidateCache(Mutex<HashMap<CandidateKey, Kept>>);

impl fmt::Debug for CandidateCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CandidateCache").finish_non_exhaustive()
    }
}

impl CandidateCache {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<CandidateKey, Kept>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn fresh<T: Clone + 'static>(&self, key: CandidateKey, now: UnixMillis) -> Option<Vec<T>> {
        let map = self.map();
        let (at, list) = map.get(&key)?;
        if now.0.saturating_sub(at.0) >= CANDIDATE_TTL_MS {
            return None;
        }
        list.downcast_ref::<Vec<T>>().cloned()
    }

    fn keep<T: Clone + Send + Sync + 'static>(
        &self,
        key: CandidateKey,
        now: UnixMillis,
        list: &[T],
    ) {
        self.map().insert(key, (now, Box::new(list.to_vec())));
    }

    /// Forget what is kept for `repository_id`, or for every repository.
    pub(crate) fn drop_repository(&self, repository_id: Option<RepositoryId>) {
        self.map()
            .retain(|(repository, _), _| repository_id.is_some_and(|id| id != *repository));
    }

    fn drop_list(&self, key: CandidateKey) {
        self.map().remove(&key);
    }

    /// The kept labels' names, if the list is fresh.
    fn label_names(&self, repository_id: RepositoryId, now: UnixMillis) -> Option<Vec<String>> {
        self.fresh::<IssueLabel>((repository_id, CandidateList::Labels), now)
            .map(|labels| labels.into_iter().map(|label| label.name).collect())
    }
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
        unsupported @ IssueError::Unsupported { .. } => {
            ApiError::Invalid(unsupported.to_string()).into()
        }
    }
}

impl Service {
    /// The secret store a tracker login lives in.
    fn tracker_secrets(&self) -> &dyn ot_agents::secrets::SecretStore {
        self.issues.secrets().as_ref()
    }

    /// A saved setting that decides which tracker a repository's issues live in changed: what was
    /// kept for it (or, for a project or the global row, for every repository) is the old
    /// tracker's.
    pub(crate) fn drop_issue_candidates_for(&self, scope: SettingsScope, key: SettingKey) {
        if matches!(
            key,
            SettingKey::IssuesTracker
                | SettingKey::IssuesLinearTeam
                | SettingKey::IssuesJiraSite
                | SettingKey::IssuesJiraProject
        ) {
            self.issue_candidates.drop_repository(match scope {
                SettingsScope::Global | SettingsScope::Project(_) => None,
                SettingsScope::Repository(id) => Some(id),
            });
        }
    }

    /// Every repository's issues come from `fake`, as `ForgeChoice::Fake` does, but with a fake
    /// the test built (reduced capabilities, its own candidates, one kept over a restart).
    #[doc(hidden)]
    #[must_use]
    pub fn with_fake_tracker(mut self, fake: Arc<ot_issues::FakeTracker>) -> Self {
        self.issues = Arc::new(ot_issues::TrackerRegistry::fake(
            self.store.clone(),
            Arc::clone(self.issues.secrets()),
            Arc::clone(&self.forges),
            fake,
        ));
        self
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
        let saved = saved_exact_credential(self.tracker_secrets(), kind, site, repository_id)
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
            hint: saved.map(|login| credential_hint(&login.token)),
        })
    }

    /// `issues.status` for a scope the caller has checked. A project has no login of its own: it
    /// shows the account's.
    pub(crate) async fn issues_status(&self, scope: SettingsScope) -> RpcResult<IssuesStatus> {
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
        let tracker = resolve(SettingKey::IssuesTracker).await?;
        let linear_team = resolve(SettingKey::IssuesLinearTeam).await?;
        let jira_site = resolve(SettingKey::IssuesJiraSite).await?;
        let jira_project = resolve(SettingKey::IssuesJiraProject).await?;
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
                        && ot_issues::saved_credential(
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
        self.issue_candidates.drop_repository(repository_id);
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
        self.issue_candidates.drop_repository(repository_id);
        self.credential_status(kind, &site, repository_id)
    }

    /// The tracker `repository_id`'s issues live in. GitHub and GitLab name the repository from
    /// its remote, and Linear and Jira need no folder at all, so a repository with no checkout on
    /// this Mac (or a broken one) still lists its issues; Azure, Forgejo and a repository with no
    /// remote run their CLI in the primary checkout, which must be usable.
    pub(crate) async fn tracker_for(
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
        let mut issues = tracker
            .list(&filter, &CancellationToken::new())
            .await
            .map_err(issue_error)?;
        if let Some(wanted) = filter.has_thread {
            // Trackers cannot know which issues have a thread, so this narrows the page they
            // returned, with one lookup for all its keys.
            let keys: Vec<String> = issues.iter().map(|issue| issue.key.clone()).collect();
            let linked = self
                .store
                .linked_work(repository_id, &keys)
                .await
                .map_err(store_error)?;
            let has_thread = |key: &str| {
                linked
                    .iter()
                    .any(|work| work.key == key && !work.entries.is_empty())
            };
            issues.retain(|issue| has_thread(&issue.key) == wanted);
        }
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
        reason: Option<IssueStateReason>,
        duplicate_of: Option<&str>,
    ) -> RpcResult<IssueSummary> {
        self.tracker_for(repository_id)
            .await?
            .transition_with(
                key,
                transition,
                reason,
                duplicate_of,
                &CancellationToken::new(),
            )
            .await
            .map_err(issue_error)
    }

    /// A candidate list: the kept one while it is fresh, else the tracker's, kept again. `refresh`
    /// skips what is kept.
    async fn candidates<T, F, Fut>(
        &self,
        repository_id: RepositoryId,
        list: CandidateList,
        refresh: Option<bool>,
        fetch: F,
    ) -> RpcResult<Vec<T>>
    where
        T: Clone + Send + Sync + 'static,
        F: FnOnce(Arc<dyn IssueTracker>) -> Fut,
        Fut: Future<Output = Result<Vec<T>, IssueError>>,
    {
        let key = (repository_id, list);
        if refresh != Some(true)
            && let Some(kept) = self.issue_candidates.fresh::<T>(key, self.now())
        {
            return Ok(kept);
        }
        let tracker = self.tracker_for(repository_id).await?;
        let fetched = fetch(tracker).await.map_err(issue_error)?;
        self.issue_candidates.keep(key, self.now(), &fetched);
        Ok(fetched)
    }

    pub(crate) async fn issues_labels(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssueLabel>> {
        self.candidates(
            repository_id,
            CandidateList::Labels,
            refresh,
            |tracker| async move { tracker.labels(&CancellationToken::new()).await },
        )
        .await
    }

    pub(crate) async fn issues_assignable_users(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssueUser>> {
        self.candidates(
            repository_id,
            CandidateList::Users,
            refresh,
            |tracker| async move { tracker.assignable_users(&CancellationToken::new()).await },
        )
        .await
    }

    pub(crate) async fn issues_milestones(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssueMilestone>> {
        self.candidates(
            repository_id,
            CandidateList::Milestones,
            refresh,
            |tracker| async move { tracker.milestones(&CancellationToken::new()).await },
        )
        .await
    }

    pub(crate) async fn issues_types(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssueType>> {
        self.candidates(
            repository_id,
            CandidateList::Types,
            refresh,
            |tracker| async move { tracker.types(&CancellationToken::new()).await },
        )
        .await
    }

    pub(crate) async fn issues_priorities(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssuePriority>> {
        self.candidates(
            repository_id,
            CandidateList::Priorities,
            refresh,
            |tracker| async move { tracker.priorities(&CancellationToken::new()).await },
        )
        .await
    }

    pub(crate) async fn issues_set_priority(
        &self,
        repository_id: RepositoryId,
        key: &str,
        priority_id: Option<&str>,
    ) -> RpcResult<Issue> {
        self.tracker_for(repository_id)
            .await?
            .set_priority(key, priority_id, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    /// `issues.linkedWork`: what OpenThrottle has linked to each of `keys`, in one query.
    pub(crate) async fn issues_linked_work(
        &self,
        repository_id: RepositoryId,
        keys: Vec<String>,
    ) -> RpcResult<Vec<LinkedWork>> {
        if keys.len() > LINKED_WORK_KEYS_MAX {
            return invalid(format!(
                "ask for at most {LINKED_WORK_KEYS_MAX} issues at a time, not {}",
                keys.len()
            ));
        }
        self.store
            .linked_work(repository_id, &keys)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn issues_counts(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<IssueCounts> {
        self.tracker_for(repository_id)
            .await?
            .counts(&CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_update(
        &self,
        repository_id: RepositoryId,
        key: &str,
        title: Option<&str>,
        body: Option<&str>,
    ) -> RpcResult<Issue> {
        self.tracker_for(repository_id)
            .await?
            .update(key, title, body, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_update_comment(
        &self,
        repository_id: RepositoryId,
        key: &str,
        comment_id: &str,
        body: &str,
    ) -> RpcResult<IssueComment> {
        self.tracker_for(repository_id)
            .await?
            .update_comment(key, comment_id, body, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_delete_comment(
        &self,
        repository_id: RepositoryId,
        key: &str,
        comment_id: &str,
    ) -> RpcResult<()> {
        self.tracker_for(repository_id)
            .await?
            .delete_comment(key, comment_id, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_hide_comment(
        &self,
        repository_id: RepositoryId,
        key: &str,
        comment_id: &str,
        reason: HideReason,
    ) -> RpcResult<IssueComment> {
        self.tracker_for(repository_id)
            .await?
            .hide_comment(key, comment_id, reason, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_unhide_comment(
        &self,
        repository_id: RepositoryId,
        key: &str,
        comment_id: &str,
    ) -> RpcResult<IssueComment> {
        self.tracker_for(repository_id)
            .await?
            .unhide_comment(key, comment_id, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_pin(
        &self,
        repository_id: RepositoryId,
        key: &str,
    ) -> RpcResult<Issue> {
        self.tracker_for(repository_id)
            .await?
            .pin(key, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_unpin(
        &self,
        repository_id: RepositoryId,
        key: &str,
    ) -> RpcResult<Issue> {
        self.tracker_for(repository_id)
            .await?
            .unpin(key, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_delete(
        &self,
        repository_id: RepositoryId,
        key: &str,
    ) -> RpcResult<()> {
        self.tracker_for(repository_id)
            .await?
            .delete(key, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_set_assignees(
        &self,
        repository_id: RepositoryId,
        key: &str,
        assignees: &[String],
    ) -> RpcResult<Issue> {
        self.tracker_for(repository_id)
            .await?
            .set_assignees(key, assignees, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    /// Sets the whole label set. A name the kept label list lacks may be one the tracker just
    /// made, so the kept list is dropped, whether or not the write went through.
    pub(crate) async fn issues_set_labels(
        &self,
        repository_id: RepositoryId,
        key: &str,
        labels: &[String],
    ) -> RpcResult<Issue> {
        let result = self
            .tracker_for(repository_id)
            .await?
            .set_labels(key, labels, &CancellationToken::new())
            .await
            .map_err(issue_error);
        if let Some(known) = self.issue_candidates.label_names(repository_id, self.now())
            && labels.iter().any(|name| !known.contains(name))
        {
            self.issue_candidates
                .drop_list((repository_id, CandidateList::Labels));
        }
        result
    }

    pub(crate) async fn issues_set_type(
        &self,
        repository_id: RepositoryId,
        key: &str,
        type_id: Option<&str>,
    ) -> RpcResult<Issue> {
        self.tracker_for(repository_id)
            .await?
            .set_type(key, type_id, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_set_milestone(
        &self,
        repository_id: RepositoryId,
        key: &str,
        milestone_id: Option<&str>,
    ) -> RpcResult<Issue> {
        self.tracker_for(repository_id)
            .await?
            .set_milestone(key, milestone_id, &CancellationToken::new())
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn issues_create(
        &self,
        repository_id: RepositoryId,
        issue: &NewIssue,
        chat_id: Option<ChatId>,
    ) -> RpcResult<IssueSummary> {
        let filed = self
            .tracker_for(repository_id)
            .await?
            .create(issue, &CancellationToken::new())
            .await
            .map_err(issue_error)?;
        if let Some(chat_id) = chat_id
            && let Err(err) = self
                .store
                .record_created_issue(chat_id, repository_id, &filed.key, self.now())
                .await
        {
            // It is filed: failing now would have the agent file it again.
            tracing::warn!(%err, chat = %chat_id, issue = filed.key, "could not record which thread filed an issue");
        }
        Ok(filed)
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

    /// The repository a plan's issues are read from: its run target (ADR-25), the plan's own
    /// repository, else its project's only one. A plan with neither is refused as `INVALID`.
    async fn plan_repository(&self, plan_id: PlanId) -> RpcResult<RepositoryId> {
        match self.store.resolve_run_target(plan_id).await {
            Ok(target) => Ok(target.repository.id),
            Err(StoreError::Refused(Refusal::RunTargetNone { .. })) => invalid(
                "this plan has no repository, so it has no tracker to read issues from; \
                 give it a repository first",
            ),
            Err(err) => Err(store_error(err)),
        }
    }

    pub(crate) async fn plan_link_issue(
        &self,
        plan_id: PlanId,
        reference: &str,
    ) -> RpcResult<Vec<PlanIssueLink>> {
        let key = issue_reference_key(reference)?;
        let repository_id = self.plan_repository(plan_id).await?;
        let issue = self.issues_get(repository_id, &key).await?;
        self.store
            .link_plan_issue(plan_id, repository_id, &issue.summary)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn plan_unlink_issue(
        &self,
        plan_id: PlanId,
        repository_id: RepositoryId,
        key: &str,
    ) -> RpcResult<Vec<PlanIssueLink>> {
        self.ensure_plan(plan_id).await?;
        self.store
            .unlink_plan_issue(plan_id, repository_id, key)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn plan_issue_links(&self, plan_id: PlanId) -> RpcResult<Vec<PlanIssueLink>> {
        self.ensure_plan(plan_id).await?;
        self.store
            .plan_issue_links(plan_id)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn chat_link_issue(
        &self,
        chat_id: ChatId,
        reference: &str,
    ) -> RpcResult<Vec<ChatIssueLink>> {
        let key = issue_reference_key(reference)?;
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
        scope: SettingsScope,
    ) -> RpcResult<Vec<JiraProject>> {
        let repository_id = match scope {
            SettingsScope::Global | SettingsScope::Project(_) => None,
            SettingsScope::Repository(id) => Some(id),
        };
        let site = self
            .store
            .resolve_setting_at(scope, SettingKey::IssuesJiraSite)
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
        module: &jsonrpsee::Methods,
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

        let project = call(
            &module,
            "project.create",
            json!({ "project": { "name": "Apex" } }),
        )
        .await?["project"]["id"]
            .clone();
        call(
            &module,
            "settings.set",
            json!({ "scope": { "kind": "project", "id": project }, "key": "issues.jira.site",
                    "value": "acme.atlassian.net" }),
        )
        .await?;
        let own = call(&module, "issues.status", json!({ "projectId": project })).await?;
        assert_eq!(own["scope"], json!({ "kind": "project", "id": project }));
        assert_eq!(own["jiraSite"]["source"], json!("project"));
        assert_eq!(own["resolvedKind"], Value::Null);
        assert_eq!(own["jiraCredential"]["isSet"], json!(false));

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

    use ot_api::domain::{IssueCapabilities, IssueLabel, IssueTrackerKind, UnixMillis};
    use ot_issues::{FakeTracker, FakeTrackerCall};

    use crate::{AgentTier, Caller, ManualClock};

    struct Harness {
        _dir: tempfile::TempDir,
        service: Service,
        clock: Arc<ManualClock>,
        fake: Arc<FakeTracker>,
        module: RpcModule<Service>,
        repo: Value,
    }

    async fn harness(fake: FakeTracker) -> anyhow::Result<Harness> {
        let dir = tempfile::tempdir()?;
        let clock = Arc::new(ManualClock::new(UnixMillis(1_000)));
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: crate::ForgeChoice::Fake(None),
            clock: Arc::clone(&clock) as Arc<dyn crate::Clock>,
            ..Config::default()
        };
        let fake = Arc::new(fake);
        let service = Service::open(&dir.path().join("otd.db"), config)
            .await?
            .with_fake_tracker(Arc::clone(&fake));
        let module = service.clone().into_rpc();
        let repo = call(
            &module,
            "repository.register",
            json!({ "repository": { "name": "app" } }),
        )
        .await?["id"]
            .clone();
        Ok(Harness {
            _dir: dir,
            service,
            clock,
            fake,
            module,
            repo,
        })
    }

    fn names(list: &Value) -> Vec<&str> {
        list.as_array()
            .map(|items| items.iter().filter_map(|i| i["name"].as_str()).collect())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn every_new_method_round_trips_on_the_fake() -> anyhow::Result<()> {
        let h = harness(FakeTracker::new(IssueTrackerKind::GitHub)).await?;
        let (m, id) = (&h.module, &h.repo);
        call(
            m,
            "issues.create",
            json!({ "repositoryId": id, "issue": { "title": "Crash" } }),
        )
        .await?;
        call(
            m,
            "issues.comment",
            json!({ "repositoryId": id, "key": "1", "body": "Seen" }),
        )
        .await?;
        let issue = call(m, "issues.get", json!({ "repositoryId": id, "key": "1" })).await?;
        let comment = issue["comments"][0]["id"].clone();

        let labels = call(m, "issues.labels", json!({ "repositoryId": id })).await?;
        assert!(names(&labels).contains(&"bug"));
        let users = call(m, "issues.assignableUsers", json!({ "repositoryId": id })).await?;
        assert!(users.as_array().is_some_and(|u| !u.is_empty()));
        let milestones = call(m, "issues.milestones", json!({ "repositoryId": id })).await?;
        let types = call(m, "issues.types", json!({ "repositoryId": id })).await?;
        assert!(milestones.as_array().is_some_and(|u| !u.is_empty()));
        assert!(types.as_array().is_some_and(|u| !u.is_empty()));

        let edited = call(
            m,
            "issues.update",
            json!({ "repositoryId": id, "key": "1", "title": "Crash on start", "body": "Steps" }),
        )
        .await?;
        assert_eq!(edited["title"], json!("Crash on start"));
        let login = users[0]["id"].clone();
        let assigned = call(
            m,
            "issues.setAssignees",
            json!({ "repositoryId": id, "key": "1", "assignees": [login] }),
        )
        .await?;
        assert_eq!(assigned["assignees"].as_array().map(Vec::len), Some(1));
        let labelled = call(
            m,
            "issues.setLabels",
            json!({ "repositoryId": id, "key": "1", "labels": ["bug"] }),
        )
        .await?;
        assert_eq!(names(&labelled["labels"]), vec!["bug"]);
        call(
            m,
            "issues.setType",
            json!({ "repositoryId": id, "key": "1", "typeId": types[0]["id"] }),
        )
        .await?;
        call(
            m,
            "issues.setMilestone",
            json!({ "repositoryId": id, "key": "1", "milestoneId": milestones[0]["id"] }),
        )
        .await?;
        let pinned = call(m, "issues.pin", json!({ "repositoryId": id, "key": "1" })).await?;
        assert_eq!(pinned["pinned"], json!(true));
        let unpinned = call(m, "issues.unpin", json!({ "repositoryId": id, "key": "1" })).await?;
        assert_eq!(unpinned["pinned"], json!(false));
        let edited = call(
            m,
            "issues.updateComment",
            json!({ "repositoryId": id, "key": "1", "commentId": comment, "body": "Seen twice" }),
        )
        .await?;
        assert_eq!(edited["body"], json!("Seen twice"));
        let hidden = call(
            m,
            "issues.hideComment",
            json!({ "repositoryId": id, "key": "1", "commentId": comment, "reason": "spam" }),
        )
        .await?;
        assert_eq!(hidden["minimized"], json!("spam"));
        call(
            m,
            "issues.unhideComment",
            json!({ "repositoryId": id, "key": "1", "commentId": comment }),
        )
        .await?;
        call(
            m,
            "issues.deleteComment",
            json!({ "repositoryId": id, "key": "1", "commentId": comment }),
        )
        .await?;
        let closed = call(
            m,
            "issues.transition",
            json!({
                "repositoryId": id, "key": "1", "transition": "close", "reason": "notPlanned"
            }),
        )
        .await?;
        assert_eq!(closed["state"]["category"], json!("done"));
        call(
            m,
            "issues.delete",
            json!({ "repositoryId": id, "key": "1" }),
        )
        .await?;
        assert!(
            call(m, "issues.get", json!({ "repositoryId": id, "key": "1" }))
                .await
                .is_err()
        );
        // The reason reached the tracker through transition_with.
        assert!(h.fake.calls().iter().any(|call| matches!(
            call,
            FakeTrackerCall::TransitionWith {
                reason: Some(_),
                ..
            }
        )));
        Ok(())
    }

    #[tokio::test]
    async fn has_thread_narrows_a_listing_and_linked_work_takes_at_most_a_hundred_keys()
    -> anyhow::Result<()> {
        use ot_api::domain::{ChatAccess, IssueSummary, NewChat, RepositoryId};

        let h = harness(FakeTracker::new(IssueTrackerKind::GitHub)).await?;
        let (m, id) = (&h.module, &h.repo);
        for title in ["Crash", "Docs"] {
            call(
                m,
                "issues.create",
                json!({ "repositoryId": id, "issue": { "title": title } }),
            )
            .await?;
        }
        let listed = call(m, "issues.list", json!({ "repositoryId": id })).await?;
        let keys: Vec<String> = listed["issues"]
            .as_array()
            .map(|issues| {
                issues
                    .iter()
                    .filter_map(|i| i["key"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(keys.len(), 2);
        let linked_key = keys[0].clone();
        let summary: IssueSummary = serde_json::from_value(listed["issues"][0].clone())?;
        let repository: RepositoryId = serde_json::from_value(id.clone())?;
        let chat = h
            .service
            .store
            .create_chat(NewChat {
                id: None,
                title: "Fix the crash".to_owned(),
                title_set_by_user: false,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::default(),
                targets: Vec::new(),
            })
            .await?;
        h.service
            .store
            .link_chat_issue(chat.id, repository, &summary)
            .await?;

        let keys_of = |list: &Value| -> Vec<String> {
            list["issues"]
                .as_array()
                .map(|issues| {
                    issues
                        .iter()
                        .filter_map(|i| i["key"].as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let with = call(
            m,
            "issues.list",
            json!({ "repositoryId": id, "filter": { "hasThread": true } }),
        )
        .await?;
        assert_eq!(keys_of(&with), vec![linked_key.clone()]);
        let without = call(
            m,
            "issues.list",
            json!({ "repositoryId": id, "filter": { "hasThread": false } }),
        )
        .await?;
        assert_eq!(keys_of(&without), vec![keys[1].clone()]);
        let all = call(m, "issues.list", json!({ "repositoryId": id })).await?;
        assert_eq!(keys_of(&all).len(), 2, "no filter keeps both");

        let work = call(
            m,
            "issues.linkedWork",
            json!({ "repositoryId": id, "keys": keys }),
        )
        .await?;
        assert_eq!(work[0]["key"], json!(linked_key));
        assert_eq!(work[0]["entries"][0]["kind"], json!("thread"));
        assert_eq!(work[0]["entries"][0]["title"], json!("Fix the crash"));
        assert_eq!(work[0]["entries"][0]["state"], json!("idle"));
        assert_eq!(work[1]["entries"], json!([]));

        let many: Vec<String> = (0..100).map(|n| n.to_string()).collect();
        call(
            m,
            "issues.linkedWork",
            json!({ "repositoryId": id, "keys": many }),
        )
        .await?;
        let too_many: Vec<String> = (0..101).map(|n| n.to_string()).collect();
        let err = call(
            m,
            "issues.linkedWork",
            json!({ "repositoryId": id, "keys": too_many }),
        )
        .await
        .err()
        .map(|e| e.to_string());
        assert!(
            err.as_deref()
                .is_some_and(|text| text.contains("at most 100")),
            "{err:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn issues_link_to_a_plan_and_show_as_its_linked_work() -> anyhow::Result<()> {
        use ot_api::domain::{ChatAccess, IssueSummary, NewChat, RepositoryId};

        let h = harness(FakeTracker::new(IssueTrackerKind::GitHub)).await?;
        let (m, id) = (&h.module, &h.repo);
        call(
            m,
            "issues.create",
            json!({ "repositoryId": id, "issue": { "title": "Crash" } }),
        )
        .await?;
        let new_plan = |title: &str, repository: Value| {
            json!({ "plan": {
                "title": title, "author": "matt", "category": "feature",
                "repositoryId": repository,
            } })
        };
        let plan = call(m, "plan.create", new_plan("Fix the crash", id.clone())).await?;
        let plan_id = plan["id"].clone();
        call(
            m,
            "task.create",
            json!({ "task": { "planId": plan_id, "title": "Reproduce", "category": "fix" } }),
        )
        .await?;
        let done = call(
            m,
            "task.create",
            json!({ "task": { "planId": plan_id, "title": "Patch", "category": "fix" } }),
        )
        .await?;
        call(
            m,
            "task.update",
            json!({ "id": done["id"], "patch": { "status": "COMPLETED" } }),
        )
        .await?;

        let links = call(
            m,
            "plan.linkIssue",
            json!({ "planId": plan_id, "reference": "https://github.com/acme/app/issues/1" }),
        )
        .await?;
        assert_eq!(links.as_array().map(Vec::len), Some(1));
        assert_eq!(links[0]["key"], json!("1"));
        assert_eq!(links[0]["displayKey"], json!("#1"));
        assert_eq!(links[0]["title"], json!("Crash"));
        assert_eq!(links[0]["repositoryId"], *id);
        let again = call(
            m,
            "plan.linkIssue",
            json!({ "planId": plan_id, "reference": " #1 " }),
        )
        .await?;
        assert_eq!(again, links, "linking again keeps one link");
        assert_eq!(
            call(m, "plan.issueLinks", json!({ "planId": plan_id })).await?,
            links
        );

        // The issue's linked work: the plan with its progress, before a linked thread.
        let summary: IssueSummary = serde_json::from_value(
            call(m, "issues.list", json!({ "repositoryId": id })).await?["issues"][0].clone(),
        )?;
        let repository: RepositoryId = serde_json::from_value(id.clone())?;
        let chat = h
            .service
            .store
            .create_chat(NewChat {
                id: None,
                title: "Look into it".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::default(),
                targets: Vec::new(),
            })
            .await?;
        h.service
            .store
            .link_chat_issue(chat.id, repository, &summary)
            .await?;
        let work = call(
            m,
            "issues.linkedWork",
            json!({ "repositoryId": id, "keys": ["1"] }),
        )
        .await?;
        let entries = &work[0]["entries"];
        assert_eq!(entries.as_array().map(Vec::len), Some(2));
        assert_eq!(entries[0]["kind"], json!("plan"));
        assert_eq!(entries[0]["planId"], plan_id);
        assert_eq!(entries[0]["title"], json!("Fix the crash"));
        assert_eq!(entries[0]["status"], json!("PENDING"));
        assert_eq!(entries[0]["completedTasks"], json!(1));
        assert_eq!(entries[0]["totalTasks"], json!(2));
        assert_eq!(entries[1]["kind"], json!("thread"));

        // An issue the tracker lacks, and a URL that names no issue, are refused.
        let missing = call(
            m,
            "plan.linkIssue",
            json!({ "planId": plan_id, "reference": "9" }),
        )
        .await;
        assert!(
            missing
                .as_ref()
                .is_err_and(|e| e.to_string().contains("issue 9")),
            "{missing:?}"
        );
        let pull = call(
            m,
            "plan.linkIssue",
            json!({ "planId": plan_id, "reference": "https://github.com/acme/app/pull/1" }),
        )
        .await;
        assert!(pull.is_err(), "{pull:?}");

        // A plan with no repository is refused; one whose project has a single repository
        // reads that one's tracker.
        let bare = call(m, "plan.create", new_plan("No home", Value::Null)).await?;
        let refused = call(
            m,
            "plan.linkIssue",
            json!({ "planId": bare["id"], "reference": "1" }),
        )
        .await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.to_string().contains("has no repository")),
            "{refused:?}"
        );
        let project =
            call(m, "project.create", json!({ "project": { "name": "App" } })).await?["project"]
                .clone();
        call(
            m,
            "project.linkRepository",
            json!({ "projectId": project["id"], "repositoryId": id }),
        )
        .await?;
        call(
            m,
            "plan.update",
            json!({ "id": bare["id"], "patch": { "projectId": project["id"] } }),
        )
        .await?;
        let through_project = call(
            m,
            "plan.linkIssue",
            json!({ "planId": bare["id"], "reference": "1" }),
        )
        .await?;
        assert_eq!(through_project[0]["repositoryId"], *id);
        let work = call(
            m,
            "issues.linkedWork",
            json!({ "repositoryId": id, "keys": ["1"] }),
        )
        .await?;
        let kinds: Vec<&str> = work[0]["entries"]
            .as_array()
            .map(|e| e.iter().filter_map(|e| e["kind"].as_str()).collect())
            .unwrap_or_default();
        assert_eq!(
            kinds,
            ["plan", "plan", "thread"],
            "plans first, oldest link first"
        );

        let left = call(
            m,
            "plan.unlinkIssue",
            json!({ "planId": plan_id, "repositoryId": id, "key": "1" }),
        )
        .await?;
        assert_eq!(left, json!([]));
        let unknown = call(
            m,
            "plan.issueLinks",
            json!({ "planId": "01890000-0000-7000-8000-000000000000" }),
        )
        .await;
        assert!(unknown.is_err(), "{unknown:?}");
        Ok(())
    }

    #[tokio::test]
    async fn a_tracker_without_a_capability_refuses_with_its_message() -> anyhow::Result<()> {
        let h = harness(
            FakeTracker::new(IssueTrackerKind::Linear).with_capabilities(IssueCapabilities {
                set_labels: true,
                ..IssueCapabilities::default()
            }),
        )
        .await?;
        let (m, id) = (&h.module, &h.repo);
        call(
            m,
            "issues.create",
            json!({ "repositoryId": id, "issue": { "title": "Crash" } }),
        )
        .await?;
        for (method, params) in [
            ("issues.assignableUsers", json!({})),
            ("issues.milestones", json!({})),
            ("issues.types", json!({})),
            ("issues.update", json!({ "key": "FAKE-1", "title": "x" })),
            ("issues.pin", json!({ "key": "FAKE-1" })),
            ("issues.delete", json!({ "key": "FAKE-1" })),
            (
                "issues.setAssignees",
                json!({ "key": "FAKE-1", "assignees": [] }),
            ),
        ] {
            let mut params = params;
            params["repositoryId"] = id.clone();
            let err = call(m, method, params).await.err().map(|e| e.to_string());
            assert!(
                err.as_deref()
                    .is_some_and(|text| text.contains("does not support")),
                "{method}: {err:?}"
            );
        }
        // What it does support still works.
        call(m, "issues.labels", json!({ "repositoryId": id })).await?;
        Ok(())
    }

    #[tokio::test]
    async fn candidate_lists_are_kept_five_minutes_and_refresh_bypasses() -> anyhow::Result<()> {
        use super::{CANDIDATE_TTL_MS, CandidateList};

        let h = harness(FakeTracker::new(IssueTrackerKind::GitHub)).await?;
        let (m, id) = (&h.module, &h.repo);
        let repo: ot_api::domain::RepositoryId = serde_json::from_value(id.clone())?;
        let key = (repo, CandidateList::Labels);
        let seeded = call(m, "issues.labels", json!({ "repositoryId": id })).await?;
        assert!(names(&seeded).contains(&"bug"));

        // Stand in for the tracker having changed: a read that hits the cache does not see it.
        let swap = |name: &str| {
            h.service.issue_candidates.keep(
                key,
                h.service.now(),
                &[IssueLabel::named(name.to_owned())],
            );
        };
        swap("kept");
        let hit = call(m, "issues.labels", json!({ "repositoryId": id })).await?;
        assert_eq!(names(&hit), vec!["kept"]);

        h.clock.advance(std::time::Duration::from_millis(
            u64::try_from(CANDIDATE_TTL_MS)? - 1,
        ));
        let still = call(m, "issues.labels", json!({ "repositoryId": id })).await?;
        assert_eq!(names(&still), vec!["kept"]);
        h.clock.advance(std::time::Duration::from_millis(1));
        let expired = call(m, "issues.labels", json!({ "repositoryId": id })).await?;
        assert_eq!(expired, seeded);

        swap("kept");
        let refreshed = call(
            m,
            "issues.labels",
            json!({ "repositoryId": id, "refresh": true }),
        )
        .await?;
        assert_eq!(refreshed, seeded);
        // The refresh refilled the cache.
        let after = call(m, "issues.labels", json!({ "repositoryId": id })).await?;
        assert_eq!(after, seeded);
        Ok(())
    }

    #[tokio::test]
    async fn the_cache_drops_on_an_unknown_label_a_tracker_change_and_a_new_login()
    -> anyhow::Result<()> {
        use super::CandidateList;

        let h = harness(FakeTracker::new(IssueTrackerKind::GitHub)).await?;
        let (m, id) = (&h.module, &h.repo);
        let repo: ot_api::domain::RepositoryId = serde_json::from_value(id.clone())?;
        let kept = |list| {
            h.service
                .issue_candidates
                .fresh::<IssueLabel>((repo, list), h.service.now())
                .is_some()
        };
        call(
            m,
            "issues.create",
            json!({ "repositoryId": id, "issue": { "title": "Crash" } }),
        )
        .await?;
        call(m, "issues.labels", json!({ "repositoryId": id })).await?;
        assert!(kept(CandidateList::Labels));

        // A name the list has: nothing dropped.
        call(
            m,
            "issues.setLabels",
            json!({ "repositoryId": id, "key": "1", "labels": ["bug"] }),
        )
        .await?;
        assert!(kept(CandidateList::Labels));
        // A name it lacks may be new on the tracker.
        call(
            m,
            "issues.setLabels",
            json!({ "repositoryId": id, "key": "1", "labels": ["brand-new"] }),
        )
        .await?;
        assert!(!kept(CandidateList::Labels));

        call(m, "issues.labels", json!({ "repositoryId": id })).await?;
        call(
            m,
            "settings.set",
            json!({
                "scope": { "kind": "repository", "id": id },
                "key": "issues.tracker",
                "value": "linear"
            }),
        )
        .await?;
        assert!(!kept(CandidateList::Labels));

        call(m, "issues.labels", json!({ "repositoryId": id })).await?;
        call(
            m,
            "issues.setCredential",
            json!({
                "update": { "kind": "linear", "repositoryId": id, "secret": "lin_api_key" }
            }),
        )
        .await?;
        assert!(!kept(CandidateList::Labels));
        Ok(())
    }

    #[tokio::test]
    async fn an_agent_may_edit_label_and_assign_but_nothing_else() -> anyhow::Result<()> {
        let h = harness(FakeTracker::new(IssueTrackerKind::GitHub)).await?;
        let id = &h.repo;
        call(
            &h.module,
            "issues.create",
            json!({ "repositoryId": id, "issue": { "title": "Crash" } }),
        )
        .await?;
        let agent = h.service.methods_for(Caller::Agent {
            client: None,
            tier: AgentTier::Launch,
        })?;
        let users = call(
            &agent,
            "issues.assignableUsers",
            json!({ "repositoryId": id }),
        )
        .await?;
        call(&agent, "issues.labels", json!({ "repositoryId": id })).await?;
        call(
            &agent,
            "issues.update",
            json!({ "repositoryId": id, "key": "1", "title": "Better" }),
        )
        .await?;
        call(
            &agent,
            "issues.setLabels",
            json!({ "repositoryId": id, "key": "1", "labels": ["bug"] }),
        )
        .await?;
        call(
            &agent,
            "issues.setAssignees",
            json!({ "repositoryId": id, "key": "1", "assignees": [users[0]["id"]] }),
        )
        .await?;
        let refused = [
            ("issues.delete", json!({ "key": "1" })),
            ("issues.pin", json!({ "key": "1" })),
            ("issues.unpin", json!({ "key": "1" })),
            (
                "issues.hideComment",
                json!({ "key": "1", "commentId": "c", "reason": "spam" }),
            ),
            (
                "issues.unhideComment",
                json!({ "key": "1", "commentId": "c" }),
            ),
            (
                "issues.updateComment",
                json!({ "key": "1", "commentId": "c", "body": "x" }),
            ),
            (
                "issues.deleteComment",
                json!({ "key": "1", "commentId": "c" }),
            ),
            ("issues.setType", json!({ "key": "1", "typeId": null })),
            (
                "issues.setMilestone",
                json!({ "key": "1", "milestoneId": null }),
            ),
            ("issues.milestones", json!({})),
            ("issues.types", json!({})),
        ];
        for (method, mut params) in refused {
            params["repositoryId"] = id.clone();
            assert!(
                call(&agent, method, params).await.is_err(),
                "{method} reached an agent"
            );
        }
        // The read-only tier reads the pickers' lists but writes nothing.
        let read_only = h.service.methods_for(Caller::Agent {
            client: None,
            tier: AgentTier::ReadOnly,
        })?;
        call(&read_only, "issues.labels", json!({ "repositoryId": id })).await?;
        assert!(
            call(
                &read_only,
                "issues.update",
                json!({ "repositoryId": id, "key": "1", "title": "x" })
            )
            .await
            .is_err()
        );
        Ok(())
    }
}
