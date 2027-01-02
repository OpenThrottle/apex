//! One pull request in full, from each forge (plan 01a2a1b0): its state, branches, description,
//! mergeability, reviewers, review threads, conversation, checks and commits. Its files are read by the
//! page (`pull_files`). A field a forge does not report is `None`; a list it cannot read is `None`
//! rather than empty.
//!
//! Only the pull request's own record has to be read. Any other part that fails is named in
//! [`PullRequestDetail::missing`] with a reason in plain words, and the rest is returned.

use ot_store::domain::{
    ForgeKind, MergeMethod, MissingPullRequestPart, PullRequestCheck, PullRequestCheckState,
    PullRequestComment, PullRequestCommit, PullRequestDetail, PullRequestFilesPage,
    PullRequestMergeability, PullRequestPart, PullRequestRef, PullRequestReviewState,
    PullRequestReviewThread, PullRequestReviewer, RepositoryPullRequest,
    RepositoryPullRequestState,
};
use serde::Deserialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::cli::parse_json;
use super::pull_files::gl_changes_count;
use super::pulls::{AzPull, GlabPull, TeaPull};
use super::{AzureTracker, ForgejoTracker, GhTracker, GlabTracker};
use crate::{BoxFuture, IssueError};

/// One pull request with everything its forge says of it.
pub trait PullRequestDetailSource: Send + Sync {
    /// Pull request `number` in full, but for its files: only how many it changes. A number the
    /// forge does not have is `IssueError::Failed` saying so.
    fn pull_request_detail<'a>(
        &'a self,
        number: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequestDetail, IssueError>>;

    /// One page of the files `number` changes, with their patches: the first, or the one `cursor`
    /// (the page before's `next`) asks for. When the pull request moved since that page, the first
    /// page again, marked `restarted`. A failure is in words for a person.
    fn pull_request_files<'a>(
        &'a self,
        number: u64,
        cursor: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequestFilesPage, IssueError>>;
}

/// What a forge without a reader answers: Bitbucket has no CLI `ot-issues` drives, and no
/// Bitbucket credential is held for it.
#[must_use]
pub fn unsupported_pull_request_detail(forge: ForgeKind) -> IssueError {
    IssueError::Unsupported {
        forge,
        what: "reading a pull request in full".to_owned(),
    }
}

/// `None` for an empty or blank string.
pub(super) fn some(text: impl Into<String>) -> Option<String> {
    let text = text.into();
    (!text.trim().is_empty()).then_some(text)
}

/// The string at JSON pointer `at`, when there is a non-empty one.
pub(super) fn text_at(value: &Value, at: &str) -> Option<String> {
    value.pointer(at).and_then(Value::as_str).and_then(some)
}

pub(super) fn u32_at(value: &Value, at: &str) -> Option<u32> {
    value
        .pointer(at)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

pub(super) fn items<'a>(value: &'a Value, at: &str) -> &'a [Value] {
    value
        .pointer(at)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The pull request as the forge's listing reads it, whose rule for a fork is the one that counts.
/// `None` when this answer does not read as one: nothing is known then.
fn as_listed<T: serde::de::DeserializeOwned>(raw: &Value) -> Option<T> {
    T::deserialize(raw).ok()
}

pub(super) fn not_found(number: u64) -> IssueError {
    IssueError::Failed(format!("pull request #{number} was not found"))
}

/// Why `forge` did not give `part`, for a person: no CLI output and no address in it.
pub(crate) fn plain_reason(forge: ForgeKind, part: PullRequestPart, err: &IssueError) -> String {
    let (name, what) = (forge.display_name(), part.label());
    let text = err.to_string().to_lowercase();
    // Digits alone would match a pull request's number in an address.
    let says = |signs: &[&str]| signs.iter().any(|sign| text.contains(sign));
    if part == PullRequestPart::Diff
        && says(&["too_large", "diff exceeded the maximum", "http 406"])
    {
        let many = if text.contains("number of lines") {
            "lines"
        } else {
            "files"
        };
        format!("This pull request changes too many {many} for {name} to send its diff")
    } else if says(&["rate limit", "http 429", "too many requests"]) {
        format!("{name} is limiting requests right now, so {what} could not be read")
    } else if says(&[
        "http 401",
        "http 403",
        "unauthorized",
        "forbidden",
        "not accessible",
        "permission",
        "required scope",
    ]) {
        format!("The {name} sign-in in use is not allowed to read {what}")
    } else if says(&[
        "http 5",
        "bad gateway",
        "gateway time",
        "service unavailable",
        "internal server error",
        "timed out",
        "timeout",
    ]) {
        format!("{name} had a problem of its own and did not send {what}")
    } else {
        format!("{name} did not send {what}")
    }
}

/// The parts of one pull request that could not be read.
struct Missing {
    forge: ForgeKind,
    number: u64,
    parts: Vec<MissingPullRequestPart>,
}

impl Missing {
    const fn new(forge: ForgeKind, number: u64) -> Self {
        Self {
            forge,
            number,
            parts: Vec::new(),
        }
    }

    fn add(&mut self, part: PullRequestPart, err: &IssueError) {
        tracing::warn!(
            forge = self.forge.display_name(), number = self.number, ?part, %err,
            "could not read a part of a pull request"
        );
        self.parts.push(MissingPullRequestPart {
            part,
            reason: plain_reason(self.forge, part, err),
        });
    }

    /// What was read, or its default with `parts` marked missing.
    ///
    /// # Errors
    /// Only when the whole read was cancelled.
    fn or_default<T: Default>(
        &mut self,
        parts: &[PullRequestPart],
        read: Result<T, IssueError>,
    ) -> Result<T, IssueError> {
        match read {
            Ok(read) => Ok(read),
            Err(IssueError::Cancelled) => Err(IssueError::Cancelled),
            Err(err) => {
                for part in parts {
                    self.add(*part, &err);
                }
                Ok(T::default())
            }
        }
    }

    fn mark(self, detail: &mut PullRequestDetail) {
        for missing in self.parts {
            detail.mark_missing(missing.part, missing.reason);
        }
    }
}

/// `value`, when it has the list at JSON pointer `at` that was asked for: an error a CLI printed
/// as its answer is not an empty list.
pub(super) fn with_list(cli: &str, value: Value, at: &str) -> Result<Value, IssueError> {
    if value.pointer(at).is_some_and(Value::is_array) {
        return Ok(value);
    }
    let start: String = value.to_string().chars().take(300).collect();
    Err(IssueError::Failed(format!(
        "{cli} printed something else than a list: {start}"
    )))
}

// --- GitHub ---

const GH_DETAIL_FIELDS: &str = "number,title,state,isDraft,baseRefName,headRefName,baseRefOid,\
headRefOid,isCrossRepository,author,body,url,createdAt,updatedAt,mergeable,mergeStateStatus,reviewRequests,\
latestReviews,labels,comments,statusCheckRollup,commits,changedFiles";

/// The pull request's own record, without the lists `gh` reads for [`GH_PART_FIELDS`].
const GH_OWN_FIELDS: &str = "number,title,state,isDraft,baseRefName,headRefName,baseRefOid,\
headRefOid,isCrossRepository,author,body,url,createdAt,updatedAt,mergeable,mergeStateStatus,labels,changedFiles";

/// The lists one failing of which (a token that may not read checks) fails all of
/// [`GH_DETAIL_FIELDS`], and the part each belongs to.
const GH_PART_FIELDS: [(PullRequestPart, &str); 4] = [
    (PullRequestPart::Approvals, "reviewRequests,latestReviews"),
    (PullRequestPart::Comments, "comments"),
    (PullRequestPart::Checks, "statusCheckRollup"),
    (PullRequestPart::Commits, "commits"),
];

const GH_THREADS_QUERY: &str = "query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){pullRequest(number:$number){reviewThreads(first:100){nodes{id isResolved path line originalLine comments(first:100){nodes{id body createdAt author{login}}}}}}}}";

