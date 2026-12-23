//! A repository's pull requests, one listing per forge, for the composer's `#` menu (plan
//! 01a29437): the open ones newest first, the one a number names, and those a title search finds,
//! merged and closed ones included.

use ot_store::domain::{
    ForgeKind, PULL_REQUEST_LIST_LIMIT, PullRequestChecksState, PullRequestQuery,
    PullRequestVerdict, RepositoryPullRequest, RepositoryPullRequestState, newest_first,
    pull_request_rank,
};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::cli::parse_json;
use super::{AzureTracker, ForgejoTracker, GhTracker, GlabTracker};
use crate::{BoxFuture, IssueError};

/// The fields `gh` is asked for.
const GH_FIELDS: &str = "number,title,state,author,headRefName,baseRefName,url,createdAt,isCrossRepository,isDraft,labels,\
     reviewRequests,updatedAt,reviewDecision,statusCheckRollup";

/// Gitea's and Forgejo's default cap on a page, and how many pages a search reads.
const TEA_PAGE: usize = 50;
const TEA_SEARCH_PAGES: usize = 4;

/// The most pull requests `az` is asked for.
const AZ_TOP: &str = "200";

/// A repository's pull requests, on whatever forge it is.
pub trait PullRequestSource: Send + Sync {
    /// The pull requests `query` finds, best first ([`pull_request_rank`]), newest first among
    /// equals: the open ones for an empty query.
    fn pull_requests<'a>(
        &'a self,
        query: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<RepositoryPullRequest>, IssueError>>;

    /// Every pull request, whatever its state, newest first, at most
    /// [`PULL_REQUEST_LIST_LIMIT`]: what a search across repositories filters.
    fn all_pull_requests<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<RepositoryPullRequest>, IssueError>>;
}

/// A name a forge lists: a label.
#[derive(Debug, Deserialize)]
struct Named {
    name: Option<String>,
}

fn names(items: Vec<Named>) -> Vec<String> {
    items.into_iter().filter_map(|n| n.name).collect()
}

/// `found` as a listing returns it: without repeats, best first, capped.
pub(crate) fn listed(
    mut found: Vec<RepositoryPullRequest>,
    query: &PullRequestQuery,
    query_text: &str,
) -> Vec<RepositoryPullRequest> {
    newest_first(&mut found);
    found.dedup_by_key(|pull| pull.number);
    // A forge's own search matched the title its way: keep all of it.
    if !matches!(query, PullRequestQuery::Text(_) | PullRequestQuery::All) {
        found.retain(|pull| pull_request_rank(pull, query_text).is_some());
    }
    found.sort_by_key(|pull| pull_request_rank(pull, query_text).unwrap_or(u8::MAX));
    found.truncate(PULL_REQUEST_LIST_LIMIT);
    found
}

/// A failure to list `forge`'s pull requests, saying how to sign in when that is what is wrong.
pub(super) fn how_to_fix(forge: ForgeKind, err: IssueError) -> IssueError {
    let (login, cli) = match forge {
        ForgeKind::GitHub => ("gh auth login", "gh"),
        ForgeKind::GitLab => ("glab auth login", "glab"),
        ForgeKind::Forgejo => ("tea login add", "tea"),
        ForgeKind::AzureDevOps => ("az login", "az"),
        ForgeKind::Bitbucket => return err,
    };
    let name = forge.display_name();
    match err {
        IssueError::Unavailable(why) if why.contains("install") => IssueError::Unavailable(
            format!("{name} pull requests need `{cli}`: install it, then run `{login}`"),
        ),
        IssueError::Failed(why) => {
            let lower = why.to_lowercase();
            let signed_out = [
                "auth login",
                "not logged",
                "401",
                "unauthorized",
                "authentication",
                "az login",
                "az devops login",
                "login add",
            ]
            .iter()
            .any(|sign| lower.contains(sign));
            if signed_out {
                IssueError::Unavailable(format!("{name} is not signed in: run `{login}`"))
            } else {
                IssueError::Failed(why)
            }
        }
        other => other,
    }
}

