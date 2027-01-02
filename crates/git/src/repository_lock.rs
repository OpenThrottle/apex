//! A process-wide lock per repository, held around git steps that change the primary checkout's
//! shared state: `git worktree prune/add/remove` and fetching the base branch (plan 01a25266,
//! decision 5). Two loops starting in one repository then take turns there instead of racing on
//! `.git/worktrees`, ref locks and `FETCH_HEAD`.
//!
//! Locks are keyed by the primary checkout's canonical path, so two spellings of one folder share
//! a lock. An entry lives only while someone holds or waits for it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;

use crate::git::GitError;

type Registry = Mutex<HashMap<PathBuf, Weak<AsyncMutex<()>>>>;

fn registry() -> &'static Registry {
    static LOCKS: OnceLock<Registry> = OnceLock::new();
    LOCKS.get_or_init(Registry::default)
}

/// Held while a git step changes a repository's primary checkout; dropping it lets the next one
/// in.
#[derive(Debug)]
#[must_use = "the repository is unlocked as soon as the guard is dropped"]
pub struct RepositoryGuard {
    _guard: OwnedMutexGuard<()>,
}

/// The lock of the repository whose primary checkout is `primary`.
fn lock_for(primary: &Path) -> Arc<AsyncMutex<()>> {
    let key = ot_platform::files::canonicalize(primary).unwrap_or_else(|_| primary.to_path_buf());
    // A poisoned registry only means a panic mid-insert; the map itself is still sound.
    let mut locks = registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(AsyncMutex::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    lock
}

/// Wait for the repository at `primary` to be free and lock it. Not reentrant: never call it
/// again while holding the guard for the same repository.
pub async fn lock_repository(
    primary: &Path,
    cancel: &CancellationToken,
) -> Result<RepositoryGuard, GitError> {
    let lock = lock_for(primary);
    tokio::select! {
        guard = lock.lock_owned() => Ok(RepositoryGuard { _guard: guard }),
        () = cancel.cancelled() => Err(GitError::Cancelled),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Duration;

    #[tokio::test]
    async fn one_repository_is_held_by_one_at_a_time() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let cancel = CancellationToken::new();
        let held = lock_repository(dir.path(), &cancel).await?;
        // Another spelling of the same folder waits.
        let other = dir.path().join(".");
        let waiting =
            tokio::time::timeout(Duration::from_millis(50), lock_repository(&other, &cancel)).await;
        anyhow::ensure!(waiting.is_err(), "a second holder got in");
        drop(held);
        let _again = tokio::time::timeout(Duration::from_secs(5), lock_repository(&other, &cancel))
            .await??;
        Ok(())
    }

    #[tokio::test]
    async fn different_repositories_do_not_wait_for_each_other() -> anyhow::Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        let cancel = CancellationToken::new();
        let _a = lock_repository(a.path(), &cancel).await?;
        let _b = tokio::time::timeout(Duration::from_secs(5), lock_repository(b.path(), &cancel))
            .await??;
        Ok(())
    }

    #[tokio::test]
    async fn a_cancelled_wait_gives_up() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let _held = lock_repository(dir.path(), &CancellationToken::new()).await?;
        let cancel = CancellationToken::new();
        cancel.cancel();
        let waited = lock_repository(dir.path(), &cancel).await;
        anyhow::ensure!(matches!(waited, Err(GitError::Cancelled)));
        Ok(())
    }
}
