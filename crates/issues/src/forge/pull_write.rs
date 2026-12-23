//! Writes to a pull request on each forge (plan 01a2a1b0): a conversation comment, a review with a
//! batch of line comments, a reply to a review thread and resolving it, a merge with the commit
//! message the caller chose, auto-merge on and off, close and reopen.
//!
//! Each forge declares what it supports ([`pull_request_capabilities`]) so a UI can disable the
//! rest with the reason; a write a forge cannot do is [`IssueError::Unsupported`] before any CLI
//! runs. Text a person wrote travels on stdin where the CLI takes it there, never in a shell.

use ot_store::domain::{
    Capability, CiJob, CiJobLog, CiPipeline, ForgeKind, MergeMethod, MergeRequest,
    PullRequestCapabilities, PullRequestWrite, RevertedPullRequest, ReviewLineSide, ReviewVerdict,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{AzureTracker, ForgejoTracker, GhTracker, GlabTracker};
use crate::{BoxFuture, IssueError};

/// `write` against these capabilities: unsupported kinds, verdicts and methods are
/// [`IssueError::Unsupported`] naming the reason; a malformed write is
/// [`IssueError::Invalid`].
pub(crate) fn check_write(
    capabilities: &PullRequestCapabilities,
    forge: ForgeKind,
    write: &PullRequestWrite,
) -> Result<(), IssueError> {
    let unsupported = |what: String| IssueError::Unsupported { forge, what };
    if let Capability::Unsupported(reason) = capabilities.of(write.kind()) {
        return Err(unsupported(reason.clone()));
    }
    match write {
        PullRequestWrite::Comment { body } | PullRequestWrite::ReplyToThread { body, .. }
            if body.trim().is_empty() =>
        {
            return Err(IssueError::Invalid("a comment needs some text".to_owned()));
        }
        PullRequestWrite::ReplyToThread { thread_id, .. }
        | PullRequestWrite::ResolveThread { thread_id }
        | PullRequestWrite::UnresolveThread { thread_id }
            if thread_id.trim().is_empty() =>
        {
            return Err(IssueError::Invalid("a thread needs its id".to_owned()));
        }
        PullRequestWrite::Review(review) => {
            if !capabilities.review_verdicts.contains(&review.verdict) {
                return Err(unsupported(format!(
                    "a review that {} (it takes {})",
                    match review.verdict {
                        ReviewVerdict::Comment => "only comments",
                        ReviewVerdict::Approve => "approves",
                        ReviewVerdict::RequestChanges => "requests changes",
                    },
                    capabilities
                        .review_verdicts
                        .iter()
                        .map(|v| format!("{v:?}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            let needs_text = review.verdict != ReviewVerdict::Approve;
            if needs_text && review.body.trim().is_empty() && review.comments.is_empty() {
                return Err(IssueError::Invalid(
                    "a review that is not an approval needs a comment".to_owned(),
                ));
            }
            if review
                .comments
                .iter()
                .any(|c| c.body.trim().is_empty() || c.path.trim().is_empty() || c.line == 0)
            {
                return Err(IssueError::Invalid(
                    "a line comment needs a file, a line and some text".to_owned(),
                ));
            }
        }
        PullRequestWrite::Merge(merge) | PullRequestWrite::EnableAutoMerge(merge) => {
            if !capabilities.merge_methods.contains(&merge.method) {
                return Err(unsupported(format!("merging by {:?}", merge.method)));
            }
            if merge.method != MergeMethod::Rebase && merge.title.trim().is_empty() {
                return Err(IssueError::Invalid(
                    "a merge needs a commit title".to_owned(),
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

/// What `forge` can write to a pull request.
#[must_use]
pub fn pull_request_capabilities(forge: ForgeKind) -> PullRequestCapabilities {
    use ReviewVerdict::{Approve, Comment, RequestChanges};
    let all = |reason: &str| PullRequestCapabilities {
        comment: Capability::unsupported(reason),
        review: Capability::unsupported(reason),
        review_verdicts: Vec::new(),
        reply_to_thread: Capability::unsupported(reason),
        resolve_thread: Capability::unsupported(reason),
        merge: Capability::unsupported(reason),
        merge_methods: Vec::new(),
        auto_merge: Capability::unsupported(reason),
        close: Capability::unsupported(reason),
        reopen: Capability::unsupported(reason),
        revert: Capability::unsupported(reason),
        approve_runs: Capability::unsupported(reason),
    };
    let every = PullRequestCapabilities {
        comment: Capability::Supported,
        review: Capability::Supported,
        review_verdicts: vec![Comment, Approve, RequestChanges],
        reply_to_thread: Capability::Supported,
        resolve_thread: Capability::Supported,
        merge: Capability::Supported,
        merge_methods: vec![MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase],
        auto_merge: Capability::Supported,
        close: Capability::Supported,
        reopen: Capability::Supported,
        revert: Capability::Supported,
        approve_runs: Capability::Supported,
    };
    // Revert pull requests and fork workflow approval are GitHub's (plan 01a2a1b0).
    let github_only = |what: &str, forge: &str| {
        Capability::Unsupported(format!("{what} is only offered on GitHub, not on {forge}"))
    };
    match forge {
        ForgeKind::GitHub => every,
        ForgeKind::GitLab => PullRequestCapabilities {
            review_verdicts: vec![Comment, Approve],
            // GitLab merges by the project's own merge method; a squash is a flag on the merge.
            merge_methods: vec![MergeMethod::Merge, MergeMethod::Squash],
            revert: github_only("Revert pull request", "GitLab"),
            approve_runs: github_only("Approving a fork's workflow runs", "GitLab"),
            ..every
        },
        ForgeKind::Forgejo => PullRequestCapabilities {
            reply_to_thread: Capability::unsupported(
                "Forgejo and Gitea have no API to reply in a review thread",
            ),
            resolve_thread: Capability::unsupported(
                "Forgejo and Gitea have no API to resolve a review thread",
            ),
            auto_merge: Capability::unsupported("Forgejo and Gitea do not support auto-merge"),
            revert: github_only("Revert pull request", "Forgejo or Gitea"),
            approve_runs: github_only("Approving a fork's workflow runs", "Forgejo or Gitea"),
            ..every
        },
        ForgeKind::AzureDevOps => PullRequestCapabilities {
            // `az repos pr set-vote` has no "request changes"; "wait for author" is its nearest.
            revert: github_only("Revert pull request", "Azure DevOps"),
            approve_runs: github_only("Approving a fork's workflow runs", "Azure DevOps"),
            ..every
        },
        ForgeKind::Bitbucket => all("Bitbucket pull requests are not supported"),
    }
}

/// Writes to one pull request through its forge's CLI.
pub trait PullRequestWriter: Send + Sync {
    /// What this forge can write.
    fn capabilities(&self) -> PullRequestCapabilities;

    /// Do `write` on pull request `number`. The merge message is the caller's; the forge never
    /// composes one.
    fn write_pull_request<'a>(
        &'a self,
        number: u64,
        write: &'a PullRequestWrite,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), IssueError>>;

    /// Open a pull request that reverts merged pull request `number`, with the title and body the
    /// caller wrote. GitHub only: every other forge says why not.
    fn revert_pull_request<'a>(
        &'a self,
        _number: u64,
        _title: &'a str,
        _body: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<RevertedPullRequest, IssueError>> {
        Box::pin(async { Err(self.revert_unsupported()) })
    }

    /// Why this forge cannot revert a pull request.
    fn revert_unsupported(&self) -> IssueError {
        IssueError::Invalid(match self.capabilities().revert {
            Capability::Unsupported(reason) => reason,
            Capability::Supported => "this forge cannot revert a pull request".to_owned(),
        })
    }

    /// How many workflow runs on `head_sha` wait for a maintainer's approval, or `None` when the
    /// forge has no such gate.
    fn awaiting_workflow_runs<'a>(
        &'a self,
        _head_sha: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<u32>, IssueError>> {
        Box::pin(async { Ok(None) })
    }

    /// The newest pipeline's CI jobs of pull request `number` by stage, or `None` when the forge
    /// runs no pipeline for it (GitLab only).
    fn ci_pipeline<'a>(
        &'a self,
        _number: u64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<CiPipeline>, IssueError>> {
        Box::pin(async { Ok(None) })
    }

    /// The last `tail_bytes` of one CI job's log.
    fn ci_job_log<'a>(
        &'a self,
        _job_id: &'a str,
        _tail_bytes: usize,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CiJobLog, IssueError>> {
        Box::pin(async {
            Err(IssueError::Invalid(
                "this forge has no CI job logs".to_owned(),
            ))
        })
    }

    /// Restart one failed or cancelled CI job; the job it made.
    fn retry_ci_job<'a>(
        &'a self,
        _job_id: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CiJob, IssueError>> {
        Box::pin(async {
            Err(IssueError::Invalid(
                "this forge cannot retry a CI job".to_owned(),
            ))
        })
    }

    /// The files the signed-in user has marked viewed on the forge itself, by path, or `None`
    /// when the forge keeps no such mark (the mark then stays local).
    fn remote_viewed_files<'a>(
        &'a self,
        _number: u64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<Vec<RemoteViewedFile>>, IssueError>> {
        Box::pin(async { Ok(None) })
    }

    /// Mark or unmark `path` viewed on the forge; false when the forge keeps no such mark.
    fn set_remote_viewed<'a>(
        &'a self,
        _number: u64,
        _path: &'a str,
        _viewed: bool,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, IssueError>> {
        Box::pin(async { Ok(false) })
    }
}

/// One file's viewed state on the forge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteViewedFile {
    pub path: String,
    pub viewed: bool,
}

/// What a forge answers to a write it cannot do.
#[must_use]
fn unsupported_pull_request_write(forge: ForgeKind) -> IssueError {
    IssueError::Unsupported {
        forge,
        what: "writing to a pull request".to_owned(),
    }
}

fn vote_text(verdict: ReviewVerdict) -> Option<&'static str> {
    match verdict {
        ReviewVerdict::Comment => None,
        ReviewVerdict::Approve => Some("approve"),
        ReviewVerdict::RequestChanges => Some("wait-for-author"),
    }
}

// --- GitHub ---

const VIEWED_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $number: Int!, $after: String) { ",
    "repository(owner: $owner, name: $name) { pullRequest(number: $number) { id ",
    "files(first: 100, after: $after) { pageInfo { hasNextPage endCursor } ",
    "nodes { path viewerViewedState } } } } }"
);

const PULL_REQUEST_ID_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $number: Int!) { ",
    "repository(owner: $owner, name: $name) { pullRequest(number: $number) { id } } }"
);

/// The files a GraphQL `files` page names viewed, and the cursor of the next page.
fn viewed_page(out: &str) -> Result<(Vec<RemoteViewedFile>, Option<String>), IssueError> {
    let value: Value = super::cli::parse_json("gh", out)?;
    let files = value
        .pointer("/data/repository/pullRequest/files")
        .ok_or_else(|| IssueError::Invalid("gh did not return the pull request's files".into()))?;
    let nodes = files
        .get("nodes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let found = nodes
        .iter()
        .filter_map(|node| {
            Some(RemoteViewedFile {
                path: node.get("path")?.as_str()?.to_owned(),
                // GitHub says DISMISSED for a file marked viewed that a push changed since.
                viewed: node.get("viewerViewedState").and_then(Value::as_str) == Some("VIEWED"),
            })
        })
        .collect();
    let more = files
        .pointer("/pageInfo/hasNextPage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cursor = files
        .pointer("/pageInfo/endCursor")
        .and_then(Value::as_str)
        .filter(|_| more)
        .map(str::to_owned);
    Ok((found, cursor))
}

impl GhTracker {
    /// Every file of pull request `number` with the user's viewed state, a page at a time.
    async fn viewed_files(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<Vec<RemoteViewedFile>, IssueError> {
        let mut all = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let out = self
                .graphql_with(VIEWED_QUERY, Some(number), after.as_deref(), &[], cancel)
                .await?;
            let (page, next) = viewed_page(&out)?;
            all.extend(page);
            match next {
                Some(next) => after = Some(next),
                None => return Ok(all),
            }
        }
    }

    async fn set_viewed(
        &self,
        number: u64,
        path: &str,
        viewed: bool,
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let out = self
            .graphql_with(PULL_REQUEST_ID_QUERY, Some(number), None, &[], cancel)
            .await?;
        let value: Value = super::cli::parse_json("gh", &out)?;
        let id = value
            .pointer("/data/repository/pullRequest/id")
            .and_then(Value::as_str)
            .ok_or_else(|| IssueError::Invalid("gh did not return the pull request's id".into()))?;
        let mutation = if viewed {
            "mutation($id:ID!,$path:String!){markFileAsViewed(input:{pullRequestId:$id,path:$path}){pullRequest{id}}}"
        } else {
            "mutation($id:ID!,$path:String!){unmarkFileAsViewed(input:{pullRequestId:$id,path:$path}){pullRequest{id}}}"
        };
        self.mutate(mutation, json!({ "id": id, "path": path }), cancel)
            .await
    }
}

impl GhTracker {
    /// The ids of the workflow runs on `head_sha` that wait for approval (a fork's first runs).
    async fn runs_awaiting_approval(
        &self,
        head_sha: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<u64>, IssueError> {
        if head_sha.is_empty() || !head_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(IssueError::Invalid(
                "a workflow run is found by a commit's hex sha".to_owned(),
            ));
        }
        let path = format!(
            "{}/actions/runs?head_sha={head_sha}&status=action_required&per_page=100",
            self.repo_path()
        );
        let out = self.api(&["--method", "GET", &path], None, cancel).await?;
        let value: Value = super::cli::parse_json("gh", &out)?;
        Ok(value
            .get("workflow_runs")
            .and_then(Value::as_array)
            .map(|runs| {
                runs.iter()
                    .filter_map(|run| run.get("id").and_then(Value::as_u64))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Ask GitHub to open the revert of merged pull request `number`.
    async fn revert(
        &self,
        number: u64,
        title: &str,
        body: &str,
        cancel: &CancellationToken,
    ) -> Result<RevertedPullRequest, IssueError> {
        let out = self
            .graphql_with(PULL_REQUEST_ID_QUERY, Some(number), None, &[], cancel)
            .await?;
        let value: Value = super::cli::parse_json("gh", &out)?;
        let id = value
            .pointer("/data/repository/pullRequest/id")
            .and_then(Value::as_str)
            .ok_or_else(|| IssueError::Invalid("gh did not return the pull request's id".into()))?;
        let query = "mutation($id:ID!,$title:String,$body:String){revertPullRequest(input:{pullRequestId:$id,title:$title,body:$body}){revertPullRequest{number url}}}";
        let request = json!({
            "query": query,
            "variables": { "id": id, "title": title, "body": body },
        });
        let out = self.api(&["graphql"], Some(&request), cancel).await?;
        let value: Value = super::cli::parse_json("gh", &out)?;
        if let Some(message) = value.pointer("/errors/0/message").and_then(Value::as_str) {
            return Err(IssueError::Failed(message.to_owned()));
        }
        let made = value
            .pointer("/data/revertPullRequest/revertPullRequest")
            .ok_or_else(|| IssueError::Invalid("GitHub did not open a revert".into()))?;
        match (
            made.get("number").and_then(Value::as_u64),
            made.get("url").and_then(Value::as_str),
        ) {
            (Some(number), Some(url)) => Ok(RevertedPullRequest {
                number,
                url: url.to_owned(),
            }),
            _ => Err(IssueError::Invalid("GitHub did not open a revert".into())),
        }
    }
}

impl GhTracker {
    async fn perform(
        &self,
        number: u64,
        write: &PullRequestWrite,
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let id = number.to_string();
        match write {
            PullRequestWrite::Comment { body } => {
                self.gh(
                    &["pr", "comment", &id, "--body-file", "-"],
                    Some(body),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::Review(review) => {
                let event = match review.verdict {
                    ReviewVerdict::Comment => "COMMENT",
                    ReviewVerdict::Approve => "APPROVE",
                    ReviewVerdict::RequestChanges => "REQUEST_CHANGES",
                };
                let comments: Vec<Value> = review
                    .comments
                    .iter()
                    .map(|c| {
                        json!({
                            "path": c.path,
                            "line": c.line,
                            "side": match c.side { ReviewLineSide::Right => "RIGHT", ReviewLineSide::Left => "LEFT" },
                            "body": c.body,
                        })
                    })
                    .collect();
                let mut body = json!({ "event": event, "body": review.body, "comments": comments });
                if let Some(sha) = &review.head_sha {
                    body["commit_id"] = json!(sha);
                }
                self.rest(
                    "POST",
                    &format!("pulls/{number}/reviews"),
                    Some(&body),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::ReplyToThread { thread_id, body } => {
                self.mutate(
                    "mutation($id:ID!,$body:String!){addPullRequestReviewThreadReply(input:{pullRequestReviewThreadId:$id,body:$body}){comment{id}}}",
                    json!({ "id": thread_id, "body": body }),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::ResolveThread { thread_id } => {
                self.mutate(
                    "mutation($id:ID!){resolveReviewThread(input:{threadId:$id}){thread{id}}}",
                    json!({ "id": thread_id }),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::UnresolveThread { thread_id } => {
                self.mutate(
                    "mutation($id:ID!){unresolveReviewThread(input:{threadId:$id}){thread{id}}}",
                    json!({ "id": thread_id }),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::Merge(merge) => self.merge(&id, merge, false, cancel).await?,
            PullRequestWrite::EnableAutoMerge(merge) => {
                self.merge(&id, merge, true, cancel).await?
            }
            PullRequestWrite::DisableAutoMerge => {
                self.gh(&["pr", "merge", &id, "--disable-auto"], None, cancel)
                    .await?;
            }
            PullRequestWrite::Close => {
                self.gh(&["pr", "close", &id], None, cancel).await?;
            }
            PullRequestWrite::Reopen => {
                self.gh(&["pr", "reopen", &id], None, cancel).await?;
            }
            PullRequestWrite::ApproveWorkflowRuns { head_sha } => {
                for run in self.runs_awaiting_approval(head_sha, cancel).await? {
                    self.rest("POST", &format!("actions/runs/{run}/approve"), None, cancel)
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn merge(
        &self,
        id: &str,
        merge: &MergeRequest,
        auto: bool,
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let flag = match merge.method {
            MergeMethod::Merge => "--merge",
            MergeMethod::Squash => "--squash",
            MergeMethod::Rebase => "--rebase",
        };
        let mut args = vec!["pr", "merge", id, flag];
        if auto {
            args.push("--auto");
        }
        if let Some(sha) = merge.head_sha.as_deref() {
            args.extend(["--match-head-commit", sha]);
        }
        let stdin = if merge.method == MergeMethod::Rebase {
            None
        } else {
            args.extend(["--subject", &merge.title, "--body-file", "-"]);
            Some(merge.body.as_str())
        };
        self.gh(&args, stdin, cancel).await.map(|_| ())
    }
}

// --- GitLab ---

impl GlabTracker {
    async fn perform(
        &self,
        number: u64,
        write: &PullRequestWrite,
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let base = format!("projects/:fullpath/merge_requests/{number}");
        match write {
            PullRequestWrite::Comment { body } => {
                self.send_json(
                    "POST",
                    &format!("{base}/notes"),
                    &json!({ "body": body }),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::Review(review) => {
                let refs: Value = if review.comments.is_empty() {
                    Value::Null
                } else {
                    let out = self.get_json(&base, cancel).await?;
                    super::cli::parse_json::<Value>("glab", &out)?["diff_refs"].clone()
                };
                let draft = format!("{base}/draft_notes");
                let mut drafts = 0;
                if !review.body.trim().is_empty() {
                    self.send_json("POST", &draft, &json!({ "note": review.body }), cancel)
                        .await?;
                    drafts += 1;
                }
                for c in &review.comments {
                    let line_key = match c.side {
                        ReviewLineSide::Right => "new_line",
                        ReviewLineSide::Left => "old_line",
                    };
                    let position = json!({
                        "position_type": "text",
                        "base_sha": refs["base_sha"],
                        "start_sha": refs["start_sha"],
                        "head_sha": review.head_sha.as_ref().map_or_else(|| refs["head_sha"].clone(), |s| json!(s)),
                        "new_path": c.path,
                        "old_path": c.path,
                        line_key: c.line,
                    });
                    self.send_json(
                        "POST",
                        &draft,
                        &json!({ "note": c.body, "position": position }),
                        cancel,
                    )
                    .await?;
                    drafts += 1;
                }
                if drafts > 0 {
                    self.send_json("POST", &format!("{draft}/bulk_publish"), &json!({}), cancel)
                        .await?;
                }
                if review.verdict == ReviewVerdict::Approve {
                    let body = review
                        .head_sha
                        .as_ref()
                        .map_or_else(|| json!({}), |s| json!({ "sha": s }));
                    self.send_json("POST", &format!("{base}/approve"), &body, cancel)
                        .await?;
                }
            }
            PullRequestWrite::ReplyToThread { thread_id, body } => {
                self.send_json(
                    "POST",
                    &format!("{base}/discussions/{thread_id}/notes"),
                    &json!({ "body": body }),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::ResolveThread { thread_id }
            | PullRequestWrite::UnresolveThread { thread_id } => {
                let resolved = matches!(write, PullRequestWrite::ResolveThread { .. });
                self.send_json(
                    "PUT",
                    &format!("{base}/discussions/{thread_id}"),
                    &json!({ "resolved": resolved }),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::Merge(merge) => self.merge(&base, merge, false, cancel).await?,
            PullRequestWrite::EnableAutoMerge(merge) => {
                self.merge(&base, merge, true, cancel).await?
            }
            PullRequestWrite::DisableAutoMerge => {
                self.send_json(
                    "POST",
                    &format!("{base}/cancel_merge_when_pipeline_succeeds"),
                    &json!({}),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::Close => {
                self.send_json("PUT", &base, &json!({ "state_event": "close" }), cancel)
                    .await?;
            }
            PullRequestWrite::Reopen => {
                self.send_json("PUT", &base, &json!({ "state_event": "reopen" }), cancel)
                    .await?;
            }
            PullRequestWrite::ApproveWorkflowRuns { .. } => {
                // `check_write` refused it from the capabilities before this ran.
                return Err(IssueError::Invalid(
                    "workflow runs are approved on GitHub only".to_owned(),
                ));
            }
        }
        Ok(())
    }

    async fn merge(
        &self,
        base: &str,
        merge: &MergeRequest,
        auto: bool,
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let squash = merge.method == MergeMethod::Squash;
        let mut body = json!({ "squash": squash });
        body[if squash {
            "squash_commit_message"
        } else {
            "merge_commit_message"
        }] = json!(merge.message());
        if let Some(sha) = &merge.head_sha {
            body["sha"] = json!(sha);
        }
        if auto {
            body["merge_when_pipeline_succeeds"] = json!(true);
        }
        self.send_json("PUT", &format!("{base}/merge"), &body, cancel)
            .await
            .map(|_| ())
    }
}

// --- Forgejo and Gitea ---

impl ForgejoTracker {
    async fn perform(
        &self,
        number: u64,
        write: &PullRequestWrite,
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let login = self.login(cancel).await?;
        let repo = self.repo_path();
        let pull = format!("{repo}/pulls/{number}");
        match write {
            PullRequestWrite::Comment { body } => {
                self.api(
                    &login,
                    "POST",
                    &format!("{repo}/issues/{number}/comments"),
                    Some(&json!({ "body": body })),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::Review(review) => {
                let event = match review.verdict {
                    ReviewVerdict::Comment => "COMMENT",
                    ReviewVerdict::Approve => "APPROVED",
                    ReviewVerdict::RequestChanges => "REQUEST_CHANGES",
                };
                let comments: Vec<Value> = review
                    .comments
                    .iter()
                    .map(|c| {
                        let (key, other) = match c.side {
                            ReviewLineSide::Right => ("new_position", "old_position"),
                            ReviewLineSide::Left => ("old_position", "new_position"),
                        };
                        json!({ "path": c.path, "body": c.body, key: c.line, other: 0 })
                    })
                    .collect();
                let mut body = json!({ "event": event, "body": review.body, "comments": comments });
                if let Some(sha) = &review.head_sha {
                    body["commit_id"] = json!(sha);
                }
                self.api(
                    &login,
                    "POST",
                    &format!("{pull}/reviews"),
                    Some(&body),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::Merge(merge) => {
                let (method, message) = match merge.method {
                    MergeMethod::Merge => ("merge", true),
                    MergeMethod::Squash => ("squash", true),
                    MergeMethod::Rebase => ("rebase", false),
                };
                let mut body = json!({ "Do": method });
                if message {
                    body["MergeTitleField"] = json!(merge.title);
                    body["MergeMessageField"] = json!(merge.body);
                }
                if let Some(sha) = &merge.head_sha {
                    body["head_commit_id"] = json!(sha);
                }
                self.api(
                    &login,
                    "POST",
                    &format!("{pull}/merge"),
                    Some(&body),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::Close | PullRequestWrite::Reopen => {
                let state = if matches!(write, PullRequestWrite::Close) {
                    "closed"
                } else {
                    "open"
                };
                self.api(
                    &login,
                    "PATCH",
                    &pull,
                    Some(&json!({ "state": state })),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::ReplyToThread { .. }
            | PullRequestWrite::ResolveThread { .. }
            | PullRequestWrite::UnresolveThread { .. }
            | PullRequestWrite::EnableAutoMerge(_)
            | PullRequestWrite::DisableAutoMerge
            | PullRequestWrite::ApproveWorkflowRuns { .. } => {
                return Err(unsupported_pull_request_write(ForgeKind::Forgejo));
            }
        }
        Ok(())
    }
}

// --- Azure DevOps ---

impl AzureTracker {
    /// `az devops invoke` on a pull request resource with `body` from stdin.
    async fn invoke_write(
        &self,
        resource: &str,
        method: &str,
        number: u64,
        thread: Option<&str>,
        body: &Value,
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let mut route = vec![
            format!("project={}", self.project),
            format!("repositoryId={}", self.repository),
            format!("pullRequestId={number}"),
        ];
        if let Some(thread) = thread {
            route.push(format!("threadId={thread}"));
        }
        let mut args: Vec<&str> = vec![
            "devops",
            "invoke",
            "--area",
            "git",
            "--resource",
            resource,
            "--http-method",
            method,
            "--in-file",
            "/dev/stdin",
            "--route-parameters",
        ];
        args.extend(route.iter().map(String::as_str));
        args.extend(["--api-version", "7.1"]);
        let body = body.to_string();
        self.az_with_stdin(&args, Some(&body), cancel)
            .await
            .map(|_| ())
    }

    fn thread_body(text: &str, context: Option<Value>) -> Value {
        let mut thread = json!({
            "comments": [{ "parentCommentId": 0, "content": text, "commentType": "text" }],
            "status": "active",
        });
        if let Some(context) = context {
            thread["threadContext"] = context;
        }
        thread
    }

    async fn update(
        &self,
        number: u64,
        extra: &[&str],
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let id = number.to_string();
        let mut args = vec!["repos", "pr", "update", "--id", &id];
        args.extend_from_slice(extra);
        self.az(&args, cancel).await.map(|_| ())
    }

    async fn merge(
        &self,
        number: u64,
        merge: &MergeRequest,
        auto: bool,
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let strategy = match merge.method {
            MergeMethod::Merge => "noFastForward",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
        };
        let message = merge.message();
        let mut extra = if auto {
            vec!["--auto-complete", "true"]
        } else {
            vec!["--status", "completed"]
        };
        extra.extend(["--merge-strategy", strategy]);
        if merge.method != MergeMethod::Rebase {
            extra.extend(["--merge-commit-message", &message]);
        }
        self.update(number, &extra, cancel).await
    }

    async fn perform(
        &self,
        number: u64,
        write: &PullRequestWrite,
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let id = number.to_string();
        match write {
            PullRequestWrite::Comment { body } => {
                self.invoke_write(
                    "pullRequestThreads",
                    "POST",
                    number,
                    None,
                    &Self::thread_body(body, None),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::Review(review) => {
                if !review.body.trim().is_empty() {
                    self.invoke_write(
                        "pullRequestThreads",
                        "POST",
                        number,
                        None,
                        &Self::thread_body(&review.body, None),
                        cancel,
                    )
                    .await?;
                }
                for c in &review.comments {
                    let (start, end) = match c.side {
                        ReviewLineSide::Right => ("rightFileStart", "rightFileEnd"),
                        ReviewLineSide::Left => ("leftFileStart", "leftFileEnd"),
                    };
                    let at = json!({ "line": c.line, "offset": 1 });
                    let context = json!({
                        "filePath": format!("/{}", c.path.trim_start_matches('/')),
                        start: at,
                        end: at,
                    });
                    self.invoke_write(
                        "pullRequestThreads",
                        "POST",
                        number,
                        None,
                        &Self::thread_body(&c.body, Some(context)),
                        cancel,
                    )
                    .await?;
                }
                if let Some(vote) = vote_text(review.verdict) {
                    self.az(
                        &["repos", "pr", "set-vote", "--id", &id, "--vote", vote],
                        cancel,
                    )
                    .await?;
                }
            }
            PullRequestWrite::ReplyToThread { thread_id, body } => {
                self.invoke_write(
                    "pullRequestThreadComments",
                    "POST",
                    number,
                    Some(thread_id),
                    &json!({ "content": body, "parentCommentId": 1, "commentType": "text" }),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::ResolveThread { thread_id }
            | PullRequestWrite::UnresolveThread { thread_id } => {
                let status = if matches!(write, PullRequestWrite::ResolveThread { .. }) {
                    "closed"
                } else {
                    "active"
                };
                self.invoke_write(
                    "pullRequestThreads",
                    "PATCH",
                    number,
                    Some(thread_id),
                    &json!({ "status": status }),
                    cancel,
                )
                .await?;
            }
            PullRequestWrite::Merge(merge) => self.merge(number, merge, false, cancel).await?,
            PullRequestWrite::EnableAutoMerge(merge) => {
                self.merge(number, merge, true, cancel).await?
            }
            PullRequestWrite::DisableAutoMerge => {
                self.update(number, &["--auto-complete", "false"], cancel)
                    .await?;
            }
            PullRequestWrite::Close => {
                self.update(number, &["--status", "abandoned"], cancel)
                    .await?
            }
            PullRequestWrite::Reopen => {
                self.update(number, &["--status", "active"], cancel).await?
            }
            PullRequestWrite::ApproveWorkflowRuns { .. } => {
                // `check_write` refused it from the capabilities before this ran.
                return Err(IssueError::Invalid(
                    "workflow runs are approved on GitHub only".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

macro_rules! write_source {
    ($tracker:ty, $forge:expr) => {
        write_source!($tracker, $forge, {});
    };
    ($tracker:ty, $forge:expr, { $($extra:tt)* }) => {
        impl PullRequestWriter for $tracker {
            fn capabilities(&self) -> PullRequestCapabilities {
                pull_request_capabilities($forge)
            }

            fn write_pull_request<'a>(
                &'a self,
                number: u64,
                write: &'a PullRequestWrite,
                cancel: &'a CancellationToken,
            ) -> BoxFuture<'a, Result<(), IssueError>> {
                Box::pin(async move {
                    check_write(&pull_request_capabilities($forge), $forge, write)?;
                    self.perform(number, write, cancel)
                        .await
                        .map_err(|err| super::pulls::how_to_fix($forge, err))
                })
            }

            $($extra)*
        }
    };
}

write_source!(GhTracker, ForgeKind::GitHub, {
    fn revert_pull_request<'a>(
        &'a self,
        number: u64,
        title: &'a str,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<RevertedPullRequest, IssueError>> {
        Box::pin(async move {
            if title.trim().is_empty() {
                return Err(IssueError::Invalid("a revert needs a title".to_owned()));
            }
            self.revert(number, title, body, cancel)
                .await
                .map_err(|err| super::pulls::how_to_fix(ForgeKind::GitHub, err))
        })
    }

    fn awaiting_workflow_runs<'a>(
        &'a self,
        head_sha: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<u32>, IssueError>> {
        Box::pin(async move {
            self.runs_awaiting_approval(head_sha, cancel)
                .await
                .map(|runs| Some(u32::try_from(runs.len()).unwrap_or(u32::MAX)))
                .map_err(|err| super::pulls::how_to_fix(ForgeKind::GitHub, err))
        })
    }

    fn remote_viewed_files<'a>(
        &'a self,
        number: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<Vec<RemoteViewedFile>>, IssueError>> {
        Box::pin(async move {
            self.viewed_files(number, cancel)
                .await
                .map(Some)
                .map_err(|err| super::pulls::how_to_fix(ForgeKind::GitHub, err))
        })
    }

    fn set_remote_viewed<'a>(
        &'a self,
        number: u64,
        path: &'a str,
        viewed: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<bool, IssueError>> {
        Box::pin(async move {
            self.set_viewed(number, path, viewed, cancel)
                .await
                .map(|()| true)
                .map_err(|err| super::pulls::how_to_fix(ForgeKind::GitHub, err))
        })
    }
});
write_source!(GlabTracker, ForgeKind::GitLab, {
    fn ci_pipeline<'a>(
        &'a self,
        number: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<CiPipeline>, IssueError>> {
        Box::pin(async move {
            self.ci_pipeline_of(number, cancel)
                .await
                .map_err(|err| super::pulls::how_to_fix(ForgeKind::GitLab, err))
        })
    }

    fn ci_job_log<'a>(
        &'a self,
        job_id: &'a str,
        tail_bytes: usize,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CiJobLog, IssueError>> {
        Box::pin(async move {
            self.ci_log_of(job_id, tail_bytes, cancel)
                .await
                .map_err(|err| super::pulls::how_to_fix(ForgeKind::GitLab, err))
        })
    }

    fn retry_ci_job<'a>(
        &'a self,
        job_id: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CiJob, IssueError>> {
        Box::pin(async move {
            self.ci_retry_of(job_id, cancel)
                .await
                .map_err(|err| super::pulls::how_to_fix(ForgeKind::GitLab, err))
        })
    }
});
write_source!(ForgejoTracker, ForgeKind::Forgejo);
write_source!(AzureTracker, ForgeKind::AzureDevOps);

#[cfg(test)]
mod tests {
    use super::super::cli::stub::Bin;
    use super::*;
    use ot_store::domain::{ReviewLineComment, ReviewSubmission, WriteKind};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn merge(method: MergeMethod) -> MergeRequest {
        MergeRequest {
            method,
            title: "feat: add it (#7)".into(),
            body: "Why it matters.".into(),
            head_sha: Some("abc123".into()),
        }
    }

    fn review(verdict: ReviewVerdict) -> ReviewSubmission {
        ReviewSubmission {
            verdict,
            body: "Looks close.".into(),
            comments: vec![
                ReviewLineComment {
                    path: "src/lib.rs".into(),
                    line: 12,
                    side: ReviewLineSide::Right,
                    body: "Rename this.".into(),
                },
                ReviewLineComment {
                    path: "src/old.rs".into(),
                    line: 3,
                    side: ReviewLineSide::Left,
                    body: "Why drop it?".into(),
                },
            ],
            head_sha: Some("abc123".into()),
        }
    }

    /// Every write, in an order that covers each kind, with a head-moved merge by each method.
    fn every_write() -> Vec<PullRequestWrite> {
        vec![
            PullRequestWrite::Comment {
                body: "Thanks!".into(),
            },
            PullRequestWrite::Review(review(ReviewVerdict::Approve)),
            PullRequestWrite::ReplyToThread {
                thread_id: "T1".into(),
                body: "Fixed.".into(),
            },
            PullRequestWrite::ResolveThread {
                thread_id: "T1".into(),
            },
            PullRequestWrite::UnresolveThread {
                thread_id: "T1".into(),
            },
            PullRequestWrite::Merge(merge(MergeMethod::Squash)),
            PullRequestWrite::EnableAutoMerge(merge(MergeMethod::Merge)),
            PullRequestWrite::DisableAutoMerge,
            PullRequestWrite::Close,
            PullRequestWrite::Reopen,
        ]
    }

    async fn run_all<W: PullRequestWriter>(
        writer: &W,
    ) -> Result<Vec<Result<(), IssueError>>, Box<dyn std::error::Error>> {
        let cancel = CancellationToken::new();
        let mut out = Vec::new();
        for write in every_write() {
            out.push(writer.write_pull_request(7, &write, &cancel).await);
        }
        Ok(out)
    }

    fn joined(calls: &[Vec<String>]) -> Vec<String> {
        calls.iter().map(|c| c.join(" ")).collect()
    }

    #[tokio::test]
    async fn github_writes_every_kind() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None).with_repo("o/r");
        tracker.gh = bin.stub("gh", "echo '{}'")?.into_os_string();
        let results = run_all(&tracker).await?;
        assert!(results.iter().all(Result::is_ok), "{results:?}");
        let calls = joined(&bin.calls("gh"));
        assert_eq!(calls[0], "pr comment 7 --body-file - --repo o/r");
        assert_eq!(
            calls[1],
            "api --method POST repos/o/r/pulls/7/reviews --input -"
        );
        assert_eq!(calls[2], "api graphql --input -");
        assert_eq!(
            calls[5],
            "pr merge 7 --squash --match-head-commit abc123 --subject feat: add it (#7) --body-file - --repo o/r"
        );
        assert_eq!(
            calls[6],
            "pr merge 7 --merge --auto --match-head-commit abc123 --subject feat: add it (#7) --body-file - --repo o/r"
        );
        assert_eq!(calls[7], "pr merge 7 --disable-auto --repo o/r");
        assert_eq!(calls[8], "pr close 7 --repo o/r");
        assert_eq!(calls[9], "pr reopen 7 --repo o/r");
        let stdin = bin.stdin("gh");
        assert!(stdin.contains("Thanks!"));
        assert!(stdin.contains(r#""event":"APPROVE""#));
        assert!(stdin.contains(r#""side":"LEFT""#));
        assert!(stdin.contains(r#""commit_id":"abc123""#));
        assert!(stdin.contains("addPullRequestReviewThreadReply"));
        assert!(stdin.contains("resolveReviewThread"));
        assert!(stdin.contains("unresolveReviewThread"));
        assert!(stdin.contains("Why it matters."));
        Ok(())
    }

    const VIEWED_PAGE_ONE: &str = r#"{"data":{"repository":{"pullRequest":{"id":"PR_kwDOA","files":{"pageInfo":{"hasNextPage":true,"endCursor":"c1"},"nodes":[{"path":"src/a.rs","viewerViewedState":"VIEWED"},{"path":"src/b.rs","viewerViewedState":"UNVIEWED"}]}}}}}"#;
    const VIEWED_PAGE_TWO: &str = r#"{"data":{"repository":{"pullRequest":{"id":"PR_kwDOA","files":{"pageInfo":{"hasNextPage":false,"endCursor":"c2"},"nodes":[{"path":"README.md","viewerViewedState":"DISMISSED"}]}}}}}"#;

    #[tokio::test]
    async fn github_reads_viewed_state_from_recorded_graphql() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None).with_repo("o/r");
        let script = format!(
            "case \"$*\" in *after=c1*) echo '{VIEWED_PAGE_TWO}';; *) echo '{VIEWED_PAGE_ONE}';; esac"
        );
        tracker.gh = bin.stub("gh", &script)?.into_os_string();
        let found = tracker
            .remote_viewed_files(7, &CancellationToken::new())
            .await?
            .ok_or("GitHub keeps viewed marks")?;
        let seen: Vec<(&str, bool)> = found.iter().map(|f| (f.path.as_str(), f.viewed)).collect();
        // A dismissed file (marked, then changed by a push) is not viewed.
        assert_eq!(
            seen,
            [
                ("src/a.rs", true),
                ("src/b.rs", false),
                ("README.md", false)
            ]
        );
        assert_eq!(bin.calls("gh").len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn github_marks_and_unmarks_a_file_viewed() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None).with_repo("o/r");
        tracker.gh = bin
            .stub(
                "gh",
                r#"echo '{"data":{"repository":{"pullRequest":{"id":"PR_kwDOA"}}}}'"#,
            )?
            .into_os_string();
        let cancel = CancellationToken::new();
        assert!(
            tracker
                .set_remote_viewed(7, "src/a.rs", true, &cancel)
                .await?
        );
        assert!(
            tracker
                .set_remote_viewed(7, "src/a.rs", false, &cancel)
                .await?
        );
        let stdin = bin.stdin("gh");
        assert!(stdin.contains("markFileAsViewed"));
        assert!(stdin.contains("unmarkFileAsViewed"));
        assert!(stdin.contains(r#""id":"PR_kwDOA""#));
        assert!(stdin.contains(r#""path":"src/a.rs""#));
        Ok(())
    }

    const FORK_SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    #[tokio::test]
    async fn github_approves_each_run_waiting_on_a_fork_pull_request() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None).with_repo("o/r");
        // Recorded shapes of `GET actions/runs?status=action_required` and the approve POST.
        tracker.gh = bin
            .stub(
                "gh",
                r#"case "$*" in
*actions/runs?head_sha*) echo '{"total_count":2,"workflow_runs":[{"id":101,"status":"action_required"},{"id":102,"status":"action_required"}]}';;
*) echo '{}';;
esac"#,
            )?
            .into_os_string();
        let cancel = CancellationToken::new();
        assert_eq!(
            tracker.awaiting_workflow_runs(FORK_SHA, &cancel).await?,
            Some(2)
        );
        tracker
            .write_pull_request(
                7,
                &PullRequestWrite::ApproveWorkflowRuns {
                    head_sha: FORK_SHA.into(),
                },
                &cancel,
            )
            .await?;
        let calls = joined(&bin.calls("gh"));
        let list = format!(
            "api --method GET repos/o/r/actions/runs?head_sha={FORK_SHA}&status=action_required&per_page=100"
        );
        assert_eq!(calls[0], list);
        assert_eq!(calls[1], list);
        assert_eq!(
            calls[2],
            "api --method POST repos/o/r/actions/runs/101/approve"
        );
        assert_eq!(
            calls[3],
            "api --method POST repos/o/r/actions/runs/102/approve"
        );
        assert_eq!(calls.len(), 4);
        // A sha that is not hex never reaches the shell.
        let bad = tracker.awaiting_workflow_runs("x&y", &cancel).await;
        assert!(bad.is_err(), "{bad:?}");
        Ok(())
    }

    #[tokio::test]
    async fn github_reverts_a_merged_pull_request_with_the_callers_text() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None).with_repo("o/r");
        tracker.gh = bin
            .stub(
                "gh",
                r#"case "$*" in
*--input*) echo '{"data":{"revertPullRequest":{"revertPullRequest":{"number":31,"url":"https://github.com/o/r/pull/31"}}}}';;
*) echo '{"data":{"repository":{"pullRequest":{"id":"PR_kwMERGED"}}}}';;
esac"#,
            )?
            .into_os_string();
        let cancel = CancellationToken::new();
        let made = tracker
            .revert_pull_request(7, "Revert \"Add it\"", "It broke the build.", &cancel)
            .await?;
        assert_eq!(made.number, 31);
        assert_eq!(made.url, "https://github.com/o/r/pull/31");
        let stdin = bin.stdin("gh");
        assert!(stdin.contains("revertPullRequest(input:"), "{stdin}");
        assert!(stdin.contains(r#""id":"PR_kwMERGED""#), "{stdin}");
        assert!(stdin.contains(r#""title":"Revert \"Add it\"""#), "{stdin}");
        assert!(stdin.contains("It broke the build."), "{stdin}");
        let blank = tracker.revert_pull_request(7, "  ", "", &cancel).await;
        assert!(blank.is_err(), "{blank:?}");
        Ok(())
    }

    #[tokio::test]
    async fn other_forges_name_why_they_cannot_revert_or_approve_runs() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GlabTracker::new(bin.path().to_path_buf(), None);
        tracker.glab = bin.stub("glab", "echo '{}'")?.into_os_string();
        let cancel = CancellationToken::new();
        for forge in [
            ForgeKind::GitLab,
            ForgeKind::Forgejo,
            ForgeKind::AzureDevOps,
            ForgeKind::Bitbucket,
        ] {
            let caps = pull_request_capabilities(forge);
            for capability in [&caps.revert, &caps.approve_runs] {
                assert!(
                    matches!(capability, Capability::Unsupported(reason) if !reason.is_empty()),
                    "{forge:?}"
                );
            }
        }
        let revert = tracker.revert_pull_request(7, "Revert", "", &cancel).await;
        let Err(IssueError::Invalid(reason)) = revert else {
            return Err("a revert on GitLab should be refused".into());
        };
        assert!(reason.contains("only offered on GitHub"), "{reason}");
        let approve = tracker
            .write_pull_request(
                7,
                &PullRequestWrite::ApproveWorkflowRuns {
                    head_sha: FORK_SHA.into(),
                },
                &cancel,
            )
            .await;
        assert!(
            matches!(approve, Err(IssueError::Unsupported { .. })),
            "{approve:?}"
        );
        assert!(bin.calls("glab").is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn other_forges_keep_viewed_marks_local() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GlabTracker::new(bin.path().to_path_buf(), None);
        tracker.glab = bin.stub("glab", "echo '{}'")?.into_os_string();
        let cancel = CancellationToken::new();
        assert!(tracker.remote_viewed_files(7, &cancel).await?.is_none());
        assert!(!tracker.set_remote_viewed(7, "a", true, &cancel).await?);
        assert!(bin.calls("glab").is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn github_rebase_sends_no_message_and_request_changes_is_a_review() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None).with_repo("o/r");
        tracker.gh = bin.stub("gh", "echo '{}'")?.into_os_string();
        let cancel = CancellationToken::new();
        tracker
            .write_pull_request(
                7,
                &PullRequestWrite::Merge(merge(MergeMethod::Rebase)),
                &cancel,
            )
            .await?;
        tracker
            .write_pull_request(
                7,
                &PullRequestWrite::Review(review(ReviewVerdict::RequestChanges)),
                &cancel,
            )
            .await?;
        let calls = joined(&bin.calls("gh"));
        assert_eq!(
            calls[0],
            "pr merge 7 --rebase --match-head-commit abc123 --repo o/r"
        );
        assert!(bin.stdin("gh").contains(r#""event":"REQUEST_CHANGES""#));
        Ok(())
    }

    #[tokio::test]
    async fn gitlab_writes_every_kind() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GlabTracker::new(bin.path().to_path_buf(), None);
        let script = "case \"$*\" in\n*'--method GET'*) echo '{\"diff_refs\":{\"base_sha\":\"b1\",\"start_sha\":\"s1\",\"head_sha\":\"h1\"}}';;\n*) echo '{}';;\nesac";
        tracker.glab = bin.stub("glab", script)?.into_os_string();
        let results = run_all(&tracker).await?;
        // The thread kinds and the rest are all supported by GitLab.
        assert!(results.iter().all(Result::is_ok), "{results:?}");
        let calls = joined(&bin.calls("glab"));
        let api = |method: &str, path: &str| {
            format!(
                "api --method {method} projects/:fullpath/merge_requests/7{path} --input - -H Content-Type: application/json"
            )
        };
        assert_eq!(calls[0], api("POST", "/notes"));
        // The review reads the diff refs, drafts the body and each line, publishes, approves.
        assert_eq!(
            calls[1],
            "api --method GET projects/:fullpath/merge_requests/7"
        );
        assert_eq!(calls[2], api("POST", "/draft_notes"));
        assert_eq!(calls[5], api("POST", "/draft_notes/bulk_publish"));
        assert_eq!(calls[6], api("POST", "/approve"));
        assert_eq!(calls[7], api("POST", "/discussions/T1/notes"));
        assert_eq!(calls[8], api("PUT", "/discussions/T1"));
        assert_eq!(calls[10], api("PUT", "/merge"));
        assert_eq!(
            calls[12],
            api("POST", "/cancel_merge_when_pipeline_succeeds")
        );
        assert_eq!(calls[13], api("PUT", ""));
        let stdin = bin.stdin("glab");
        assert!(stdin.contains(r#""old_line":3"#));
        assert!(stdin.contains(r#""new_line":12"#));
        assert!(stdin.contains(r#""base_sha":"b1""#));
        assert!(stdin.contains(r#""head_sha":"abc123""#));
        assert!(stdin.contains(r#""resolved":true"#));
        assert!(stdin.contains(r#""resolved":false"#));
        assert!(
            stdin.contains(r#""squash_commit_message":"feat: add it (#7)\n\nWhy it matters.""#)
        );
        assert!(stdin.contains(r#""merge_commit_message":"feat: add it (#7)\n\nWhy it matters.""#));
        assert!(stdin.contains(r#""merge_when_pipeline_succeeds":true"#));
        assert!(stdin.contains(r#""state_event":"close""#));
        assert!(stdin.contains(r#""state_event":"reopen""#));
        Ok(())
    }

    #[tokio::test]
    async fn gitlab_cannot_request_changes_or_rebase() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GlabTracker::new(bin.path().to_path_buf(), None);
        tracker.glab = bin.stub("glab", "echo '{}'")?.into_os_string();
        let cancel = CancellationToken::new();
        for write in [
            PullRequestWrite::Review(review(ReviewVerdict::RequestChanges)),
            PullRequestWrite::Merge(merge(MergeMethod::Rebase)),
        ] {
            let err = tracker.write_pull_request(7, &write, &cancel).await;
            assert!(
                matches!(err, Err(IssueError::Unsupported { .. })),
                "{err:?}"
            );
        }
        assert!(bin.calls("glab").is_empty());
        Ok(())
    }

    fn forgejo(bin: &Bin) -> Result<ForgejoTracker, Box<dyn std::error::Error>> {
        let script = "case \"$1\" in\nlogin) echo '[{\"name\":\"main\",\"url\":\"https://codeberg.org\"}]';;\n*) echo '{}';;\nesac";
        let mut tracker =
            ForgejoTracker::for_remote(bin.path().to_path_buf(), "https://codeberg.org/o/r")
                .ok_or("a remote")?;
        tracker.path = None;
        tracker.tea = bin.stub("tea", script)?.into_os_string();
        Ok(tracker)
    }

    #[tokio::test]
    async fn forgejo_writes_what_it_supports_and_refuses_the_rest() -> TestResult {
        let bin = Bin::new()?;
        let tracker = forgejo(&bin)?;
        let results = run_all(&tracker).await?;
        let supported: Vec<bool> = results.iter().map(Result::is_ok).collect();
        // Reply, resolve, unresolve and both auto-merge writes are refused.
        assert_eq!(
            supported,
            [
                true, true, false, false, false, true, false, false, true, true
            ]
        );
        for refused in [2, 3, 4, 6, 7] {
            assert!(matches!(
                results[refused],
                Err(IssueError::Unsupported { .. })
            ));
        }
        let calls: Vec<String> = joined(&bin.calls("tea"))
            .into_iter()
            .filter(|c| !c.starts_with("login"))
            .collect();
        assert_eq!(
            calls[0],
            "api --login main --method POST --data @- /repos/o/r/issues/7/comments"
        );
        assert_eq!(
            calls[1],
            "api --login main --method POST --data @- /repos/o/r/pulls/7/reviews"
        );
        assert_eq!(
            calls[2],
            "api --login main --method POST --data @- /repos/o/r/pulls/7/merge"
        );
        assert_eq!(
            calls[3],
            "api --login main --method PATCH --data @- /repos/o/r/pulls/7"
        );
        let stdin = bin.stdin("tea");
        assert!(stdin.contains(r#""event":"APPROVED""#));
        assert!(stdin.contains(r#""old_position":3"#));
        assert!(stdin.contains(r#""MergeTitleField":"feat: add it (#7)""#));
        assert!(stdin.contains(r#""MergeMessageField":"Why it matters.""#));
        assert!(stdin.contains(r#""Do":"squash""#));
        assert!(stdin.contains(r#""state":"closed""#));
        assert!(stdin.contains(r#""state":"open""#));
        Ok(())
    }

    #[tokio::test]
    async fn forgejo_and_gitea_report_auto_merge_unsupported() {
        let caps = pull_request_capabilities(ForgeKind::Forgejo);
        assert!(!caps.auto_merge.is_supported());
        assert!(
            matches!(&caps.auto_merge, Capability::Unsupported(why) if why.contains("auto-merge"))
        );
        assert!(caps.merge.is_supported());
        for forge in [ForgeKind::GitHub, ForgeKind::GitLab, ForgeKind::AzureDevOps] {
            assert!(
                pull_request_capabilities(forge).auto_merge.is_supported(),
                "{forge:?}"
            );
        }
    }

    #[test]
    fn bitbucket_supports_no_write() {
        let caps = pull_request_capabilities(ForgeKind::Bitbucket);
        for kind in [
            WriteKind::Comment,
            WriteKind::Review,
            WriteKind::ReplyToThread,
            WriteKind::ResolveThread,
            WriteKind::Merge,
            WriteKind::AutoMerge,
            WriteKind::Close,
            WriteKind::Reopen,
        ] {
            assert!(!caps.of(kind).is_supported());
        }
    }

    #[tokio::test]
    async fn azure_writes_every_kind() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = AzureTracker::for_remote(
            bin.path().to_path_buf(),
            "https://dev.azure.com/acme/proj/_git/app",
        )
        .ok_or("a remote")?;
        tracker.az = bin.stub("az", "echo '{}'")?.into_os_string();
        let results = run_all(&tracker).await?;
        assert!(results.iter().all(Result::is_ok), "{results:?}");
        let calls = joined(&bin.calls("az"));
        let invoke = |method: &str, resource: &str, thread: &str| {
            format!(
                "devops invoke --area git --resource {resource} --http-method {method} --in-file /dev/stdin --route-parameters project=proj repositoryId=app pullRequestId=7{thread} --api-version 7.1 --org https://dev.azure.com/acme --output json"
            )
        };
        assert_eq!(calls[0], invoke("POST", "pullRequestThreads", ""));
        // The review: its body, one thread per line comment, then the vote.
        assert_eq!(calls[1], invoke("POST", "pullRequestThreads", ""));
        assert_eq!(calls[3], invoke("POST", "pullRequestThreads", ""));
        assert!(calls[4].starts_with("repos pr set-vote --id 7 --vote approve"));
        assert_eq!(
            calls[5],
            invoke("POST", "pullRequestThreadComments", " threadId=T1")
        );
        assert_eq!(
            calls[6],
            invoke("PATCH", "pullRequestThreads", " threadId=T1")
        );
        assert_eq!(
            calls[7],
            invoke("PATCH", "pullRequestThreads", " threadId=T1")
        );
        assert!(calls[8].starts_with(
            "repos pr update --id 7 --status completed --merge-strategy squash --merge-commit-message feat: add it (#7)\n\nWhy it matters."
        ) || calls[8].contains("--merge-strategy squash"));
        assert!(calls[9].contains("--auto-complete true --merge-strategy noFastForward"));
        assert!(calls[10].starts_with("repos pr update --id 7 --auto-complete false"));
        assert!(calls[11].starts_with("repos pr update --id 7 --status abandoned"));
        assert!(calls[12].starts_with("repos pr update --id 7 --status active"));
        let stdin = bin.stdin("az");
        assert!(stdin.contains(r#""filePath":"/src/lib.rs""#));
        assert!(stdin.contains(r#""leftFileStart":{"line":3,"offset":1}"#));
        assert!(stdin.contains(r#""rightFileStart":{"line":12,"offset":1}"#));
        assert!(stdin.contains(r#""status":"closed""#));
        assert!(stdin.contains(r#""status":"active""#));
        Ok(())
    }

    #[tokio::test]
    async fn azure_rebase_sends_no_message_and_asks_for_wait_for_author() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = AzureTracker::for_remote(
            bin.path().to_path_buf(),
            "https://dev.azure.com/acme/proj/_git/app",
        )
        .ok_or("a remote")?;
        tracker.az = bin.stub("az", "echo '{}'")?.into_os_string();
        let cancel = CancellationToken::new();
        tracker
            .write_pull_request(
                7,
                &PullRequestWrite::Merge(merge(MergeMethod::Rebase)),
                &cancel,
            )
            .await?;
        tracker
            .write_pull_request(
                7,
                &PullRequestWrite::Review(review(ReviewVerdict::RequestChanges)),
                &cancel,
            )
            .await?;
        let calls = joined(&bin.calls("az"));
        assert!(calls[0].contains("--merge-strategy rebase"));
        assert!(!calls[0].contains("--merge-commit-message"));
        assert!(calls.iter().any(|c| c.contains("--vote wait-for-author")));
        Ok(())
    }

    #[tokio::test]
    async fn a_merge_needs_the_callers_title_and_a_comment_needs_text() -> TestResult {
        let bin = Bin::new()?;
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None).with_repo("o/r");
        tracker.gh = bin.stub("gh", "echo '{}'")?.into_os_string();
        let cancel = CancellationToken::new();
        let mut blank = merge(MergeMethod::Squash);
        blank.title = "  ".into();
        for write in [
            PullRequestWrite::Merge(blank),
            PullRequestWrite::Comment { body: " ".into() },
            PullRequestWrite::Review(ReviewSubmission {
                verdict: ReviewVerdict::Comment,
                body: String::new(),
                comments: Vec::new(),
                head_sha: None,
            }),
        ] {
            let err = tracker.write_pull_request(7, &write, &cancel).await;
            assert!(matches!(err, Err(IssueError::Invalid(_))), "{err:?}");
        }
        assert!(bin.calls("gh").is_empty());
        Ok(())
    }
}