/// [`PullRequestSource`] for an adapter with `fetch(query)`, its failures naming the fix.
macro_rules! source {
    ($tracker:ty, $forge:expr) => {
        impl PullRequestSource for $tracker {
            fn pull_requests<'a>(
                &'a self,
                query: &'a str,
                cancel: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<Vec<RepositoryPullRequest>, IssueError>> {
                Box::pin(async move {
                    let asked = PullRequestQuery::parse(query);
                    let found = self
                        .fetch(&asked, cancel)
                        .await
                        .map_err(|err| how_to_fix($forge, err))?;
                    Ok(listed(found, &asked, query))
                })
            }

            fn all_pull_requests<'a>(
                &'a self,
                cancel: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<Vec<RepositoryPullRequest>, IssueError>> {
                Box::pin(async move {
                    let found = self
                        .fetch(&PullRequestQuery::All, cancel)
                        .await
                        .map_err(|err| how_to_fix($forge, err))?;
                    Ok(listed(found, &PullRequestQuery::All, ""))
                })
            }
        }
    };
}

source!(GhTracker, ForgeKind::GitHub);
source!(GlabTracker, ForgeKind::GitLab);
source!(ForgejoTracker, ForgeKind::Forgejo);
source!(AzureTracker, ForgeKind::AzureDevOps);

