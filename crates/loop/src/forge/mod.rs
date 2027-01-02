//! Where a finished run's branch goes: a [`Forge`] pushes it and opens a draft pull request.
//!
//! One file per adapter, one adapter per forge kind: GitHub (`gh`), GitLab (`glab`), Forgejo and
//! Codeberg (`fj` or `tea`), Azure DevOps (`az`) and Bitbucket (its REST API). Each runs `git push` and then
//! its CLI or API, as typed argvs. [`GhForge`] (`forge/github.rs`) is the GitHub one. [`FakeForge`] records what it was asked and hands out
//! numbers, for tests and local checks: the real one must never run in a test.
//!
//! Which adapter a run gets is [`ForgeRegistry`]'s call, per repository, at run time.

mod azure;
mod bitbucket;
mod credentials;
mod fake;
mod forgejo;
mod github;
mod gitlab;
mod probe;
mod registry;
mod remote;

use std::ffi::OsStr;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use ot_store::domain::{ForgeKind, NewRemoteRepository, RemoteOwner, RemoteRepository};
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub use azure::{AzureForge, AzureRepo};
pub use bitbucket::{BitbucketForge, DEFAULT_BASE_URL as BITBUCKET_API_URL};
pub use credentials::{
    ForgeCredential, credential_ref, read as read_credential, saved as saved_credential,
    saved_exact as saved_exact_credential,
};
pub use fake::{FakeForge, FakeForgeCall, FakePullRequest};
pub use forgejo::ForgejoForge;
pub use github::GhForge;
pub use gitlab::GlabForge;
pub use probe::{Auth, CACHE_TTL, CliInfo, ForgeAvailability, Probe, probe};
pub use registry::{ForgeProbe, ForgeRegistry, ForgeUnavailable, ResolvedForge, SystemProbe};
pub use remote::MAX_LIMIT as REMOTE_REPOSITORY_LIMIT_MAX;

/// A boxed, sendable future, so [`Forge`] can be used as a trait object.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A branch to publish as a pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestRequest {
    /// The forge the pull request goes to.
    pub kind: ForgeKind,
    /// The run's worktree, where git and the forge CLI run.
    pub worktree: PathBuf,
    /// The remote to push to.
    pub remote: String,
    /// The run's branch (the pull request's head).
    pub branch: String,
    /// The branch the pull request targets.
    pub base: String,
    /// Whether the pull request opens as a draft.
    pub draft: bool,
    /// The commit the branch ends on.
    pub head_sha: String,
    /// The branch head as it stood before the finish's rebase and squash: a commit whose
    /// ancestors are all the loop's own work or the base. A remote tip reachable from it is the
    /// loop's own earlier push. Final-gate fix re-squashes do not change it.
    pub own_history: String,
    /// The heads earlier runs of the plan recorded, each with that run's pull request: a remote
    /// tip among them is the loop's own, so refusing to overwrite it must say so.
    pub recorded_heads: Vec<(String, Option<i64>)>,
    pub title: String,
    pub body: String,
}

