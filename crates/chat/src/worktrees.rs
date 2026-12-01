//! Worktrees for scheduled chat turns (plan 9be2c046, D5): creating the one a turn runs in, and
//! keeping a schedule's old ones in check.
//!
//! A turn that carries a worktree request (`chat_turns.worktree`) gets a new git worktree when it
//! starts, before the agent runs: from `origin/<default branch>` after a fetch, or from a named
//! local branch. It is registered as a `worktree` checkout, written into the turn's targets and
//! the schedule run's snapshot, and becomes the agent's working directory.

use std::path::{Path, PathBuf};

use ot_git::{
    Git, GitError, Placement, base_ref, branch_of, prepare, resolves, slug, valid_branch,
};
use ot_store::domain::{
    ChatTurnId, Checkout, CheckoutId, CheckoutKind, NewCheckout, ScheduleId, WorktreeRequest,
};
use ot_store::{Store, StoreError};
use tokio_util::sync::CancellationToken;

/// The remote a new worktree's base comes from.
const REMOTE: &str = "origin";
/// The prefix of every per-run worktree branch (see `ot_schedule::worktree_branch`).
const BRANCH_PREFIX: &str = "schedule/";
/// How many `-2`, `-3`... suffixes are tried before giving up on a taken branch name.
const MAX_COLLISIONS: u32 = 99;
/// Runs read per page while looking for a schedule's worktrees.
const RUN_PAGE: u32 = 100;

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

async fn primary_checkout(
    store: &Store,
    repository: ot_store::domain::RepositoryId,
) -> Result<Option<Checkout>, StoreError> {
    Ok(store
        .list_checkouts(Some(repository))
        .await?
        .into_iter()
        .find(|c| c.kind == CheckoutKind::Primary))
}

/// A per-run worktree cleanup removed this.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovedWorktree {
    pub checkout_id: CheckoutId,
    pub path: String,
    pub branch: String,
}

/// Keep the newest `keep` per-run worktrees of a schedule and remove the older ones that are safe
/// to: no uncommitted changes and no commits that are not on a remote-tracking ref. A removed
/// worktree's folder, branch and checkout registration all go. Anything else stays, for the user.
///
/// Per-run worktrees are the schedule's runs' checkouts of kind `worktree` whose branch starts
/// with `schedule/`, newest run first. A worktree a run is still working in is never removed. A
/// problem with one worktree is logged and leaves it in place; the rest go on.
pub async fn cleanup_schedule_worktrees(
    store: &Store,
    git: &Git,
    schedule_id: ScheduleId,
    keep: usize,
) -> Result<Vec<RemovedWorktree>, StoreError> {
    let cancel = CancellationToken::new();
    let mut seen: Vec<CheckoutId> = Vec::new();
    let mut worktrees: Vec<Checkout> = Vec::new();
    let mut after = None;
    loop {
        let page = store
            .page_schedule_runs(schedule_id, after, RUN_PAGE)
            .await?;
        for run in &page.items {
            let Some(id) = run.checkout_id else { continue };
            if seen.contains(&id) {
                continue;
            }
            seen.push(id);
            let Some(checkout) = store.get_checkout(id).await? else {
                continue;
            };
            let per_run = checkout.kind == CheckoutKind::Worktree
                && checkout
                    .branch
                    .as_deref()
                    .is_some_and(|branch| branch.starts_with(BRANCH_PREFIX));
            if per_run {
                worktrees.push(checkout);
            }
        }
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }

    let mut removed = Vec::new();
    for checkout in worktrees.into_iter().skip(keep) {
        if !store
            .open_runs_on_checkout(checkout.id, None)
            .await?
            .is_empty()
        {
            continue;
        }
        match remove_if_safe(store, git, &checkout, &cancel).await {
            Ok(Some(gone)) => removed.push(gone),
            Ok(None) => {}
            Err(err) => tracing::warn!(
                %err,
                path = %checkout.path,
                "could not clean up a scheduled run's worktree"
            ),
        }
    }
    Ok(removed)
}

/// Remove one worktree if nothing would be lost. `Ok(None)` is "kept, on purpose".
async fn remove_if_safe(
    store: &Store,
    git: &Git,
    checkout: &Checkout,
    cancel: &CancellationToken,
) -> Result<Option<RemovedWorktree>, WorktreeError> {
    let Some(branch) = checkout.branch.clone() else {
        return Ok(None);
    };
    let path = Path::new(&checkout.path);
    let primary = primary_checkout(store, checkout.repository_id)
        .await?
        .map(|c| PathBuf::from(c.path))
        .ok_or_else(|| WorktreeError::Failed("the repository has no primary checkout".into()))?;

    if path.is_dir() {
        // Only a worktree still on its own branch is ours to remove.
        if branch_of(git, path, cancel).await.as_deref() != Some(branch.as_str()) {
            return Ok(None);
        }
        let status = git
            .run(
                path,
                &["status", "--porcelain", "--untracked-files=all"],
                cancel,
            )
            .await?;
        if !status.trim().is_empty() {
            return Ok(None);
        }
        let unpushed = git
            .run(
                path,
                &["log", "--oneline", "HEAD", "--not", "--remotes"],
                cancel,
            )
            .await?;
        if !unpushed.trim().is_empty() {
            return Ok(None);
        }
        // No --force: git itself refuses a worktree that turns out dirty or locked.
        git.run(&primary, &["worktree", "remove", &checkout.path], cancel)
            .await?;
    } else {
        git.run(&primary, &["worktree", "prune"], cancel).await?;
    }
    if let Err(err) = git.run(&primary, &["branch", "-D", &branch], cancel).await {
        tracing::warn!(%err, %branch, "could not delete a scheduled run's branch");
    }
    store.deregister_checkout(&checkout.path).await?;
    Ok(Some(RemovedWorktree {
        checkout_id: checkout.id,
        path: checkout.path.clone(),
        branch,
    }))
}
