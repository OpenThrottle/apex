//! Publishing a local-only repository (`repository.publish`): create its remote on a forge, add
//! `origin`, push the default branch with its upstream, and record the remote.
//!
//! Creating the remote cannot be undone, so the steps are written to be resumed: a failure
//! answers [`Conflict::PublishIncomplete`] naming what finished and leaves it in place, and
//! asking again picks up after it. A repository whose primary checkout already has an `origin`
//! (the one a first attempt added) skips straight to the push, then to recording the remote.
//! The one thing a retry cannot recover is a remote that was created but never got an `origin`
//! (adding a remote to a local repository failing); that needs `git remote add origin <url>` by
//! hand, and then asking again.

use std::path::{Path, PathBuf};

use ot_api::domain::{
    Checkout, CheckoutKind, ForgeKind, NewRemoteRepository, PublishStep, PublishedRepository,
    Repository, RepositoryId, https_fallback_url, normalize_remote_url,
};
use ot_api::{ApiError, CheckoutProblem, Conflict, RpcResult};
use ot_git::{Git, PushError};
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::clone::{credential_helper, first_line_or, redact, ssh_reason};
use crate::rpc::store_error;

/// [`CheckoutProblem::OriginMismatch`] when both remotes are known and name different
/// repositories once normalized; an unknown side, or text that is not a remote, is no mismatch.
fn remote_mismatch(remote: Option<&str>, origin: Option<&str>) -> Option<CheckoutProblem> {
    let (remote, origin) = (remote?, origin?);
    let (wanted, found) = (normalize_remote_url(remote)?, normalize_remote_url(origin)?);
    (!wanted.eq_ignore_ascii_case(&found)).then(|| CheckoutProblem::OriginMismatch {
        origin: origin.to_owned(),
        remote: remote.to_owned(),
    })
}

/// What a caller asks `repository.publish` for. See [`Service::publish_repository`].
#[derive(Clone, Debug)]
pub struct PublishRequest {
    pub repository_id: RepositoryId,
    pub kind: ForgeKind,
    /// The host of a self-hosted forge.
    pub host: Option<String>,
    /// Where to create it; the account's personal namespace (the first owner the forge lists)
    /// when unset.
    pub owner: Option<String>,
    /// The remote's name; the repository's name when unset.
    pub name: Option<String>,
    /// Whether the remote is private; true when unset.
    pub private: Option<bool>,
    /// The remote's description; none when unset.
    pub description: Option<String>,
}

fn invalid<T>(why: impl Into<String>) -> RpcResult<T> {
    Err(ApiError::Invalid(why.into()).into())
}

/// What a publish has done so far, to report when a later step fails.
struct Progress {
    repository_id: RepositoryId,
    finished: Vec<PublishStep>,
    web_url: Option<String>,
    remote_url: Option<String>,
}

impl Progress {
    fn failed(
        &self,
        step: PublishStep,
        message: impl Into<String>,
    ) -> jsonrpsee::types::ErrorObjectOwned {
        ApiError::Conflict(Conflict::PublishIncomplete {
            repository_id: self.repository_id,
            finished: self.finished.clone(),
            failed: step,
            message: message.into(),
            web_url: self.web_url.clone(),
            remote_url: self.remote_url.clone(),
        })
        .into()
    }
}

fn git_message(err: &ot_git::GitError) -> String {
    err.to_string()
}

impl Service {
    /// Publish the local-only repository `request.repository_id`.
    ///
    /// Steps, in order: the forge creates the remote (`private` by default, owned by the account's
    /// personal namespace, named like the repository); `origin` is added to the primary checkout,
    /// preferring the SSH clone URL; the default branch is pushed with `-u` (an SSH push refused
    /// for want of access is retried once over HTTPS with the forge CLI's credentials, and
    /// `origin` then stays on the HTTPS URL); the remote is recorded on the repository, with the
    /// pushed branch as its default branch when it had none.
    ///
    /// When another repository already has the remote, that one survives: see
    /// [`ot_store::Store::set_repository_remote`]. `merged_from` on the answer names the
    /// published row, whose checkouts moved to the survivor.
    ///
    /// # Errors
    /// `NOT_FOUND` for an unknown repository; `INVALID` when it has a remote already, has no
    /// primary checkout on disk, has nothing committed to push, or the forge is unavailable;
    /// [`Conflict::PublishIncomplete`] when a step fails, with the steps that finished.
    pub async fn publish_repository(
        &self,
        request: PublishRequest,
    ) -> RpcResult<PublishedRepository> {
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let repository = self
            .store
            .get_repository(request.repository_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("repository {}", request.repository_id)))?;
        if let Some(remote) = &repository.remote_url {
            return invalid(format!(
                "{} already has the remote {remote}: publish is for a local-only repository",
                repository.name
            ));
        }
        let checkout = self.primary_checkout(&repository).await?;
        let dir = PathBuf::from(&checkout.path);
        let branch = branch_to_push(&git, &dir, &repository, &cancel).await?;