/// What one `git` call printed and how it ended.
struct GitOut {
    ok: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

async fn git_call(
    git: &OsStr,
    path: Option<&OsStr>,
    dir: &Path,
    args: &[&str],
    cancel: &CancellationToken,
) -> Result<GitOut, ForgeError> {
    let mut command = Command::new(git);
    command
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let span = ot_git::GitSpan::new(args);
    let output = tokio::select! {
        output = command.output() => output,
        () = cancel.cancelled() => return Err(ForgeError::Cancelled),
    };
    span.output(&output);
    let output = output.map_err(|err| {
        ForgeError::Failed(format!("could not run {}: {err}", git.to_string_lossy()))
    })?;
    Ok(GitOut {
        ok: output.status.success(),
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    })
}

async fn git_ok(
    git: &OsStr,
    path: Option<&OsStr>,
    dir: &Path,
    args: &[&str],
    cancel: &CancellationToken,
) -> Result<String, ForgeError> {
    let out = git_call(git, path, dir, args, cancel).await?;
    if out.ok {
        Ok(out.stdout)
    } else {
        Err(ForgeError::Failed(format!(
            "{} {} failed: {}",
            git.to_string_lossy(),
            args.first().copied().unwrap_or_default(),
            out.stderr
        )))
    }
}

/// Whether `ancestor` is reachable from `of`; `None` when git cannot tell (an object is missing).
async fn is_ancestor(
    git: &OsStr,
    path: Option<&OsStr>,
    dir: &Path,
    ancestor: &str,
    of: &str,
    cancel: &CancellationToken,
) -> Result<Option<bool>, ForgeError> {
    let out = git_call(
        git,
        path,
        dir,
        &["merge-base", "--is-ancestor", ancestor, of],
        cancel,
    )
    .await?;
    Ok(match out.code {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    })
}

/// Push the run's branch, the one way every forge does it. The branch is never overwritten unless
/// the overwrite is the loop's own work:
///
/// - the branch is not on the remote, or its tip is already in HEAD's history: a plain push;
/// - its tip is in `request.own_history` (the loop's earlier squash, rebuilt since): pushed with
///   `--force-with-lease` pinned to that tip, so a push landing in between still fails;
/// - anything else is a person's commit: refused.
async fn push_branch(
    git: &OsStr,
    path: Option<&OsStr>,
    request: &PullRequestRequest,
    cancel: &CancellationToken,
) -> Result<(), ForgeError> {
    let dir = request.worktree.as_path();
    let remote = request.remote.as_str();
    let branch_ref = format!("refs/heads/{}", request.branch);
    let refspec = format!("HEAD:{branch_ref}");
    let listed = git_ok(
        git,
        path,
        dir,
        &["ls-remote", "--", remote, &branch_ref],
        cancel,
    )
    .await?;
    let tip = listed
        .lines()
        .find_map(|line| line.split_whitespace().next())
        .map(str::to_owned);
    let Some(tip) = tip else {
        return git_ok(git, path, dir, &["push", "--", remote, &refspec], cancel)
            .await
            .map(drop);
    };
    let mut in_head = is_ancestor(git, path, dir, &tip, "HEAD", cancel).await?;
    if in_head.is_none() {
        // The tip object is not here: fetch the branch so it can be placed in history.
        git_ok(
            git,
            path,
            dir,
            &["fetch", "--", remote, &branch_ref],
            cancel,
        )
        .await?;
        in_head = is_ancestor(git, path, dir, &tip, "HEAD", cancel).await?;
    }
    if in_head == Some(true) {
        return git_ok(git, path, dir, &["push", "--", remote, &refspec], cancel)
            .await
            .map(drop);
    }
    let short = tip.get(..8).unwrap_or(&tip);
    if is_ancestor(git, path, dir, &tip, &request.own_history, cancel)
        .await?
        .unwrap_or(false)
    {
        tracing::info!(
            branch = %request.branch,
            "replacing the loop's earlier squash {short} on {remote}"
        );
        let lease = format!("--force-with-lease={branch_ref}:{tip}");
        return git_ok(
            git,
            path,
            dir,
            &["push", &lease, "--", remote, &refspec],
            cancel,
        )
        .await
        .map(drop);
    }
    let recorded = request
        .recorded_heads
        .iter()
        .filter(|(head, _)| *head == tip)
        .map(|(_, number)| *number)
        .max();
    Err(ForgeError::Failed(match recorded {
        Some(Some(number)) => format!(
            "the branch on {remote} belongs to an earlier pull request (#{number}), whose head \
             {short} this run's commits do not build on; they need a new branch"
        ),
        Some(None) => format!(
            "the branch on {remote} holds a commit an earlier run of this plan made ({short}), \
             which this run's commits do not build on; they need a new branch"
        ),
        None => format!(
            "the branch on {remote} has commits the loop did not make ({short}); \
             a person needs to merge or drop them"
        ),
    }))
}

/// Why a pull request could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("{0}")]
    Failed(String),
    #[error("cancelled")]
    Cancelled,
}

/// Where a branch's pull request stands, as far as worktree cleanup (OT plan 4ae66d2c) cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PullRequestState {
    Open,
    Closed,
    Merged,
}

