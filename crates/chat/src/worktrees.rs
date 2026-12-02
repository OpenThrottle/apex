//! Worktrees for scheduled chat turns (plan 9be2c046, D5): creating the one a turn runs in.
//! Keeping a schedule's old ones in check is [`crate::scheduled_worktrees`].
//!
//! A turn that carries a worktree request (`chat_turns.worktree`) gets a new git worktree when it
//! starts, before the agent runs: from `origin/<default branch>` after a fetch, or from a named
//! local branch. It is registered as a `worktree` checkout, written into the turn's targets and
//! the schedule run's snapshot, and becomes the agent's working directory.

use std::path::{Path, PathBuf};

use ot_git::{Git, GitError, Placement, base_ref, prepare, resolves, slug, valid_branch};
use ot_store::domain::{ChatTurnId, Checkout, CheckoutKind, NewCheckout, WorktreeRequest};
use ot_store::{Store, StoreError};
use tokio_util::sync::CancellationToken;

/// The remote a new worktree's base comes from.
const REMOTE: &str = "origin";
/// How many `-2`, `-3`... suffixes are tried before giving up on a taken branch name.
const MAX_COLLISIONS: u32 = 99;

/// Why a turn's worktree could not be made.
#[derive(Debug)]
pub enum WorktreeError {
    /// The lease was lost while git ran.
    Cancelled,
    /// Refused or failed; the text is shown on the failed turn.
    Failed(String),
}

impl std::fmt::Display for WorktreeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("cancelled"),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for WorktreeError {}

impl From<GitError> for WorktreeError {
    fn from(err: GitError) -> Self {
        match err {
            GitError::Cancelled => Self::Cancelled,
            other => Self::Failed(other.to_string()),
        }
    }
}

impl From<StoreError> for WorktreeError {
    fn from(err: StoreError) -> Self {
        Self::Failed(err.to_string())
    }
}

/// Create the worktree `request` asks for under `root`, register it, and record it as the turn's
/// target (and on the turn's schedule run). Returns the new checkout.
///
/// The base is the request's branch (a local branch, or its `origin/` copy), or with none the
/// repository's default branch from `origin`, fetched first: a failed fetch is logged and the
/// last-fetched ref is used. A taken branch name gets `-2`, `-3`... appended.
pub async fn create_turn_worktree(
    store: &Store,
    git: &Git,
    root: &Path,
    turn_id: ChatTurnId,
    request: &WorktreeRequest,
    cancel: &CancellationToken,
) -> Result<Checkout, WorktreeError> {
    let repository = store
        .get_repository(request.repository_id)
        .await?
        .ok_or_else(|| WorktreeError::Failed("the repository is gone".to_owned()))?;
    let primary = primary_checkout(store, repository.id)
        .await?
        .ok_or_else(|| {
            WorktreeError::Failed(format!(
                "repository {} has no primary checkout to branch from",
                repository.name
            ))
        })?;
    let primary_path = PathBuf::from(&primary.path);
    if !valid_branch(git, &primary_path, &request.branch, cancel).await? {
        return Err(WorktreeError::Failed(format!(
            "{:?} is not a valid branch name",
            request.branch
        )));
    }

    let base = match request
        .base
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
    {
        Some(named) => base_ref(git, &primary_path, Some(named), REMOTE, false, cancel).await?,
        None => {
            let default = match repository.default_branch.as_deref().map(str::trim) {
                Some(branch) if !branch.is_empty() => branch.to_owned(),
                _ => git
                    .run(&primary_path, &["symbolic-ref", "--short", "HEAD"], cancel)
                    .await?
                    .trim()
                    .to_owned(),
            };
            if default.starts_with('-') {
                return Err(WorktreeError::Failed(format!(
                    "{default:?} is not a branch name"
                )));
            }
            match git
                .run(&primary_path, &["fetch", REMOTE, &default], cancel)
                .await
            {
                Ok(_) => {}
                Err(GitError::Cancelled) => return Err(WorktreeError::Cancelled),
                Err(err) => tracing::warn!(
                    %err,
                    repository = %repository.name,
                    "could not fetch {REMOTE}/{default}; using the last-fetched ref"
                ),
            }
            let remote_ref = format!("{REMOTE}/{default}");
            if resolves(git, &primary_path, &remote_ref, cancel).await {
                remote_ref
            } else {
                base_ref(git, &primary_path, Some(&default), REMOTE, false, cancel).await?
            }
        }
    };

    let repo_slug = slug(&repository.name, 40);
    let mut chosen = None;
    for attempt in 1..=MAX_COLLISIONS {
        let branch = if attempt == 1 {
            request.branch.clone()
        } else {
            format!("{}-{attempt}", request.branch)
        };
        let folder = format!("{repo_slug}-{}", slug(&branch, 80));
        let local = format!("refs/heads/{branch}");
        if !resolves(git, &primary_path, &local, cancel).await && !root.join(&folder).exists() {
            chosen = Some((branch, folder));
            break;
        }
    }
    let (branch, folder) = chosen.ok_or_else(|| {
        WorktreeError::Failed(format!(
            "every branch name from {:?} to -{MAX_COLLISIONS} is taken",
            request.branch
        ))
    })?;

    let (path, _created) = prepare(
        git,
        Placement {
            primary: &primary_path,
            root,
            folder: &folder,
            existing: None,
            branch: &branch,
            base: &base,
        },
        cancel,
    )
    .await?;
    let path_text = path.to_string_lossy().into_owned();
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Worktree,
            path: path_text,
            branch: Some(branch),
            display_name: None,
            foreign_skill_injection_enabled: false,
            // The daemon made it, so worktree cleanup may consider it.
            managed: true,
        })
        .await?;
    store.set_turn_targets(turn_id, &[checkout.id]).await?;
    if let Some(run) = store.schedule_run_for_turn(turn_id).await? {
        store
            .set_schedule_run_checkout(run.id, checkout.id, &checkout.path)
            .await?;
    }
    Ok(checkout)
}

pub(crate) async fn primary_checkout(
    store: &Store,
    repository: ot_store::domain::RepositoryId,
) -> Result<Option<Checkout>, StoreError> {
    Ok(store
        .list_checkouts(Some(repository))
        .await?
        .into_iter()
        .find(|c| c.kind == CheckoutKind::Primary))
}
