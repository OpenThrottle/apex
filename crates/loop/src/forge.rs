//! Where a finished run's branch goes: a [`Forge`] pushes it and opens a draft pull request.
//!
//! [`GhForge`] is the real one (`git push`, then `gh pr create --draft`, both typed argvs).
//! [`FakeForge`] records what it was asked and hands out numbers, for tests and local checks: the
//! real one must never run in a test.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

/// A boxed, sendable future, so [`Forge`] can be used as a trait object.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A branch to publish as a pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestRequest {
    /// The run's worktree, where git and the forge CLI run.
    pub worktree: PathBuf,
    /// The remote to push to.
    pub remote: String,
    /// The run's branch (the pull request's head).
    pub branch: String,
    /// The branch the pull request targets.
    pub base: String,
    /// The commit the branch ends on.
    pub head_sha: String,
    pub title: String,
    pub body: String,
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
    /// Push the branch and open (or find) its draft pull request; returns its number.
    fn open_pull_request<'a>(
        &'a self,
        request: &'a PullRequestRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<i64, ForgeError>>;

    /// The pull request whose head is `branch`, asked from the repository at `dir`. `Ok(None)`
    /// means the forge answered that there is none; `Err` means it could not be asked at all
    /// (no `gh`, offline, not logged in), which callers treat the same way: no proof either way.
    fn pull_request_status<'a>(
        &'a self,
        dir: &'a Path,
        branch: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<PullRequestStatus>, ForgeError>>;
}

/// GitHub through the `gh` CLI, pushing with `git`.
#[derive(Clone, Debug)]
pub struct GhForge {
    pub git: OsString,
    pub gh: OsString,
}

impl Default for GhForge {
    fn default() -> Self {
        Self {
            git: "git".into(),
            gh: "gh".into(),
        }
    }
}