        let mut progress = Progress {
            repository_id: repository.id,
            finished: Vec::new(),
            web_url: None,
            remote_url: None,
        };
        // An origin from an earlier attempt is the remote this one resumes with.
        let existing = ot_git::origin_url(&git, &dir, &cancel)
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?;
        let (origin, https) = match existing {
            Some(origin) => {
                if let Some(web) = normalize_remote_url(&origin) {
                    progress.web_url = Some(web);
                }
                progress.remote_url = Some(origin.clone());
                let https = https_fallback_url(&origin);
                (origin, https)
            }
            None => {
                let created = self.create_for_publish(&request, &repository).await?;
                progress.finished.push(PublishStep::CreateRemote);
                progress.web_url = Some(created.web_url.clone());
                let (first, second) = if created.clone_url_ssh.trim().is_empty() {
                    (created.clone_url_https.clone(), None)
                } else {
                    (
                        created.clone_url_ssh.clone(),
                        Some(created.clone_url_https.clone()).filter(|url| !url.trim().is_empty()),
                    )
                };
                add_origin(&git, &dir, &first, &cancel)
                    .await
                    .map_err(|why| progress.failed(PublishStep::AddOrigin, why))?;
                progress.finished.push(PublishStep::AddOrigin);
                progress.remote_url = Some(first.clone());
                (first, second)
            }
        };

        let pushed_to = self
            .push_branch(
                &git,
                &dir,
                &branch,
                &origin,
                https.as_deref(),
                request.kind,
                &cancel,
            )
            .await
            .map_err(|why| progress.failed(PublishStep::Push, why))?;
        progress.finished.push(PublishStep::Push);
        progress.remote_url = Some(pushed_to.clone());

        let set = self
            .store
            .set_repository_remote(repository.id, &pushed_to, Some(branch.clone()))
            .await
            .map_err(|err| {
                progress.failed(PublishStep::Register, store_error(err).message().to_owned())
            })?;
        let mut steps = progress.finished.clone();
        steps.push(PublishStep::Register);
        // The merge may have kept the surviving row's own primary and demoted this one.
        let checkout = match self.store.get_checkout(checkout.id).await {
            Ok(Some(current)) if current.kind == CheckoutKind::Primary => current,
            Ok(_) => self.primary_checkout(&set.repository).await?,
            Err(err) => return Err(store_error(err)),
        };
        Ok(PublishedRepository {
            repository: set.repository,
            checkout,
            web_url: progress.web_url,
            remote_url: pushed_to,
            branch,
            steps,
            merged_from: set.merged_from.map(|merged| merged.id),
            demoted_checkout: set.demoted_checkout,
        })
    }

    /// The repository's primary checkout, which must be a git work tree on disk and, when both it
    /// and the repository know their remote, point at the same one. A checkout that is not
    /// usable is [`Conflict::CheckoutUnusable`], naming the repository and the folder, so a
    /// client can say so and open the repository.
    pub(crate) async fn primary_checkout(&self, repository: &Repository) -> RpcResult<Checkout> {
        let checkouts = self
            .store
            .list_checkouts(Some(repository.id))
            .await
            .map_err(store_error)?;
        let unusable = |path: Option<String>, problem| {
            ApiError::Conflict(Conflict::CheckoutUnusable {
                repository_id: repository.id,
                repository_name: repository.name.clone(),
                path,
                problem,
            })
        };
        let Some(primary) = checkouts
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
        else {
            return Err(unusable(None, CheckoutProblem::NoPrimary).into());
        };
        let path = Path::new(&primary.path);
        let problem = if !path.is_dir() {
            Some(CheckoutProblem::Missing)
        } else {
            self.checkout_problem(repository, path).await?
        };
        match problem {
            Some(problem) => Err(unusable(Some(primary.path), problem).into()),
            None => Ok(primary),
        }
    }

    /// Why the folder `path` cannot be `repository`'s checkout: it is not a git work tree, or
    /// its `origin` is another repository's. `None` when it is fine.
    async fn checkout_problem(
        &self,
        repository: &Repository,
        path: &Path,
    ) -> RpcResult<Option<CheckoutProblem>> {
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let inside = ot_git::toplevel(&git, path, &cancel)
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?;
        if inside.is_none() {
            return Ok(Some(CheckoutProblem::NotGit));
        }
        let origin = ot_git::origin_url(&git, path, &cancel)
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?;
        Ok(remote_mismatch(
            repository.remote_url.as_deref(),
            origin.as_deref(),
        ))
    }

    /// Step 1: ask the forge to create the remote. A refusal here is the forge's own `INVALID`:
    /// nothing has finished yet.
    async fn create_for_publish(
        &self,
        request: &PublishRequest,
        repository: &Repository,
    ) -> RpcResult<ot_api::domain::RemoteRepository> {
        let owner = match request
            .owner
            .as_deref()
            .map(str::trim)
            .filter(|o| !o.is_empty())
        {
            Some(owner) => owner.to_owned(),
            None => self
                .list_remote_owners(request.kind, request.host.as_deref())
                .await?
                .into_iter()
                .next()
                .map(|owner| owner.id)
                .ok_or_else(|| {
                    ApiError::Invalid(format!(
                        "{} lists no owner to create a repository under",
                        request.kind.display_name()
                    ))
                })?,
        };
        let name = request
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&repository.name)
            .to_owned();
        let new = NewRemoteRepository {
            owner: Some(owner),
            name,
            private: request.private.unwrap_or(true),
            description: request.description.clone().unwrap_or_default(),
        };
        self.create_remote_repository(request.kind, request.host.as_deref(), new)
            .await
    }

    /// Step 3: push `branch` to `origin` with its upstream. An SSH push refused for want of
    /// access is retried once on `https` with the forge CLI's credentials; `origin` is moved to
    /// it for that, and back when it fails too. Answers the URL `origin` ends on.
    #[allow(clippy::too_many_arguments)]
    async fn push_branch(
        &self,
        git: &Git,
        dir: &Path,
        branch: &str,
        origin: &str,
        https: Option<&str>,
        kind: ForgeKind,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        // An origin already on HTTPS gets the forge CLI's credentials from the start.
        let first_config = if is_https(origin) {
            credential_helper(Some(kind))
        } else {
            Vec::new()
        };
        let first = ot_git::push_upstream(git, dir, "origin", branch, &first_config, cancel).await;
        let stderr = match first {
            Ok(()) => return Ok(origin.to_owned()),
            Err(PushError::Failed { stderr }) => stderr,
            Err(err) => return Err(err.to_string()),
        };
        let Some(https) = https.filter(|_| ot_git::is_ssh_access_failure(&stderr)) else {
            return Err(first_line_or(&stderr));
        };
        tracing::info!(
            reason = %ssh_reason(&stderr),
            url = %redact(https),
            "SSH push failed; retrying once over HTTPS"
        );
        set_origin(git, dir, https, cancel).await.map_err(|why| {
            format!(
                "{}; could not switch origin to HTTPS: {why}",
                first_line_or(&stderr)
            )
        })?;
        let config = credential_helper(Some(kind));
        match ot_git::push_upstream(git, dir, "origin", branch, &config, cancel).await {
            Ok(()) => Ok(https.to_owned()),
            Err(err) => {
                // Leave origin on the URL the first attempt used: that is what a person set up.
                let _ = set_origin(git, dir, origin, cancel).await;
                let why = match err {
                    PushError::Failed { stderr: second } => first_line_or(&second),
                    other => other.to_string(),
                };
                Err(format!("SSH: {}; HTTPS: {why}", ssh_reason(&stderr)))
            }
        }
    }
}

