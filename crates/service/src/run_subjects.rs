//! What a run is about, from what a person or a script calls it (plan a499dbeb, A15 and A16).
//!
//! An issue has one URL, but several repositories can share its tracker (a Linear team, a Jira site, an
//! Azure DevOps project), and a run's subject names one of them. So a search asks for the issue in every
//! repository whose issues are in the same [`Place`], and its key and its URL find the same runs.
//! Searching never asks a service.

use std::time::Duration;

use ot_api::domain::{
    AutomationRun, AutomationRunId, AutomationRunTrigger, IssueTrackerKind, Repository,
    RepositoryId, RunSubject, SettingKey, issue_key, issue_key_from_url, jira_site_host,
    normalize_remote_url, pull_request_url_number,
};
use ot_api::{ApiError, RpcResult, RunSubjectName};
use ot_loop::AzureRepo;
use ot_store::StoreError;
use url::Url;

use crate::Service;
use crate::rpc::store_error;

/// How long a script waits for an issue's title before the subject does without.
const READ_LIMIT: Duration = Duration::from_secs(20);
/// The longest URL a run may be about.
const URL_MAX: usize = 2048;

/// Where issues or pull requests are, whatever repository they are seen from. Lower-cased.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    Linear,
    /// Its site's host.
    Jira(String),
    /// An organization's project, whose work items its repositories share.
    AzureProject(String, String),
    /// A repository on its forge, by its normalized remote.
    Repository(String),
}

impl Place {
    fn repository(remote: &str) -> Option<Self> {
        let remote = match AzureRepo::parse(remote) {
            // Both hosts an organization is served from.
            Some(azure) => format!(
                "{}/{}/_git/{}",
                azure_org(&azure.org_url)?,
                azure.project,
                azure.repo
            ),
            None => normalize_remote_url(remote)?,
        };
        Some(Self::Repository(remote.to_lowercase()))
    }

    fn azure_project(org_url: &str, project: &str) -> Option<Self> {
        let org = azure_org(org_url)?;
        Some(Self::AzureProject(org, project.to_lowercase()))
    }
}

/// The organization of `https://dev.azure.com/acme` or `https://acme.visualstudio.com`.
fn azure_org(url: &str) -> Option<String> {
    let rest = url.to_lowercase();
    let rest = rest.strip_prefix("https://")?.trim_end_matches('/');
    let org = match rest.strip_prefix("dev.azure.com/") {
        Some(org) => org,
        None => rest.strip_suffix(".visualstudio.com")?,
    };
    Some(org.to_owned())
}

/// What a URL names on a service apex knows the shape of.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Named {
    Issue(Place, String),
    PullRequest(Place, u64),
}

/// The part of `url` before the first path segment that is one of `marks`.
fn before(url: &str, marks: &[&str]) -> Option<String> {
    let url = url.split(['?', '#']).next()?;
    let (origin, path) = url.split_once("://")?;
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    // From the end: an owner or a repository may be called `issues` too.
    let at = parts.iter().rposition(|part| marks.contains(part))?;
    let parts = match parts.get(..at)? {
        // GitLab puts a dash between the project and its pages.
        [project @ .., "-"] => project,
        project => project,
    };
    Some(format!("{origin}://{}", parts.join("/")))
}

fn named(url: &Url) -> Option<Named> {
    let host = url.host_str()?.to_lowercase();
    let text = url.as_str();
    if let Some(number) = pull_request_url_number(text) {
        let home = before(text, &["pull", "pulls", "merge_requests", "pullrequest"])?;
        return Some(Named::PullRequest(Place::repository(&home)?, number));
    }
    let key = issue_key_from_url(text)?;
    let place = if host == "linear.app" {
        Place::Linear
    } else if let Some(project) = before(text, &["_workitems"]) {
        // Read as the remote of a repository named as its project is.
        let azure = AzureRepo::parse(&format!("{project}/_git/x"))?;
        Place::azure_project(&azure.org_url, &azure.project)?
    } else if key.contains('-') {
        Place::Jira(jira_site_host(text)?)
    } else {
        Place::repository(&before(text, &["issues"])?)?
    };
    Some(Named::Issue(place, key))
}

/// What a person wrote for a subject.
#[derive(Debug)]
enum Written {
    Key(String),
    Url(Url),
}

fn written(text: &str) -> RpcResult<Written> {
    let refuse = |why: String| Err(ApiError::Invalid(why).into());
    let text = text.trim();
    if text.len() > URL_MAX {
        return refuse(format!("a subject has at most {URL_MAX} characters"));
    }
    if let Some(key) = issue_key(text) {
        return Ok(Written::Key(key));
    }
    match Url::parse(text) {
        Ok(url) if !matches!(url.scheme(), "http" | "https") => refuse(format!(
            "{text:?} cannot be a subject: a URL must be http or https"
        )),
        Ok(url) if !url.username().is_empty() || url.password().is_some() => {
            refuse("a subject's URL cannot hold a user name or a password".to_owned())
        }
        Ok(url) => Ok(Written::Url(url)),
        Err(_) => refuse(format!(
            "{text:?} is neither an issue's key (42, ENG-42) nor an http or https URL"
        )),
    }
}

