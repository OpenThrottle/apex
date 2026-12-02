//! Worktree cleanup (OT plan 4ae66d2c): the `worktree_reap` job, which applies each repository's three
//! cleanup policies to the worktrees the daemon made, and the guarded removal behind them.
//!
//! Only `kind = 'worktree' AND managed = 1` checkouts are ever considered: never a primary
//! checkout, never a worktree made by the skill, an editor or by hand. A policy only *picks* a
//! worktree. Whatever picked it, [`Reaper::remove_checkout`] then checks the guards (managed,
//! clean, nothing unsettled using it), and every decision, refusals included, is recorded as a
//! `worktree.removed`, `worktree.refused` or `worktree.wouldRemove` event.
//!
//! Everything external is a typed argv: `git` through [`Git`], the forge through [`Forge`].
//! Nothing is ever forced: `git worktree remove` runs without `--force`, so git itself declines a
//! worktree with changes the status check missed (a locked one, one with submodules).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ot_jobs::{Handler, HandlerError, Job};
use ot_store::domain::{
    Checkout, CheckoutId, CheckoutKind, Repository, RepositoryId, UnixMillis, WorktreeSettings,
    is_commit_sha,
};
use ot_store::{
    CheckoutUsage, CleanupAction, CleanupPolicy, Store, StoreError, WorktreeCleanupEntry,
};
use tokio_util::sync::CancellationToken;

use crate::forge::{ForgeError, ForgeRegistry, PullRequestState};
use crate::hooks::MANAGED_EXCLUDE;
use crate::worktree;
use ot_git::{Git, GitError};

/// The job kind of a cleanup pass.
pub const WORKTREE_REAP: &str = "worktree_reap";

const DAY_MILLIS: i64 = 24 * 60 * 60 * 1000;
/// A deleted chat still counts as using its worktree for this long, so an undo never finds the
/// folder gone (OT plan 4ae66d2c).
const CHAT_UNDO_MILLIS: i64 = DAY_MILLIS;
/// How long a fetch of one repository stays fresh within and across passes.
const FETCH_FRESH: Duration = Duration::from_secs(60);

/// How the reaper is tuned.
#[derive(Clone, Debug)]
pub struct ReaperConfig {
    /// The built-in worktree settings a repository's effective settings fall back to.
    pub worktree_defaults: WorktreeSettings,
    /// The remote the merged check fetches and compares against.
    pub remote: String,
    /// How old a worktree that no plan run or chat references must be before the "deleted plans
    /// or chats" policy treats that as "its plan was deleted", not "its run has not linked it
    /// yet". The runner registers a worktree a moment before it links the run to it.
    pub unreferenced_grace: Duration,
}

impl ReaperConfig {
    #[must_use]
    pub fn new(worktree_defaults: WorktreeSettings) -> Self {
        Self {
            worktree_defaults,
            remote: "origin".to_owned(),
            unreferenced_grace: Duration::from_secs(60 * 60),
        }
    }
}

/// Whether a pass may change anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReapMode {
    /// Report only, and record nothing: `worktrees.cleanupPreview`.
    Preview,
    /// Remove what policies pick and guards allow, unless the repository's dry run is on, and
    /// record every decision.
    Apply,
}

/// Why a cleanup pass stopped.
#[derive(Debug, thiserror::Error)]
pub enum ReapError {
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The job's lease was lost.
    #[error("cancelled")]
    Cancelled,
}

impl From<GitError> for ReapError {
    fn from(err: GitError) -> Self {
        match err {
            GitError::Cancelled => Self::Cancelled,
            // Callers turn every other git failure into a refusal before it gets here.
            other => Self::Store(StoreError::Invalid(other.to_string())),
        }
    }
}

/// How a branch was shown to be merged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeProof {
    /// The forge reports a merged pull request and nothing was committed after it.
    PullRequest,
    /// The branch tip is an ancestor of `<remote>/<default>`.
    Ancestor,
}

/// What a policy found, before the guards have their say.
#[derive(Clone, Debug)]
pub struct Pick {
    pub policy: CleanupPolicy,
    /// What the policy saw, in a sentence; it leads the entry's reason.
    pub reason: String,
    /// How the branch was shown merged, when the policy was `merged` and already found out.
    pub proof: Option<MergeProof>,
}

