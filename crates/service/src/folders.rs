//! Adding a folder: inspect a path with git and register its repository and primary checkout in
//! one step. [`add_folder`] is what `repository.addFolder` runs; [`register_folder`] is the
//! second half, for flows (clone, new project) that already hold a git working tree. Neither
//! moves a folder.

use std::path::{Path, PathBuf};

use ot_api::domain::{AddedFolder, NewRepository, normalize_remote_url};
use ot_api::{ApiError, Conflict};
use ot_git::{Git, GitError};
use ot_store::Store;
use tokio_util::sync::CancellationToken;

use crate::rpc::store_error;

/// Files counted in a folder that is not a repository stop here, so a huge tree cannot stall the
/// answer.
const FILE_COUNT_CAP: u32 = 100_000;

/// The message of the commit `initialise` makes.
const INITIAL_COMMIT: &str = "chore: initial commit";

pub(crate) fn git_error(err: GitError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        GitError::Failed(why) => ApiError::Invalid(why),
        other => ApiError::Internal(other.to_string()),
    }
    .into()
}

type Result<T> = std::result::Result<T, jsonrpsee::types::ErrorObjectOwned>;

/// Register the folder at `path` as a repository and its primary checkout.
///
/// A subfolder resolves to its toplevel and a linked worktree to its main checkout. A folder
/// that is not a git repository is [`Conflict::NotARepository`] unless `initialise`, which runs
/// `git init` and an initial commit there first. A nonexistent path, and a path registered to
/// another repository, are refused (`INVALID`).
pub async fn add_folder(
    store: &Store,
    git: &Git,
    path: &str,
    initialise: bool,
) -> Result<AddedFolder> {
    let cancel = CancellationToken::new();
    let given = Path::new(path.trim());
    if !given.is_absolute() {
        return Err(ApiError::Invalid(format!("{path:?} is not an absolute path")).into());
    }
    let dir = match tokio::fs::canonicalize(given).await {
        Ok(dir) if dir.is_dir() => dir,
        Ok(_) => return Err(ApiError::Invalid(format!("{path} is not a folder")).into()),
        Err(err) => {
            return Err(ApiError::Invalid(format!("{path} cannot be used: {err}")).into());
        }
    };
    let top = match ot_git::toplevel(git, &dir, &cancel)
        .await
        .map_err(git_error)?
    {
        Some(top) => top,
        None if initialise => {
            initialise_repository(git, &dir, &cancel).await?;
            dir
        }
        None => {
            let file_count = count_files(&dir).await;
            return Err(ApiError::Conflict(Conflict::NotARepository {
                path: dir.to_string_lossy().into_owned(),
                file_count,
            })
            .into());
        }
    };
    let top = ot_git::main_checkout(git, &top, &cancel)
        .await
        .map_err(git_error)?
        .unwrap_or(top);
    register_folder(store, git, &top).await
}

/// Register the git working tree at `dir` (its toplevel) as a repository with a primary
/// checkout: the repository upserted on the `origin` URL, named after it (or the folder when
/// there is no remote), with the default branch read from git, and the checkout on the branch
/// that is checked out. Registered already, `dir` returns its existing rows.
pub async fn register_folder(store: &Store, git: &Git, dir: &Path) -> Result<AddedFolder> {
    let cancel = CancellationToken::new();
    let remote = ot_git::origin_url(git, dir, &cancel)
        .await
        .map_err(git_error)?;
    let default_branch = ot_git::default_branch(git, dir, &cancel)
        .await
        .map_err(git_error)?;
    let branch = ot_git::current_branch(git, dir, &cancel)
        .await
        .map_err(git_error)?;
    let name = repository_name(remote.as_deref(), dir);
    let (repository, checkout) = store
        .register_folder(
            NewRepository {
                id: None,
                name,
                remote_url: remote,
                default_branch,
            },
            &dir.to_string_lossy(),
            branch,
        )
        .await
        .map_err(store_error)?;
    Ok(AddedFolder {
        repository,
        checkout,
    })
}