#[derive(Debug, Deserialize)]
struct GhLogin {
    login: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhDetail {
    number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    is_draft: Option<bool>,
    base_ref_name: Option<String>,
    head_ref_name: Option<String>,
    base_ref_oid: Option<String>,
    head_ref_oid: Option<String>,
    is_cross_repository: Option<bool>,
    author: Option<GhLogin>,
    body: Option<String>,
    #[serde(default)]
    url: String,
    created_at: Option<String>,
    updated_at: Option<String>,
    mergeable: Option<String>,
    merge_state_status: Option<String>,
    #[serde(default)]
    review_requests: Vec<Value>,
    #[serde(default)]
    labels: Vec<Value>,
    #[serde(default)]
    latest_reviews: Vec<GhReview>,
    #[serde(default)]
    comments: Vec<GhComment>,
    #[serde(default)]
    status_check_rollup: Vec<Value>,
    #[serde(default)]
    commits: Vec<GhCommit>,
    changed_files: Option<u32>,
    auto_merge_request: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct GhReview {
    author: Option<GhLogin>,
    #[serde(default)]
    state: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhComment {
    id: Option<String>,
    author: Option<GhLogin>,
    #[serde(default)]
    body: String,
    created_at: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhCommit {
    #[serde(default)]
    oid: String,
    #[serde(default)]
    message_headline: String,
    #[serde(default)]
    message_body: String,
    #[serde(default)]
    authors: Vec<GhCommitAuthor>,
}

#[derive(Debug, Deserialize)]
struct GhCommitAuthor {
    login: Option<String>,
    name: Option<String>,
}

fn gh_check(raw: &Value) -> Option<PullRequestCheck> {
    let is_run = text_at(raw, "/__typename").is_none_or(|kind| kind == "CheckRun");
    let (name, state, url) = if is_run {
        let status = text_at(raw, "/status").unwrap_or_default();
        let state = if status == "COMPLETED" {
            match text_at(raw, "/conclusion").unwrap_or_default().as_str() {
                "SUCCESS" => PullRequestCheckState::Passed,
                "FAILURE" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
                    PullRequestCheckState::Failed
                }
                _ => PullRequestCheckState::Skipped,
            }
        } else if status == "IN_PROGRESS" {
            PullRequestCheckState::Running
        } else {
            PullRequestCheckState::Pending
        };
        (text_at(raw, "/name")?, state, text_at(raw, "/detailsUrl"))
    } else {
        let state = match text_at(raw, "/state").unwrap_or_default().as_str() {
            "SUCCESS" => PullRequestCheckState::Passed,
            "FAILURE" | "ERROR" => PullRequestCheckState::Failed,
            _ => PullRequestCheckState::Pending,
        };
        (text_at(raw, "/context")?, state, text_at(raw, "/targetUrl"))
    };
    Some(PullRequestCheck { name, state, url })
}

fn gh_detail(raw: GhDetail) -> PullRequestDetail {
    let mut reviewers: Vec<PullRequestReviewer> = raw
        .latest_reviews
        .iter()
        .filter_map(|review| {
            let state = match review.state.as_str() {
                "APPROVED" => PullRequestReviewState::Approved,
                "CHANGES_REQUESTED" => PullRequestReviewState::ChangesRequested,
                "COMMENTED" => PullRequestReviewState::Commented,
                "DISMISSED" => PullRequestReviewState::Dismissed,
                _ => return None,
            };
            let login = review.author.as_ref()?.login.clone()?;
            Some(PullRequestReviewer { login, state })
        })
        .collect();
    for request in &raw.review_requests {
        let name = text_at(request, "/login").or_else(|| text_at(request, "/name"));
        if let Some(login) = name
            && !reviewers.iter().any(|r| r.login == login)
        {
            reviewers.push(PullRequestReviewer {
                login,
                state: PullRequestReviewState::Requested,
            });
        }
    }
    PullRequestDetail {
        awaiting_runs: None,
        missing: Vec::new(),
        number: raw.number,
        title: raw.title,
        url: raw.url,
        state: match raw.state.as_str() {
            "MERGED" => RepositoryPullRequestState::Merged,
            "CLOSED" => RepositoryPullRequestState::Closed,
            _ => RepositoryPullRequestState::Open,
        },
        draft: raw.is_draft,
        base: raw.base_ref_name.map(|name| PullRequestRef {
            name,
            sha: raw.base_ref_oid.and_then(some),
        }),
        head: raw.head_ref_name.map(|name| PullRequestRef {
            name,
            sha: raw.head_ref_oid.and_then(some),
        }),
        from_fork: raw.is_cross_repository,
        author: raw.author.and_then(|a| a.login),
        description: raw.body.and_then(some),
        created_at: raw.created_at,
        updated_at: raw.updated_at,
        mergeability: match raw.mergeable.as_deref() {
            Some("MERGEABLE") => Some(PullRequestMergeability::Mergeable),
            Some("CONFLICTING") => Some(PullRequestMergeability::Conflicting),
            Some(_) => Some(PullRequestMergeability::Unknown),
            None => None,
        },
        merge_status: raw.merge_state_status.and_then(some),
        allowed_merge_methods: None,
        auto_merge: Some(
            raw.auto_merge_request
                .as_ref()
                .is_some_and(|v| !v.is_null()),
        ),
        reviewers,
        labels: raw
            .labels
            .iter()
            .filter_map(|l| text_at(l, "/name"))
            .collect(),
        review_threads: None,
        comments: raw
            .comments
            .into_iter()
            .map(|c| PullRequestComment {
                id: c.id,
                author: c.author.and_then(|a| a.login),
                body: c.body,
                created_at: c.created_at,
            })
            .collect(),
        checks: Some(
            raw.status_check_rollup
                .iter()
                .filter_map(gh_check)
                .collect(),
        ),
        commits: raw
            .commits
            .into_iter()
            .map(|c| PullRequestCommit {
                sha: c.oid,
                headline: c.message_headline,
                body: c.message_body,
                author: c.authors.into_iter().find_map(|a| a.login.or(a.name)),
            })
            .collect(),
        changed_files: raw.changed_files,
        files: Vec::new(),
        files_left_out: None,
    }
}

fn gh_threads(out: &str) -> Result<Vec<PullRequestReviewThread>, IssueError> {
    let value: Value = parse_json("gh", out)?;
    let at = "/data/repository/pullRequest/reviewThreads/nodes";
    let value = with_list("gh", value, at)?;
    Ok(items(&value, at)
        .iter()
        .map(|node| PullRequestReviewThread {
            id: text_at(node, "/id"),
            path: text_at(node, "/path"),
            line: u32_at(node, "/line").or_else(|| u32_at(node, "/originalLine")),
            resolved: node.get("isResolved").and_then(Value::as_bool),
            comments: items(node, "/comments/nodes")
                .iter()
                .map(|c| PullRequestComment {
                    id: text_at(c, "/id"),
                    author: text_at(c, "/author/login"),
                    body: text_at(c, "/body").unwrap_or_default(),
                    created_at: text_at(c, "/createdAt"),
                })
                .collect(),
        })
        .collect())
}

/// The merge methods `gh repo view` says the repository allows.
fn gh_merge_methods(out: &str) -> Option<Vec<MergeMethod>> {
    let value: Value = serde_json::from_str(out).ok()?;
    let mut methods = Vec::new();
    for (key, method) in [
        ("mergeCommitAllowed", MergeMethod::Merge),
        ("squashMergeAllowed", MergeMethod::Squash),
        ("rebaseMergeAllowed", MergeMethod::Rebase),
    ] {
        if value.get(key)?.as_bool()? {
            methods.push(method);
        }
    }
    Some(methods)
}

impl GhTracker {
    async fn view_fields(
        &self,
        id: &str,
        fields: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        let out = self
            .gh(&["pr", "view", id, "--json", fields], None, cancel)
            .await?;
        parse_json("gh", &out)
    }

    /// `gh pr view` of everything at once; when that fails, of the pull request's own record and
    /// then of each list apart, so only the list that fails is missing.
    async fn view_detail(
        &self,
        number: u64,
        missing: &mut Missing,
        cancel: &CancellationToken,
    ) -> Result<GhDetail, IssueError> {
        let id = number.to_string();
        let whole = match self.view_fields(&id, GH_DETAIL_FIELDS, cancel).await {
            Err(IssueError::Failed(why)) if !why.contains("Could not resolve to a PullRequest") => {
                let mut own = self.view_fields(&id, GH_OWN_FIELDS, cancel).await;
                if let Ok(Value::Object(own)) = &mut own {
                    tracing::debug!(number, why, "reading a pull request list by list");
                    for (part, fields) in GH_PART_FIELDS {
                        let read = self.view_fields(&id, fields, cancel).await;
                        if let Value::Object(read) = missing.or_default(&[part], read)? {
                            own.extend(read);
                        }
                    }
                }
                own
            }
            whole => whole,
        };
        let whole = match whole {
            Err(IssueError::NotFound(_)) => return Err(not_found(number)),
            Err(IssueError::Failed(why)) if why.contains("Could not resolve to a PullRequest") => {
                return Err(not_found(number));
            }
            other => other?,
        };
        serde_json::from_value(whole)
            .map_err(|err| IssueError::Failed(format!("gh printed something unexpected: {err}")))
    }

    async fn detail(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<PullRequestDetail, IssueError> {
        let mut missing = Missing::new(ForgeKind::GitHub, number);
        let mut detail = gh_detail(self.view_detail(number, &mut missing, cancel).await?);
        let threads = self
            .graphql_with(GH_THREADS_QUERY, Some(number), None, &[], cancel)
            .await
            .and_then(|out| gh_threads(&out));
        detail.review_threads =
            Some(missing.or_default(&[PullRequestPart::ReviewThreads], threads)?);
        // The repository's settings say which methods it allows.
        let methods = self
            .gh(
                &[
                    "repo",
                    "view",
                    "--json",
                    "mergeCommitAllowed,squashMergeAllowed,rebaseMergeAllowed",
                ],
                None,
                cancel,
            )
            .await
            .map(|out| gh_merge_methods(&out));
        detail.allowed_merge_methods =
            missing.or_default(&[PullRequestPart::MergeMethods], methods)?;
        missing.mark(&mut detail);
        Ok(detail)
    }
}

// --- GitLab ---

fn gl_state(value: &Value) -> RepositoryPullRequestState {
    match text_at(value, "/state").unwrap_or_default().as_str() {
        "merged" => RepositoryPullRequestState::Merged,
        "closed" | "locked" => RepositoryPullRequestState::Closed,
        _ => RepositoryPullRequestState::Open,
    }
}

fn gl_check_state(status: &str) -> PullRequestCheckState {
    match status {
        "success" => PullRequestCheckState::Passed,
        "failed" => PullRequestCheckState::Failed,
        "running" => PullRequestCheckState::Running,
        "canceled" | "cancelled" | "skipped" => PullRequestCheckState::Skipped,
        _ => PullRequestCheckState::Pending,
    }
}

fn gl_note(note: &Value) -> PullRequestComment {
    PullRequestComment {
        id: note
            .get("id")
            .and_then(Value::as_u64)
            .map(|id| id.to_string()),
        author: text_at(note, "/author/username"),
        body: text_at(note, "/body").unwrap_or_default(),
        created_at: text_at(note, "/created_at"),
    }
}

/// Discussions split into line threads and conversation comments; system notes are left out.
fn gl_discussions(value: &Value) -> (Vec<PullRequestReviewThread>, Vec<PullRequestComment>) {
    let (mut threads, mut comments) = (Vec::new(), Vec::new());
    for discussion in value.as_array().map_or(&[][..], Vec::as_slice) {
        let notes: Vec<&Value> = items(discussion, "/notes")
            .iter()
            .filter(|n| !n.get("system").and_then(Value::as_bool).unwrap_or(false))
            .collect();
        let Some(first) = notes.first() else { continue };
        if let Some(path) =
            text_at(first, "/position/new_path").or_else(|| text_at(first, "/position/old_path"))
        {
            let resolvable: Vec<bool> = notes
                .iter()
                .filter(|n| n.get("resolvable").and_then(Value::as_bool) == Some(true))
                .map(|n| n.get("resolved").and_then(Value::as_bool).unwrap_or(false))
                .collect();
            threads.push(PullRequestReviewThread {
                id: text_at(discussion, "/id"),
                path: Some(path),
                line: u32_at(first, "/position/new_line")
                    .or_else(|| u32_at(first, "/position/old_line")),
                resolved: (!resolvable.is_empty()).then(|| resolvable.iter().all(|r| *r)),
                comments: notes.iter().map(|n| gl_note(n)).collect(),
            });
        } else {
            comments.extend(notes.iter().map(|n| gl_note(n)));
        }
    }
    (threads, comments)
}

impl GlabTracker {
    async fn mr(&self, endpoint: &str, cancel: &CancellationToken) -> Result<Value, IssueError> {
        let out = self.get_json(endpoint, cancel).await?;
        parse_json("glab", &out)
    }

    /// [`Self::mr`] for an answer that must have a list at `at`.
    async fn mr_list(
        &self,
        endpoint: &str,
        at: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        with_list("glab", self.mr(endpoint, cancel).await?, at)
    }

    async fn detail(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<PullRequestDetail, IssueError> {
        let base = format!("projects/:fullpath/merge_requests/{number}");
        let raw = match self.mr(&base, cancel).await {
            Err(IssueError::NotFound(_)) => return Err(not_found(number)),
            Err(IssueError::Failed(why)) if why.contains("404") => return Err(not_found(number)),
            other => other?,
        };
        let mut missing = Missing::new(ForgeKind::GitLab, number);
        let approvals = self
            .mr_list(&format!("{base}/approvals"), "/approved_by", cancel)
            .await;
        let approvals = missing.or_default(&[PullRequestPart::Approvals], approvals)?;
        let discussions = self
            .mr_list(&format!("{base}/discussions?per_page=100"), "", cancel)
            .await;
        let discussions = missing.or_default(
            &[PullRequestPart::ReviewThreads, PullRequestPart::Comments],
            discussions,
        )?;
        let commits = self
            .mr_list(&format!("{base}/commits?per_page=100"), "", cancel)
            .await;
        let commits = missing.or_default(&[PullRequestPart::Commits], commits)?;
        let jobs = match raw.pointer("/head_pipeline/id").and_then(Value::as_u64) {
            Some(id) => {
                let endpoint = format!("projects/:fullpath/pipelines/{id}/jobs?per_page=100");
                let jobs = self.mr_list(&endpoint, "", cancel).await;
                Some(missing.or_default(&[PullRequestPart::Checks], jobs)?)
            }
            None => None,
        };
        let mut detail = gl_detail(&raw, &approvals, &discussions, &commits, jobs.as_ref());
        missing.mark(&mut detail);
        Ok(detail)
    }
}

fn gl_detail(
    raw: &Value,
    approvals: &Value,
    discussions: &Value,
    commits: &Value,
    jobs: Option<&Value>,
) -> PullRequestDetail {
    let approved: Vec<String> = items(approvals, "/approved_by")
        .iter()
        .filter_map(|a| text_at(a, "/user/username"))
        .collect();
    let mut reviewers: Vec<PullRequestReviewer> = items(raw, "/reviewers")
        .iter()
        .filter_map(|r| text_at(r, "/username"))
        .map(|login| PullRequestReviewer {
            state: if approved.contains(&login) {
                PullRequestReviewState::Approved
            } else {
                PullRequestReviewState::Requested
            },
            login,
        })
        .collect();
    for login in approved {
        if !reviewers.iter().any(|r| r.login == login) {
            reviewers.push(PullRequestReviewer {
                login,
                state: PullRequestReviewState::Approved,
            });
        }
    }
    let detailed = text_at(raw, "/detailed_merge_status");
    let has_conflicts = raw.get("has_conflicts").and_then(Value::as_bool);
    let settled = detailed
        .as_deref()
        .is_some_and(|d| !matches!(d, "checking" | "unchecked" | "preparing"));
    let mergeability = if has_conflicts == Some(true) || detailed.as_deref() == Some("conflict") {
        Some(PullRequestMergeability::Conflicting)
    } else if has_conflicts == Some(false) && settled {
        Some(PullRequestMergeability::Mergeable)
    } else if has_conflicts.is_some() || detailed.is_some() {
        Some(PullRequestMergeability::Unknown)
    } else {
        None
    };
    let (review_threads, comments) = gl_discussions(discussions);
    PullRequestDetail {
        awaiting_runs: None,
        missing: Vec::new(),
        number: raw.get("iid").and_then(Value::as_u64).unwrap_or_default(),
        title: text_at(raw, "/title").unwrap_or_default(),
        url: text_at(raw, "/web_url").unwrap_or_default(),
        state: gl_state(raw),
        draft: raw
            .get("draft")
            .or_else(|| raw.get("work_in_progress"))
            .and_then(Value::as_bool),
        base: text_at(raw, "/target_branch").map(|name| PullRequestRef {
            name,
            sha: text_at(raw, "/diff_refs/start_sha"),
        }),
        head: text_at(raw, "/source_branch").map(|name| PullRequestRef {
            name,
            sha: text_at(raw, "/sha").or_else(|| text_at(raw, "/diff_refs/head_sha")),
        }),
        from_fork: as_listed::<GlabPull>(raw)
            .and_then(|pull| RepositoryPullRequest::from(pull).from_fork),
        author: text_at(raw, "/author/username"),
        description: text_at(raw, "/description"),
        created_at: text_at(raw, "/created_at"),
        updated_at: text_at(raw, "/updated_at"),
        mergeability,
        merge_status: detailed,
        allowed_merge_methods: None,
        auto_merge: raw
            .get("merge_when_pipeline_succeeds")
            .and_then(Value::as_bool),
        reviewers,
        labels: items(raw, "/labels")
            .iter()
            .filter_map(|l| l.as_str().map(str::to_owned))
            .collect(),
        review_threads: Some(review_threads),
        comments,
        checks: Some(match jobs {
            Some(jobs) => jobs
                .as_array()
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .filter_map(|job| {
                    Some(PullRequestCheck {
                        name: text_at(job, "/name")?,
                        state: gl_check_state(&text_at(job, "/status").unwrap_or_default()),
                        url: text_at(job, "/web_url"),
                    })
                })
                .collect(),
            None => Vec::new(),
        }),
        commits: commits
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|c| {
                Some(PullRequestCommit {
                    sha: text_at(c, "/id")?,
                    headline: text_at(c, "/title").unwrap_or_default(),
                    body: text_at(c, "/message")
                        .map(|m| m.lines().skip(1).collect::<Vec<_>>().join("\n"))
                        .unwrap_or_default(),
                    author: text_at(c, "/author_name"),
                })
            })
            .collect(),
        changed_files: gl_changes_count(raw).0,
        files: Vec::new(),
        files_left_out: None,
    }
}

// --- Forgejo and Gitea ---

fn tea_check_state(status: &str) -> PullRequestCheckState {
    match status {
        "success" => PullRequestCheckState::Passed,
        "failure" | "error" => PullRequestCheckState::Failed,
        "skipped" => PullRequestCheckState::Skipped,
        _ => PullRequestCheckState::Pending,
    }
}

fn tea_comment(value: &Value) -> PullRequestComment {
    PullRequestComment {
        id: value
            .get("id")
            .and_then(Value::as_u64)
            .map(|id| id.to_string()),
        author: text_at(value, "/user/login"),
        body: text_at(value, "/body").unwrap_or_default(),
        created_at: text_at(value, "/created_at"),
    }
}

/// Review comments grouped into one thread per file and line, in the order they came.
fn tea_threads(comments: &[Value]) -> Vec<PullRequestReviewThread> {
    let mut threads: Vec<PullRequestReviewThread> = Vec::new();
    for comment in comments {
        let path = text_at(comment, "/path");
        let line = u32_at(comment, "/position")
            .filter(|n| *n > 0)
            .or_else(|| u32_at(comment, "/original_position"));
        let resolved = comment.get("resolver").map(|r| !r.is_null());
        let item = tea_comment(comment);
        match threads
            .iter_mut()
            .find(|t| t.path == path && t.line == line)
        {
            Some(thread) => {
                thread.comments.push(item);
                if resolved == Some(false) {
                    thread.resolved = Some(false);
                }
            }
            None => threads.push(PullRequestReviewThread {
                id: item.id.clone(),
                path,
                line,
                resolved,
                comments: vec![item],
            }),
        }
    }
    threads
}

impl ForgejoTracker {
    pub(super) async fn read_json(
        &self,
        login: &str,
        endpoint: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        self.api(login, "GET", endpoint, None, cancel).await
    }

    /// [`Self::get`] for a list. Gitea prints `null` for some empty ones.
    pub(super) async fn get_list(
        &self,
        login: &str,
        endpoint: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        match self.read_json(login, endpoint, cancel).await? {
            Value::Null => Ok(Value::Array(Vec::new())),
            found => with_list("tea api", found, ""),
        }
    }

    /// The line comments of `reviews`, read one review at a time.
    async fn review_comments(
        &self,
        login: &str,
        base: &str,
        reviews: &Value,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>, IssueError> {
        let mut all = Vec::new();
        for review in reviews.as_array().map_or(&[][..], Vec::as_slice) {
            let has = review.get("comments_count").and_then(Value::as_u64) > Some(0);
            if let (true, Some(id)) = (has, review.get("id").and_then(Value::as_u64)) {
                let found = self
                    .get_list(login, &format!("{base}/reviews/{id}/comments"), cancel)
                    .await?;
                all.extend(found.as_array().cloned().unwrap_or_default());
            }
        }
        Ok(all)
    }

    async fn detail(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<PullRequestDetail, IssueError> {
        let login = self.login(cancel).await?;
        let repo = self.repo_path();
        let base = format!("{repo}/pulls/{number}");
        let raw = match self.read_json(&login, &base, cancel).await {
            Err(IssueError::NotFound(_)) => return Err(not_found(number)),
            other => other?,
        };
        // `tea api` may print the server's error as its answer.
        if raw.get("number").and_then(Value::as_u64).is_none() {
            let why = text_at(&raw, "/message").unwrap_or_else(|| "no pull request".to_owned());
            return Err(IssueError::Failed(format!("tea api printed: {why}")));
        }
        let mut missing = Missing::new(ForgeKind::Forgejo, number);
        let reviews = self
            .get_list(&login, &format!("{base}/reviews?limit=50"), cancel)
            .await;
        // The line comments are found through the reviews.
        let reviews = missing.or_default(
            &[PullRequestPart::Approvals, PullRequestPart::ReviewThreads],
            reviews,
        )?;
        let review_comments = self.review_comments(&login, &base, &reviews, cancel).await;
        let review_comments =
            missing.or_default(&[PullRequestPart::ReviewThreads], review_comments)?;
        let conversation = self
            .get_list(&login, &format!("{repo}/issues/{number}/comments"), cancel)
            .await;
        let conversation = missing.or_default(&[PullRequestPart::Comments], conversation)?;
        let commits = self
            .get_list(&login, &format!("{base}/commits?limit=50"), cancel)
            .await;
        let commits = missing.or_default(&[PullRequestPart::Commits], commits)?;
        let status = match text_at(&raw, "/head/sha") {
            Some(sha) => {
                let status = self
                    .read_json(&login, &format!("{repo}/commits/{sha}/status"), cancel)
                    .await
                    .and_then(|status| {
                        // No status at all is `null`, or has no list in it.
                        let none =
                            status.is_null() || status.get("statuses").is_some_and(Value::is_null);
                        if none {
                            Ok(Value::Null)
                        } else {
                            with_list("tea api", status, "/statuses")
                        }
                    });
                Some(missing.or_default(&[PullRequestPart::Checks], status)?)
            }
            None => None,
        };
        let mut detail = tea_detail(
            &raw,
            &reviews,
            &review_comments,
            &conversation,
            &commits,
            status.as_ref(),
        );
        missing.mark(&mut detail);
        Ok(detail)
    }
}

fn tea_detail(
    raw: &Value,
    reviews: &Value,
    review_comments: &[Value],
    conversation: &Value,
    commits: &Value,
    status: Option<&Value>,
) -> PullRequestDetail {
    let merged = raw.get("merged").and_then(Value::as_bool) == Some(true);
    let mut reviewers: Vec<PullRequestReviewer> = Vec::new();
    for review in reviews.as_array().map_or(&[][..], Vec::as_slice) {
        let Some(login) = text_at(review, "/user/login") else {
            continue;
        };
        let state = if review.get("dismissed").and_then(Value::as_bool) == Some(true) {
            PullRequestReviewState::Dismissed
        } else {
            match text_at(review, "/state").unwrap_or_default().as_str() {
                "APPROVED" => PullRequestReviewState::Approved,
                "REQUEST_CHANGES" => PullRequestReviewState::ChangesRequested,
                "COMMENT" => PullRequestReviewState::Commented,
                "REQUEST_REVIEW" => PullRequestReviewState::Requested,
                _ => continue,
            }
        };
        reviewers.retain(|r| r.login != login);
        reviewers.push(PullRequestReviewer { login, state });
    }
    for requested in items(raw, "/requested_reviewers") {
        if let Some(login) = text_at(requested, "/login")
            && !reviewers.iter().any(|r| r.login == login)
        {
            reviewers.push(PullRequestReviewer {
                login,
                state: PullRequestReviewState::Requested,
            });
        }
    }
    PullRequestDetail {
        awaiting_runs: None,
        missing: Vec::new(),
        number: raw
            .get("number")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
        title: text_at(raw, "/title").unwrap_or_default(),
        url: text_at(raw, "/html_url").unwrap_or_default(),
        state: if merged {
            RepositoryPullRequestState::Merged
        } else if text_at(raw, "/state").as_deref() == Some("closed") {
            RepositoryPullRequestState::Closed
        } else {
            RepositoryPullRequestState::Open
        },
        draft: raw.get("draft").and_then(Value::as_bool),
        base: text_at(raw, "/base/ref").map(|name| PullRequestRef {
            name,
            sha: text_at(raw, "/base/sha"),
        }),
        head: text_at(raw, "/head/label")
            .filter(|_| text_at(raw, "/head/ref").is_some_and(|r| r.starts_with("refs/pull/")))
            .or_else(|| text_at(raw, "/head/ref"))
            .map(|name| PullRequestRef {
                name,
                sha: text_at(raw, "/head/sha"),
            }),
        from_fork: as_listed::<TeaPull>(raw)
            .and_then(|pull| RepositoryPullRequest::from(pull).from_fork),
        author: text_at(raw, "/user/login"),
        description: text_at(raw, "/body"),
        created_at: text_at(raw, "/created_at"),
        updated_at: text_at(raw, "/updated_at"),
        // Gitea's `mergeable` is false for a conflict and for other reasons, and says which in
        // no field: only a clean merge is reported.
        mergeability: raw.get("mergeable").and_then(Value::as_bool).map(|ok| {
            if ok {
                PullRequestMergeability::Mergeable
            } else {
                PullRequestMergeability::Unknown
            }
        }),
        merge_status: None,
        allowed_merge_methods: None,
        auto_merge: None,
        reviewers,
        labels: items(raw, "/labels")
            .iter()
            .filter_map(|l| text_at(l, "/name"))
            .collect(),
        review_threads: Some(tea_threads(review_comments)),
        comments: conversation
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(tea_comment)
            .collect(),
        checks: status.map(|status| {
            items(status, "/statuses")
                .iter()
                .filter_map(|s| {
                    Some(PullRequestCheck {
                        name: text_at(s, "/context")?,
                        state: tea_check_state(&text_at(s, "/status").unwrap_or_default()),
                        url: text_at(s, "/target_url"),
                    })
                })
                .collect()
        }),
        commits: commits
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|c| {
                let message = text_at(c, "/commit/message").unwrap_or_default();
                Some(PullRequestCommit {
                    sha: text_at(c, "/sha")?,
                    headline: message.lines().next().unwrap_or_default().to_owned(),
                    body: message.lines().skip(1).collect::<Vec<_>>().join("\n"),
                    author: text_at(c, "/author/login")
                        .or_else(|| text_at(c, "/commit/author/name")),
                })
            })
            .collect(),
        changed_files: u32_at(raw, "/changed_files"),
        files: Vec::new(),
        files_left_out: None,
    }
}

// --- Azure DevOps ---

fn az_check_state(status: &str) -> PullRequestCheckState {
    match status {
        "approved" => PullRequestCheckState::Passed,
        "rejected" | "broken" => PullRequestCheckState::Failed,
        "running" => PullRequestCheckState::Running,
        "notApplicable" => PullRequestCheckState::Skipped,
        _ => PullRequestCheckState::Pending,
    }
}

fn az_branch(name: String) -> String {
    name.strip_prefix("refs/heads/")
        .map_or(name.clone(), str::to_owned)
}

fn az_comment(value: &Value) -> PullRequestComment {
    PullRequestComment {
        id: value
            .get("id")
            .and_then(Value::as_u64)
            .map(|id| id.to_string()),
        author: text_at(value, "/author/displayName"),
        body: text_at(value, "/content").unwrap_or_default(),
        created_at: text_at(value, "/publishedDate"),
    }
}

/// Threads on a file are review threads, the rest conversation; system and deleted ones are
/// left out.
fn az_threads(value: &Value) -> (Vec<PullRequestReviewThread>, Vec<PullRequestComment>) {
    let (mut threads, mut comments) = (Vec::new(), Vec::new());
    for thread in items(value, "/value") {
        if thread.get("isDeleted").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let texts: Vec<PullRequestComment> = items(thread, "/comments")
            .iter()
            .filter(|c| {
                text_at(c, "/commentType").is_none_or(|kind| kind == "text")
                    && c.get("isDeleted").and_then(Value::as_bool) != Some(true)
            })
            .map(az_comment)
            .collect();
        if texts.is_empty() {
            continue;
        }
        if let Some(path) = text_at(thread, "/threadContext/filePath") {
            threads.push(PullRequestReviewThread {
                id: thread
                    .get("id")
                    .and_then(Value::as_u64)
                    .map(|id| id.to_string()),
                path: Some(path),
                line: u32_at(thread, "/threadContext/rightFileStart/line")
                    .or_else(|| u32_at(thread, "/threadContext/leftFileStart/line")),
                resolved: text_at(thread, "/status")
                    .map(|status| !matches!(status.as_str(), "active" | "pending")),
                comments: texts,
            });
        } else {
            comments.extend(texts);
        }
    }
    (threads, comments)
}

impl AzureTracker {
    async fn invoke(
        &self,
        resource: &str,
        extra: &[String],
        query: &[String],
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        let mut route = vec![
            format!("project={}", self.project),
            format!("repositoryId={}", self.repository),
        ];
        route.extend(extra.iter().cloned());
        let mut args: Vec<&str> = vec![
            "devops",
            "invoke",
            "--area",
            "git",
            "--resource",
            resource,
            "--route-parameters",
        ];
        args.extend(route.iter().map(String::as_str));
        if !query.is_empty() {
            args.push("--query-parameters");
            args.extend(query.iter().map(String::as_str));
        }
        args.extend(["--api-version", "7.1"]);
        let out = self.az(&args, cancel).await?;
        parse_json("az", &out)
    }

    async fn detail(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<PullRequestDetail, IssueError> {
        let id = number.to_string();
        let out = match self.az(&["repos", "pr", "show", "--id", &id], cancel).await {
            Err(IssueError::NotFound(_)) => return Err(not_found(number)),
            other => other?,
        };
        let raw: Value = parse_json("az", &out)?;
        // An id is the organization's, not the repository's.
        let here = text_at(&raw, "/repository/name")
            .is_some_and(|name| name.eq_ignore_ascii_case(&self.repository));
        if !here {
            return Err(not_found(number));
        }
        let pull = vec![format!("pullRequestId={number}")];
        let mut missing = Missing::new(ForgeKind::AzureDevOps, number);
        let threads = self
            .invoke_list("pullRequestThreads", &pull, &[], "/value", cancel)
            .await;
        let threads = missing.or_default(
            &[PullRequestPart::ReviewThreads, PullRequestPart::Comments],
            threads,
        )?;
        let commits = self
            .invoke_list("pullRequestCommits", &pull, &[], "/value", cancel)
            .await;
        let commits = missing.or_default(&[PullRequestPart::Commits], commits)?;
        let policies = self
            .az(&["repos", "pr", "policy", "list", "--id", &id], cancel)
            .await
            .and_then(|out| parse_json("az", &out))
            .and_then(|policies| with_list("az", policies, ""));
        let policies = missing.or_default(&[PullRequestPart::Checks], policies)?;
        let mut detail = self.az_detail(&raw, &threads, &commits, &policies);
        missing.mark(&mut detail);
        Ok(detail)
    }

    /// [`Self::invoke`] for an answer that must have a list at `at`.
    pub(super) async fn invoke_list(
        &self,
        resource: &str,
        extra: &[String],
        query: &[String],
        at: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        with_list("az", self.invoke(resource, extra, query, cancel).await?, at)
    }

    fn az_detail(
        &self,
        raw: &Value,
        threads: &Value,
        commits: &Value,
        policies: &Value,
    ) -> PullRequestDetail {
        let number = raw
            .get("pullRequestId")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let (review_threads, comments) = az_threads(threads);
        PullRequestDetail {
            awaiting_runs: None,
            missing: Vec::new(),
            number,
            title: text_at(raw, "/title").unwrap_or_default(),
            url: format!("{}/pullrequest/{number}", self.web_url),
            state: match text_at(raw, "/status").unwrap_or_default().as_str() {
                "completed" => RepositoryPullRequestState::Merged,
                "abandoned" => RepositoryPullRequestState::Closed,
                _ => RepositoryPullRequestState::Open,
            },
            draft: raw.get("isDraft").and_then(Value::as_bool),
            base: text_at(raw, "/targetRefName").map(|name| PullRequestRef {
                name: az_branch(name),
                sha: text_at(raw, "/lastMergeTargetCommit/commitId"),
            }),
            head: text_at(raw, "/sourceRefName").map(|name| PullRequestRef {
                name: az_branch(name),
                sha: text_at(raw, "/lastMergeSourceCommit/commitId"),
            }),
            from_fork: as_listed::<AzPull>(raw).and_then(|pull| self.pull_from(pull).from_fork),
            author: text_at(raw, "/createdBy/displayName")
                .or_else(|| text_at(raw, "/createdBy/uniqueName")),
            description: text_at(raw, "/description"),
            created_at: text_at(raw, "/creationDate"),
            // `az` reports no update time.
            updated_at: None,
            mergeability: text_at(raw, "/mergeStatus").map(|status| match status.as_str() {
                "succeeded" => PullRequestMergeability::Mergeable,
                "conflicts" => PullRequestMergeability::Conflicting,
                _ => PullRequestMergeability::Unknown,
            }),
            merge_status: text_at(raw, "/mergeStatus"),
            allowed_merge_methods: None,
            auto_merge: Some(raw.get("autoCompleteSetBy").is_some_and(|v| !v.is_null())),
            labels: items(raw, "/labels")
                .iter()
                .filter_map(|l| text_at(l, "/name"))
                .collect(),
            reviewers: items(raw, "/reviewers")
                .iter()
                .filter_map(|r| {
                    let login = text_at(r, "/displayName").or_else(|| text_at(r, "/uniqueName"))?;
                    let state = match r.get("vote").and_then(Value::as_i64).unwrap_or(0) {
                        10 | 5 => PullRequestReviewState::Approved,
                        -5 | -10 => PullRequestReviewState::ChangesRequested,
                        _ => PullRequestReviewState::Requested,
                    };
                    Some(PullRequestReviewer { login, state })
                })
                .collect(),
            review_threads: Some(review_threads),
            comments,
            checks: Some(
                policies
                    .as_array()
                    .map_or(&[][..], Vec::as_slice)
                    .iter()
                    .filter_map(|p| {
                        let name = text_at(p, "/configuration/settings/displayName")
                            .or_else(|| text_at(p, "/configuration/type/displayName"))?;
                        Some(PullRequestCheck {
                            name,
                            state: az_check_state(&text_at(p, "/status").unwrap_or_default()),
                            url: None,
                        })
                    })
                    .collect(),
            ),
            commits: items(commits, "/value")
                .iter()
                .filter_map(|c| {
                    let message = text_at(c, "/comment").unwrap_or_default();
                    Some(PullRequestCommit {
                        sha: text_at(c, "/commitId")?,
                        headline: message.lines().next().unwrap_or_default().to_owned(),
                        body: message.lines().skip(1).collect::<Vec<_>>().join("\n"),
                        author: text_at(c, "/author/name"),
                    })
                })
                .collect(),
            changed_files: None,
            files: Vec::new(),
            files_left_out: None,
        }
    }
}

macro_rules! detail_source {
    ($tracker:ty, $forge:expr) => {
        impl PullRequestDetailSource for $tracker {
            fn pull_request_detail<'a>(
                &'a self,
                number: u64,
                cancel: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<PullRequestDetail, IssueError>> {
                Box::pin(async move {
                    self.detail(number, cancel)
                        .await
                        .map_err(|err| super::pulls::how_to_fix($forge, err))
                })
            }

            fn pull_request_files<'a>(
                &'a self,
                number: u64,
                cursor: Option<&'a str>,
                cancel: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<PullRequestFilesPage, IssueError>> {
                Box::pin(self.files_page(number, cursor, cancel))
            }
        }
    };
}

detail_source!(GhTracker, ForgeKind::GitHub);
detail_source!(GlabTracker, ForgeKind::GitLab);
detail_source!(ForgejoTracker, ForgeKind::Forgejo);
detail_source!(AzureTracker, ForgeKind::AzureDevOps);

#[cfg(test)]
mod tests {
    use super::super::cli::stub::Bin;
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const GH: &str = include_str!("pull_fixtures/github_detail.json");
    const GL: &str = include_str!("pull_fixtures/gitlab_detail.json");
    const TEA: &str = include_str!("pull_fixtures/forgejo_detail.json");
    const AZ: &str = include_str!("pull_fixtures/azure_detail.json");

    /// A shell `cat` of `text`, for a stub's answer.
    fn say(text: &str) -> String {
        format!("cat <<'RECORDED'\n{}\nRECORDED\n", text.trim_end())
    }

    fn part(whole: &Value, key: &str) -> String {
        say(&whole[key].to_string())
    }

    fn fixture(text: &str) -> Result<Value, serde_json::Error> {
        serde_json::from_str(text)
    }

    #[tokio::test]
    async fn github_reads_a_pull_request_in_full() -> TestResult {
        let whole = fixture(GH)?;
        let bin = Bin::new()?;
        let script = format!(
            "case \"$1 $2\" in\n'pr view') {};;\n'api graphql') {};;\nesac",
            part(&whole, "view"),
            part(&whole, "threads"),
        );
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None).with_repo("o/r");
        tracker.gh = bin.stub("gh", &script)?.into_os_string();
        let cancel = CancellationToken::new();

        let pull = tracker.pull_request_detail(293, &cancel).await?;
        assert_eq!(pull.number, 293);
        assert_eq!(pull.state, RepositoryPullRequestState::Open);
        assert_eq!(pull.draft, Some(true));
        assert_eq!(pull.labels, ["bug", "ui"]);
        assert_eq!(pull.author.as_deref(), Some("visormatt"));
        assert_eq!(pull.from_fork, Some(false));
        assert_eq!(
            pull.description.as_deref(),
            Some("Points the handoff at `get_chat`.\n")
        );
        assert_eq!(
            pull.base,
            Some(PullRequestRef {
                name: "main".into(),
                sha: Some("aaa111".into())
            })
        );
        assert_eq!(
            pull.head.as_ref().and_then(|h| h.sha.as_deref()),
            Some("bbb222")
        );
        assert_eq!(
            pull.mergeability,
            Some(PullRequestMergeability::Conflicting)
        );
        assert_eq!(pull.merge_status.as_deref(), Some("DIRTY"));
        assert_eq!(
            pull.reviewers,
            [
                PullRequestReviewer {
                    login: "bob".into(),
                    state: PullRequestReviewState::ChangesRequested
                },
                PullRequestReviewer {
                    login: "carol".into(),
                    state: PullRequestReviewState::Approved
                },
                PullRequestReviewer {
                    login: "core".into(),
                    state: PullRequestReviewState::Requested
                },
            ]
        );
        let threads = pull.review_threads.as_ref().ok_or("threads")?;
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].path.as_deref(), Some("src/lib.rs"));
        assert_eq!(
            (threads[0].line, threads[0].resolved),
            (Some(12), Some(false))
        );
        assert_eq!(threads[0].comments.len(), 2);
        // A line the diff no longer has falls back to the original one.
        assert_eq!(
            (threads[1].line, threads[1].resolved),
            (Some(3), Some(true))
        );
        assert_eq!(pull.comments[0].body, "Please add a test.");
        let checks = pull.checks.as_ref().ok_or("checks")?;
        assert_eq!(
            checks
                .iter()
                .map(|c| (c.name.as_str(), c.state))
                .collect::<Vec<_>>(),
            [
                ("gate", PullRequestCheckState::Failed),
                ("lint", PullRequestCheckState::Running),
                ("ci/legacy", PullRequestCheckState::Passed),
            ]
        );
        assert_eq!(
            checks[0].url.as_deref(),
            Some("https://github.com/OpenThrottle/apex/actions/runs/1")
        );
        assert_eq!(pull.commits[0].author.as_deref(), Some("visormatt"));
        // The files are read on their own, and the forge only says how many there are.
        assert_eq!((pull.files.len(), pull.changed_files), (0, Some(2)));
        Ok(())
    }

    #[tokio::test]
    async fn github_says_plainly_when_the_number_is_not_a_pull_request() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None);
        tracker.gh = bin
            .stub(
                "gh",
                "echo 'GraphQL: Could not resolve to a PullRequest with the number of 9.' >&2; exit 1",
            )?
            .into_os_string();
        let err = tracker
            .pull_request_detail(9, &CancellationToken::new())
            .await;
        assert!(
            matches!(&err, Err(IssueError::Failed(why)) if why == "pull request #9 was not found"),
            "{err:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn gitlab_reads_a_merge_request_in_full() -> TestResult {
        let whole = fixture(GL)?;
        let bin = Bin::new()?;
        let script = format!(
            "case \"$4\" in\n*/approvals) {};;\n*/discussions*) {};;\n*/commits*) {};;\n\
             */pipelines/99/jobs*) {};;\n*/merge_requests/4817) {};;\nesac",
            part(&whole, "approvals"),
            part(&whole, "discussions"),
            part(&whole, "commits"),
            part(&whole, "jobs"),
            part(&whole, "mr"),
        );
        let mut tracker =
            GlabTracker::new(bin.path().to_path_buf(), None).with_project("gitlab-org/cli");
        tracker.glab = bin.stub("glab", &script)?.into_os_string();
        let cancel = CancellationToken::new();

        let pull = tracker.pull_request_detail(4817, &cancel).await?;
        assert_eq!((pull.number, pull.draft), (4817, Some(true)));
        assert_eq!(pull.from_fork, Some(true));
        assert_eq!(pull.labels, ["dependencies"]);
        assert_eq!(pull.state, RepositoryPullRequestState::Open);
        assert_eq!(pull.base.as_ref().map(|b| b.name.as_str()), Some("main"));
        assert_eq!(
            pull.base.as_ref().and_then(|b| b.sha.as_deref()),
            Some("ddd444")
        );
        assert_eq!(
            pull.head.as_ref().and_then(|h| h.sha.as_deref()),
            Some("ccc333")
        );
        assert_eq!(
            pull.mergeability,
            Some(PullRequestMergeability::Conflicting)
        );
        assert_eq!(pull.merge_status.as_deref(), Some("conflict"));
        assert_eq!(
            pull.reviewers
                .iter()
                .map(|r| (r.login.as_str(), r.state))
                .collect::<Vec<_>>(),
            [
                ("dana", PullRequestReviewState::Requested),
                ("erin", PullRequestReviewState::Approved),
                ("frank", PullRequestReviewState::Approved),
            ]
        );
        let threads = pull.review_threads.as_ref().ok_or("threads")?;
        assert_eq!(threads.len(), 1);
        assert_eq!(
            (
                threads[0].path.as_deref(),
                threads[0].line,
                threads[0].resolved
            ),
            (Some("go.mod"), Some(7), Some(true))
        );
        assert_eq!(threads[0].comments.len(), 2);
        // System notes are not conversation.
        assert_eq!(pull.comments.len(), 1);
        assert_eq!(pull.comments[0].author.as_deref(), Some("erin"));
        let checks = pull.checks.as_ref().ok_or("checks")?;
        assert_eq!(
            checks.iter().map(|c| c.state).collect::<Vec<_>>(),
            [
                PullRequestCheckState::Failed,
                PullRequestCheckState::Passed,
                PullRequestCheckState::Pending
            ]
        );
        assert_eq!(pull.commits[0].headline, "chore(deps): update keyring");
        Ok(())
    }

    #[tokio::test]
    async fn forgejo_reads_a_pull_request_in_full() -> TestResult {
        let whole = fixture(TEA)?;
        let bin = Bin::new()?;
        let script = format!(
            "case \"$1\" in\nlogin) echo '[{{\"name\":\"main\",\"url\":\"https://codeberg.org\"}}]';;\n\
             *) case \"$4\" in\n*/reviews/5/comments) {};;\n*/reviews/7/comments) {};;\n*/reviews?*) {};;\n\
             */issues/*/comments) {};;\n*/commits/*/status) {};;\n*/commits?*) {};;\n\
             */pulls/15737) {};;\nesac;;\nesac",
            say(&whole["review_comments"]["5"].to_string()),
            say(&whole["review_comments"]["7"].to_string()),
            part(&whole, "reviews"),
            part(&whole, "conversation"),
            part(&whole, "status"),
            part(&whole, "commits"),
            part(&whole, "pull"),
        );
        let mut tracker = ForgejoTracker::for_remote(
            bin.path().to_path_buf(),
            "https://codeberg.org/forgejo/forgejo",
        )
        .ok_or("a remote")?;
        tracker.path = None;
        tracker.tea = bin.stub("tea", &script)?.into_os_string();
        let cancel = CancellationToken::new();

        let pull = tracker.pull_request_detail(15737, &cancel).await?;
        assert_eq!(pull.state, RepositoryPullRequestState::Open);
        // Forgejo reports no draft flag: not a guess.
        assert_eq!(pull.draft, None);
        assert_eq!(pull.from_fork, Some(true));
        assert_eq!(
            pull.head.as_ref().and_then(|h| h.sha.as_deref()),
            Some("eee555")
        );
        assert_eq!(pull.base.as_ref().map(|b| b.name.as_str()), Some("forgejo"));
        assert_eq!(pull.mergeability, Some(PullRequestMergeability::Unknown));
        assert_eq!(
            pull.reviewers
                .iter()
                .map(|r| (r.login.as_str(), r.state))
                .collect::<Vec<_>>(),
            [
                ("hank", PullRequestReviewState::Approved),
                ("ivy", PullRequestReviewState::Commented),
                ("gina", PullRequestReviewState::Requested),
            ]
        );
        let threads = pull.review_threads.as_ref().ok_or("threads")?;
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].comments.len(), 2);
        assert_eq!(threads[0].line, Some(4));
        // One comment in it is still open.
        assert_eq!(threads[0].resolved, Some(false));
        assert_eq!(pull.comments[0].body, "Rebased.");
        let checks = pull.checks.as_ref().ok_or("checks")?;
        assert_eq!(checks[0].state, PullRequestCheckState::Failed);
        assert_eq!(checks[0].url.as_deref(), Some("https://ci.example/9"));
        assert_eq!(checks[1].url, None);
        assert_eq!(pull.commits[0].headline, "fix: mariadb");
        Ok(())
    }