/// A pull request as the forge reports it by number.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub state: PullRequestState,
    /// The commit it was merged as; `None` until it is merged.
    pub merge_sha: Option<String>,
    pub url: String,
}

/// A check that failed on a pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedCheck {
    pub name: String,
    /// The check's own summary or conclusion line, when the forge gives one.
    pub summary: Option<String>,
    /// Where the check's run can be read.
    pub url: Option<String>,
}

/// A review or a comment someone left on a pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReviewNote {
    /// The forge's id for it, stable across reads: what makes it one event.
    pub id: String,
    pub author: String,
    /// The verdict (`APPROVED`, `CHANGES_REQUESTED`, `COMMENTED`), `None` for a plain comment.
    pub verdict: Option<String>,
    pub body: String,
    pub url: Option<String>,
}

/// What a pull request's watch looks at: its head, failed checks, reviews and mergeability.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestActivity {
    pub head_sha: String,
    /// The signed-in user the forge acts as: the agent's reviews and comments carry this login,
    /// so they are not news. `None` when the forge does not say.
    pub viewer: Option<String>,
    pub failed_checks: Vec<FailedCheck>,
    pub reviews: Vec<PullRequestReviewNote>,
    /// Whether the pull request conflicts with its base.
    pub conflicting: bool,
}

/// The pull request for a branch: its state and the commit its head was on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestStatus {
    pub state: PullRequestState,
    /// `headRefOid`: the head commit when the pull request last changed.
    pub head_ref_oid: String,
}

/// Publishes a run's branch. Idempotent per branch: asked again for a branch that already has an
/// open pull request (a run resumed after a crash), it returns that one's number.
pub trait Forge: Send + Sync + fmt::Debug {
    /// The kind of forge this adapter talks to.
    fn kind(&self) -> ForgeKind;

    /// Push the branch and open (or find) its draft pull request; returns its number.
    fn open_pull_request<'a>(
        &'a self,
        request: &'a PullRequestRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<i64, ForgeError>>;

    /// Pull request `number`, asked from the repository at `dir`.
    fn pull_request<'a>(
        &'a self,
        dir: &'a Path,
        number: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequest, ForgeError>>;

