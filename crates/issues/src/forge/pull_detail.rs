//! One pull request in full, from each forge (plan 01a2a1b0): its state, branches, description,
//! mergeability, reviewers, review threads, conversation, checks, commits and changed files with
//! their patches. A field a forge does not report is `None`; a list it cannot read is `None`
//! rather than empty.

use ot_store::domain::{
    ForgeKind, MergeMethod, PullRequestCheck, PullRequestCheckState, PullRequestComment,
    PullRequestCommit, PullRequestDetail, PullRequestFile, PullRequestMergeability, PullRequestRef,
    PullRequestReviewState, PullRequestReviewThread, PullRequestReviewer, RepositoryPullRequest,
    RepositoryPullRequestState,
};
use serde::Deserialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::cli::parse_json;
use super::pulls::{AzPull, GlabPull, TeaPull};
use super::{AzureTracker, ForgejoTracker, GhTracker, GlabTracker};
use crate::{BoxFuture, IssueError};

/// One pull request with everything its forge says of it.
pub trait PullRequestDetailSource: Send + Sync {
    /// Pull request `number` in full. A number the forge does not have is `IssueError::Failed`
    /// saying so.
    fn pull_request_detail<'a>(
        &'a self,
        number: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequestDetail, IssueError>>;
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
fn some(text: impl Into<String>) -> Option<String> {
    let text = text.into();
    (!text.trim().is_empty()).then_some(text)
}

/// The string at JSON pointer `at`, when there is a non-empty one.
fn text_at(value: &Value, at: &str) -> Option<String> {
    value.pointer(at).and_then(Value::as_str).and_then(some)
}

fn u32_at(value: &Value, at: &str) -> Option<u32> {
    value
        .pointer(at)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

fn items<'a>(value: &'a Value, at: &str) -> &'a [Value] {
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

fn not_found(number: u64) -> IssueError {
    IssueError::Failed(format!("pull request #{number} was not found"))
}

/// A unified diff of many files split into one patch per file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FilePatch {
    pub path: String,
    pub old_path: Option<String>,
    pub patch: String,
    pub additions: u32,
    pub deletions: u32,
}

/// Count the added and removed lines of a patch.
fn count_lines(patch: &str) -> (u32, u32) {
    let (mut add, mut del) = (0, 0);
    for line in patch.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            add += 1;
        } else if line.starts_with('-') {
            del += 1;
        }
    }
    (add, del)
}

/// Split `git diff` / `gh pr diff` output at its `diff --git` lines.
pub(crate) fn split_unified_diff(diff: &str) -> Vec<FilePatch> {
    let mut out: Vec<FilePatch> = Vec::new();
    let mut current: Option<(String, Option<String>, Vec<&str>)> = None;
    let mut finish = |current: &mut Option<(String, Option<String>, Vec<&str>)>| {
        if let Some((path, old_path, lines)) = current.take() {
            let patch = lines.join("\n");
            let (additions, deletions) = count_lines(&patch);
            out.push(FilePatch {
                path,
                old_path,
                patch,
                additions,
                deletions,
            });
        }
    };
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            finish(&mut current);
            let (old, new) = rest
                .split_once(" b/")
                .map_or((rest, rest), |(old, new)| (old, new));
            let old = old.strip_prefix("a/").unwrap_or(old).to_owned();
            let new = new.to_owned();
            let old_path = (old != new).then_some(old);
            current = Some((new, old_path, vec![line]));
        } else if let Some((_, _, lines)) = current.as_mut() {
            lines.push(line);
        }
    }
    finish(&mut current);
    out
}

/// A `Some(files)` joined with the patches of the same path.
fn attach_patches(files: &mut [PullRequestFile], patches: Vec<FilePatch>) {
    for file in files {
        if let Some(found) = patches.iter().find(|p| p.path == file.path) {
            file.patch = some(found.patch.clone());
            file.additions.get_or_insert(found.additions);
            file.deletions.get_or_insert(found.deletions);
        }
    }
}

// --- GitHub ---

const GH_DETAIL_FIELDS: &str = "number,title,state,isDraft,baseRefName,headRefName,baseRefOid,\
headRefOid,isCrossRepository,author,body,url,createdAt,updatedAt,mergeable,mergeStateStatus,reviewRequests,\
latestReviews,labels,comments,statusCheckRollup,commits,files";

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
    #[serde(default)]
    files: Vec<GhFile>,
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