fn is_https(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// `git remote add origin <url>`.
async fn add_origin(
    git: &Git,
    dir: &Path,
    url: &str,
    cancel: &CancellationToken,
) -> Result<(), String> {
    if url.starts_with('-') {
        return Err(format!("{url:?} is not a usable clone URL"));
    }
    git.run(dir, &["remote", "add", "origin", url], cancel)
        .await
        .map(|_| ())
        .map_err(|err| git_message(&err))
}

/// `git remote set-url origin <url>`.
async fn set_origin(
    git: &Git,
    dir: &Path,
    url: &str,
    cancel: &CancellationToken,
) -> Result<(), String> {
    if url.starts_with('-') {
        return Err(format!("{url:?} is not a usable clone URL"));
    }
    git.run(dir, &["remote", "set-url", "origin", url], cancel)
        .await
        .map(|_| ())
        .map_err(|err| git_message(&err))
}

/// The branch to push: the repository's default branch when it exists locally, else the one that
/// is checked out. A repository with no commit has nothing to publish.
async fn branch_to_push(
    git: &Git,
    dir: &Path,
    repository: &Repository,
    cancel: &CancellationToken,
) -> RpcResult<String> {
    if !ot_git::resolves(git, dir, "HEAD", cancel).await {
        return invalid(format!(
            "{} has no commits yet: commit something to publish",
            repository.name
        ));
    }
    if let Some(default) = repository.default_branch.as_deref()
        && ot_git::resolves(git, dir, &format!("refs/heads/{default}"), cancel).await
    {
        return Ok(default.to_owned());
    }
    match ot_git::current_branch(git, dir, cancel)
        .await
        .map_err(|err| ApiError::Internal(err.to_string()))?
    {
        Some(branch) => Ok(branch),
        None => invalid(format!(
            "{} is not on a branch (detached HEAD): check one out to publish",
            repository.name
        )),
    }
}
