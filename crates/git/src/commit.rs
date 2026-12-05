//! `git commit` for the per-repo actions: stage everything or take what is staged (OT plan
//! a2a61f62). Hooks always run; there is no `--no-verify`.

use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};

/// What to commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitRequest {
    /// The commit message; empty or whitespace-only is refused.
    pub message: String,
    /// Stage every change first (`git add -A`, untracked files included); otherwise commit only
    /// what is already staged.
    pub all: bool,
}

/// The commit that was made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitOutcome {
    /// The new commit's full sha.
    pub sha: String,
    /// Its subject line.
    pub subject: String,
}

/// Commit in `dir`.
///
/// # Errors
/// [`GitError::EmptyCommitMessage`] for a blank message, [`GitError::NothingToCommit`] when
/// nothing is staged (after staging everything, for `all`), [`GitError::Failed`] carrying the
/// output of a pre-commit or commit-msg hook (or whatever else made git refuse),
/// [`GitError::Cancelled`] when `cancel` fired, and [`GitError::Spawn`] when git could not run.
pub async fn commit(
    git: &Git,
    dir: &Path,
    request: CommitRequest,
    cancel: &CancellationToken,
) -> Result<CommitOutcome, GitError> {
    if request.message.trim().is_empty() {
        return Err(GitError::EmptyCommitMessage);
    }
    if request.all {
        git.run(dir, &["add", "-A"], cancel).await?;
    }
    // Exit 1 means something is staged; 0 means nothing is.
    let staged = git
        .output(dir, &["diff", "--cached", "--quiet"], cancel)
        .await?;
    if staged.success {
        return Err(GitError::NothingToCommit);
    }
    git.run(dir, &["commit", "-m", &request.message], cancel)
        .await?;
    let sha = git
        .run(dir, &["rev-parse", "HEAD"], cancel)
        .await?
        .trim()
        .to_owned();
    let subject = git
        .run(dir, &["log", "-1", "--format=%s"], cancel)
        .await?
        .trim()
        .to_owned();
    Ok(CommitOutcome { sha, subject })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::testing::{repo, sh, write};

    fn request(message: &str, all: bool) -> CommitRequest {
        CommitRequest {
            message: message.to_owned(),
            all,
        }
    }

    async fn run(dir: &Path, request: CommitRequest) -> Result<CommitOutcome, GitError> {
        commit(&Git::new("git"), dir, request, &CancellationToken::new()).await
    }

    fn head_files(dir: &Path) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["show", "--name-only", "--format=", "HEAD"])
            .output()
            .expect("git");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[tokio::test]
    async fn commits_only_what_is_staged() {
        let dir = repo();
        let p = dir.path();
        write(p, "staged", "s");
        write(p, "loose", "l");
        sh(p, &["add", "--", "staged"]);
        let out = run(p, request("feat: staged\n\nbody", false))
            .await
            .expect("commit");
        assert_eq!(out.subject, "feat: staged");
        assert_eq!(out.sha.len(), 40);
        assert_eq!(head_files(p).trim(), "staged");
    }

    #[tokio::test]
    async fn all_stages_modified_and_untracked_files() {
        let dir = repo();
        let p = dir.path();
        write(p, "a", "changed\n");
        write(p, "new", "n");
        run(p, request("chore: all", true)).await.expect("commit");
        let files = head_files(p);
        assert!(files.contains('a') && files.contains("new"), "{files}");
    }

    #[tokio::test]
    async fn nothing_to_commit_is_typed() {
        let dir = repo();
        let p = dir.path();
        assert!(matches!(
            run(p, request("x", false)).await,
            Err(GitError::NothingToCommit)
        ));
        assert!(matches!(
            run(p, request("x", true)).await,
            Err(GitError::NothingToCommit)
        ));
        // Unstaged changes do not count without `all`.
        write(p, "a", "changed\n");
        assert!(matches!(
            run(p, request("x", false)).await,
            Err(GitError::NothingToCommit)
        ));
    }

    #[tokio::test]
    async fn a_blank_message_is_refused() {
        let dir = repo();
        write(dir.path(), "a", "changed\n");
        assert!(matches!(
            run(dir.path(), request(" \n\t", true)).await,
            Err(GitError::EmptyCommitMessage)
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failing_pre_commit_hook_surfaces_its_output() {
        use std::os::unix::fs::PermissionsExt;
        let dir = repo();
        let p = dir.path();
        let hook = p.join(".git/hooks/pre-commit");
        std::fs::write(&hook, "#!/bin/sh\necho lint exploded\nexit 1\n").expect("hook");
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        write(p, "a", "changed\n");
        let err = run(p, request("fix: x", true)).await.expect_err("hook");
        assert!(err.to_string().contains("lint exploded"), "{err}");
    }
}
