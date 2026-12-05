//! Asking git about a repository's state: ancestry, remote copies of a branch, uncommitted and
//! unpushed work. Shared by the worktree reaper and the scheduled-run worktree cleanup, so both
//! judge "is anything lost if this goes" the same way. Every command is a typed argv through
//! [`Git`], with `--` before any path.

use std::path::{Path, PathBuf};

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

/// The toplevel of the working tree `dir` is in (`git rev-parse --show-toplevel`, symlinks
/// resolved by git), or `None` when `dir` is not inside one.
pub async fn toplevel(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Option<PathBuf>, GitError> {
    let out = git
        .output(dir, &["rev-parse", "--show-toplevel"], cancel)
        .await?;
    let top = out.stdout.trim();
    Ok((out.success && !top.is_empty()).then(|| PathBuf::from(top)))
}

/// The submodules of the working tree `dir` that are checked out, as paths relative to `dir`
/// (`git submodule status`): one level, not recursive. A submodule that was never initialised
/// (status `-`) is left out, so is one whose folder is gone; a modified or conflicted one is kept.
/// A repository with no submodules answers an empty list.
pub async fn submodule_paths(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Vec<PathBuf>, GitError> {
    let status = git.run(dir, &["submodule", "status"], cancel).await?;
    Ok(status
        .lines()
        .filter_map(|line| {
            // `<flag><sha> <path> (<describe>)`; the flag is a space, `-`, `+` or `U`.
            let (flag, rest) = (line.chars().next()?, line.get(1..)?);
            if flag == '-' {
                return None;
            }
            let (_sha, rest) = rest.split_once(' ')?;
            let path = rest.rfind(" (").map_or(rest, |at| &rest[..at]).trim();
            (!path.is_empty()).then(|| PathBuf::from(path))
        })
        .filter(|path| dir.join(path).exists())
        .collect())
}

/// When `dir` is a linked worktree (`git worktree add`), the toplevel of the main checkout it
/// belongs to; `None` for a main checkout, a submodule, or a worktree of a bare repository.
pub async fn main_checkout(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Option<PathBuf>, GitError> {
    let out = git
        .output(
            dir,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-dir",
                "--git-common-dir",
            ],
            cancel,
        )
        .await?;
    if !out.success {
        return Ok(None);
    }
    let mut lines = out.stdout.lines().map(str::trim);
    let (Some(git_dir), Some(common)) = (lines.next(), lines.next()) else {
        return Ok(None);
    };
    let real = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
    let (git_dir, common) = (real(git_dir), real(common));
    if git_dir == common || common.file_name().is_none_or(|name| name != ".git") {
        return Ok(None);
    }
    Ok(common.parent().map(Path::to_path_buf))
}

/// The URL of the `origin` remote, or `None` when there is none.
pub async fn origin_url(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Option<String>, GitError> {
    let out = git
        .output(dir, &["config", "--get", "remote.origin.url"], cancel)
        .await?;
    let url = out.stdout.trim();
    Ok((out.success && !url.is_empty()).then(|| url.to_owned()))
}

/// The branch `HEAD` is on, also before the first commit; `None` when `HEAD` is detached.
pub async fn current_branch(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Option<String>, GitError> {
    let out = git
        .output(dir, &["symbolic-ref", "--short", "-q", "HEAD"], cancel)
        .await?;
    let branch = out.stdout.trim();
    Ok((out.success && !branch.is_empty()).then(|| branch.to_owned()))
}

/// The repository's default branch: what `origin/HEAD` points at, else the current branch.
pub async fn default_branch(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Option<String>, GitError> {
    let out = git
        .output(
            dir,
            &["symbolic-ref", "--short", "-q", "refs/remotes/origin/HEAD"],
            cancel,
        )
        .await?;
    if out.success
        && let Some(branch) = out.stdout.trim().strip_prefix("origin/")
        && !branch.is_empty()
    {
        return Ok(Some(branch.to_owned()));
    }
    current_branch(git, dir, cancel).await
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

    #[tokio::test]
    async fn toplevel_origin_and_default_branch_are_read_from_a_subfolder() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        let sub = dir.path().join("a-dir");
        std::fs::create_dir(&sub).expect("mkdir");
        let top = toplevel(&git, &sub, &cancel).await.expect("ran");
        let want = std::fs::canonicalize(dir.path()).expect("canonical");
        assert_eq!(top, Some(want));
        assert_eq!(origin_url(&git, &sub, &cancel).await.expect("ran"), None);
        assert_eq!(
            default_branch(&git, &sub, &cancel).await.expect("ran"),
            Some("main".to_owned())
        );
        sh(
            dir.path(),
            &["remote", "add", "origin", "git@example.invalid:o/r.git"],
        );
        sh(
            dir.path(),
            &["update-ref", "refs/remotes/origin/trunk", "HEAD"],
        );
        sh(
            dir.path(),
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/trunk",
            ],
        );
        assert_eq!(
            origin_url(&git, dir.path(), &cancel).await.expect("ran"),
            Some("git@example.invalid:o/r.git".to_owned())
        );
        assert_eq!(
            default_branch(&git, dir.path(), &cancel)
                .await
                .expect("ran"),
            Some("trunk".to_owned())
        );
        let plain = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            toplevel(&git, plain.path(), &cancel).await.expect("ran"),
            None
        );
    }

    #[tokio::test]
    async fn a_linked_worktree_names_its_main_checkout() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        let parent = tempfile::tempdir().expect("tempdir");
        let wt = parent.path().join("wt");
        sh(
            dir.path(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat",
                wt.to_str().expect("utf8"),
            ],
        );
        let main = std::fs::canonicalize(dir.path()).expect("canonical");
        assert_eq!(
            main_checkout(&git, &wt, &cancel).await.expect("ran"),
            Some(main)
        );
        assert_eq!(
            main_checkout(&git, dir.path(), &cancel).await.expect("ran"),
            None
        );
    }
}
