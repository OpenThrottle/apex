//! Asking git about a repository's state: ancestry, remote copies of a branch, uncommitted and
//! unpushed work. Shared by the worktree reaper and the scheduled-run worktree cleanup, so both
//! judge "is anything lost if this goes" the same way. Every command is a typed argv through
//! [`Git`], with `--` before any path.

use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};
use crate::worktree::resolves;

/// Whether `ancestor` is in the history of `descendant` (a commit counts as its own ancestor).
/// A ref that does not resolve is an answer of `false`, not an error.
pub async fn is_ancestor(
    git: &Git,
    dir: &Path,
    ancestor: &str,
    descendant: &str,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    Ok(git
        .output(
            dir,
            &["merge-base", "--is-ancestor", ancestor, descendant],
            cancel,
        )
        .await?
        .success)
}

/// The remote-tracking refs of `branch` (`refs/remotes/<remote>/<branch>`), one per remote that
/// has it.
pub async fn remote_tracking_copies(
    git: &Git,
    dir: &Path,
    branch: &str,
    cancel: &CancellationToken,
) -> Result<Vec<String>, GitError> {
    let remotes = git.run(dir, &["remote"], cancel).await?;
    let mut copies = Vec::new();
    for remote in remotes.lines().map(str::trim).filter(|r| !r.is_empty()) {
        let name = format!("refs/remotes/{remote}/{branch}");
        if resolves(git, dir, &name, cancel).await {
            copies.push(name);
        }
    }
    Ok(copies)
}

/// Whether the working tree at `dir` has uncommitted changes, untracked files included.
/// `exclude` are pathspecs (such as `:(exclude).claude/settings.local.json`) kept out of the
/// check.
pub async fn is_dirty(
    git: &Git,
    dir: &Path,
    exclude: &[&str],
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    let mut args = vec!["status", "--porcelain", "--untracked-files=all", "--", "."];
    args.extend_from_slice(exclude);
    Ok(!git.run(dir, &args, cancel).await?.trim().is_empty())
}

/// Whether `HEAD` at `dir` has commits that no remote-tracking ref has.
pub async fn has_unpushed(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    let log = git
        .run(
            dir,
            &["log", "--oneline", "HEAD", "--not", "--remotes", "--"],
            cancel,
        )
        .await?;
    Ok(!log.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    fn sh(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    }

    fn commit(dir: &Path, file: &str) {
        std::fs::write(dir.join(file), file).expect("write");
        sh(dir, &["add", "--", file]);
        sh(dir, &["commit", "-q", "-m", file]);
    }

    /// A repository with one commit on `main`.
    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        sh(dir.path(), &["init", "-q", "-b", "main"]);
        commit(dir.path(), "a");
        dir
    }

    #[tokio::test]
    async fn ancestry_follows_history() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        sh(dir.path(), &["branch", "side"]);
        commit(dir.path(), "b");
        assert!(
            is_ancestor(&git, dir.path(), "side", "main", &cancel)
                .await
                .expect("ran")
        );
        assert!(
            !is_ancestor(&git, dir.path(), "main", "side", &cancel)
                .await
                .expect("ran")
        );
        assert!(
            !is_ancestor(&git, dir.path(), "nope", "main", &cancel)
                .await
                .expect("ran")
        );
    }

    #[tokio::test]
    async fn dirty_counts_untracked_files_but_not_excluded_ones() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        assert!(!is_dirty(&git, dir.path(), &[], &cancel).await.expect("ran"));
        std::fs::write(dir.path().join("new"), "x").expect("write");
        assert!(is_dirty(&git, dir.path(), &[], &cancel).await.expect("ran"));
        assert!(
            !is_dirty(&git, dir.path(), &[":(exclude)new"], &cancel)
                .await
                .expect("ran")
        );
    }

    #[tokio::test]
    async fn unpushed_means_a_commit_no_remote_tracking_ref_has() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        assert!(has_unpushed(&git, dir.path(), &cancel).await.expect("ran"));
        sh(
            dir.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        assert!(!has_unpushed(&git, dir.path(), &cancel).await.expect("ran"));
        commit(dir.path(), "b");
        assert!(has_unpushed(&git, dir.path(), &cancel).await.expect("ran"));
    }

    #[tokio::test]
    async fn remote_copies_are_listed_per_remote_that_has_the_branch() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        sh(
            dir.path(),
            &["remote", "add", "origin", "https://example.invalid/r.git"],
        );
        sh(
            dir.path(),
            &["remote", "add", "other", "https://example.invalid/o.git"],
        );
        assert!(
            remote_tracking_copies(&git, dir.path(), "main", &cancel)
                .await
                .expect("ran")
                .is_empty()
        );
        sh(
            dir.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        assert_eq!(
            remote_tracking_copies(&git, dir.path(), "main", &cancel)
                .await
                .expect("ran"),
            vec!["refs/remotes/origin/main".to_owned()]
        );
    }
}