#[derive(Debug, Deserialize)]
struct GhFile {
    #[serde(default)]
    path: String,
    additions: Option<u32>,
    deletions: Option<u32>,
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
        files: raw
            .files
            .into_iter()
            .map(|f| PullRequestFile {
                path: f.path,
                old_path: None,
                additions: f.additions,
                deletions: f.deletions,
                patch: None,
            })
            .collect(),
    }
}

fn gh_threads(out: &str) -> Result<Vec<PullRequestReviewThread>, IssueError> {
    let value: Value = parse_json("gh", out)?;
    let nodes = items(&value, "/data/repository/pullRequest/reviewThreads/nodes");
    Ok(nodes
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
    async fn detail(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<PullRequestDetail, IssueError> {
        let id = number.to_string();
        let args = ["pr", "view", &id, "--json", GH_DETAIL_FIELDS];
        let out = match self.gh(&args, None, cancel).await {
            Err(IssueError::NotFound(_)) => return Err(not_found(number)),
            Err(IssueError::Failed(why)) if why.contains("Could not resolve to a PullRequest") => {
                return Err(not_found(number));
            }
            other => other?,
        };
        let mut detail = gh_detail(parse_json("gh", &out)?);
        let threads = self
            .graphql_with(GH_THREADS_QUERY, Some(number), None, &[], cancel)
            .await?;
        detail.review_threads = Some(gh_threads(&threads)?);
        // The repository's settings say which methods it allows; a failed read leaves them unsaid.
        detail.allowed_merge_methods = match self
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
        {
            Ok(out) => gh_merge_methods(&out),
            Err(_) => None,
        };
        let diff = self.gh(&["pr", "diff", &id], None, cancel).await?;
        attach_patches(&mut detail.files, split_unified_diff(&diff));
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
        let approvals = self.mr(&format!("{base}/approvals"), cancel).await?;
        let discussions = self
            .mr(&format!("{base}/discussions?per_page=100"), cancel)
            .await?;
        let commits = self
            .mr(&format!("{base}/commits?per_page=100"), cancel)
            .await?;
        let changes = self.mr(&format!("{base}/changes"), cancel).await?;
        let jobs = match raw.pointer("/head_pipeline/id").and_then(Value::as_u64) {
            Some(id) => Some(
                self.mr(
                    &format!("projects/:fullpath/pipelines/{id}/jobs?per_page=100"),
                    cancel,
                )
                .await?,
            ),
            None => None,
        };
        Ok(gl_detail(
            &raw,
            &approvals,
            &discussions,
            &commits,
            &changes,
            jobs.as_ref(),
        ))
    }
}

fn gl_detail(
    raw: &Value,
    approvals: &Value,
    discussions: &Value,
    commits: &Value,
    changes: &Value,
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
    let files = items(changes, "/changes")
        .iter()
        .filter_map(|change| {
            let path = text_at(change, "/new_path")?;
            let old = text_at(change, "/old_path").filter(|old| *old != path);
            let patch = text_at(change, "/diff");
            let counts = patch.as_deref().map(count_lines);
            Some(PullRequestFile {
                path,
                old_path: old,
                additions: counts.map(|c| c.0),
                deletions: counts.map(|c| c.1),
                patch,
            })
        })
        .collect();
    PullRequestDetail {
        awaiting_runs: None,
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
        files,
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
    async fn get(
        &self,
        login: &str,
        endpoint: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, IssueError> {
        self.api(login, "GET", endpoint, None, cancel).await
    }

    async fn detail(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<PullRequestDetail, IssueError> {
        let login = self.login(cancel).await?;
        let repo = self.repo_path();
        let base = format!("{repo}/pulls/{number}");
        let raw = match self.get(&login, &base, cancel).await {
            Err(IssueError::NotFound(_)) => return Err(not_found(number)),
            other => other?,
        };
        let reviews = self
            .get(&login, &format!("{base}/reviews?limit=50"), cancel)
            .await?;
        let mut review_comments = Vec::new();
        for review in reviews.as_array().map_or(&[][..], Vec::as_slice) {
            let has = review.get("comments_count").and_then(Value::as_u64) > Some(0);
            if let (true, Some(id)) = (has, review.get("id").and_then(Value::as_u64)) {
                let found = self
                    .get(&login, &format!("{base}/reviews/{id}/comments"), cancel)
                    .await?;
                review_comments.extend(found.as_array().cloned().unwrap_or_default());
            }
        }
        let conversation = self
            .get(&login, &format!("{repo}/issues/{number}/comments"), cancel)
            .await?;
        let commits = self
            .get(&login, &format!("{base}/commits?limit=50"), cancel)
            .await?;
        let files = self
            .get(&login, &format!("{base}/files?limit=50"), cancel)
            .await?;
        let head_sha = text_at(&raw, "/head/sha");
        let status = match &head_sha {
            Some(sha) => Some(
                self.get(&login, &format!("{repo}/commits/{sha}/status"), cancel)
                    .await?,
            ),
            None => None,
        };
        let diff = self
            .tea(
                &["api", "--login", &login, &format!("{base}.diff")],
                None,
                cancel,
            )
            .await?;
        let mut detail = tea_detail(
            &raw,
            &reviews,
            &review_comments,
            &conversation,
            &commits,
            &files,
            status.as_ref(),
        );
        attach_patches(&mut detail.files, split_unified_diff(&diff));
        Ok(detail)
    }
}

fn tea_detail(
    raw: &Value,
    reviews: &Value,
    review_comments: &[Value],
    conversation: &Value,
    commits: &Value,
    files: &Value,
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
        files: files
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|f| {
                Some(PullRequestFile {
                    path: text_at(f, "/filename")?,
                    old_path: text_at(f, "/previous_filename"),
                    additions: u32_at(f, "/additions"),
                    deletions: u32_at(f, "/deletions"),
                    patch: None,
                })
            })
            .collect(),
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
        let threads = self.invoke("pullRequestThreads", &pull, cancel).await?;
        let commits = self.invoke("pullRequestCommits", &pull, cancel).await?;
        let iterations = self.invoke("pullRequestIterations", &pull, cancel).await?;
        let changes = match items(&iterations, "/value")
            .iter()
            .filter_map(|i| i.get("id").and_then(Value::as_u64))
            .max()
        {
            Some(last) => {
                let mut route = pull.clone();
                route.push(format!("iterationId={last}"));
                Some(
                    self.invoke("pullRequestIterationChanges", &route, cancel)
                        .await?,
                )
            }
            None => None,
        };
        let policies_out = self
            .az(&["repos", "pr", "policy", "list", "--id", &id], cancel)
            .await?;
        let policies: Value = parse_json("az", &policies_out)?;
        Ok(self.az_detail(&raw, &threads, &commits, changes.as_ref(), &policies))
    }

    fn az_detail(
        &self,
        raw: &Value,
        threads: &Value,
        commits: &Value,
        changes: Option<&Value>,
        policies: &Value,
    ) -> PullRequestDetail {
        let number = raw
            .get("pullRequestId")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let (review_threads, comments) = az_threads(threads);
        PullRequestDetail {
            awaiting_runs: None,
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
            // `az` has no patches or line counts.
            files: changes
                .map(|changes| {
                    items(changes, "/changeEntries")
                        .iter()
                        .filter_map(|entry| {
                            let path = text_at(entry, "/item/path")?;
                            Some(PullRequestFile {
                                path: path.trim_start_matches('/').to_owned(),
                                old_path: text_at(entry, "/originalPath")
                                    .map(|p| p.trim_start_matches('/').to_owned()),
                                additions: None,
                                deletions: None,
                                patch: None,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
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
    const GH_DIFF: &str = include_str!("pull_fixtures/github_detail.diff");
    const GL: &str = include_str!("pull_fixtures/gitlab_detail.json");
    const TEA: &str = include_str!("pull_fixtures/forgejo_detail.json");
    const TEA_DIFF: &str = include_str!("pull_fixtures/forgejo_detail.diff");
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

    #[test]
    fn a_diff_splits_into_one_patch_per_file() {
        let patches = split_unified_diff(GH_DIFF);
        assert_eq!(
            patches.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(),
            ["README.md", "src/lib.rs"]
        );
        assert_eq!((patches[1].additions, patches[1].deletions), (2, 1));
        assert!(patches[1].patch.starts_with("diff --git a/src/lib.rs"));
        assert!(patches[1].patch.contains("+newer"));
        assert!(!patches[0].patch.contains("newer"));
    }

    #[tokio::test]
    async fn github_reads_a_pull_request_in_full() -> TestResult {
        let whole = fixture(GH)?;
        let bin = Bin::new()?;
        let script = format!(
            "case \"$1 $2\" in\n'pr view') {};;\n'api graphql') {};;\n'pr diff') {};;\nesac",
            part(&whole, "view"),
            part(&whole, "threads"),
            say(GH_DIFF),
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
        let lib = pull
            .files
            .iter()
            .find(|f| f.path == "src/lib.rs")
            .ok_or("lib")?;
        assert_eq!((lib.additions, lib.deletions), (Some(2), Some(1)));
        assert!(lib.patch.as_deref().is_some_and(|p| p.contains("+newer")));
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
            "case \"$4\" in\n*/approvals) {};;\n*/discussions*) {};;\n*/commits*) {};;\n*/changes) {};;\n\
             */pipelines/99/jobs*) {};;\n*/merge_requests/4817) {};;\nesac",
            part(&whole, "approvals"),
            part(&whole, "discussions"),
            part(&whole, "commits"),
            part(&whole, "changes"),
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
        assert_eq!(pull.files[0].path, "go.mod");
        assert_eq!(
            (pull.files[0].additions, pull.files[0].deletions),
            (Some(1), Some(1))
        );
        assert_eq!(pull.files[1].old_path.as_deref(), Some("a.txt"));
        Ok(())
    }

    #[tokio::test]
    async fn forgejo_reads_a_pull_request_in_full() -> TestResult {
        let whole = fixture(TEA)?;
        let bin = Bin::new()?;
        let script = format!(
            "case \"$1\" in\nlogin) echo '[{{\"name\":\"main\",\"url\":\"https://codeberg.org\"}}]';;\n\
             *) case \"$4\" in\n*/reviews/5/comments) {};;\n*/reviews/7/comments) {};;\n*/reviews?*) {};;\n\
             */issues/*/comments) {};;\n*/commits/*/status) {};;\n*/commits?*) {};;\n*/files?*) {};;\n\
             *.diff) {};;\n*/pulls/15737) {};;\nesac;;\nesac",
            say(&whole["review_comments"]["5"].to_string()),
            say(&whole["review_comments"]["7"].to_string()),
            part(&whole, "reviews"),
            part(&whole, "conversation"),
            part(&whole, "status"),
            part(&whole, "commits"),
            part(&whole, "files"),
            say(TEA_DIFF),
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
        assert_eq!(pull.files[1].old_path.as_deref(), Some("old/name.yml"));
        assert!(
            pull.files[0]
                .patch
                .as_deref()
                .is_some_and(|p| p.contains("10.6"))
        );
        assert_eq!(pull.files[1].patch, None);
        Ok(())
    }

    #[tokio::test]
    async fn azure_reads_a_pull_request_in_full() -> TestResult {
        let whole = fixture(AZ)?;
        let bin = Bin::new()?;
        let script = format!(
            "case \"$1 $2 $3\" in\n'repos pr show') {};;\n'repos pr policy') {};;\n*) case \"$6\" in\n\
             pullRequestThreads) {};;\npullRequestCommits) {};;\npullRequestIterations) {};;\n\
             pullRequestIterationChanges) {};;\nesac;;\nesac",
            part(&whole, "show"),
            part(&whole, "policies"),
            part(&whole, "threads"),
            part(&whole, "commits"),
            part(&whole, "iterations"),
            part(&whole, "changes"),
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
        assert_eq!(pull.files[1].path, "src/new.rs");
        assert_eq!(pull.files[1].old_path.as_deref(), Some("src/old.rs"));
        // `az` has no patches or line counts: None, not a guess.
        assert_eq!(
            (pull.files[0].patch.as_deref(), pull.files[0].additions),
            (None, None)
        );
        // The iteration asked for is the last.
        assert!(
            bin.calls("az")
                .iter()
                .any(|call| call.contains(&"iterationId=2".to_owned()))
        );
        Ok(())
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