    /// Replace the body of pull request `number` with `body`, asked from the repository at `dir`
    /// (OT plan a2a61f62: a chat's pull requests link each other once all are open).
    fn update_pull_request_body<'a>(
        &'a self,
        dir: &'a Path,
        number: i64,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), ForgeError>>;

    /// The body of pull request `number`. A forge that cannot say so; the caller then leaves the
    /// body alone (OT plan 01a27fb1: a restack notes a carried-forward pass in Testing).
    fn pull_request_body<'a>(
        &'a self,
        _dir: &'a Path,
        _number: i64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, ForgeError>> {
        Box::pin(async {
            Err(ForgeError::Failed(
                "this forge's adapter cannot read a pull request's body".to_owned(),
            ))
        })
    }

    /// Point pull request `number` at `base` (the branch it targets), asked from the repository
    /// at `dir` (OT plan 01a27fb1: a stacked pull request moves to the default branch once the
    /// one under it merges).
    fn update_pull_request_base<'a>(
        &'a self,
        dir: &'a Path,
        number: i64,
        base: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), ForgeError>>;

    /// What pull request `number` shows now: failed checks, reviews and comments, conflicts
    /// (OT plan 01a2a1b0: the watch wakes the thread on a change). A forge that cannot say so;
    /// the watch then only records merges.
    fn pull_request_activity<'a>(
        &'a self,
        _dir: &'a Path,
        _number: i64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequestActivity, ForgeError>> {
        Box::pin(async {
            Err(ForgeError::Failed(
                "this forge's adapter cannot read a pull request's activity".to_owned(),
            ))
        })
    }

    /// Add a comment to pull request `number`. A forge that cannot says so; the caller then keeps
    /// the message on the run alone.
    fn comment_on_pull_request<'a>(
        &'a self,
        _dir: &'a Path,
        _number: i64,
        _body: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), ForgeError>> {
        Box::pin(async {
            Err(ForgeError::Failed(
                "this forge's adapter cannot comment on a pull request".to_owned(),
            ))
        })
    }

    /// The pull request number this forge's squash-merge commit `subject` names (GitHub ends it
    /// `(#N)`, GitLab says `See merge request group/proj!N`, Azure `Merged PR N: ...`).
    fn squash_pr_number(&self, subject: &str) -> Option<i64>;

    /// The pull request whose head is `branch`, asked from the repository at `dir`. `Ok(None)`
    /// means the forge answered that there is none; `Err` means it could not be asked at all
    /// (no `gh`, offline, not logged in), which callers treat the same way: no proof either way.
    fn pull_request_status<'a>(
        &'a self,
        dir: &'a Path,
        branch: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<PullRequestStatus>, ForgeError>>;

    /// The signed-in account's repositories, or `owner`'s when given, whose `owner/name` holds
    /// every word of `query` (an empty query lists them all), at most `limit` of them (capped at
    /// [`REMOTE_REPOSITORY_LIMIT_MAX`]). Asks no checkout: the CLI runs in a scratch folder.
    fn list_repositories<'a>(
        &'a self,
        owner: Option<&'a str>,
        query: &'a str,
        limit: usize,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<RemoteRepository>, ForgeError>>;

    /// Where the signed-in account can create repositories, its own namespace first. Azure DevOps
    /// has no personal namespace: it answers `organization/project` pairs, all of kind `org`.
    fn list_owners<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<RemoteOwner>, ForgeError>>;

    /// Create an empty repository under `request.owner` (the signed-in account when `None`) and
    /// return it as [`Self::list_repositories`] would.
    fn create_repository<'a>(
        &'a self,
        request: &'a NewRemoteRepository,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<RemoteRepository, ForgeError>>;
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::process::Command as StdCommand;

    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = StdCommand::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn commit(dir: &Path, file: &str, text: &str) -> String {
        std::fs::write(dir.join(file), text).expect("write");
        git(dir, &["add", "."]);
        git(dir, &["commit", "-m", text]);
        git(dir, &["rev-parse", "HEAD"])
    }

    struct Setup {
        _tmp: tempfile::TempDir,
        bare: PathBuf,
        work: PathBuf,
    }

    fn setup() -> Setup {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bare = tmp.path().join("remote.git");
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&work).expect("mkdir");
        git(tmp.path(), &["init", "--bare", "-b", "main", "remote.git"]);
        git(&work, &["init", "-b", "main"]);
        git(
            &work,
            &["remote", "add", "origin", bare.to_str().expect("utf8")],
        );
        commit(&work, "a", "base");
        git(&work, &["checkout", "-b", "feat"]);
        Setup {
            _tmp: tmp,
            bare,
            work,
        }
    }

    fn request(s: &Setup, own_history: &str) -> PullRequestRequest {
        PullRequestRequest {
            kind: ForgeKind::GitHub,
            worktree: s.work.clone(),
            remote: "origin".to_owned(),
            branch: "feat".to_owned(),
            base: "main".to_owned(),
            draft: true,
            head_sha: git(&s.work, &["rev-parse", "HEAD"]),
            own_history: own_history.to_owned(),
            recorded_heads: Vec::new(),
            title: "t".to_owned(),
            body: "b".to_owned(),
        }
    }

    async fn push(git_program: &OsString, request: &PullRequestRequest) -> Result<(), ForgeError> {
        push_branch(git_program, None, request, &CancellationToken::new()).await
    }

    fn remote_tip(s: &Setup) -> String {
        git(&s.bare, &["rev-parse", "refs/heads/feat"])
    }

    #[tokio::test]
    async fn a_missing_branch_is_pushed_plainly() {
        let s = setup();
        let head = commit(&s.work, "b", "one");
        push(&"git".into(), &request(&s, &head))
            .await
            .expect("push");
        assert_eq!(remote_tip(&s), head);
    }

    #[tokio::test]
    async fn a_remote_tip_in_head_history_is_a_plain_push() {
        let s = setup();
        let first = commit(&s.work, "b", "one");
        push(&"git".into(), &request(&s, &first))
            .await
            .expect("push");
        let second = commit(&s.work, "b", "two");
        push(&"git".into(), &request(&s, &second))
            .await
            .expect("push");
        assert_eq!(remote_tip(&s), second);
    }

    #[tokio::test]
    async fn the_loops_own_earlier_squash_is_overwritten() {
        let s = setup();
        let old = commit(&s.work, "b", "one");
        push(&"git".into(), &request(&s, &old)).await.expect("push");
        // The run continued on top of its push, then squashed everything again.
        let before = commit(&s.work, "c", "two");
        git(&s.work, &["reset", "--soft", "main"]);
        git(&s.work, &["commit", "-m", "squash"]);
        let new = git(&s.work, &["rev-parse", "HEAD"]);
        assert_ne!(new, before);
        push(&"git".into(), &request(&s, &before))
            .await
            .expect("push");
        assert_eq!(remote_tip(&s), new);
    }

    #[tokio::test]
    async fn a_foreign_commit_is_refused_with_its_sha() {
        let s = setup();
        let ours = commit(&s.work, "b", "one");
        push(&"git".into(), &request(&s, &ours))
            .await
            .expect("push");
        // A person pushes from another clone.
        let other = s.work.parent().expect("parent").join("other");
        git(
            s.work.parent().expect("parent"),
            &[
                "clone",
                "-b",
                "feat",
                s.bare.to_str().expect("utf8"),
                "other",
            ],
        );
        let foreign = commit(&other, "f", "theirs");
        git(&other, &["push", "origin", "feat"]);
        // Our branch is rebuilt without it.
        git(&s.work, &["reset", "--hard", "main"]);
        let rebuilt = commit(&s.work, "b", "one again");
        let err = push(&"git".into(), &request(&s, &ours))
            .await
            .expect_err("refused");
        let message = err.to_string();
        assert!(message.contains(&foreign[..8]), "{message}");
        assert!(message.contains("a person needs to merge or drop them"));
        assert_eq!(remote_tip(&s), foreign);
        assert_ne!(rebuilt, foreign);
    }

    #[tokio::test]
    async fn a_recorded_tip_is_refused_as_an_earlier_pull_requests() {
        let s = setup();
        let old = commit(&s.work, "b", "one");
        push(&"git".into(), &request(&s, &old)).await.expect("push");
        git(&s.work, &["reset", "--hard", "main"]);
        let fresh = commit(&s.work, "c", "two");
        let mut request = request(&s, &fresh);
        request.recorded_heads = vec![(old.clone(), None), (old.clone(), Some(7))];
        let message = push(&"git".into(), &request)
            .await
            .expect_err("refused")
            .to_string();
        assert!(message.contains("earlier pull request (#7)"), "{message}");
        assert!(!message.contains("did not make"), "{message}");
        assert_eq!(remote_tip(&s), old);
    }

    #[tokio::test]
    async fn a_push_that_lands_between_the_check_and_ours_is_refused_by_the_lease() {
        let s = setup();
        let old = commit(&s.work, "b", "one");
        push(&"git".into(), &request(&s, &old)).await.expect("push");
        git(&s.work, &["reset", "--hard", "main"]);
        commit(&s.work, "b", "squash");
        // A `git` that lets a person's push land just before our own push runs.
        let other = s.work.parent().expect("parent").join("other");
        git(
            s.work.parent().expect("parent"),
            &[
                "clone",
                "-b",
                "feat",
                s.bare.to_str().expect("utf8"),
                "other",
            ],
        );
        let foreign = commit(&other, "f", "theirs");
        let wrapper = s.work.parent().expect("parent").join("git-wrapper");
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nif [ \"$1\" = push ]; then (cd '{}' && git push -q origin feat); fi\nexec git \"$@\"\n",
                other.display()
            ),
        )
        .expect("write");
        StdCommand::new("chmod")
            .arg("+x")
            .arg(&wrapper)
            .status()
            .expect("chmod");
        let err = push(&wrapper.clone().into_os_string(), &request(&s, &old))
            .await
            .expect_err("lease rejects");
        assert!(err.to_string().contains("push"), "{err}");
        assert_eq!(remote_tip(&s), foreign);
    }
}
