//! Adding a folder: inspect a path with git and register its repository and primary checkout in
//! one step. [`add_folder`] is what `repository.addFolder` runs; [`register_folder`] is the
//! second half, for flows (clone, new project) that already hold a git working tree. Neither
//! moves a folder.

use std::path::{Path, PathBuf};

use ot_api::domain::{
    AddedFolder, NewRepository, ProjectFolder, ProjectFolderKind, ProjectId, RefusedFolder,
    RefusedFolderReason, WorkspaceImport, normalize_remote_url,
};
use ot_api::{ApiError, Conflict};
use ot_git::{Git, GitError};
use ot_store::Store;
use tokio_util::sync::CancellationToken;

use crate::rpc::store_error;
use crate::workspace_file::{MAX_WORKSPACE_FILE_BYTES, WorkspaceEntry, parse_workspace};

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

/// Add the folder at `path` to a project (`project.addFolder`). otd decides the kind: a folder
/// that is itself a git repository (its own toplevel) is `external`, is not scanned, and its
/// repository is registered and linked to the project through the folder; any other folder, a
/// subfolder of a repository included, is a `root`. Adding a path again returns the same folder.
/// A nonexistent path or a file is `INVALID`; the caps are conflicts.
pub(crate) async fn add_project_folder(
    store: &Store,
    git: &Git,
    project_id: ProjectId,
    path: &str,
) -> Result<ProjectFolder> {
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
    let is_repository = ot_git::toplevel(git, &dir, &cancel)
        .await
        .map_err(git_error)?
        .is_some_and(|top| top == dir);
    let dir_text = dir.to_string_lossy().into_owned();
    if !is_repository {
        return store
            .add_project_folder(project_id, &dir_text, ProjectFolderKind::Root)
            .await
            .map_err(store_error);
    }
    let existed = store
        .list_project_folders(project_id)
        .await
        .map_err(store_error)?
        .into_iter()
        .any(|folder| folder.path == dir_text);
    let folder = store
        .add_project_folder(project_id, &dir_text, ProjectFolderKind::External)
        .await
        .map_err(store_error)?;
    let linked = async {
        let top = ot_git::main_checkout(git, &dir, &cancel)
            .await
            .map_err(git_error)?
            .unwrap_or_else(|| dir.clone());
        let added = register_folder(store, git, &top).await?;
        store
            .link_repository_via_folder(folder.id, added.repository.id)
            .await
            .map_err(store_error)
    }
    .await;
    if let Err(err) = linked {
        if !existed {
            // Do not leave a folder whose repository did not link.
            let _ = store.remove_project_folder(project_id, folder.id).await;
        }
        return Err(err);
    }
    Ok(folder)
}