    #[tokio::test]
    async fn azure_reads_a_pull_request_in_full() -> TestResult {
        let whole = fixture(AZ)?;
        let bin = Bin::new()?;
        let script = format!(
            "case \"$1 $2 $3\" in\n'repos pr show') {};;\n'repos pr policy') {};;\n*) case \"$6\" in\n\
             pullRequestThreads) {};;\npullRequestCommits) {};;\nesac;;\nesac",
            part(&whole, "show"),
            part(&whole, "policies"),
            part(&whole, "threads"),
            part(&whole, "commits"),
        );
        let mut tracker = AzureTracker::for_remote(
            bin.path().to_path_buf(),
            "https://dev.azure.com/acme/proj/_git/app",
        )
        .ok_or("a remote")?;
        tracker.az = bin.stub("az", &script)?.into_os_string();
        let cancel = CancellationToken::new();

        let pull = tracker.pull_request_detail(22, &cancel).await?;
        assert_eq!(
            pull.url,
            "https://dev.azure.com/acme/proj/_git/app/pullrequest/22"
        );
        assert_eq!(pull.draft, Some(false));
        assert_eq!(pull.author.as_deref(), Some("Alice"));
        assert_eq!(pull.from_fork, Some(false));
        assert_eq!(pull.base.as_ref().map(|b| b.name.as_str()), Some("main"));
        assert_eq!(
            pull.head.as_ref().and_then(|h| h.sha.as_deref()),
            Some("s1")
        );
        assert_eq!(
            pull.mergeability,
            Some(PullRequestMergeability::Conflicting)
        );
        assert_eq!(pull.updated_at, None);
        assert_eq!(
            pull.reviewers.iter().map(|r| r.state).collect::<Vec<_>>(),
            [
                PullRequestReviewState::Approved,
                PullRequestReviewState::ChangesRequested,
                PullRequestReviewState::Requested
            ]
        );
        let threads = pull.review_threads.as_ref().ok_or("threads")?;
        assert_eq!(
            threads
                .iter()
                .map(|t| (t.path.as_deref(), t.line, t.resolved))
                .collect::<Vec<_>>(),
            [
                (Some("/src/main.rs"), Some(5), Some(false)),
                (Some("/src/lib.rs"), Some(9), Some(true)),
            ]
        );
        assert_eq!(pull.comments.len(), 1);
        assert_eq!(pull.comments[0].body, "Overall ok.");
        let checks = pull.checks.as_ref().ok_or("checks")?;
        assert_eq!(
            checks
                .iter()
                .map(|c| (c.name.as_str(), c.state))
                .collect::<Vec<_>>(),
            [
                ("CI build", PullRequestCheckState::Failed),
                ("Minimum number of reviewers", PullRequestCheckState::Passed),
                ("Required reviewers", PullRequestCheckState::Pending),
            ]
        );
        assert_eq!(pull.commits[0].headline, "Guard the launch");
        Ok(())
    }