fn pull_request_ref(repository_id: RepositoryId, number: u64) -> String {
    RunSubject::PullRequest {
        repository_id,
        number,
        title: String::new(),
        url: String::new(),
    }
    .reference()
}

fn issue_ref(repository_id: RepositoryId, key: &str) -> String {
    RunSubject::Issue {
        repository_id,
        // Neither is part of it.
        tracker: IssueTrackerKind::GitHub,
        key: key.to_owned(),
        title: String::new(),
        url: String::new(),
    }
    .reference()
}

impl Service {
    /// Where a repository's issues are, and whose they are. `None` when its tracker cannot be told.
    async fn issue_place(
        &self,
        repository: &Repository,
    ) -> Result<Option<(IssueTrackerKind, Place)>, StoreError> {
        let Ok(kind) = self.issues.kind_of(repository).await else {
            return Ok(None);
        };
        let remote = repository.remote_url.as_deref();
        let place = match kind {
            IssueTrackerKind::Linear => Some(Place::Linear),
            IssueTrackerKind::Jira => self
                .store
                .resolve_setting(SettingKey::IssuesJiraSite, Some(repository.id))
                .await?
                .value
                .as_str()
                .and_then(jira_site_host)
                .map(Place::Jira),
            IssueTrackerKind::AzureDevOps => remote
                .and_then(AzureRepo::parse)
                .and_then(|azure| Place::azure_project(&azure.org_url, &azure.project)),
            IssueTrackerKind::GitHub | IssueTrackerKind::GitLab | IssueTrackerKind::Forgejo => {
                remote.and_then(Place::repository)
            }
        };
        Ok(place.map(|place| (kind, place)))
    }

    /// The repositories whose issues are in `place`, each with its tracker.
    async fn repositories_at(
        &self,
        place: &Place,
    ) -> Result<Vec<(RepositoryId, IssueTrackerKind)>, StoreError> {
        let mut found = Vec::new();
        for repository in self.store.list_repositories(true).await? {
            if let Some((kind, at)) = self.issue_place(&repository).await?
                && at == *place
            {
                found.push((repository.id, kind));
            }
        }
        Ok(found)
    }

    async fn pull_request_repositories(
        &self,
        place: &Place,
    ) -> Result<Vec<RepositoryId>, StoreError> {
        let repositories = self.store.list_repositories(true).await?;
        Ok(repositories
            .into_iter()
            .filter(|repository| {
                let remote = repository.remote_url.as_deref();
                remote.and_then(Place::repository).as_ref() == Some(place)
            })
            .map(|repository| repository.id)
            .collect())
    }

    /// Every [`RunSubject::reference`] that what `name` calls may have.
    pub(crate) async fn subject_references(&self, name: &RunSubjectName) -> RpcResult<Vec<String>> {
        let mut references = Vec::new();
        let issue = match name {
            RunSubjectName::Thread { chat_id } => {
                return Ok(vec![RunSubject::Thread { chat_id: *chat_id }.reference()]);
            }
            RunSubjectName::PullRequest {
                repository_id,
                number,
            } => return Ok(vec![pull_request_ref(*repository_id, *number)]),
            RunSubjectName::Issue { repository_id, key } => {
                let key = issue_key(key).unwrap_or_else(|| key.clone());
                references.push(issue_ref(*repository_id, &key));
                let repository = self.store.get_repository(*repository_id).await;
                match repository.map_err(store_error)? {
                    Some(repository) => self
                        .issue_place(&repository)
                        .await
                        .map_err(store_error)?
                        .map(|(_, place)| (place, key)),
                    None => None,
                }
            }
            RunSubjectName::Text { text } => match written(text)? {
                // Which repository's is not said, so any one's.
                Written::Key(key) => {
                    let all = self.store.list_repositories(true).await;
                    for repository in all.map_err(store_error)? {
                        references.push(issue_ref(repository.id, &key));
                    }
                    return Ok(references);
                }
                Written::Url(url) => {
                    let item = named(&url);
                    // Also of a run from before its repository was known.
                    references.push(RunSubject::Url { url: url.into() }.reference());
                    match item {
                        Some(Named::Issue(place, key)) => Some((place, key)),
                        Some(Named::PullRequest(place, number)) => {
                            let found = self.pull_request_repositories(&place).await;
                            for id in found.map_err(store_error)? {
                                references.push(pull_request_ref(id, number));
                            }
                            None
                        }
                        None => None,
                    }
                }
            },
        };
        if let Some((place, key)) = issue {
            for (id, _) in self.repositories_at(&place).await.map_err(store_error)? {
                let reference = issue_ref(id, &key);
                if !references.contains(&reference) {
                    references.push(reference);
                }
            }
        }
        Ok(references)
    }

