//! Starting a new project (`repository.create`): make the folder, `git init` it, write a
//! `README.md`, make the first commit, register it, and publish it when a remote is asked for.
//!
//! The folder is the only thing this call may undo: when making it, initialising or committing
//! fails, what the call created is removed (the topmost folder it made, or only the `.git` and
//! `README.md` it wrote into a folder that already existed, empty). A failed publish leaves the
//! local project registered and answers [`Conflict::PublishIncomplete`].

use std::path::{Path, PathBuf};

use ot_api::domain::{CreatedRepository, NewProjectRemote, PublishStep};
use ot_api::{ApiError, Conflict, RpcResult};
use ot_git::Git;
use tokio_util::sync::CancellationToken;

use crate::clone::destination_problem;
use crate::folders::{commit_all, git_init, initial_branch, register_folder, require_identity};
use crate::{PublishRequest, Service};

/// Delete a folder with all in it, off the async threads.
pub(crate) async fn remove_tree(path: impl Into<std::path::PathBuf>) -> std::io::Result<()> {
    let path = path.into();
    tokio::task::spawn_blocking(move || ot_platform::files::remove_tree(&path))
        .await
        .map_err(std::io::Error::other)?
}

/// The message of the first commit.
const FIRST_COMMIT: &str = "Initial commit";

fn invalid<T>(why: impl Into<String>) -> RpcResult<T> {
    Err(ApiError::Invalid(why.into()).into())
}

/// What a call made on disk, so a failure can put it back.
enum Created {
    /// A folder (and maybe parents) that did not exist: this is the topmost one.
    Folder(PathBuf),
    /// An empty folder that already existed: only what is written into it is ours.
    Contents(PathBuf),
}

impl Created {
    async fn undo(&self) {
        match self {
            Self::Folder(top) => {
                if let Err(err) = remove_tree(top).await {
                    tracing::warn!(%err, path = %top.display(), "could not remove a failed new project");
                }
            }
            Self::Contents(dir) => {
                let _ = remove_tree(dir.join(".git")).await;
                let _ = tokio::fs::remove_file(dir.join("README.md")).await;
            }
        }
    }
}

/// The topmost ancestor of `dir` (or `dir` itself) that does not exist yet.
fn topmost_missing(dir: &Path) -> Option<PathBuf> {
    let mut missing = None;
    let mut current = Some(dir);
    while let Some(path) = current {
        if path.exists() {
            break;
        }
        missing = Some(path.to_path_buf());
        current = path.parent();
    }
    missing
}

/// The nearest folder at or above `dir` that exists.
fn existing_ancestor(dir: &Path) -> PathBuf {
    dir.ancestors()
        .find(|path| path.is_dir())
        .map_or_else(|| PathBuf::from("/"), Path::to_path_buf)
}

/// A name that can head a README and name a folder.
fn clean_name(name: &str) -> RpcResult<&str> {
    let name = name.trim();
    if name.is_empty() {
        return invalid("a project needs a name");
    }
    if name.chars().any(char::is_control) {
        return invalid(format!("{name:?} cannot be used as a project name"));
    }
    Ok(name)
}