    /// A CLI that fails as one does when its server refuses.
    const REFUSED: &str = "echo 'HTTP 403: Forbidden (https://api.example/pulls/1)' >&2; exit 1";
    /// A stub's script from `(pattern, answer)` cases on `on`, the case `failing` answering
    /// `failure`.
    fn cases(on: &str, answers: &[(&str, String)], failing: &str, failure: &str) -> String {
        let mut script = format!("case \"{on}\" in\n");
        for (pattern, answer) in answers {
            let answer = if *pattern == failing { failure } else { answer };
            script.push_str(&format!("{pattern}) {answer}\n;;\n"));
        }
        script.push_str("esac");
        script
    }

    fn parts(pull: &PullRequestDetail) -> Vec<PullRequestPart> {
        pull.missing.iter().map(|missing| missing.part).collect()
    }

    /// No part that is missing holds anything that reads as "none" or "passed", and its reason
    /// has no CLI output in it.
    fn assert_unknown(pull: &PullRequestDetail) {
        assert!(!pull.title.is_empty(), "the rest is readable");
        for missing in &pull.missing {
            let why = &missing.reason;
            assert!(!why.contains("http") && !why.contains("HTTP"), "{why}");
            match missing.part {
                PullRequestPart::ReviewThreads => assert_eq!(pull.review_threads, None),
                PullRequestPart::Checks => assert_eq!(pull.checks, None),
                _ => {}
            }
        }
    }