    /// Say what the running command `run_id` is about, for its script.
    pub(crate) async fn set_run_subject(
        &self,
        run_id: AutomationRunId,
        name: &RunSubjectName,
    ) -> RpcResult<AutomationRun> {
        self.commands.running(run_id).map_err(ApiError::Invalid)?;
        let subject = self.subject_of(run_id, name).await?;
        self.store
            .set_command_subject(run_id, &subject, self.now())
            .await
            .map_err(store_error)
    }

    async fn subject_of(
        &self,
        run_id: AutomationRunId,
        name: &RunSubjectName,
    ) -> RpcResult<RunSubject> {
        match name {
            RunSubjectName::Thread { chat_id } => {
                self.require_chat(*chat_id).await?;
                Ok(RunSubject::Thread { chat_id: *chat_id })
            }
            RunSubjectName::Issue { repository_id, key } => {
                self.read_subject(*repository_id, AutomationRunTrigger::Issue, key)
                    .await
            }
            RunSubjectName::PullRequest {
                repository_id,
                number,
            } => {
                let kind = AutomationRunTrigger::PullRequest;
                self.read_subject(*repository_id, kind, &number.to_string())
                    .await
            }
            RunSubjectName::Text { text } => match written(text)? {
                Written::Key(key) => {
                    let repository = self.run_repository(run_id).await?;
                    self.read_subject(repository, AutomationRunTrigger::Issue, &key)
                        .await
                }
                Written::Url(url) => self.subject_at(run_id, url).await,
            },
        }
    }

    /// The repository the run's automation works in.
    async fn run_repository(&self, run_id: AutomationRunId) -> RpcResult<RepositoryId> {
        let missing = || ApiError::NotFound("automation run".to_owned());
        let run = self.store.get_automation_run(run_id).await;
        let run = run.map_err(store_error)?.ok_or_else(missing)?;
        let automation = self.store.get_automation(run.automation_id).await;
        let automation = automation.map_err(store_error)?.ok_or_else(missing)?;
        Ok(automation.draft.workspace.repository_id())
    }

    async fn read_subject(
        &self,
        repository: RepositoryId,
        kind: AutomationRunTrigger,
        key: &str,
    ) -> RpcResult<RunSubject> {
        let read = async {
            let source = self.item_source(repository, kind).await?;
            let item = source.read(repository, key).await;
            item.map(|item| item.subject())
                .map_err(crate::pull_requests::detail_error)
        };
        tokio::time::timeout(READ_LIMIT, read)
            .await
            .unwrap_or_else(|_| {
                Err(ApiError::Invalid(format!("reading {key} took too long")).into())
            })
    }

    /// What is at `url`: an issue or a pull request of a repository here, the run's own before
    /// another that shares its tracker, else the URL itself. One that cannot be read now is the
    /// subject all the same, without its title: its service being away is no reason to fail a script.
    async fn subject_at(&self, run_id: AutomationRunId, url: Url) -> RpcResult<RunSubject> {
        let own = self.run_repository(run_id).await?;
        let (kind, key, found) = match named(&url) {
            None => return Ok(RunSubject::Url { url: url.into() }),
            Some(Named::Issue(place, key)) => {
                let found = self.repositories_at(&place).await.map_err(store_error)?;
                (AutomationRunTrigger::Issue, key, found)
            }
            Some(Named::PullRequest(place, number)) => {
                let found = self.pull_request_repositories(&place).await;
                let found = found.map_err(store_error)?;
                // The tracker is no part of a pull request's subject.
                let found = found.into_iter().map(|id| (id, IssueTrackerKind::GitHub));
                let kind = AutomationRunTrigger::PullRequest;
                (kind, number.to_string(), found.collect())
            }
        };
        let own = found.iter().find(|(id, _)| *id == own);
        let Some(&(repository_id, tracker)) = own.or(found.first()) else {
            return Ok(RunSubject::Url { url: url.into() });
        };
        match self.read_subject(repository_id, kind, &key).await {
            Ok(subject) => Ok(subject),
            Err(err) => {
                tracing::info!(run = %run_id, why = err.message(), "a run's subject has no title");
                Ok(match key.parse() {
                    Ok(number) if kind == AutomationRunTrigger::PullRequest => {
                        RunSubject::PullRequest {
                            repository_id,
                            number,
                            title: String::new(),
                            url: url.into(),
                        }
                    }
                    _ => RunSubject::Issue {
                        repository_id,
                        tracker,
                        key,
                        title: String::new(),
                        url: url.into(),
                    },
                })
            }
        }
    }
}

#[cfg(test)]
mod tests;