impl Service {
    /// `repository.create`. See the method's documentation on the api trait.
    ///
    /// # Errors
    /// `INVALID` for a bad name or destination, a non-empty destination, no git identity, an
    /// agent caller passing `remote`, or a failed git step (nothing is left behind);
    /// [`Conflict::PublishIncomplete`] when only publishing failed (the local project stays).
    pub(crate) async fn create_repository(
        &self,
        name: String,
        destination: Option<String>,
        remote: Option<NewProjectRemote>,
    ) -> RpcResult<CreatedRepository> {
        if remote.is_some() && self.caller.is_agent() {
            return invalid(
                "an agent cannot publish a new project: publishing creates a repository on a \
                 forge under the user's account, which only the user may ask for. Create the \
                 project without a remote and ask the user to publish it",
            );
        }
        let name = clean_name(&name)?;
        let (layout, explicit) = self.repositories_layout(destination.as_deref()).await?;
        let dir = layout
            .new_project_destination(name, explicit.as_deref())
            .map_err(|err| ApiError::Invalid(err.to_string()))?;
        if let Some(why) = destination_problem(&dir) {
            return invalid(why);
        }

        let git = Git::new("git");
        let cancel = CancellationToken::new();
        // Before anything is created: git must know who to commit as.
        let probe = existing_ancestor(&dir);
        require_identity(&git, &probe, &cancel).await?;
        let branch = initial_branch(&git, &probe, &cancel).await?;

        let created = match topmost_missing(&dir) {
            Some(top) => Created::Folder(top),
            None => Created::Contents(dir.clone()),
        };
        let local = match self
            .make_local_project(&git, &dir, name, &branch, &cancel)
            .await
        {
            Ok(local) => local,
            Err(err) => {
                created.undo().await;
                return Err(err);
            }
        };
        let path = local.checkout.path.clone();
        let Some(remote) = remote else {
            return Ok(CreatedRepository {
                repository: local.repository,
                checkout: local.checkout,
                path,
                published: None,
            });
        };

        let request = PublishRequest {
            repository_id: local.repository.id,
            kind: remote.kind,
            host: remote.host,
            owner: remote.owner,
            name: Some(name.to_owned()),
            private: Some(remote.private.unwrap_or(true)),
            description: None,
        };
        match self.publish_repository(request).await {
            Ok(published) => Ok(CreatedRepository {
                repository: published.repository.clone(),
                checkout: published.checkout.clone(),
                path,
                published: Some(published),
            }),
            Err(err) => Err(publish_failed(local.repository.id, &path, &err)),
        }
    }

    /// Steps 1 to 4: the folder, `git init`, the README and first commit, and registering.
    async fn make_local_project(
        &self,
        git: &Git,
        dir: &Path,
        name: &str,
        branch: &str,
        cancel: &CancellationToken,
    ) -> RpcResult<ot_api::domain::AddedFolder> {
        tokio::fs::create_dir_all(dir).await.map_err(|err| {
            ApiError::Invalid(format!("could not create {}: {err}", dir.display()))
        })?;
        // macOS temp and home folders are symlinks: register the real path.
        let dir = tokio::fs::canonicalize(dir)
            .await
            .map(ot_platform::files::plain)
            .map_err(|err| ApiError::Internal(format!("{}: {err}", dir.display())))?;
        git_init(git, &dir, branch, cancel).await?;
        tokio::fs::write(dir.join("README.md"), format!("# {name}\n"))
            .await
            .map_err(|err| ApiError::Internal(format!("could not write the README: {err}")))?;
        commit_all(git, &dir, FIRST_COMMIT, cancel).await?;
        register_folder(&self.store, git, &dir).await
    }
}

/// The error for a publish that failed after the local project was made: always
/// [`Conflict::PublishIncomplete`] for the new repository, its message saying where the project is.
fn publish_failed(
    repository_id: ot_api::domain::RepositoryId,
    path: &str,
    err: &jsonrpsee::types::ErrorObjectOwned,
) -> jsonrpsee::types::ErrorObjectOwned {
    let lead =
        format!("the local project was created and registered at {path}, but publishing it failed");
    let conflict = match Conflict::from_error(err) {
        Some(Conflict::PublishIncomplete {
            repository_id,
            finished,
            failed,
            message,
            web_url,
            remote_url,
        }) => Conflict::PublishIncomplete {
            repository_id,
            finished,
            failed,
            message: format!("{lead}: {message}"),
            web_url,
            remote_url,
        },
        _ => Conflict::PublishIncomplete {
            repository_id,
            finished: Vec::new(),
            failed: PublishStep::CreateRemote,
            message: format!("{lead}: {}", err.message()),
            web_url: None,
            remote_url: None,
        },
    };
    ApiError::Conflict(conflict).into()
}