/// The last segment of the normalized remote, else the folder's name.
fn repository_name(remote: Option<&str>, dir: &Path) -> String {
    remote
        .and_then(normalize_remote_url)
        .and_then(|url| url.rsplit('/').next().map(str::to_owned))
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            dir.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "repository".to_owned())
}

/// How many files `dir` holds, symlinks not followed, counting stopped at [`FILE_COUNT_CAP`].
async fn count_files(dir: &Path) -> u32 {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut count = 0u32;
        let mut pending: Vec<PathBuf> = vec![dir];
        while let Some(folder) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    pending.push(entry.path());
                } else {
                    count += 1;
                    if count >= FILE_COUNT_CAP {
                        return count;
                    }
                }
            }
        }
        count
    })
    .await
    .unwrap_or(0)
}

/// Whether git would know who to commit as: `user.name` and `user.email` in its configuration
/// (global, system or the folder's own), or the author and committer in the environment.
async fn has_identity(git: &Git, dir: &Path, cancel: &CancellationToken) -> Result<bool> {
    let env = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if ["AUTHOR", "COMMITTER"]
        .iter()
        .all(|who| env(&format!("GIT_{who}_NAME")) && env(&format!("GIT_{who}_EMAIL")))
    {
        return Ok(true);
    }
    for key in ["user.name", "user.email"] {
        let out = git
            .output(dir, &["config", "--get", key], cancel)
            .await
            .map_err(git_error)?;
        if !out.success || out.stdout.trim().is_empty() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Refuse, with a clear `INVALID`, when git has no identity to commit as: one is never invented.
/// `dir` is any existing folder whose git configuration applies.
pub(crate) async fn require_identity(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<()> {
    if has_identity(git, dir, cancel).await? {
        return Ok(());
    }
    Err(ApiError::Invalid(
        "git has no identity to commit as: set it with `git config --global user.name \
         \"Your Name\"` and `git config --global user.email you@example.com`, then try again"
            .to_owned(),
    )
    .into())
}

/// The branch `git init` should start: `init.defaultBranch` when it is set and valid, else `main`.
pub(crate) async fn initial_branch(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<String> {
    let configured = git
        .output(dir, &["config", "--get", "init.defaultBranch"], cancel)
        .await
        .map_err(git_error)?;
    let configured = configured.stdout.trim();
    let valid = !configured.is_empty()
        && ot_git::valid_branch(git, dir, configured, cancel)
            .await
            .map_err(git_error)?;
    Ok(if valid { configured } else { "main" }.to_owned())
}

/// `git init` on `branch` in `dir`.
pub(crate) async fn git_init(
    git: &Git,
    dir: &Path,
    branch: &str,
    cancel: &CancellationToken,
) -> Result<()> {
    git.run(dir, &["init", "-q", "--initial-branch", branch], cancel)
        .await
        .map_err(git_error)?;
    Ok(())
}

/// Stage everything `.gitignore` does not exclude and commit it as `message`.
pub(crate) async fn commit_all(
    git: &Git,
    dir: &Path,
    message: &str,
    cancel: &CancellationToken,
) -> Result<()> {
    git.run(dir, &["add", "-A"], cancel)
        .await
        .map_err(git_error)?;
    git.run(
        dir,
        &[
            "-c",
            "user.useConfigOnly=true",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            message,
        ],
        cancel,
    )
    .await
    .map_err(git_error)?;
    Ok(())
}

/// `git init` on `init.defaultBranch` (else `main`), then an initial commit of everything
/// `.gitignore` does not exclude. Refuses before touching the folder when no git identity is
/// configured.
async fn initialise_repository(git: &Git, dir: &Path, cancel: &CancellationToken) -> Result<()> {
    require_identity(git, dir, cancel).await?;
    let branch = initial_branch(git, dir, cancel).await?;
    git_init(git, dir, &branch, cancel).await?;
    commit_all(git, dir, INITIAL_COMMIT, cancel).await
}