/// Import the `.code-workspace` file at `path` into a project (`project.importWorkspace`, OT plan
/// a2a61f62). Every listed folder that is itself a git repository goes through
/// [`add_project_folder`]; the others are refused with a reason and the import goes on. Once a
/// cap is hit the remaining entries are refused for it without another attempt. A repository
/// directly inside one of the project's root folders is refused as `coveredByRoot`. A file that
/// cannot be read or parsed is `INVALID`.
pub(crate) async fn import_workspace(
    store: &Store,
    git: &Git,
    project_id: ProjectId,
    path: &str,
) -> Result<WorkspaceImport> {
    let file = Path::new(path.trim());
    if !file.is_absolute() {
        return Err(ApiError::Invalid(format!("{path:?} is not an absolute path")).into());
    }
    let text = read_workspace_file(file).await?;
    let base = file.parent().unwrap_or_else(|| Path::new("/"));
    let entries =
        parse_workspace(&text, base).map_err(|why| ApiError::Invalid(format!("{path}: {why}")))?;
    let mut import = WorkspaceImport::default();
    let roots: Vec<PathBuf> = store
        .list_project_folders(project_id)
        .await
        .map_err(store_error)?
        .into_iter()
        .filter(|folder| folder.kind == ProjectFolderKind::Root)
        .map(|folder| PathBuf::from(folder.path))
        .collect();
    // Set once a cap refuses a folder: the rest are refused for it unattempted.
    let mut capped: Option<RefusedFolderReason> = None;
    for entry in entries {
        let given = match entry {
            WorkspaceEntry::Folder(given) => given,
            WorkspaceEntry::Unsupported { entry, detail } => {
                import.refused.push(RefusedFolder {
                    path: entry,
                    reason: RefusedFolderReason::Unsupported,
                    detail: Some(detail),
                });
                continue;
            }
        };
        let shown = given.to_string_lossy().into_owned();
        let refuse = |reason, detail: Option<String>| RefusedFolder {
            path: shown.clone(),
            reason,
            detail,
        };
        if let Some(reason) = capped {
            import.refused.push(refuse(reason, None));
            continue;
        }
        let dir = match tokio::fs::canonicalize(&given).await {
            Ok(dir) if dir.is_dir() => dir,
            Ok(_) => {
                import
                    .refused
                    .push(refuse(RefusedFolderReason::NotAFolder, None));
                continue;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                import
                    .refused
                    .push(refuse(RefusedFolderReason::Missing, None));
                continue;
            }
            Err(err) => {
                import
                    .refused
                    .push(refuse(RefusedFolderReason::Failed, Some(err.to_string())));
                continue;
            }
        };
        let top = ot_git::toplevel(git, &dir, &CancellationToken::new()).await;
        match top {
            Ok(Some(top)) if top == dir => {}
            Ok(_) => {
                import
                    .refused
                    .push(refuse(RefusedFolderReason::NotARepository, None));
                continue;
            }
            Err(err) => {
                import
                    .refused
                    .push(refuse(RefusedFolderReason::Failed, Some(err.to_string())));
                continue;
            }
        }
        // Discovery finds a repository one level below a root, so a second, external folder for
        // it would only duplicate (OT plan a2a61f62).
        if dir
            .parent()
            .is_some_and(|parent| roots.iter().any(|root| root == parent))
        {
            import
                .refused
                .push(refuse(RefusedFolderReason::CoveredByRoot, None));
            continue;
        }
        match add_project_folder(store, git, project_id, &dir.to_string_lossy()).await {
            Ok(folder) => import.added.push(folder),
            Err(err) => {
                let (reason, detail) = match Conflict::from_error(&err) {
                    Some(Conflict::ProjectFolderCapReached { .. }) => {
                        (RefusedFolderReason::FolderCap, None)
                    }
                    Some(Conflict::ProjectRepositoryCapReached { .. }) => {
                        (RefusedFolderReason::RepositoryCap, None)
                    }
                    _ => (RefusedFolderReason::Failed, Some(err.message().to_owned())),
                };
                if matches!(
                    reason,
                    RefusedFolderReason::FolderCap | RefusedFolderReason::RepositoryCap
                ) {
                    capped = Some(reason);
                }
                import.refused.push(refuse(reason, detail));
            }
        }
    }
    Ok(import)
}

/// The text of a workspace file, at most [`MAX_WORKSPACE_FILE_BYTES`].
async fn read_workspace_file(file: &Path) -> Result<String> {
    let invalid = |why: String| -> jsonrpsee::types::ErrorObjectOwned {
        ApiError::Invalid(format!("{} {why}", file.display())).into()
    };
    let meta = tokio::fs::metadata(file)
        .await
        .map_err(|err| invalid(format!("cannot be read: {err}")))?;
    if !meta.is_file() {
        return Err(invalid("is not a file".to_owned()));
    }
    if meta.len() > MAX_WORKSPACE_FILE_BYTES {
        return Err(invalid(format!(
            "is larger than {MAX_WORKSPACE_FILE_BYTES} bytes"
        )));
    }
    let bytes = tokio::fs::read(file)
        .await
        .map_err(|err| invalid(format!("cannot be read: {err}")))?;
    if bytes.len() as u64 > MAX_WORKSPACE_FILE_BYTES {
        return Err(invalid(format!(
            "is larger than {MAX_WORKSPACE_FILE_BYTES} bytes"
        )));
    }
    String::from_utf8(bytes).map_err(|_| invalid("is not UTF-8 text".to_owned()))
}

/// Register the git working tree at `dir` (its toplevel) as a repository with a primary
/// checkout: the repository upserted on the `origin` URL, named after it (or the folder when
/// there is no remote), with the default branch read from git, and the checkout on the branch
/// that is checked out. Registered already, `dir` returns its existing rows.
pub async fn register_folder(store: &Store, git: &Git, dir: &Path) -> Result<AddedFolder> {
    register_found_folder(store, git, dir, false).await
}

/// [`register_folder`] for a working tree discovery found. With `lenient`, an `origin` that is
/// not a remote URL the store accepts (a local path, from `git clone ../api worker`) is dropped
/// and the repository registers with no remote, as one without an `origin` does (OT plan
/// a2a61f62). The store's validation is unchanged.
pub(crate) async fn register_found_folder(
    store: &Store,
    git: &Git,
    dir: &Path,
    lenient: bool,
) -> Result<AddedFolder> {
    let cancel = CancellationToken::new();
    let remote = ot_git::origin_url(git, dir, &cancel)
        .await
        .map_err(git_error)?;
    let remote = remote.filter(|url| !lenient || normalize_remote_url(url).is_some());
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