/// Run a program in `dir` with a typed argv; its stdout on success.
async fn run(
    program: &OsString,
    dir: &PathBuf,
    args: &[&str],
    cancel: &CancellationToken,
) -> Result<String, ForgeError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::select! {
        output = command.output() => output.map_err(|err| ForgeError::Failed(format!(
            "could not run {}: {err}", program.to_string_lossy()
        )))?,
        () = cancel.cancelled() => return Err(ForgeError::Cancelled),
    };
    if !output.status.success() {
        return Err(ForgeError::Failed(format!(
            "{} {} failed: {}",
            program.to_string_lossy(),
            args.iter().take(2).copied().collect::<Vec<_>>().join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The number at the end of a pull request URL (`https://github.com/o/r/pull/12` is 12).
fn pr_number_from_url(url: &str) -> Option<i64> {
    url.trim()
        .lines()
        .rev()
        .find_map(|line| line.trim().rsplit('/').next()?.parse::<i64>().ok())
        .filter(|number| *number > 0)
}

impl GhForge {
    /// `gh pr view <branch> --json state,headRefOid`, run in `dir`.
    async fn status(
        &self,
        dir: &Path,
        branch: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<PullRequestStatus>, ForgeError> {
        if branch.is_empty() || branch.starts_with('-') {
            return Err(ForgeError::Failed(format!(
                "{branch:?} is not a branch name"
            )));
        }
        let dir = dir.to_path_buf();
        let args = ["pr", "view", branch, "--json", "state,headRefOid"];
        match run(&self.gh, &dir, &args, cancel).await {
            Ok(json) => serde_json::from_str(json.trim())
                .map(Some)
                .map_err(|err| ForgeError::Failed(format!("gh pr view printed odd JSON: {err}"))),
            // `gh` exits non-zero both when there is no pull request and when it cannot work;
            // the first is an answer, the second is not.
            Err(ForgeError::Failed(why)) if why.contains("no pull requests found") => Ok(None),
            Err(err) => Err(err),
        }
    }

    async fn publish(
        &self,
        request: &PullRequestRequest,
        cancel: &CancellationToken,
    ) -> Result<i64, ForgeError> {
        for (what, name) in [
            ("remote", &request.remote),
            ("branch", &request.branch),
            ("base", &request.base),
        ] {
            if name.is_empty() || name.starts_with('-') {
                return Err(ForgeError::Failed(format!("{name:?} is not a {what} name")));
            }
        }
        let refspec = format!("HEAD:refs/heads/{}", request.branch);
        // Never forced: a branch that moved on the remote needs a human.
        run(
            &self.git,
            &request.worktree,
            &["push", "--", &request.remote, &refspec],
            cancel,
        )
        .await?;
        if let Ok(number) = run(
            &self.gh,
            &request.worktree,
            &[
                "pr",
                "view",
                &request.branch,
                "--json",
                "number",
                "--jq",
                ".number",
            ],
            cancel,
        )
        .await
            && let Ok(number) = number.trim().parse::<i64>()
        {
            return Ok(number);
        }
        let url = run(
            &self.gh,
            &request.worktree,
            &[
                "pr",
                "create",
                "--draft",
                "--base",
                &request.base,
                "--head",
                &request.branch,
                "--title",
                &request.title,
                "--body",
                &request.body,
            ],
            cancel,
        )
        .await?;
        pr_number_from_url(&url).ok_or_else(|| {
            ForgeError::Failed(format!("gh pr create printed no pull request URL: {url}"))
        })
    }
}

impl Forge for GhForge {
    fn open_pull_request<'a>(
        &'a self,
        request: &'a PullRequestRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<i64, ForgeError>> {
        Box::pin(self.publish(request, cancel))
    }

    fn pull_request_status<'a>(
        &'a self,
        dir: &'a Path,
        branch: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<PullRequestStatus>, ForgeError>> {
        Box::pin(self.status(dir, branch, cancel))
    }
}

/// A pull request the fake opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FakePullRequest {
    pub number: i64,
    #[serde(flatten)]
    pub request: PullRequestRequest,
}

/// Opens nothing anywhere: numbers pull requests from 1, one per branch, and remembers them. With
/// a log file it also appends each one there as a JSON line, so a test can see what a daemon's
/// fake opened.
#[derive(Debug, Default)]
pub struct FakeForge {
    log: Option<PathBuf>,
    opened: Mutex<BTreeMap<String, FakePullRequest>>,
    /// What `pull_request_status` answers, by branch; a branch not here has no pull request.
    statuses: Mutex<BTreeMap<String, PullRequestStatus>>,
    /// Whether the forge cannot be asked at all, as with no `gh` installed.
    unreachable: bool,
}

impl FakeForge {
    #[must_use]
    pub fn new(log: Option<PathBuf>) -> Self {
        Self {
            log,
            opened: Mutex::default(),
            statuses: Mutex::default(),
            unreachable: false,
        }
    }

    /// A fake whose `pull_request_status` always fails, as with no `gh` installed.
    #[must_use]
    pub fn unreachable() -> Self {
        Self {
            unreachable: true,
            ..Self::default()
        }
    }

    /// Make `branch` have a pull request in `state` whose head was `head_ref_oid`.
    pub fn set_pull_request(
        &self,
        branch: &str,
        state: PullRequestState,
        head_ref_oid: impl Into<String>,
    ) {
        if let Ok(mut statuses) = self.statuses.lock() {
            statuses.insert(
                branch.to_owned(),
                PullRequestStatus {
                    state,
                    head_ref_oid: head_ref_oid.into(),
                },
            );
        }
    }

    /// Every pull request opened so far, by branch.
    #[must_use]
    pub fn opened(&self) -> Vec<FakePullRequest> {
        self.opened
            .lock()
            .map(|opened| opened.values().cloned().collect())
            .unwrap_or_default()
    }

    fn open(&self, request: &PullRequestRequest) -> Result<i64, ForgeError> {
        let mut opened = self
            .opened
            .lock()
            .map_err(|_| ForgeError::Failed("fake forge poisoned".to_owned()))?;
        if let Some(existing) = opened.get(&request.branch) {
            return Ok(existing.number);
        }
        let number = i64::try_from(opened.len()).unwrap_or(i64::MAX - 1) + 1;
        let pr = FakePullRequest {
            number,
            request: request.clone(),
        };
        if let Some(log) = &self.log {
            let line = serde_json::to_string(&pr)
                .map_err(|err| ForgeError::Failed(format!("fake forge log: {err}")))?;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .and_then(|mut file| writeln!(file, "{line}"))
                .map_err(|err| ForgeError::Failed(format!("fake forge log: {err}")))?;
        }
        opened.insert(request.branch.clone(), pr);
        Ok(number)
    }
}

impl Forge for FakeForge {
    fn open_pull_request<'a>(
        &'a self,
        request: &'a PullRequestRequest,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<i64, ForgeError>> {
        Box::pin(async move { self.open(request) })
    }

    fn pull_request_status<'a>(
        &'a self,
        _dir: &'a Path,
        branch: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<PullRequestStatus>, ForgeError>> {
        Box::pin(async move {
            if self.unreachable {
                return Err(ForgeError::Failed("gh is not available".to_owned()));
            }
            self.statuses
                .lock()
                .map(|statuses| statuses.get(branch).cloned())
                .map_err(|_| ForgeError::Failed("fake forge poisoned".to_owned()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(branch: &str) -> PullRequestRequest {
        PullRequestRequest {
            worktree: PathBuf::from("/nowhere"),
            remote: "origin".to_owned(),
            branch: branch.to_owned(),
            base: "main".to_owned(),
            head_sha: "0".repeat(40),
            title: "feat: x".to_owned(),
            body: String::new(),
        }
    }

    #[tokio::test]
    async fn the_fake_numbers_one_pull_request_per_branch() -> Result<(), ForgeError> {
        let forge = FakeForge::default();
        let cancel = CancellationToken::new();
        assert_eq!(forge.open_pull_request(&request("a"), &cancel).await?, 1);
        assert_eq!(forge.open_pull_request(&request("b"), &cancel).await?, 2);
        assert_eq!(forge.open_pull_request(&request("a"), &cancel).await?, 1);
        assert_eq!(forge.opened().len(), 2);
        Ok(())
    }

    #[test]
    fn gh_pr_view_json_parses() -> Result<(), serde_json::Error> {
        let status: PullRequestStatus =
            serde_json::from_str(r#"{"headRefOid":"abc123","state":"MERGED"}"#)?;
        assert_eq!(status.state, PullRequestState::Merged);
        assert_eq!(status.head_ref_oid, "abc123");
        Ok(())
    }

    #[test]
    fn a_pr_url_gives_its_number() {
        assert_eq!(
            pr_number_from_url("https://github.com/o/r/pull/42\n"),
            Some(42)
        );
        assert_eq!(
            pr_number_from_url("Creating...\nhttps://github.com/o/r/pull/7"),
            Some(7)
        );
        assert_eq!(pr_number_from_url("nope"), None);
    }
}
