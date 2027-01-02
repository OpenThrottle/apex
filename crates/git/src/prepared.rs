//! A worktree made before anyone asked for it (OT plan 01a2bf4f, decision 13): made under a
//! temporary branch and folder, then either taken over, which gives it the branch and folder it
//! would have had, or deleted.

use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};
use crate::repository_lock::lock_repository;
use crate::sparse::run_post_checkout;
use crate::worktree::{branch_of, delete_branch, remove_worktree, resolves, worktree_turn};

/// Whether the repository's own configuration (not the user's or the system's) names a filter
/// program, which a checkout would run: `git lfs install --local`, or a script of the repository's.
///
/// # Errors
/// [`GitError`] when git cannot be run.
pub async fn has_own_filters(
    git: &Git,
    primary: &Path,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    let found = git
        .output(
            primary,
            &[
                "config",
                "--show-scope",
                "--name-only",
                "--get-regexp",
                r"^filter\..*\.(smudge|process)$",
            ],
            cancel,
        )
        .await?;
    // No match is exit code 1 with nothing printed.
    Ok(found
        .stdout
        .lines()
        .any(|line| line.starts_with("local") || line.starts_with("worktree")))
}

/// Give the worktree at `from`, on `temporary`, the branch `branch` and the folder `to`, then run
/// the `post-checkout` hook it was made without. `git` must be one that runs hooks.
///
/// The caller holds the repository's lock ([`crate::lock_repository`]).
///
/// # Errors
/// [`GitError`] when git refuses. The worktree is then still at `from` on `temporary`.
pub async fn take_over_prepared(
    git: &Git,
    primary: &Path,
    (from, temporary): (&Path, &str),
    (to, branch): (&Path, &str),
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    // Neither step is cut off halfway: both only touch a few files.
    let whole = CancellationToken::new();
    let turn = worktree_turn(primary, cancel).await?;
    git.run(primary, &["branch", "-m", temporary, branch], &whole)
        .await?;
    if let Err(err) = move_worktree(git, primary, from, to, branch).await {
        git.run(primary, &["branch", "-m", branch, temporary], &whole)
            .await?;
        return Err(err);
    }
    drop(turn);
    if let Err(err) = run_post_checkout(git, to, cancel).await {
        if matches!(err, GitError::Cancelled) {
            tracing::info!(path = %to.display(), "a taken over worktree's post-checkout hook was stopped");
        } else {
            tracing::warn!(path = %to.display(), %err, "could not run a taken over worktree's post-checkout hook");
        }
    }
    Ok(())
}

async fn move_worktree(
    git: &Git,
    primary: &Path,
    from: &Path,
    to: &Path,
    branch: &str,
) -> Result<(), GitError> {
    let whole = CancellationToken::new();
    let failed = |what: &str, err: &std::io::Error| {
        GitError::Failed(format!("could not {what} {}: {err}", to.display()))
    };
    if to.exists() {
        return Err(GitError::Failed(format!("{} exists", to.display())));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|err| failed("create the folder of", &err))?;
    }
    // Not `git worktree move`: it refuses every repository that has submodules.
    std::fs::rename(from, to).map_err(|err| failed("move a prepared worktree to", &err))?;
    let to_text = to.to_string_lossy();
    let repaired = git
        .run(primary, &["worktree", "repair", &to_text], &whole)
        .await;
    let why = match repaired {
        Ok(_) if branch_of(git, to, &whole).await.as_deref() == Some(branch) => return Ok(()),
        Ok(_) => GitError::Failed(format!(
            "{} is not a worktree on {branch} after the move",
            to.display()
        )),
        Err(err) => err,
    };
    std::fs::rename(to, from).map_err(|err| failed("move back", &err))?;
    let from_text = from.to_string_lossy();
    git.run(primary, &["worktree", "repair", &from_text], &whole)
        .await?;
    Err(why)
}

/// Delete a prepared worktree nobody took over, and its temporary branch, whatever state it is
/// in: one whose `git worktree add` was killed is locked and half filled.
///
/// Takes the repository's lock.
///
/// # Errors
/// [`GitError`] when the folder or the branch is still there.
pub async fn discard_prepared(
    git: &Git,
    primary: &Path,
    path: &Path,
    temporary: &str,
) -> Result<(), GitError> {
    let cancel = CancellationToken::new();
    let git = &git.without_hooks();
    if !primary.is_dir() {
        // The repository went; its worktrees are plain folders now.
        return remove_folder(path).await;
    }
    let _locked = lock_repository(primary, &cancel).await?;
    let text = path.to_string_lossy();
    // Only one that `git worktree add` was killed in is locked; the others say so and stay.
    git.output(primary, &["worktree", "unlock", &text], &cancel)
        .await?;
    if let Err(err) = remove_worktree(git, primary, &text, true, &cancel).await {
        tracing::debug!(%err, path = %text, "git could not remove a prepared worktree; removing its folder");
    }
    remove_folder(path).await?;
    git.run(primary, &["worktree", "prune"], &cancel).await?;
    if resolves(git, primary, &format!("refs/heads/{temporary}"), &cancel).await {
        delete_branch(git, primary, temporary, true, &cancel).await?;
    }
    Ok(())
}

async fn remove_folder(path: &Path) -> Result<(), GitError> {
    let doomed = path.to_owned();
    let removed = tokio::task::spawn_blocking(move || ot_platform::files::remove_tree(&doomed))
        .await
        .unwrap_or_else(|err| Err(std::io::Error::other(err)));
    match removed {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(GitError::Failed(format!(
            "could not delete {}: {err}",
            path.display()
        ))),
        _ => Ok(()),
    }
}
