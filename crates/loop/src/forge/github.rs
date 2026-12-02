//! GitHub through the `gh` CLI, pushing with `git`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use ot_store::domain::ForgeKind;
use serde::Deserialize;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::{
    BoxFuture, Forge, ForgeError, PullRequest, PullRequestRequest, PullRequestState,
    PullRequestStatus,
};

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

/// What `gh pr view <n> --json state,mergeCommit,url` prints.
#[derive(Deserialize)]
struct View {
    state: PullRequestState,
    #[serde(rename = "mergeCommit")]
    merge_commit: Option<MergeCommit>,
    url: String,
}

#[derive(Deserialize)]
struct MergeCommit {
    oid: String,
}

impl GhForge {
    /// The pull request number a GitHub squash commit's subject ends with: `feat: x (#123)` is 123.
    #[must_use]
    pub fn parse_squash_subject(subject: &str) -> Option<i64> {
        let digits = subject.trim_end().strip_suffix(')')?;
        let (_, number) = digits.rsplit_once("(#")?;
        let number: i64 = number.parse().ok()?;
        (number >= 1).then_some(number)
    }

    /// `gh pr view <number> --json state,mergeCommit,url`, run in `dir`.
    async fn view(
        &self,
        dir: &Path,
        number: i64,
        cancel: &CancellationToken,
    ) -> Result<PullRequest, ForgeError> {
        let number = number.to_string();
        let args = ["pr", "view", &number, "--json", "state,mergeCommit,url"];
        let json = run(&self.gh, &dir.to_path_buf(), &args, cancel).await?;
        let view: View = serde_json::from_str(json.trim())
            .map_err(|err| ForgeError::Failed(format!("gh pr view printed odd JSON: {err}")))?;
        Ok(PullRequest {
            state: view.state,
            merge_sha: view.merge_commit.map(|commit| commit.oid),
            url: view.url,
        })
    }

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
        let mut args = vec!["pr", "create"];
        if request.draft {
            args.push("--draft");
        }
        args.extend([
            "--base",
            &request.base,
            "--head",
            &request.branch,
            "--title",
            &request.title,
            "--body",
            &request.body,
        ]);
        let url = run(&self.gh, &request.worktree, &args, cancel).await?;
        pr_number_from_url(&url).ok_or_else(|| {
            ForgeError::Failed(format!("gh pr create printed no pull request URL: {url}"))
        })
    }
}

impl Forge for GhForge {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitHub
    }

    fn open_pull_request<'a>(
        &'a self,
        request: &'a PullRequestRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<i64, ForgeError>> {
        Box::pin(self.publish(request, cancel))
    }

    fn pull_request<'a>(
        &'a self,
        dir: &'a Path,
        number: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequest, ForgeError>> {
        Box::pin(self.view(dir, number, cancel))
    }

    fn squash_pr_number(&self, subject: &str) -> Option<i64> {
        Self::parse_squash_subject(subject)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gh_pr_view_json_parses() -> Result<(), serde_json::Error> {
        let status: PullRequestStatus =
            serde_json::from_str(r#"{"headRefOid":"abc123","state":"MERGED"}"#)?;
        assert_eq!(status.state, PullRequestState::Merged);
        assert_eq!(status.head_ref_oid, "abc123");
        Ok(())
    }

    #[test]
    fn the_view_json_maps_state_and_merge_commit() -> Result<(), serde_json::Error> {
        let merged: View = serde_json::from_str(
            r#"{"state":"MERGED","mergeCommit":{"oid":"abc"},"url":"https://github.com/o/r/pull/3"}"#,
        )?;
        assert_eq!(merged.state, PullRequestState::Merged);
        assert_eq!(merged.merge_commit.map(|c| c.oid).as_deref(), Some("abc"));
        let open: View = serde_json::from_str(
            r#"{"state":"OPEN","mergeCommit":null,"url":"https://github.com/o/r/pull/4"}"#,
        )?;
        assert_eq!(open.state, PullRequestState::Open);
        assert!(open.merge_commit.is_none());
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

    #[test]
    fn a_squash_subject_ends_with_the_number() {
        let parse = GhForge::parse_squash_subject;
        assert_eq!(parse("feat(x): thing (#42)"), Some(42));
        assert_eq!(parse("feat: thing (#42)  "), Some(42));
        assert_eq!(parse("feat: thing (#42) more"), None);
        assert_eq!(parse("feat: thing (#0)"), None);
        assert_eq!(parse("feat: thing (#x)"), None);
        assert_eq!(parse("feat: thing"), None);
    }
}