impl Pick {
    /// A pick with no merge proof yet.
    #[must_use]
    pub fn new(policy: CleanupPolicy, reason: impl Into<String>) -> Self {
        Self {
            policy,
            reason: reason.into(),
            proof: None,
        }
    }
}

/// Runs cleanup passes and `worktree_reap` jobs.
#[derive(Clone, Debug)]
pub struct Reaper {
    store: Store,
    git: Git,
    forges: Arc<ForgeRegistry>,
    config: ReaperConfig,
    /// When each repository was last fetched.
    fetched: Arc<Mutex<HashMap<RepositoryId, Instant>>>,
}

impl Reaper {
    /// A reaper that runs `git` from the `PATH`.
    #[must_use]
    pub fn new(store: Store, forges: Arc<ForgeRegistry>, config: ReaperConfig) -> Self {
        Self {
            store,
            git: Git::new("git"),
            forges,
            config,
            fetched: Arc::default(),
        }
    }

    /// Apply the policies to `scope` (one repository, or every repository when `None`), each with
    /// its effective settings. `now` is the clock the ages are measured against.
    ///
    /// Returns one entry per worktree a policy picked. In [`ReapMode::Apply`] each is recorded as
    /// an event too; in [`ReapMode::Preview`] nothing is written or removed.
    pub async fn reap(
        &self,
        scope: Option<RepositoryId>,
        mode: ReapMode,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Vec<WorktreeCleanupEntry>, ReapError> {
        let repositories = match scope {
            Some(id) => vec![
                self.store
                    .get_repository(id)
                    .await?
                    .ok_or(StoreError::NotFound("repository"))?,
            ],
            None => self.store.list_repositories(true).await?,
        };
        let mut entries = Vec::new();
        for repository in &repositories {
            entries.extend(self.reap_repository(repository, mode, now, cancel).await?);
        }
        Ok(entries)
    }

    async fn reap_repository(
        &self,
        repository: &Repository,
        mode: ReapMode,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Vec<WorktreeCleanupEntry>, ReapError> {
        let settings = self.settings(repository.id).await?;
        if !(settings.delete_with_deleted
            || settings.delete_merged
            || settings.inactive_days.is_some())
        {
            return Ok(Vec::new());
        }
        let checkouts = self.store.list_checkouts(Some(repository.id)).await?;
        let mut entries = Vec::new();
        for checkout in checkouts
            .iter()
            .filter(|c| c.kind == CheckoutKind::Worktree && c.managed)
        {
            if cancel.is_cancelled() {
                return Err(ReapError::Cancelled);
            }
            let usage = match self
                .store
                .checkout_usage(checkout.id, now.plus_millis(-CHAT_UNDO_MILLIS))
                .await
            {
                Ok(usage) => usage,
                // Deregistered since the list.
                Err(StoreError::NotFound(_)) => continue,
                Err(err) => return Err(err.into()),
            };
            let Some(pick) = self
                .pick(repository, &settings, checkout, &usage, now, cancel)
                .await?
            else {
                continue;
            };
            entries.push(
                self.remove_checkout(checkout.id, pick, mode, now, cancel)
                    .await?,
            );
        }
        Ok(entries)
    }

    async fn settings(&self, repository_id: RepositoryId) -> Result<WorktreeSettings, StoreError> {
        Ok(self
            .store
            .resolve_worktree_settings(Some(repository_id), &self.config.worktree_defaults)
            .await?
            .settings)
    }

    /// The first enabled policy that picks `checkout`: deleted, then merged, then inactive.
    async fn pick(
        &self,
        repository: &Repository,
        settings: &WorktreeSettings,
        checkout: &Checkout,
        usage: &CheckoutUsage,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Option<Pick>, ReapError> {
        if settings.delete_with_deleted && usage.plan_runs == 0 && usage.live_chats == 0 {
            let grace = i64::try_from(self.config.unreferenced_grace.as_millis()).unwrap_or(0);
            // Nothing references it. With chats on record they were all deleted over a day ago.
            // Otherwise the plan runs that made it are gone (deleting a plan deletes its runs),
            // unless it is so new its run has not linked it yet.
            if usage.chats > 0 {
                return Ok(Some(Pick::new(
                    CleanupPolicy::Deleted,
                    "its chats were deleted over 24 hours ago and no plan run uses it",
                )));
            }
            if now.0 - checkout.created_at.0 >= grace {
                return Ok(Some(Pick::new(
                    CleanupPolicy::Deleted,
                    "its plan was deleted and no chat uses it",
                )));
            }
        }
        if settings.delete_merged
            && let Some(branch) = checkout.branch.as_deref()
            && let Some(proof) = self
                .merge_proof(repository, checkout, branch, cancel)
                .await?
        {
            let reason = match proof {
                MergeProof::PullRequest => format!("{branch} was merged by its pull request"),
                MergeProof::Ancestor => format!(
                    "{branch} is already in {}/{}",
                    self.config.remote,
                    repository.default_branch.as_deref().unwrap_or("HEAD")
                ),
            };
            return Ok(Some(Pick {
                policy: CleanupPolicy::Merged,
                reason,
                proof: Some(proof),
            }));
        }
        if let Some(days) = settings.inactive_days {
            let newest = [
                usage.last_run_at.map(|at| at.0),
                usage.last_turn_at.map(|at| at.0),
                Some(checkout.created_at.0),
            ]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(checkout.created_at.0);
            let idle = now.0 - newest;
            if idle > i64::from(days) * DAY_MILLIS {
                return Ok(Some(Pick::new(
                    CleanupPolicy::Inactive,
                    format!(
                        "no activity for {} days (the limit is {days})",
                        idle / DAY_MILLIS
                    ),
                )));
            }
        }
        Ok(None)
    }

    /// The guarded removal every policy goes through, and what tests call to try the guards.
    ///
    /// Refuses (as an entry, not an error) a checkout that is not a managed worktree, one with
    /// uncommitted changes, one an unsettled plan run uses and one a chat turn is running or
    /// queued in, whatever the settings say. Otherwise, unless `mode` is a preview or the
    /// repository's dry run is on, it runs `git worktree remove` (never `--force`) from the
    /// primary checkout, then `git worktree prune`, then deregisters the checkout. The branch is
    /// kept unless "also delete merged branches" is on and the branch is proven merged: `proof`,
    /// or found here when the caller has none.
    ///
    /// A folder already gone is just deregistered and pruned.
    pub async fn remove_checkout(
        &self,
        id: CheckoutId,
        pick: Pick,
        mode: ReapMode,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<WorktreeCleanupEntry, ReapError> {
        let checkout = self
            .store
            .get_checkout(id)
            .await?
            .ok_or(StoreError::NotFound("checkout"))?;
        let repository = self
            .store
            .get_repository(checkout.repository_id)
            .await?
            .ok_or(StoreError::NotFound("repository"))?;
        let settings = self.settings(repository.id).await?;
        let Pick {
            policy,
            reason,
            proof,
        } = pick;
        let entry = |action, reason: String| WorktreeCleanupEntry {
            checkout_id: checkout.id,
            path: checkout.path.clone(),
            branch: checkout.branch.clone(),
            repository_id: checkout.repository_id,
            policy,
            action,
            reason,
        };
        let outcome = self
            .decide(&repository, &settings, &checkout, proof, mode, now, cancel)
            .await?;
        let result = match outcome {
            Outcome::Refused(why) => {
                entry(CleanupAction::Refused, format!("{reason}; refused: {why}"))
            }
            Outcome::WouldRemove => entry(CleanupAction::WouldRemove, reason),
            Outcome::Removed(note) => entry(CleanupAction::Removed, format!("{reason}; {note}")),
        };
        if mode == ReapMode::Apply {
            self.store.record_worktree_decision(&result, now).await?;
        }
        tracing::info!(
            checkout_id = %result.checkout_id,
            path = %result.path,
            policy = result.policy.as_str(),
            action = ?result.action,
            reason = %result.reason,
            "worktree cleanup decision"
        );
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    async fn decide(
        &self,
        repository: &Repository,
        settings: &WorktreeSettings,
        checkout: &Checkout,
        proof: Option<MergeProof>,
        mode: ReapMode,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Outcome, ReapError> {
        // Guards, cheapest first.
        if checkout.kind != CheckoutKind::Worktree {
            return Ok(Outcome::Refused(
                "a primary checkout is never removed".to_owned(),
            ));
        }
        if !checkout.managed {
            return Ok(Outcome::Refused(
                "the daemon did not create this worktree".to_owned(),
            ));
        }
        let usage = self
            .store
            .checkout_usage(checkout.id, now.plus_millis(-CHAT_UNDO_MILLIS))
            .await?;
        if usage.open_plan_runs > 0 {
            return Ok(Outcome::Refused(
                "a plan run that has not settled is using it".to_owned(),
            ));
        }
        if usage.active_turns > 0 {
            return Ok(Outcome::Refused(
                "a chat turn is running or queued in a chat that uses it".to_owned(),
            ));
        }
        let folder = PathBuf::from(&checkout.path);
        let folder_exists = folder.is_dir();
        if folder_exists && let Some(why) = self.dirty(&folder, cancel).await? {
            return Ok(Outcome::Refused(why));
        }
        let primary = self.primary(checkout.repository_id).await?;
        if folder_exists && primary.is_none() {
            return Ok(Outcome::Refused(
                "the repository has no primary checkout to remove it from".to_owned(),
            ));
        }
        if mode == ReapMode::Preview || settings.dry_run {
            return Ok(Outcome::WouldRemove);
        }

        // The branch is judged before the worktree goes, while everything is still in place.
        let branch_proof = match (settings.delete_merged_branches, proof, &checkout.branch) {
            (false, _, _) | (true, _, None) => None,
            (true, Some(proof), Some(_)) => Some(proof),
            (true, None, Some(branch)) => {
                self.merge_proof(repository, checkout, branch, cancel)
                    .await?
            }
        };

        if folder_exists
            && let Some(primary) = &primary
            && let Err(why) = self
                .git_checked(
                    primary,
                    &["worktree", "remove", "--", &checkout.path],
                    cancel,
                )
                .await?
        {
            return Ok(Outcome::Refused(why));
        }
        if let Some(primary) = &primary
            && let Err(why) = self
                .git_checked(primary, &["worktree", "prune"], cancel)
                .await?
        {
            tracing::warn!(path = %checkout.path, %why, "git worktree prune failed");
        }
        match self.store.deregister_checkout(&checkout.path).await {
            Ok(_) | Err(StoreError::NotFound(_)) => {}
            Err(StoreError::Invalid(why)) => {
                return Ok(Outcome::Refused(format!(
                    "removed the folder but could not deregister it: {why}"
                )));
            }
            Err(err) => return Err(err.into()),
        }

        let note = match (&checkout.branch, branch_proof, &primary) {
            (Some(branch), Some(proof), Some(primary))
                if repository.default_branch.as_deref() != Some(branch.as_str()) =>
            {
                self.delete_branch(primary, branch, proof, cancel).await?
            }
            (Some(branch), _, _) => format!("branch {branch} kept"),
            (None, _, _) => "removed".to_owned(),
        };
        Ok(Outcome::Removed(note))
    }

    /// Delete a branch proven merged. `git branch -d` first; only a branch the merged pull request
    /// proved merged may then be deleted with `-D`, because `-d` refuses a squash- or
    /// rebase-merged branch (its commits are not in the default branch's history). A branch only
    /// shown to be an ancestor of the default branch is deleted with `-d` alone.
    async fn delete_branch(
        &self,
        primary: &Path,
        branch: &str,
        proof: MergeProof,
        cancel: &CancellationToken,
    ) -> Result<String, ReapError> {
        if branch.is_empty() || branch.starts_with('-') {
            return Ok(format!("branch {branch} kept"));
        }
        let soft = self
            .git_checked(primary, &["branch", "-d", "--", branch], cancel)
            .await?;
        let Err(soft_why) = soft else {
            return Ok(format!("branch {branch} deleted"));
        };
        if proof == MergeProof::PullRequest
            && self
                .git_checked(primary, &["branch", "-D", "--", branch], cancel)
                .await?
                .is_ok()
        {
            return Ok(format!(
                "branch {branch} deleted (its pull request was merged)"
            ));
        }
        Ok(format!("branch {branch} kept ({soft_why})"))
    }

    /// The path of the repository's primary checkout, if one is registered.
    async fn primary(&self, repository_id: RepositoryId) -> Result<Option<PathBuf>, StoreError> {
        Ok(self
            .store
            .list_checkouts(Some(repository_id))
            .await?
            .into_iter()
            .find(|c| c.kind == CheckoutKind::Primary)
            .map(|c| PathBuf::from(c.path)))
    }

    /// Why the worktree cannot be called clean, or `None` when `git status --porcelain` is empty.
    /// The runner's own hook settings file is not counted, unless a gitignore already hides it.
    async fn dirty(
        &self,
        folder: &Path,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, ReapError> {
        let ignored = worktree::managed_ignored(&self.git, folder, cancel).await;
        let ignored = match ignored {
            Ok(ignored) => ignored,
            Err(GitError::Cancelled) => return Err(ReapError::Cancelled),
            Err(err) => return Ok(Some(format!("could not read its git status: {err}"))),
        };
        let mut args = vec!["status", "--porcelain", "--untracked-files=all", "--", "."];
        if !ignored {
            args.push(MANAGED_EXCLUDE);
        }
        match self.git.run(folder, &args, cancel).await {
            Ok(status) if status.trim().is_empty() => Ok(None),
            Ok(_) => Ok(Some("it has uncommitted changes".to_owned())),
            Err(GitError::Cancelled) => Err(ReapError::Cancelled),
            Err(err) => Ok(Some(format!("could not read its git status: {err}"))),
        }
    }

    /// Run git in `dir`: `Ok(Ok(stdout))`, `Ok(Err(why))` when git refused, `Err` only when the
    /// job was cancelled.
    async fn git_checked(
        &self,
        dir: &Path,
        args: &[&str],
        cancel: &CancellationToken,
    ) -> Result<Result<String, String>, ReapError> {
        match self.git.run(dir, args, cancel).await {
            Ok(out) => Ok(Ok(out)),
            Err(GitError::Cancelled) => Err(ReapError::Cancelled),
            Err(err) => Ok(Err(err.to_string())),
        }
    }

    /// Whether `ancestor` is in the history of `descendant`.
    async fn is_ancestor(
        &self,
        dir: &Path,
        ancestor: &str,
        descendant: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, ReapError> {
        Ok(self
            .git
            .output(
                dir,
                &["merge-base", "--is-ancestor", ancestor, descendant],
                cancel,
            )
            .await?
            .success)
    }

    /// Whether `checkout`'s branch counts as merged (OT plan 4ae66d2c).
    ///
    /// With a pull request for the branch the forge decides: it must be merged, and the local tip
    /// must be its head or an ancestor of it, so nothing was committed after the merge. That works
    /// for squash merges, where ancestry alone fails. Without `gh` or without a pull request, the
    /// tip being an ancestor of `<remote>/<default>` after a fetch counts. A pull request that is
    /// open, closed unmerged or merged with newer local commits does not.
    async fn merge_proof(
        &self,
        repository: &Repository,
        checkout: &Checkout,
        branch: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<MergeProof>, ReapError> {
        if branch.is_empty() || branch.starts_with('-') {
            return Ok(None);
        }
        // The primary checkout shares the branch refs; failing that, the worktree itself.
        let folder = PathBuf::from(&checkout.path);
        let dir = match self.primary(repository.id).await? {
            Some(primary) => primary,
            None if folder.is_dir() => folder,
            None => return Ok(None),
        };
        let tip_ref = format!("refs/heads/{branch}^{{commit}}");
        let tip = self
            .git
            .output(
                &dir,
                &["rev-parse", "--verify", "--quiet", &tip_ref],
                cancel,
            )
            .await?;
        if !tip.success {
            return Ok(None);
        }
        let tip = tip.stdout.trim().to_owned();

        let status = match self.forges.for_status(repository).await {
            Some(forge) => forge.pull_request_status(&dir, branch, cancel).await,
            None => Ok(None),
        };
        match status {
            Ok(Some(pr)) => {
                let merged = pr.state == PullRequestState::Merged
                    && (pr.head_ref_oid == tip
                        || (is_commit_sha(&pr.head_ref_oid)
                            && self
                                .is_ancestor(&dir, &tip, &pr.head_ref_oid, cancel)
                                .await?));
                return Ok(merged.then_some(MergeProof::PullRequest));
            }
            Ok(None) => {}
            Err(ForgeError::Cancelled) => return Err(ReapError::Cancelled),
            Err(err) => tracing::debug!(%err, branch, "no pull request answer; checking ancestry"),
        }

        let Some(default) = repository
            .default_branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty() && !b.starts_with('-'))
        else {
            return Ok(None);
        };
        let remote = &self.config.remote;
        if remote.starts_with('-') {
            return Ok(None);
        }
        self.fetch(repository.id, &dir, cancel).await?;
        let upstream = format!("{remote}/{default}");
        let upstream_ref = format!("{upstream}^{{commit}}");
        if !self
            .git
            .output(
                &dir,
                &["rev-parse", "--verify", "--quiet", &upstream_ref],
                cancel,
            )
            .await?
            .success
        {
            return Ok(None);
        }
        if !self.is_ancestor(&dir, &tip, &upstream, cancel).await? {
            return Ok(None);
        }
        // A tip on the default branch's own first-parent line proves nothing: a branch with no
        // commits of its own sits there too, and must not read as merged. Only a tip merged in from
        // the side counts (a fast-forward merge without a pull request is kept, conservatively).
        let line = self
            .git
            .output(
                &dir,
                &["rev-list", "--first-parent", "--max-count=10000", &upstream],
                cancel,
            )
            .await?;
        if !line.success || line.stdout.lines().any(|sha| sha.trim() == tip) {
            return Ok(None);
        }
        Ok(Some(MergeProof::Ancestor))
    }

    /// `git fetch <remote>`, at most once a minute per repository. A repository without the
    /// remote, or a failed fetch, is not an error: the ancestry check then uses what is local.
    async fn fetch(
        &self,
        repository_id: RepositoryId,
        dir: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), ReapError> {
        let fresh = self
            .fetched
            .lock()
            .map(|map| {
                map.get(&repository_id)
                    .is_some_and(|at| at.elapsed() < FETCH_FRESH)
            })
            .unwrap_or(false);
        if fresh {
            return Ok(());
        }
        let remote = self.config.remote.as_str();
        let configured = self
            .git
            .output(dir, &["remote", "get-url", remote], cancel)
            .await?;
        if configured.success
            && let Err(why) = self
                .git_checked(dir, &["fetch", "--quiet", remote], cancel)
                .await?
        {
            tracing::warn!(%why, remote, "could not fetch for the merged check; using what is local");
        }
        if let Ok(mut map) = self.fetched.lock() {
            map.insert(repository_id, Instant::now());
        }
        Ok(())
    }
}

/// What the guards and git decided.
enum Outcome {
    Refused(String),
    WouldRemove,
    /// Removed and deregistered; what became of the branch.
    Removed(String),
}

impl Handler for Reaper {
    async fn handle(&self, job: Job, cancel: CancellationToken) -> Result<(), HandlerError> {
        if job.kind != WORKTREE_REAP {
            return Err(HandlerError::fatal(format!(
                "unknown job kind {:?}",
                job.kind
            )));
        }
        match self
            .reap(None, ReapMode::Apply, UnixMillis::now(), &cancel)
            .await
        {
            Ok(entries) => {
                tracing::info!(decisions = entries.len(), "worktree cleanup pass finished");
                Ok(())
            }
            Err(ReapError::Cancelled) => Err(HandlerError::retry("lease lost; cleanup stopped")),
            Err(ReapError::Store(err)) => Err(
                if matches!(
                    err,
                    StoreError::NotFound(_) | StoreError::Corrupt(_) | StoreError::Invalid(_)
                ) {
                    HandlerError::fatal(err.to_string())
                } else {
                    HandlerError::retry(err.to_string())
                },
            ),
        }
    }
}