    async fn github(failing: &str, failure: &str) -> Result<PullRequestDetail, IssueError> {
        let whole = fixture(GH).map_err(|err| IssueError::Failed(err.to_string()))?;
        let view = &whole["view"];
        let only = |keys: &[&str]| {
            let mut out = serde_json::Map::new();
            for key in keys {
                out.insert((*key).to_owned(), view[*key].clone());
            }
            say(&Value::Object(out).to_string())
        };
        let mut own = view.clone();
        if let Some(own) = own.as_object_mut() {
            for key in [
                "reviewRequests",
                "latestReviews",
                "comments",
                "statusCheckRollup",
                "commits",
            ] {
                own.remove(key);
            }
        }
        // `gh pr view` of everything fails when one of its lists does.
        let list = [
            "reviewRequests,latestReviews",
            "comments",
            "statusCheckRollup",
            "commits",
        ]
        .contains(&failing);
        let (fields, own_fields) = (
            format!("'pr view {GH_DETAIL_FIELDS}'"),
            format!("'pr view {GH_OWN_FIELDS}'"),
        );
        let answers = [
            (
                fields.as_str(),
                if list {
                    failure.to_owned()
                } else {
                    part(&whole, "view")
                },
            ),
            (own_fields.as_str(), say(&own.to_string())),
            (
                "'pr view reviewRequests,latestReviews'",
                only(&["reviewRequests", "latestReviews"]),
            ),
            ("'pr view comments'", only(&["comments"])),
            ("'pr view statusCheckRollup'", only(&["statusCheckRollup"])),
            ("'pr view commits'", only(&["commits"])),
            ("'api graphql '*", part(&whole, "threads")),
            (
                "'repo view '*",
                say(
                    r#"{"mergeCommitAllowed":true,"squashMergeAllowed":true,"rebaseMergeAllowed":false}"#,
                ),
            ),
        ];
        let failing = if list {
            format!("'pr view {failing}'")
        } else {
            failing.to_owned()
        };
        let script = cases("$1 $2 $5", &answers, &failing, failure);
        let io = |err: std::io::Error| IssueError::Failed(err.to_string());
        let bin = Bin::new().map_err(io)?;
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None).with_repo("o/r");
        tracker.gh = bin.stub("gh", &script).map_err(io)?.into_os_string();
        tracker
            .pull_request_detail(293, &CancellationToken::new())
            .await
    }

    #[tokio::test]
    async fn github_names_the_one_part_it_did_not_give() -> TestResult {
        for (failing, part) in [
            ("reviewRequests,latestReviews", PullRequestPart::Approvals),
            ("comments", PullRequestPart::Comments),
            ("statusCheckRollup", PullRequestPart::Checks),
            ("commits", PullRequestPart::Commits),
            ("'api graphql '*", PullRequestPart::ReviewThreads),
            ("'repo view '*", PullRequestPart::MergeMethods),
        ] {
            let pull = github(failing, REFUSED).await?;
            assert_eq!(parts(&pull), [part], "{failing}");
            assert_unknown(&pull);
        }
        // An answer that is not the list asked for is not "no threads".
        let pull = github("'api graphql '*", "echo '{\"data\":{\"repository\":null}}'").await?;
        assert_eq!(parts(&pull), [PullRequestPart::ReviewThreads]);
        assert_unknown(&pull);
        Ok(())
    }

    #[test]
    fn a_reason_is_in_plain_words() {
        let why = |part, text: &str| {
            plain_reason(
                ForgeKind::GitHub,
                part,
                &IssueError::Failed(text.to_owned()),
            )
        };
        assert_eq!(
            why(
                PullRequestPart::Diff,
                "HTTP 406: the diff exceeded the maximum number of lines (20000)"
            ),
            "This pull request changes too many lines for GitHub to send its diff"
        );
        assert_eq!(
            why(PullRequestPart::Checks, "HTTP 502: Bad Gateway"),
            "GitHub had a problem of its own and did not send the checks"
        );
        assert_eq!(
            why(PullRequestPart::Checks, "HTTP 403: API rate limit exceeded"),
            "GitHub is limiting requests right now, so the checks could not be read"
        );
        assert_eq!(
            why(
                PullRequestPart::Checks,
                "Resource not accessible by personal access token"
            ),
            "The GitHub sign-in in use is not allowed to read the checks"
        );
        // A number in an address is not a status.
        assert_eq!(
            why(
                PullRequestPart::Commits,
                "gh pr failed: EOF (https://api/pulls/403)"
            ),
            "GitHub did not send the commits"
        );
    }

    async fn gitlab(failing: &str, failure: &str) -> Result<PullRequestDetail, IssueError> {
        let whole = fixture(GL).map_err(|err| IssueError::Failed(err.to_string()))?;
        let answers = [
            ("*/approvals", part(&whole, "approvals")),
            ("*/discussions*", part(&whole, "discussions")),
            ("*/commits*", part(&whole, "commits")),
            ("*/pipelines/99/jobs*", part(&whole, "jobs")),
            ("*/merge_requests/4817", part(&whole, "mr")),
        ];
        let io = |err: std::io::Error| IssueError::Failed(err.to_string());
        let bin = Bin::new().map_err(io)?;
        let mut tracker =
            GlabTracker::new(bin.path().to_path_buf(), None).with_project("gitlab-org/cli");
        tracker.glab = bin
            .stub("glab", &cases("$4", &answers, failing, failure))
            .map_err(io)?
            .into_os_string();
        tracker
            .pull_request_detail(4817, &CancellationToken::new())
            .await
    }

    #[tokio::test]
    async fn gitlab_needs_only_the_merge_request_itself() -> TestResult {
        use PullRequestPart::{Approvals, Checks, Comments, Commits, ReviewThreads};
        for (failing, missing) in [
            ("*/approvals", &[Approvals][..]),
            ("*/discussions*", &[ReviewThreads, Comments]),
            ("*/commits*", &[Commits]),
            ("*/pipelines/99/jobs*", &[Checks]),
        ] {
            for failure in [REFUSED, "echo '{\"message\":\"500 error\"}'"] {
                let pull = gitlab(failing, failure).await?;
                assert_eq!(parts(&pull), missing, "{failing}");
                assert_unknown(&pull);
            }
        }
        assert!(gitlab("", "").await?.missing.is_empty());
        assert!(gitlab("*/merge_requests/4817", REFUSED).await.is_err());
        // Nobody is said to have approved.
        let pull = gitlab("*/approvals", REFUSED).await?;
        assert!(
            pull.reviewers
                .iter()
                .all(|r| r.state == PullRequestReviewState::Requested)
        );
        Ok(())
    }

    async fn forgejo(failing: &str, failure: &str) -> Result<PullRequestDetail, IssueError> {
        let whole = fixture(TEA).map_err(|err| IssueError::Failed(err.to_string()))?;
        let answers = [
            (
                "*/reviews/5/comments",
                say(&whole["review_comments"]["5"].to_string()),
            ),
            (
                "*/reviews/7/comments",
                say(&whole["review_comments"]["7"].to_string()),
            ),
            ("*/reviews?*", part(&whole, "reviews")),
            ("*/issues/*/comments", part(&whole, "conversation")),
            ("*/commits/*/status", part(&whole, "status")),
            ("*/commits?*", part(&whole, "commits")),
            ("*/pulls/15737", part(&whole, "pull")),
        ];
        let script = format!(
            "if [ \"$1\" = login ]; then echo '[{{\"name\":\"main\",\"url\":\"https://codeberg.org\"}}]'; exit 0; fi\n{}",
            cases("$4", &answers, failing, failure)
        );
        let io = |err: std::io::Error| IssueError::Failed(err.to_string());
        let bin = Bin::new().map_err(io)?;
        let mut tracker = ForgejoTracker::for_remote(
            bin.path().to_path_buf(),
            "https://codeberg.org/forgejo/forgejo",
        )
        .ok_or_else(|| IssueError::Failed("a remote".to_owned()))?;
        tracker.path = None;
        tracker.tea = bin.stub("tea", &script).map_err(io)?.into_os_string();
        tracker
            .pull_request_detail(15737, &CancellationToken::new())
            .await
    }

    #[tokio::test]
    async fn forgejo_needs_only_the_pull_request_itself() -> TestResult {
        use PullRequestPart::{Approvals, Checks, Comments, Commits, ReviewThreads};
        for (failing, missing) in [
            ("*/reviews?*", &[Approvals, ReviewThreads][..]),
            ("*/reviews/7/comments", &[ReviewThreads]),
            ("*/issues/*/comments", &[Comments]),
            ("*/commits/*/status", &[Checks]),
            ("*/commits?*", &[Commits]),
        ] {
            // `tea api` may print the server's error as its answer.
            for failure in [REFUSED, "echo '{\"message\":\"error\"}'"] {
                let pull = forgejo(failing, failure).await?;
                assert_eq!(parts(&pull), missing, "{failing}");
                assert_unknown(&pull);
            }
        }
        for failure in [REFUSED, "echo '{\"message\":\"error\"}'"] {
            assert!(forgejo("*/pulls/15737", failure).await.is_err());
        }
        // Gitea says `null` for no status at all: that is none, not unknown.
        let pull = forgejo("*/commits/*/status", "echo null").await?;
        assert_eq!((pull.checks, pull.missing), (Some(Vec::new()), Vec::new()));
        Ok(())
    }

    async fn azure(failing: &str, failure: &str) -> Result<PullRequestDetail, IssueError> {
        let whole = fixture(AZ).map_err(|err| IssueError::Failed(err.to_string()))?;
        let answers = [
            ("'repos pr show '*", part(&whole, "show")),
            ("'repos pr policy '*", part(&whole, "policies")),
            ("*' pullRequestThreads'", part(&whole, "threads")),
            ("*' pullRequestCommits'", part(&whole, "commits")),
        ];
        let io = |err: std::io::Error| IssueError::Failed(err.to_string());
        let bin = Bin::new().map_err(io)?;
        let mut tracker = AzureTracker::for_remote(
            bin.path().to_path_buf(),
            "https://dev.azure.com/acme/proj/_git/app",
        )
        .ok_or_else(|| IssueError::Failed("a remote".to_owned()))?;
        tracker.az = bin
            .stub("az", &cases("$1 $2 $3 $6", &answers, failing, failure))
            .map_err(io)?
            .into_os_string();
        tracker
            .pull_request_detail(22, &CancellationToken::new())
            .await
    }

    #[tokio::test]
    async fn azure_needs_only_the_pull_request_itself() -> TestResult {
        use PullRequestPart::{Checks, Comments, Commits, ReviewThreads};
        for (failing, missing) in [
            ("*' pullRequestThreads'", &[ReviewThreads, Comments][..]),
            ("*' pullRequestCommits'", &[Commits]),
            ("'repos pr policy '*", &[Checks]),
        ] {
            for failure in [REFUSED, "echo '{\"message\":\"error\"}'"] {
                let pull = azure(failing, failure).await?;
                assert_eq!(parts(&pull), missing, "{failing}");
                assert_unknown(&pull);
            }
        }
        assert!(azure("", "").await?.missing.is_empty());
        assert!(azure("'repos pr show '*", REFUSED).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_cancelled_read_is_cancelled_and_not_missing() {
        let mut missing = Missing::new(ForgeKind::GitHub, 1);
        let read =
            missing.or_default::<Value>(&[PullRequestPart::Diff], Err(IssueError::Cancelled));
        assert!(matches!(read, Err(IssueError::Cancelled)));
        assert!(missing.parts.is_empty());
    }

    #[test]
    fn bitbucket_is_unsupported_and_says_so() {
        let err = unsupported_pull_request_detail(ForgeKind::Bitbucket);
        assert!(matches!(
            err,
            IssueError::Unsupported {
                forge: ForgeKind::Bitbucket,
                ..
            }
        ));
        assert_eq!(
            err.to_string(),
            "Bitbucket does not support reading a pull request in full"
        );
    }
}