/// No such pull request is nothing found, not a failure.
fn if_found<T>(result: Result<T, IssueError>) -> Result<Option<T>, IssueError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(IssueError::NotFound(_)) => Ok(None),
        Err(IssueError::Failed(why)) if why.contains("Could not resolve to a PullRequest") => {
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhPull {
    number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    author: Option<Login>,
    #[serde(default)]
    head_ref_name: String,
    base_ref_name: Option<String>,
    #[serde(default)]
    url: String,
    created_at: Option<String>,
    #[serde(default)]
    is_cross_repository: bool,
    is_draft: Option<bool>,
    #[serde(default)]
    labels: Vec<Named>,
    #[serde(default)]
    review_requests: Vec<GhReviewRequest>,
    updated_at: Option<String>,
    review_decision: Option<String>,
    #[serde(default)]
    status_check_rollup: Vec<GhCheck>,
}

/// One entry of `statusCheckRollup`: a check run (status, conclusion) or a commit status (state).
#[derive(Debug, Deserialize)]
struct GhCheck {
    status: Option<String>,
    conclusion: Option<String>,
    state: Option<String>,
}

/// The checks as one state: any failure fails, else any still running is pending, else passing.
fn gh_checks(checks: &[GhCheck]) -> Option<PullRequestChecksState> {
    if checks.is_empty() {
        return None;
    }
    let outcome = |c: &GhCheck| {
        c.conclusion
            .as_deref()
            .or(c.state.as_deref())
            .unwrap_or_default()
            .to_ascii_uppercase()
    };
    let failed = checks.iter().any(|c| {
        matches!(
            outcome(c).as_str(),
            "FAILURE" | "ERROR" | "TIMED_OUT" | "STARTUP_FAILURE" | "ACTION_REQUIRED"
        )
    });
    if failed {
        return Some(PullRequestChecksState::Failing);
    }
    let pending = checks.iter().any(|c| {
        let status = c.status.as_deref().unwrap_or_default().to_ascii_uppercase();
        matches!(
            status.as_str(),
            "QUEUED" | "IN_PROGRESS" | "PENDING" | "WAITING"
        ) || matches!(outcome(c).as_str(), "PENDING" | "EXPECTED")
    });
    Some(if pending {
        PullRequestChecksState::Pending
    } else {
        PullRequestChecksState::Passing
    })
}

/// A user or a team a review was asked of.
#[derive(Debug, Deserialize)]
struct GhReviewRequest {
    login: Option<String>,
    slug: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Login {
    login: Option<String>,
}

impl From<GhPull> for RepositoryPullRequest {
    fn from(raw: GhPull) -> Self {
        Self {
            number: raw.number,
            title: raw.title,
            state: match raw.state.as_str() {
                "MERGED" => RepositoryPullRequestState::Merged,
                "CLOSED" => RepositoryPullRequestState::Closed,
                _ => RepositoryPullRequestState::Open,
            },
            author: raw.author.and_then(|a| a.login),
            branch: raw.head_ref_name,
            base: raw.base_ref_name.filter(|b| !b.is_empty()),
            url: raw.url,
            created_at: raw.created_at,
            from_fork: raw.is_cross_repository,
            repository_id: None,
            draft: raw.is_draft,
            labels: names(raw.labels),
            review_requested: raw
                .review_requests
                .into_iter()
                .filter_map(|r| r.login.or(r.slug).or(r.name))
                .collect(),
            updated_at: raw.updated_at,
            checks: gh_checks(&raw.status_check_rollup),
            review: match raw.review_decision.as_deref() {
                Some("APPROVED") => Some(PullRequestVerdict::Approved),
                Some("CHANGES_REQUESTED") => Some(PullRequestVerdict::ChangesRequested),
                Some("REVIEW_REQUIRED") => Some(PullRequestVerdict::ReviewRequired),
                _ => None,
            },
        }
    }
}

impl GhTracker {
    async fn gh_list(
        &self,
        search: Option<&str>,
        all: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        let limit = PULL_REQUEST_LIST_LIMIT.to_string();
        let state = if search.is_some() || all {
            "all"
        } else {
            "open"
        };
        let mut args = vec![
            "pr", "list", "--state", state, "--limit", &limit, "--json", GH_FIELDS,
        ];
        let search = search.map(|words| format!("{words} in:title sort:created-desc"));
        if let Some(search) = &search {
            args.extend(["--search", search]);
        }
        let out = self.gh(&args, None, cancel).await?;
        let pulls: Vec<GhPull> = parse_json("gh", &out)?;
        Ok(pulls.into_iter().map(Into::into).collect())
    }

    async fn fetch(
        &self,
        query: &PullRequestQuery,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        match query {
            PullRequestQuery::Open => self.gh_list(None, false, cancel).await,
            PullRequestQuery::All => self.gh_list(None, true, cancel).await,
            PullRequestQuery::Text(words) => self.gh_list(Some(words), false, cancel).await,
            PullRequestQuery::Number(number) => {
                let number = number.to_string();
                let args = ["pr", "view", &number, "--json", GH_FIELDS];
                let one = async { if_found(self.gh(&args, None, cancel).await) };
                let (mut found, one) = tokio::try_join!(self.gh_list(None, false, cancel), one)?;
                if let Some(out) = one {
                    found.push(parse_json::<GhPull>("gh", &out)?.into());
                }
                Ok(found)
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct GlabPull {
    iid: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    author: Option<Username>,
    #[serde(default)]
    source_branch: String,
    target_branch: Option<String>,
    #[serde(default)]
    web_url: String,
    created_at: Option<String>,
    source_project_id: Option<u64>,
    target_project_id: Option<u64>,
    draft: Option<bool>,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    reviewers: Vec<Username>,
    updated_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Username {
    username: Option<String>,
}

impl From<GlabPull> for RepositoryPullRequest {
    fn from(raw: GlabPull) -> Self {
        Self {
            number: raw.iid,
            title: raw.title,
            state: match raw.state.as_str() {
                "merged" => RepositoryPullRequestState::Merged,
                "closed" => RepositoryPullRequestState::Closed,
                _ => RepositoryPullRequestState::Open,
            },
            author: raw.author.and_then(|a| a.username),
            branch: raw.source_branch,
            base: raw.target_branch.filter(|b| !b.is_empty()),
            url: raw.web_url,
            created_at: raw.created_at,
            from_fork: matches!(
                (raw.source_project_id, raw.target_project_id),
                (Some(source), Some(target)) if source != target
            ),
            repository_id: None,
            draft: raw.draft,
            labels: raw.labels,
            review_requested: raw
                .reviewers
                .into_iter()
                .filter_map(|r| r.username)
                .collect(),
            updated_at: raw.updated_at,
            checks: None,
            review: None,
        }
    }
}

impl GlabTracker {
    async fn glab_list(
        &self,
        search: Option<&str>,
        all: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        let state = if search.is_some() || all {
            "all"
        } else {
            "opened"
        };
        let mut endpoint = format!(
            "projects/:fullpath/merge_requests?state={state}&per_page={PULL_REQUEST_LIST_LIMIT}\
             &order_by=created_at&sort=desc"
        );
        if let Some(words) = search {
            endpoint.push_str("&in=title&search=");
            endpoint.push_str(&super::gitlab::encode(words));
        }
        let out = self.get_json(&endpoint, cancel).await?;
        let pulls: Vec<GlabPull> = parse_json("glab", &out)?;
        Ok(pulls.into_iter().map(Into::into).collect())
    }

    async fn fetch(
        &self,
        query: &PullRequestQuery,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        match query {
            PullRequestQuery::Open => self.glab_list(None, false, cancel).await,
            PullRequestQuery::All => self.glab_list(None, true, cancel).await,
            PullRequestQuery::Text(words) => self.glab_list(Some(words), false, cancel).await,
            PullRequestQuery::Number(number) => {
                let endpoint = format!("projects/:fullpath/merge_requests/{number}");
                let one = async { if_found(self.get_json(&endpoint, cancel).await) };
                let (mut found, one) = tokio::try_join!(self.glab_list(None, false, cancel), one)?;
                if let Some(out) = one {
                    found.push(parse_json::<GlabPull>("glab", &out)?.into());
                }
                Ok(found)
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct TeaPull {
    number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    merged: bool,
    user: Option<Login>,
    head: Option<TeaHead>,
    base: Option<TeaHead>,
    #[serde(default)]
    html_url: String,
    created_at: Option<String>,
    updated_at: Option<String>,
    #[serde(default)]
    labels: Vec<Named>,
    #[serde(default)]
    requested_reviewers: Vec<Login>,
}

#[derive(Debug, Deserialize)]
struct TeaHead {
    #[serde(default, rename = "ref")]
    name: String,
    #[serde(default)]
    label: String,
    repo_id: Option<u64>,
}

impl From<TeaPull> for RepositoryPullRequest {
    fn from(raw: TeaPull) -> Self {
        let from_fork = matches!(
            (raw.head.as_ref().and_then(|h| h.repo_id), raw.base.as_ref().and_then(|b| b.repo_id)),
            (Some(head), Some(base)) if head != base
        );
        // Once the branch is deleted the ref is the forge's own (`refs/pull/9/head`); the label
        // still names the branch.
        let base = raw
            .base
            .as_ref()
            .map(|b| b.name.clone())
            .filter(|b| !b.is_empty());
        let branch = raw.head.map_or_else(String::new, |head| {
            if head.name.starts_with("refs/pull/") && !head.label.is_empty() {
                head.label
            } else {
                head.name
            }
        });
        Self {
            number: raw.number,
            title: raw.title,
            state: if raw.merged {
                RepositoryPullRequestState::Merged
            } else if raw.state == "closed" {
                RepositoryPullRequestState::Closed
            } else {
                RepositoryPullRequestState::Open
            },
            author: raw.user.and_then(|u| u.login),
            branch,
            base,
            url: raw.html_url,
            created_at: raw.created_at,
            from_fork,
            repository_id: None,
            draft: None,
            labels: names(raw.labels),
            review_requested: raw
                .requested_reviewers
                .into_iter()
                .filter_map(|r| r.login)
                .collect(),
            updated_at: raw.updated_at,
            checks: None,
            review: None,
        }
    }
}

impl ForgejoTracker {
    /// Up to `pages` pages of the pull requests in `state`. The API searches no titles, so a
    /// search matches what these hold.
    async fn tea_list(
        &self,
        login: &str,
        state: &str,
        pages: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        let mut found = Vec::new();
        for page in 1..=pages {
            let endpoint = format!(
                "{}/pulls?state={state}&limit={TEA_PAGE}&page={page}",
                self.repo_path()
            );
            let value = self.api(login, "GET", &endpoint, None, cancel).await?;
            let pulls: Vec<TeaPull> = serde_json::from_value(value).map_err(|err| {
                IssueError::Failed(format!("tea api printed something unexpected: {err}"))
            })?;
            let full = pulls.len() >= TEA_PAGE;
            found.extend(pulls.into_iter().map(RepositoryPullRequest::from));
            if !full {
                break;
            }
        }
        Ok(found)
    }

    async fn fetch(
        &self,
        query: &PullRequestQuery,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        let login = self.login(cancel).await?;
        match query {
            PullRequestQuery::Open => self.tea_list(&login, "open", 1, cancel).await,
            PullRequestQuery::All => self.tea_list(&login, "all", TEA_SEARCH_PAGES, cancel).await,
            PullRequestQuery::Text(words) => {
                let mut found = self
                    .tea_list(&login, "all", TEA_SEARCH_PAGES, cancel)
                    .await?;
                found.retain(|pull| pull_request_rank(pull, words).is_some());
                Ok(found)
            }
            PullRequestQuery::Number(number) => {
                let endpoint = format!("{}/pulls/{number}", self.repo_path());
                let one =
                    async { if_found(self.api(&login, "GET", &endpoint, None, cancel).await) };
                let (mut found, one) =
                    tokio::try_join!(self.tea_list(&login, "open", 1, cancel), one)?;
                if let Some(value) = one {
                    let pull: TeaPull = serde_json::from_value(value).map_err(|err| {
                        IssueError::Failed(format!("tea api printed something unexpected: {err}"))
                    })?;
                    found.push(pull.into());
                }
                Ok(found)
            }
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzPull {
    pull_request_id: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    status: String,
    created_by: Option<AzUser>,
    #[serde(default)]
    source_ref_name: String,
    target_ref_name: Option<String>,
    creation_date: Option<String>,
    repository: Option<AzRepository>,
    /// Set when the source branch is in a fork.
    fork_source: Option<serde_json::Value>,
    is_draft: Option<bool>,
    #[serde(default)]
    labels: Vec<Named>,
    #[serde(default)]
    reviewers: Vec<AzUser>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AzUser {
    unique_name: Option<String>,
    display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AzRepository {
    name: Option<String>,
}

impl AzureTracker {
    /// `az` lists no web address: it is the repository's page and the pull request's number.
    fn pull_from(&self, raw: AzPull) -> RepositoryPullRequest {
        RepositoryPullRequest {
            number: raw.pull_request_id,
            title: raw.title,
            state: match raw.status.as_str() {
                "completed" => RepositoryPullRequestState::Merged,
                "abandoned" => RepositoryPullRequestState::Closed,
                _ => RepositoryPullRequestState::Open,
            },
            author: raw
                .created_by
                .and_then(|user| user.display_name.or(user.unique_name)),
            branch: raw
                .source_ref_name
                .strip_prefix("refs/heads/")
                .unwrap_or(&raw.source_ref_name)
                .to_owned(),
            base: raw
                .target_ref_name
                .map(|b| b.strip_prefix("refs/heads/").unwrap_or(&b).to_owned())
                .filter(|b| !b.is_empty()),
            url: format!("{}/pullrequest/{}", self.web_url, raw.pull_request_id),
            created_at: raw.creation_date,
            from_fork: raw.fork_source.is_some_and(|fork| !fork.is_null()),
            repository_id: None,
            draft: raw.is_draft,
            labels: names(raw.labels),
            review_requested: raw
                .reviewers
                .into_iter()
                .filter_map(|user| user.unique_name.or(user.display_name))
                .collect(),
            updated_at: None,
            checks: None,
            review: None,
        }
    }

    async fn az_list(
        &self,
        status: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        let out = self
            .az(
                &[
                    "repos",
                    "pr",
                    "list",
                    "--project",
                    &self.project,
                    "--repository",
                    &self.repository,
                    "--status",
                    status,
                    "--top",
                    AZ_TOP,
                ],
                cancel,
            )
            .await?;
        let pulls: Vec<AzPull> = parse_json("az", &out)?;
        Ok(pulls.into_iter().map(|raw| self.pull_from(raw)).collect())
    }

    async fn fetch(
        &self,
        query: &PullRequestQuery,
        cancel: &CancellationToken,
    ) -> Result<Vec<RepositoryPullRequest>, IssueError> {
        match query {
            PullRequestQuery::Open => self.az_list("active", cancel).await,
            PullRequestQuery::All => self.az_list("all", cancel).await,
            PullRequestQuery::Text(words) => {
                // `az` searches no titles.
                let mut found = self.az_list("all", cancel).await?;
                found.retain(|pull| pull_request_rank(pull, words).is_some());
                Ok(found)
            }
            PullRequestQuery::Number(number) => {
                let id = number.to_string();
                let args = ["repos", "pr", "show", "--id", &id];
                let one = async { if_found(self.az(&args, cancel).await) };
                let (mut found, one) = tokio::try_join!(self.az_list("active", cancel), one)?;
                if let Some(out) = one {
                    let raw: AzPull = parse_json("az", &out)?;
                    // An id is the organization's, not the repository's.
                    let here = raw
                        .repository
                        .as_ref()
                        .and_then(|r| r.name.as_deref())
                        .is_some_and(|name| name.eq_ignore_ascii_case(&self.repository));
                    if here {
                        found.push(self.pull_from(raw));
                    }
                }
                Ok(found)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::cli::stub::Bin;
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const GH_LIST: &str = include_str!("pull_fixtures/github_list.json");
    const GH_VIEW: &str = include_str!("pull_fixtures/github_view.json");
    const GLAB_LIST: &str = include_str!("pull_fixtures/gitlab_list.json");
    const TEA_LIST: &str = include_str!("pull_fixtures/forgejo_list.json");
    const AZ_LIST: &str = include_str!("pull_fixtures/azure_list.json");

    fn heredoc(json: &str) -> String {
        format!("cat <<'JSON'\n{json}\nJSON\n")
    }

    fn numbers(pulls: &[RepositoryPullRequest]) -> Vec<u64> {
        pulls.iter().map(|p| p.number).collect()
    }

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|&item| item.to_owned()).collect()
    }

    #[tokio::test]
    async fn github_lists_open_ones_searches_titles_and_finds_a_number() -> TestResult {
        let bin = Bin::new()?;
        let script = format!(
            "case \"$1 $2\" in\n'pr list') {};;\n'pr view') case \"$3\" in 1) {};; *) echo 'GraphQL: \
             Could not resolve to a PullRequest with the number of 9.' >&2; exit 1;; esac;;\nesac",
            heredoc(GH_LIST),
            heredoc(GH_VIEW),
        );
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None).with_repo("o/r");
        tracker.gh = bin.stub("gh", &script)?.into_os_string();
        let cancel = CancellationToken::new();

        let open = tracker.pull_requests("", &cancel).await?;
        assert_eq!(numbers(&open), [293, 292]);
        assert_eq!(
            open[0].branch,
            "ot/handoff-followups-pointer-subagent-docs-01a296c9"
        );
        assert_eq!(open[0].author.as_deref(), Some("visormatt"));
        assert_eq!(open[0].url, "https://github.com/OpenThrottle/apex/pull/293");
        assert_eq!(
            open.iter().map(|p| p.from_fork).collect::<Vec<_>>(),
            [false, true]
        );
        assert_eq!(
            bin.calls("gh")[0],
            argv(&[
                "pr", "list", "--state", "open", "--limit", "100", "--json", GH_FIELDS, "--repo",
                "o/r",
            ])
        );

        tracker.pull_requests("activity log", &cancel).await?;
        let search = &bin.calls("gh")[1];
        assert!(search.contains(&"all".to_owned()), "{search:?}");
        assert!(
            search.contains(&"activity log in:title sort:created-desc".to_owned()),
            "{search:?}"
        );

        let one = tracker.pull_requests("#1", &cancel).await?;
        assert_eq!(numbers(&one), [1]);
        assert_eq!(one[0].state, RepositoryPullRequestState::Merged);
        // A number nothing has is nothing found.
        assert!(tracker.pull_requests("9", &cancel).await?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_signed_out_or_missing_cli_says_how_to_fix_it() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None);
        tracker.gh = bin
            .stub(
                "gh",
                "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2; exit 4",
            )?
            .into_os_string();
        let cancel = CancellationToken::new();
        let signed_out = tracker.pull_requests("", &cancel).await;
        assert!(
            matches!(&signed_out, Err(IssueError::Unavailable(why))
                if why == "GitHub is not signed in: run `gh auth login`"),
            "{signed_out:?}"
        );
        tracker.gh = "ot-no-such-gh".into();
        let missing = tracker.pull_requests("", &cancel).await;
        assert!(
            matches!(&missing, Err(IssueError::Unavailable(why))
                if why.contains("install it, then run `gh auth login`")),
            "{missing:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn gitlab_reads_merge_requests() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker =
            GlabTracker::new(bin.path().to_path_buf(), None).with_project("gitlab-org/cli");
        tracker.glab = bin.stub("glab", &heredoc(GLAB_LIST))?.into_os_string();
        let cancel = CancellationToken::new();

        let found = tracker.pull_requests("arm", &cancel).await?;
        // A title that holds the word comes before one only the forge's search matched.
        assert_eq!(numbers(&found), [4812, 4817]);
        assert_eq!(found[0].state, RepositoryPullRequestState::Merged);
        assert_eq!(found[0].branch, "jmc-env-oauth-switch-arm");
        assert_eq!(found[0].author.as_deref(), Some("jay_mccure"));
        // A source project other than the target is a fork.
        assert_eq!(
            found.iter().map(|p| p.from_fork).collect::<Vec<_>>(),
            [false, true]
        );
        // Nothing asked lists open ones only.
        assert_eq!(numbers(&tracker.pull_requests("", &cancel).await?), [4817]);
        let calls = bin.calls("glab");
        assert_eq!(
            calls[0][3],
            "projects/gitlab-org%2Fcli/merge_requests?state=all&per_page=100\
             &order_by=created_at&sort=desc&in=title&search=arm"
        );
        assert!(calls[1][3].contains("state=opened"), "{calls:?}");
        Ok(())
    }

    #[tokio::test]
    async fn forgejo_filters_titles_itself_and_keeps_a_deleted_branchs_name() -> TestResult {
        let bin = Bin::new()?;
        let script = format!(
            "case \"$1\" in\nlogin) echo '[{{\"name\":\"main\",\"url\":\"https://codeberg.org\"}}]';;\n\
             *) {};;\nesac",
            heredoc(TEA_LIST)
        );
        let mut tracker = ForgejoTracker::for_remote(
            bin.path().to_path_buf(),
            "https://codeberg.org/forgejo/forgejo",
        )
        .ok_or("a remote")?;
        tracker.path = None;
        tracker.tea = bin.stub("tea", &script)?.into_os_string();
        let cancel = CancellationToken::new();

        let found = tracker.pull_requests("flake", &cancel).await?;
        assert_eq!(numbers(&found), [15736]);
        assert_eq!(found[0].state, RepositoryPullRequestState::Merged);
        assert_eq!(found[0].branch, "bump-flake");
        assert_eq!(
            bin.calls("tea")[1],
            argv(&[
                "api",
                "--login",
                "main",
                "/repos/forgejo/forgejo/pulls?state=all&limit=50&page=1",
            ])
        );
        let open = tracker.pull_requests("", &cancel).await?;
        assert_eq!(numbers(&open), [15737]);
        assert_eq!(open[0].branch, "fix-mariadb-testing");
        assert!(open[0].from_fork && !found[0].from_fork);
        Ok(())
    }

    #[tokio::test]
    async fn azure_reads_pull_requests_and_builds_their_urls() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = AzureTracker::for_remote(
            bin.path().to_path_buf(),
            "https://dev.azure.com/acme/proj/_git/app",
        )
        .ok_or("a remote")?;
        tracker.az = bin.stub("az", &heredoc(AZ_LIST))?.into_os_string();
        let cancel = CancellationToken::new();

        let found = tracker.pull_requests("the", &cancel).await?;
        assert_eq!(numbers(&found), [22, 17, 9]);
        assert_eq!(found[0].branch, "fix/launch");
        assert_eq!(found[0].author.as_deref(), Some("Alice"));
        assert_eq!(found[1].state, RepositoryPullRequestState::Merged);
        assert_eq!(found[2].state, RepositoryPullRequestState::Closed);
        assert_eq!(
            found.iter().map(|p| p.from_fork).collect::<Vec<_>>(),
            [false, true, false]
        );
        assert_eq!(
            found[0].url,
            "https://dev.azure.com/acme/proj/_git/app/pullrequest/22"
        );
        let call = &bin.calls("az")[0];
        assert!(
            call.windows(2).any(|w| w == ["--repository", "app"]),
            "{call:?}"
        );
        Ok(())
    }
}
