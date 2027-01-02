//! Worktree cleanup (OT plan 4ae66d2c): the `worktree_reap` job, which applies each repository's three
//! cleanup policies to the worktrees the daemon made, and the guarded removal behind them.
//!
//! Only `kind = 'worktree' AND managed = 1` checkouts are ever considered: never a primary
//! checkout, never a worktree made by the skill, an editor or by hand. A policy only *picks* a
//! worktree. Whatever picked it, [`Reaper::remove_checkout`] then checks the guards (managed,
//! clean, nothing unsettled using it), and every decision, refusals included, is recorded as a
//! `worktree.removed`, `worktree.refused` or `worktree.wouldRemove` event.
//!
//! Before a removal the worktree's approved `teardown` list runs ([`ot_git::custom_worktree`]),
//! and the guards are checked again after it. A list that is not approved, or that fails, is a
//! refusal.
//!
//! A removed worktree takes with it the chat snapshot refs taken in it and the task refs that
//! kept its plan runs' commits alive for review (`refs/openthrottle/tasks/<task>/<sha>`).
//!
//! Build output is the one thing freed without removing a worktree: see
//! [`Reaper::free_build_output`], which runs in the same pass whatever the three policies say.
//!
//! A worktree a policy picked and only local changes kept is slimmed ([`slim`]): the folders that
//! can be installed or built again go, everything else stays.
//!
//! A loop slot's warm worktree is kept (see [`Reaper::kept_slots`]): the runner takes it over for
//! the next plan, so removing it would throw away the `target/` it exists to keep.
//!
//! Everything external is a typed argv: `git` through [`Git`], the forge through [`Forge`].
//! Nothing is ever forced: `git worktree remove` runs without `--force`, so git itself declines a
//! worktree with changes the status check missed (a locked one, one with submodules).

mod slim;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ot_jobs::{Handler, HandlerError, Job};
use ot_store::domain::{
    Checkout, CheckoutId, CheckoutKind, ProjectWorktreeDefaults, Repository, RepositoryId,
    SettingsScope, TaskId, UnixMillis, WorktreeCommandKind, WorktreeSettings, is_commit_sha,
};
use ot_store::{
    CheckoutUsage, CleanupAction, CleanupPolicy, Store, StoreError, WorktreeCleanupEntry,
};
use tokio_util::sync::CancellationToken;

use crate::forge::{ForgeError, ForgeRegistry, PullRequestState};
use crate::worktree;
use ot_git::custom_worktree::{CommandRunner, RemoveTarget, remove_with_custom, tear_down};
use ot_git::{Git, GitError, delete_branch, is_ancestor, is_dirty};

/// The job kind of a cleanup pass.
pub const WORKTREE_REAP: &str = "worktree_reap";

/// Why a worktree stays while a settled thread's `runOnSettle` action has yet to finish in it.
const SETTLE_SCRIPT_OPEN: &str = "an action that runs when a thread settles has not finished in it";

const DAY_MILLIS: i64 = 24 * 60 * 60 * 1000;
/// A deleted chat still counts as using its worktree for this long, so an undo never finds the
/// folder gone (OT plan 4ae66d2c).
pub(crate) const CHAT_UNDO_MILLIS: i64 = DAY_MILLIS;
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
    /// Where the checkouts new worktrees are cloned from live (the `fast_clone` setting).
    pub worktree_caches: Option<PathBuf>,
}

impl ReaperConfig {
    #[must_use]
    pub fn new(worktree_defaults: WorktreeSettings) -> Self {
        Self {
            worktree_defaults,
            remote: "origin".to_owned(),
            unreferenced_grace: Duration::from_secs(60 * 60),
            worktree_caches: None,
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

    /// Apply the policies to `scope` (one repository, those that follow a project, or every
    /// repository), each with
    /// its effective settings. `now` is the clock the ages are measured against.
    ///
    /// Returns one entry per worktree a policy picked. In [`ReapMode::Apply`] each is recorded as
    /// an event too; in [`ReapMode::Preview`] nothing is written or removed.
    pub async fn reap(
        &self,
        scope: SettingsScope,
        mode: ReapMode,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Vec<WorktreeCleanupEntry>, ReapError> {
        let repositories = match scope {
            SettingsScope::Repository(id) => vec![
                self.store
                    .get_repository(id)
                    .await?
                    .ok_or(StoreError::NotFound("repository"))?,
            ],
            SettingsScope::Project(id) => {
                let following = self.store.repositories_following(id).await?;
                let mut all = self.store.list_repositories(true).await?;
                all.retain(|repository| following.contains(&repository.id));
                all
            }
            SettingsScope::Global => self.store.list_repositories(true).await?,
        };
        let mut entries = Vec::new();
        // A thread's worktrees are one unit: the first one a policy picks decides for all of them,
        // and the rest are skipped, so a thread is reported (or refused) once.
        let mut handled = HashSet::new();
        for repository in &repositories {
            entries.extend(
                self.reap_repository(repository, mode, now, cancel, &mut handled)
                    .await?,
            );
        }
        if scope == SettingsScope::Global && mode == ReapMode::Apply {
            self.remove_unused_caches(&repositories, now, cancel)
                .await?;
        }
        Ok(entries)
    }

    /// Remove the clone caches of repositories that are gone and those no worktree was made from
    /// for [`ot_git::WORKTREE_CACHE_UNUSED`]. Like build output they are always regenerable, so
    /// this has no setting; they are not worktrees, so it is logged and not recorded as a decision.
    async fn remove_unused_caches(
        &self,
        repositories: &[Repository],
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<(), ReapError> {
        let Some(root) = &self.config.worktree_caches else {
            return Ok(());
        };
        let known: HashSet<RepositoryId> = repositories.iter().map(|r| r.id).collect();
        let at = std::time::UNIX_EPOCH + Duration::from_millis(now.0.try_into().unwrap_or(0));
        for (id, _) in ot_git::unused_worktree_caches(root, &known, at) {
            // A worktree being made holds the lock while it uses the cache.
            let _locked = match self.primary(id).await? {
                Some(primary) => Some(ot_git::lock_repository(&primary, cancel).await?),
                None => None,
            };
            let unused = ot_git::unused_worktree_caches(root, &known, at);
            let Some((_, doomed)) = unused.into_iter().find(|(unused, _)| *unused == id) else {
                continue;
            };
            let path = doomed.display().to_string();
            match tokio::task::spawn_blocking(move || ot_platform::files::remove_tree(&doomed))
                .await
            {
                Ok(Ok(())) => tracing::info!(path, "removed an unused worktree clone cache"),
                Ok(Err(err)) => {
                    tracing::warn!(path, %err, "could not remove an unused worktree clone cache");
                }
                Err(err) => return Err(StoreError::Invalid(err.to_string()).into()),
            }
        }
        Ok(())
    }

    async fn reap_repository(
        &self,
        repository: &Repository,
        mode: ReapMode,
        now: UnixMillis,
        cancel: &CancellationToken,
        handled: &mut HashSet<CheckoutId>,
    ) -> Result<Vec<WorktreeCleanupEntry>, ReapError> {
        let settings = self.settings(repository.id).await?;
        let checkouts = self.store.list_checkouts(Some(repository.id)).await?;
        let kept = self.kept_slots(&checkouts, now).await?;
        let mut entries = Vec::new();
        let policies_on = settings.delete_with_deleted
            || settings.delete_merged
            || settings.inactive_days.is_some();
        for checkout in checkouts
            .iter()
            .filter(|c| policies_on && c.kind == CheckoutKind::Worktree && c.managed)
        {
            if cancel.is_cancelled() {
                return Err(ReapError::Cancelled);
            }
            if handled.contains(&checkout.id) || kept.contains(&checkout.id) {
                continue;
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
            let decided = self
                .remove_checkout(checkout.id, pick, mode, now, cancel)
                .await?;
            for entry in decided {
                handled.extend(entry.thread_checkout_ids.iter().copied());
                entries.push(entry);
            }
        }
        // Whatever a policy decided about a worktree (removed, would remove, refused, slimmed)
        // stands for it: its build output is not looked at separately.
        let decided: HashSet<CheckoutId> = entries
            .iter()
            .flat_map(|e| {
                std::iter::once(e.checkout_id).chain(e.thread_checkout_ids.iter().copied())
            })
            .collect();
        for checkout in checkouts
            .iter()
            .filter(|c| c.kind == CheckoutKind::Worktree && c.managed)
        {
            if cancel.is_cancelled() {
                return Err(ReapError::Cancelled);
            }
            if decided.contains(&checkout.id)
                || handled.contains(&checkout.id)
                || kept.contains(&checkout.id)
            {
                continue;
            }
            if let Some(entry) = self
                .free_build_output(repository, &settings, checkout, mode, now, cancel)
                .await?
            {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// Delete the `target/` of a managed worktree whose build output is no longer worth keeping,
    /// leaving the worktree, its files and its branch (review fixes and reruns need them).
    ///
    /// This is not a removal policy and has no setting: build output is always regenerable, so it
    /// runs in every pass, even with the three removal policies off. The rule: the worktree is not
    /// a kept slot (the caller spares those, the next plan reuses their warm `target/`), no
    /// unsettled plan run, live chat or active chat turn uses it, its latest run settled
    /// `COMPLETED`, `git status --porcelain` is clean (the runner's own settings file aside) and
    /// the worktree has a build folder ([`worktree::build_output_dir`]) that is a real directory. A worktree that fails any of these is simply
    /// skipped, with no entry: most worktrees would otherwise be reported on every pass.
    ///
    /// Only the worktree's own `target/` or `target.noindex/` folder is in scope (the second is
    /// the name a repository uses to keep macOS Spotlight out of it). Where cargo builds anywhere
    /// else (`CARGO_TARGET_DIR`, or another `build.target-dir`) nothing is freed. A build folder
    /// that is a symlink is skipped, never followed and never removed.
    ///
    /// In [`ReapMode::Preview`], or with the repository's dry run on, it only reports
    /// ([`CleanupAction::WouldFree`]). Otherwise the guards are checked again under the
    /// repository lock (a loop taking the worktree over holds it), the folder is deleted, and the
    /// decision is recorded as `worktree.freed` with the bytes freed (a capped walk: a figure
    /// that stopped early reads "at least").
    async fn free_build_output(
        &self,
        repository: &Repository,
        settings: &WorktreeSettings,
        checkout: &Checkout,
        mode: ReapMode,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Option<WorktreeCleanupEntry>, ReapError> {
        let folder = PathBuf::from(&checkout.path);
        // Cheapest first: most worktrees have no build folder.
        let Some(target) = worktree::build_output_dir(&folder) else {
            return Ok(None);
        };
        let name = worktree::folder_name(&target);
        if !self
            .build_output_idle(checkout, &folder, now, cancel)
            .await?
        {
            return Ok(None);
        }
        let (bytes, complete) = measure(&target).await;
        let size = describe_size(bytes, complete);
        let entry = |action, reason: String| WorktreeCleanupEntry {
            checkout_id: checkout.id,
            path: checkout.path.clone(),
            branch: checkout.branch.clone(),
            repository_id: checkout.repository_id,
            policy: CleanupPolicy::BuildOutput,
            action,
            reason,
            thread_checkout_ids: Vec::new(),
            freed: Vec::new(),
        };
        let seen = "its latest run completed and nothing uses it";
        let result = if mode == ReapMode::Preview || settings.dry_run {
            entry(
                CleanupAction::WouldFree,
                format!("{seen}; {name}/ holds {size}"),
            )
        } else {
            let primary = self.primary(repository.id).await?;
            let locked = match &primary {
                Some(primary) => Some(ot_git::lock_repository(primary, cancel).await?),
                None => None,
            };
            // Again, now that nothing can take the worktree over.
            let still = is_real_dir(&target)
                && self
                    .build_output_idle(checkout, &folder, now, cancel)
                    .await?;
            if !still {
                return Ok(None);
            }
            let doomed = target.clone();
            let outcome =
                tokio::task::spawn_blocking(move || ot_platform::files::remove_tree(&doomed))
                    .await
                    .map_err(|err| StoreError::Invalid(err.to_string()))?;
            drop(locked);
            match outcome {
                Ok(()) => entry(
                    CleanupAction::Freed,
                    format!("{seen}; deleted {name}/ ({size} freed)"),
                ),
                Err(err) => entry(
                    CleanupAction::Refused,
                    format!("{seen}; could not delete {name}/: {err}"),
                ),
            }
        };
        if mode == ReapMode::Apply {
            self.store.record_worktree_decision(&result, now).await?;
        }
        tracing::info!(
            checkout_id = %result.checkout_id,
            path = %result.path,
            action = ?result.action,
            reason = %result.reason,
            "worktree build output decision"
        );
        Ok(Some(result))
    }

    /// The guards of [`Self::free_build_output`] that can change between looks.
    async fn build_output_idle(
        &self,
        checkout: &Checkout,
        folder: &Path,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<bool, ReapError> {
        let usage = match self
            .store
            .checkout_usage(checkout.id, now.plus_millis(-CHAT_UNDO_MILLIS))
            .await
        {
            Ok(usage) => usage,
            Err(StoreError::NotFound(_)) => return Ok(false),
            Err(err) => return Err(err.into()),
        };
        if usage.in_use() || self.store.settle_script_open(checkout.id).await? {
            return Ok(false);
        }
        match self.store.checkout_slot_state(checkout.id).await {
            Ok(state) if state.latest_completed => {}
            Ok(_) | Err(StoreError::NotFound(_)) => return Ok(false),
            Err(err) => return Err(err.into()),
        }
        Ok(self.dirty(folder, cancel).await?.is_none())
    }

    /// The worktrees a loop slot keeps between plans, which no policy picks: a managed worktree
    /// whose latest run settled `COMPLETED` with a pull request (so its branch was pushed), that
    /// no unsettled run, live chat or chat turn uses, and that is among the repository's
    /// `loops.maxConcurrent` most recently used such worktrees. One more than the slots is not
    /// kept: the runner would never need it, so the policies reap it as they would any other.
    /// No migration or flag: it is read from the runs.
    async fn kept_slots(
        &self,
        checkouts: &[Checkout],
        now: UnixMillis,
    ) -> Result<HashSet<CheckoutId>, ReapError> {
        let slots = ot_store::domain::loop_slots(
            &self
                .store
                .resolve_setting(ot_store::domain::SettingKey::LoopsMaxConcurrent, None)
                .await?
                .value,
        );
        let mut slotted = Vec::new();
        for checkout in checkouts
            .iter()
            .filter(|c| c.kind == CheckoutKind::Worktree && c.managed)
        {
            let usage = match self
                .store
                .checkout_usage(checkout.id, now.plus_millis(-CHAT_UNDO_MILLIS))
                .await
            {
                Ok(usage) => usage,
                Err(StoreError::NotFound(_)) => continue,
                Err(err) => return Err(err.into()),
            };
            if usage.in_use() {
                continue;
            }
            let state = match self.store.checkout_slot_state(checkout.id).await {
                Ok(state) => state,
                Err(StoreError::NotFound(_)) => continue,
                Err(err) => return Err(err.into()),
            };
            if state.latest_completed && state.pr_head_sha.is_some() {
                slotted.push((usage.last_run_at.map_or(0, |at| at.0), checkout.id));
            }
        }
        slotted.sort_by_key(|a| std::cmp::Reverse(a.0));
        Ok(slotted.into_iter().take(slots).map(|(_, id)| id).collect())
    }

    async fn settings(&self, repository_id: RepositoryId) -> Result<WorktreeSettings, StoreError> {
        Ok(self
            .store
            // The file has no cleanup setting, and nothing else is used here.
            .resolve_worktree_settings(
                Some(repository_id),
                ProjectWorktreeDefaults::default(),
                &self.config.worktree_defaults,
            )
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
        if settings.delete_with_deleted
            && usage.plan_runs == 0
            && usage.live_chats == 0
            && usage.command_runs == 0
        {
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
    /// uncommitted changes, one an unsettled plan run uses, one a chat turn is running or
    /// queued in and one a settle script is waiting or running in, whatever the settings say. Otherwise, unless `mode` is a preview or the
    /// repository's dry run is on, it runs the worktree's `teardown` list, checks the guards
    /// again, runs `git worktree remove` (never `--force`) from the primary checkout, then
    /// `git worktree prune`, then deregisters the checkout. The branch is
    /// kept unless "also delete merged branches" is on and the branch is proven merged: `proof`,
    /// or found here when the caller has none.
    ///
    /// A folder already gone is just deregistered and pruned.
    ///
    /// Returns the decision and, when only local changes refused the removal and something could
    /// be freed all the same ([`Self::slim`]), a second entry that says what.
    pub async fn remove_checkout(
        &self,
        id: CheckoutId,
        pick: Pick,
        mode: ReapMode,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Vec<WorktreeCleanupEntry>, ReapError> {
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
        let policy = pick.policy;
        let everyone = self.members(&checkout).await?;
        // Each member goes only when its own repository's policy picks it: the picked worktree
        // does by definition, the others are asked. A thread's other worktrees stay until their
        // own policies agree.
        let mut members = Vec::with_capacity(everyone.len());
        let mut picks = Vec::with_capacity(everyone.len());
        let mut kept_back = Vec::new();
        let mut own = Some(pick);
        for (member, member_repository) in everyone {
            if member.id == checkout.id {
                if let Some(pick) = own.take() {
                    members.push((member, member_repository));
                    picks.push(pick);
                }
                continue;
            }
            match self
                .pick_member(&member_repository, &member, now, cancel)
                .await?
            {
                Some(pick) => {
                    members.push((member, member_repository));
                    picks.push(pick);
                }
                None => kept_back.push(member_repository.name.clone()),
            }
        }
        let reason = {
            let reason = picks
                .iter()
                .zip(&members)
                .find(|(_, (member, _))| member.id == checkout.id)
                .map(|(pick, _)| pick.reason.clone())
                .unwrap_or_default();
            if kept_back.is_empty() {
                reason
            } else {
                format!(
                    "{reason}; kept in {}: its own policy does not pick it",
                    kept_back.join(", ")
                )
            }
        };
        let entry = |action, reason: String| WorktreeCleanupEntry {
            checkout_id: checkout.id,
            path: checkout.path.clone(),
            branch: checkout.branch.clone(),
            repository_id: checkout.repository_id,
            policy,
            action,
            reason,
            thread_checkout_ids: if members.len() > 1 {
                members.iter().map(|(member, _)| member.id).collect()
            } else {
                Vec::new()
            },
            freed: Vec::new(),
        };
        let outcome = self
            .decide(&settings, &members, &picks, mode, now, cancel)
            .await?;
        let mut slimmed = slim::Slimmed::default();
        let mut dry = false;
        let decision = match outcome {
            Outcome::Refused(refusal) => {
                if refusal.local_changes {
                    dry = mode == ReapMode::Preview || self.is_dry(&settings, &members).await?;
                    slimmed = self.slim(&members, dry, now, cancel).await?;
                }
                let mut why = refusal.why;
                for failure in &slimmed.failures {
                    why.push_str("; ");
                    why.push_str(failure);
                }
                entry(CleanupAction::Refused, format!("{reason}; refused: {why}"))
            }
            Outcome::WouldRemove => entry(CleanupAction::WouldRemove, reason.clone()),
            Outcome::Removed(note) => entry(CleanupAction::Removed, format!("{reason}; {note}")),
        };
        let freed = slimmed.entry(&decision, &reason, dry);
        let mut results = vec![decision];
        results.extend(freed);
        for result in &results {
            if mode == ReapMode::Apply {
                self.store.record_worktree_decision(result, now).await?;
            }
            tracing::info!(
                checkout_id = %result.checkout_id,
                path = %result.path,
                policy = result.policy.as_str(),
                action = ?result.action,
                reason = %result.reason,
                "worktree cleanup decision"
            );
        }
        match slimmed.stopped {
            Some(err) => Err(err),
            None => Ok(results),
        }
    }

    /// Whether the dry run of any of `members`' repositories is on; `settings` is one's.
    async fn is_dry(
        &self,
        settings: &WorktreeSettings,
        members: &[(Checkout, Repository)],
    ) -> Result<bool, ReapError> {
        let mut dry = settings.dry_run;
        for (_, repository) in members {
            dry |= self.settings(repository.id).await?.dry_run;
        }
        Ok(dry)
    }

    /// Whether `member`'s own repository's policies pick it, as they would in a pass of its own.
    async fn pick_member(
        &self,
        repository: &Repository,
        member: &Checkout,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Option<Pick>, ReapError> {
        let settings = self.settings(repository.id).await?;
        if !(settings.delete_with_deleted
            || settings.delete_merged
            || settings.inactive_days.is_some())
        {
            return Ok(None);
        }
        let usage = match self
            .store
            .checkout_usage(member.id, now.plus_millis(-CHAT_UNDO_MILLIS))
            .await
        {
            Ok(usage) => usage,
            Err(StoreError::NotFound(_)) => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        self.pick(repository, &settings, member, &usage, now, cancel)
            .await
    }

    /// The worktrees a decision about `checkout` covers, each with its repository: the checkout
    /// alone, or every worktree of its multi-repository chat thread (OT plan a2a61f62, decision
    /// 8), `checkout` among them. They are removed together or not at all.
    async fn members(&self, checkout: &Checkout) -> Result<Vec<(Checkout, Repository)>, ReapError> {
        let found = match self.store.thread_worktrees(checkout.id).await? {
            Some(thread) if thread.checkouts.len() > 1 => thread.checkouts,
            _ => vec![checkout.clone()],
        };
        let mut out = Vec::with_capacity(found.len());
        for member in found {
            let repository = self
                .store
                .get_repository(member.repository_id)
                .await?
                .ok_or(StoreError::NotFound("repository"))?;
            out.push((member, repository));
        }
        Ok(out)
    }

    /// The guards for one worktree, cheapest first: `Ok(Err(why))` is a refusal.
    async fn guard(
        &self,
        checkout: &Checkout,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Result<Guarded, Refusal>, ReapError> {
        match checkout.kind {
            CheckoutKind::Worktree => {}
            CheckoutKind::Primary => {
                return Ok(Err(Refusal::new("a primary checkout is never removed")));
            }
            CheckoutKind::Clone => return Ok(Err(Refusal::new("a clone is never removed"))),
        }
        if !checkout.managed {
            return Ok(Err(Refusal::new("the daemon did not create this worktree")));
        }
        let usage = self
            .store
            .checkout_usage(checkout.id, now.plus_millis(-CHAT_UNDO_MILLIS))
            .await?;
        if usage.open_plan_runs > 0 {
            return Ok(Err(Refusal::new(
                "a plan run that has not settled is using it",
            )));
        }
        if usage.active_turns > 0 {
            return Ok(Err(Refusal::new(
                "a chat turn is running or queued in a chat that uses it",
            )));
        }
        if usage.open_command_runs > 0 {
            return Ok(Err(Refusal::new("an automation command is running in it")));
        }
        if self.store.settle_script_open(checkout.id).await? {
            return Ok(Err(Refusal::new(SETTLE_SCRIPT_OPEN)));
        }
        let folder = PathBuf::from(&checkout.path);
        let folder_exists = folder.is_dir();
        if folder_exists && let Some(why) = self.dirty(&folder, cancel).await? {
            return Ok(Err(why));
        }
        let primary = self.primary(checkout.repository_id).await?;
        if folder_exists && primary.is_none() {
            return Ok(Err(Refusal::new(
                "the repository has no primary checkout to remove it from",
            )));
        }
        Ok(Ok(Guarded {
            folder_exists,
            primary,
        }))
    }

    /// `members` is what the decision covers: each worktree its own repository's policy picked,
    /// and `picks` is that pick, in the same order. `settings` is the first member's.
    async fn decide(
        &self,
        settings: &WorktreeSettings,
        members: &[(Checkout, Repository)],
        picks: &[Pick],
        mode: ReapMode,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Outcome, ReapError> {
        let several = members.len() > 1;
        let named = |why: String, repository: &Repository| {
            if several {
                format!("{}: {why}", repository.name)
            } else {
                why
            }
        };
        let policies: Vec<CleanupPolicy> = picks.iter().map(|pick| pick.policy).collect();
        // Guards for every worktree before any is touched: one refusal keeps the whole thread.
        let mut guarded = match self
            .guard_members(members, &policies, true, now, cancel)
            .await?
        {
            Ok(guarded) => guarded,
            Err(why) => return Ok(Outcome::Refused(why)),
        };
        if mode == ReapMode::Preview || self.is_dry(settings, members).await? {
            return Ok(Outcome::WouldRemove);
        }

        // Every teardown before any removal, so one that fails keeps the whole thread. No
        // repository lock is held: a script may take minutes.
        let mut torn_down = false;
        for ((member, member_repository), found) in members.iter().zip(&guarded) {
            match self.tear_down_member(member, found, cancel).await? {
                Ok(ran) => torn_down |= ran,
                Err(why) => {
                    return Ok(Outcome::Refused(Refusal::new(named(
                        why,
                        member_repository,
                    ))));
                }
            }
        }
        // Anything may have happened while they ran, new commits included: look again, and
        // trust no merge proof from before.
        if torn_down {
            guarded = match self
                .guard_members(members, &policies, false, now, cancel)
                .await?
            {
                Ok(guarded) => guarded,
                // The next pass meets the same changes before any teardown, and slims it then.
                Err(refusal) => return Ok(Outcome::Refused(Refusal::new(refusal.why))),
            };
        }

        // Read before the worktrees go: removing one drops it from its thread.
        let thread_folder = self
            .store
            .thread_of_checkout(members[0].0.id)
            .await?
            .map(|thread| thread.folder);
        let mut notes = Vec::with_capacity(members.len());
        for (((member, member_repository), found), pick) in members.iter().zip(guarded).zip(picks) {
            let member_settings = self.settings(member_repository.id).await?;
            let member_proof = if torn_down { None } else { pick.proof };
            match self
                .remove_member(
                    member_repository,
                    &member_settings,
                    member,
                    &found,
                    member_proof,
                    torn_down.then_some(now),
                    cancel,
                )
                .await?
            {
                Ok(note) => notes.push(if several {
                    format!("{}: {note}", member_repository.name)
                } else {
                    note
                }),
                Err(why) => {
                    return Ok(Outcome::Refused(Refusal::new(named(
                        why,
                        member_repository,
                    ))));
                }
            }
        }
        // Its worktrees are gone; the thread folder goes too when nothing else is in it.
        if let Some(folder) = thread_folder {
            let _ = std::fs::remove_dir(folder);
        }
        Ok(Outcome::Removed(notes.join("; ")))
    }

    /// [`Self::guard`] for every one of `members` and, for a member the merged policy picked,
    /// that its branch is merged, unless the picks `proven` it a moment ago.
    /// `Ok(Err(why))` is a refusal, naming the repository when there are several.
    async fn guard_members(
        &self,
        members: &[(Checkout, Repository)],
        policies: &[CleanupPolicy],
        proven: bool,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Result<Vec<Guarded>, Refusal>, ReapError> {
        let named = |why: String, repository: &Repository| {
            if members.len() > 1 {
                format!("{}: {why}", repository.name)
            } else {
                why
            }
        };
        let mut guarded = Vec::with_capacity(members.len());
        for ((member, member_repository), policy) in members.iter().zip(policies) {
            match self.guard(member, now, cancel).await? {
                Ok(found) => guarded.push(found),
                Err(refusal) => {
                    return Ok(Err(Refusal {
                        why: named(refusal.why, member_repository),
                        ..refusal
                    }));
                }
            }
            if *policy == CleanupPolicy::Merged
                && !proven
                && let Some(branch) = member.branch.as_deref()
                && self
                    .merge_proof(member_repository, member, branch, cancel)
                    .await?
                    .is_none()
            {
                return Ok(Err(Refusal::new(named(
                    format!("{branch} is not merged"),
                    member_repository,
                ))));
            }
        }
        Ok(Ok(guarded))
    }

    /// Run one guarded worktree's approved `teardown` list: `Ok(Ok(true))` when commands ran,
    /// `Ok(Err(why))` when the worktree must be kept.
    async fn tear_down_member(
        &self,
        checkout: &Checkout,
        guarded: &Guarded,
        cancel: &CancellationToken,
    ) -> Result<Result<bool, String>, ReapError> {
        let Some(primary) = &guarded.primary else {
            return Ok(Ok(false));
        };
        let approved = self
            .store
            .worktree_command_approved_hash(
                checkout.repository_id,
                WorktreeCommandKind::WorktreeTeardown,
            )
            .await?;
        let runner = CommandRunner::new(ot_agents::search_path::host_env());
        let target = RemoveTarget {
            primary,
            path: &checkout.path,
            branch: checkout.branch.as_deref().unwrap_or_default(),
            force: false,
        };
        match tear_down(&runner, target, approved.as_deref(), cancel).await {
            Ok(ran) => Ok(Ok(ran)),
            Err(GitError::Cancelled) => Err(ReapError::Cancelled),
            Err(err) => Ok(Err(err.to_string())),
        }
    }

    /// Remove one guarded worktree: `git worktree remove` (never forced), prune, deregister, and
    /// the branch when the settings and a merge proof allow. With `recheck` (a teardown ran) the
    /// guards are checked once more under the repository lock. `Ok(Err(why))` is a refusal.
    #[allow(clippy::too_many_arguments)]
    async fn remove_member(
        &self,
        repository: &Repository,
        settings: &WorktreeSettings,
        checkout: &Checkout,
        guarded: &Guarded,
        proof: Option<MergeProof>,
        recheck: Option<UnixMillis>,
        cancel: &CancellationToken,
    ) -> Result<Result<String, String>, ReapError> {
        let Guarded {
            folder_exists,
            primary,
        } = guarded;
        // The branch is judged before the worktree goes, while everything is still in place.
        let branch_proof = match (settings.delete_merged_branches, proof, &checkout.branch) {
            (false, _, _) | (true, _, None) => None,
            (true, Some(proof), Some(_)) => Some(proof),
            (true, None, Some(branch)) => {
                self.merge_proof(repository, checkout, branch, cancel)
                    .await?
            }
        };

        // Removing and pruning change the primary checkout's worktree list, which a loop
        // starting in the same repository may be adding to: take turns (plan 01a25266).
        let locked = match primary {
            Some(primary) => Some(ot_git::lock_repository(primary, cancel).await?),
            None => None,
        };
        if let Some(now) = recheck
            && let Err(refusal) = self.guard(checkout, now, cancel).await?
        {
            return Ok(Err(refusal.why));
        }
        // A thread may have settled since the guards looked. Its script starts under this lock too,
        // so it either shows here or finds the worktree gone.
        if self.store.settle_script_open(checkout.id).await? {
            return Ok(Err(SETTLE_SCRIPT_OPEN.to_owned()));
        }
        if *folder_exists && let Some(primary) = primary {
            match worktree::remove_own_files(&self.git, Path::new(&checkout.path), cancel).await {
                Ok(()) => {}
                Err(GitError::Cancelled) => return Err(ReapError::Cancelled),
                Err(err) => return Ok(Err(err.to_string())),
            }
            // The repository's own approved `remove` command runs in place of git when it has
            // one (OT plan a2a61f62, decision 15); one that fails keeps the worktree.
            let remove_hash = self
                .store
                .worktree_command_approved_hash(repository.id, WorktreeCommandKind::Remove)
                .await?;
            let runner = CommandRunner::new(ot_agents::search_path::host_env());
            let target = RemoveTarget {
                primary,
                path: &checkout.path,
                branch: checkout.branch.as_deref().unwrap_or_default(),
                force: false,
            };
            if let Err(err) =
                remove_with_custom(&self.git, &runner, target, remove_hash.as_deref(), cancel).await
            {
                if matches!(err, GitError::Cancelled) {
                    return Err(ReapError::Cancelled);
                }
                return Ok(Err(err.to_string()));
            }
        }
        if let Some(primary) = primary
            && let Err(why) = self
                .git_checked(primary, &["worktree", "prune"], cancel)
                .await?
        {
            tracing::warn!(path = %checkout.path, %why, "git worktree prune failed");
        }
        drop(locked);
        // Deregistering unlinks the checkout's runs, so their commits are read first.
        let task_commits = self.store.task_commits_of_checkout(checkout.id).await?;
        match self.store.deregister_checkout(&checkout.path).await {
            Ok(_) | Err(StoreError::NotFound(_)) => {}
            Err(StoreError::Invalid(why)) => {
                return Ok(Err(format!(
                    "removed the folder but could not deregister it: {why}"
                )));
            }
            Err(err) => return Err(err.into()),
        }

        // The chat snapshots taken in this worktree go with it (OT plan a2a61f62, decision 16):
        // their refs live in the primary checkout's repository. Best effort.
        self.discard_snapshots(checkout, primary.as_deref(), cancel)
            .await;
        // So do the refs that kept its plans' task commits alive for review. Best effort.
        if let Some(primary) = primary {
            self.discard_task_refs(checkout, primary, &task_commits, cancel)
                .await;
        }

        Ok(Ok(match (&checkout.branch, branch_proof, primary) {
            (Some(branch), Some(proof), Some(primary))
                if repository.default_branch.as_deref() != Some(branch.as_str()) =>
            {
                self.delete_branch(primary, branch, proof, cancel).await?
            }
            (Some(branch), _, _) => format!("branch {branch} kept"),
            (None, _, _) => "removed".to_owned(),
        }))
    }

    /// Take the snapshot rows of a removed worktree (and of submodules inside it) out of the
    /// store and delete the refs of the worktree's own from `primary`.
    async fn discard_snapshots(
        &self,
        checkout: &Checkout,
        primary: Option<&Path>,
        cancel: &CancellationToken,
    ) {
        let rows = match self.store.take_snapshots_under(&checkout.path).await {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, path = %checkout.path, "could not remove a worktree's snapshot rows");
                return;
            }
        };
        let refs: Vec<String> = rows
            .iter()
            .filter(|row| row.path == checkout.path)
            .flat_map(ot_store::TurnSnapshot::refs)
            .collect();
        if let Some(primary) = primary
            && !refs.is_empty()
            && let Err(err) = ot_git::delete_refs(&self.git, primary, &refs, cancel).await
        {
            tracing::warn!(%err, path = %checkout.path, "could not delete a worktree's snapshot refs");
        }
    }

    /// Delete the task refs ([`worktree::task_ref`]) of the commits the removed worktree's runs
    /// made, and any whose task is gone: a deleted plan takes its commit rows with it, so its
    /// refs are found by their task instead.
    async fn discard_task_refs(
        &self,
        checkout: &Checkout,
        primary: &Path,
        task_commits: &[(TaskId, String)],
        cancel: &CancellationToken,
    ) {
        let mut refs: Vec<String> = task_commits
            .iter()
            .map(|(task_id, sha)| worktree::task_ref(*task_id, sha))
            .collect();
        match ot_git::list_refs(&self.git, primary, worktree::TASK_REFS, cancel).await {
            Ok(found) => {
                let mut gone: HashMap<String, bool> = HashMap::new();
                for name in found {
                    let Some(task) = name
                        .strip_prefix(worktree::TASK_REFS)
                        .and_then(|rest| rest.split('/').next())
                    else {
                        continue;
                    };
                    let is_gone = match gone.get(task) {
                        Some(known) => *known,
                        None => {
                            let is_gone = match task.parse::<TaskId>() {
                                Ok(id) => matches!(self.store.get_task(id).await, Ok(None)),
                                Err(_) => false,
                            };
                            gone.insert(task.to_owned(), is_gone);
                            is_gone
                        }
                    };
                    if is_gone && !refs.contains(&name) {
                        refs.push(name);
                    }
                }
            }
            Err(err) => {
                tracing::warn!(%err, path = %checkout.path, "could not list the task refs");
            }
        }
        if !refs.is_empty()
            && let Err(err) = ot_git::delete_refs(&self.git, primary, &refs, cancel).await
        {
            tracing::warn!(%err, path = %checkout.path, "could not delete a worktree's task refs");
        }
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
        match delete_branch(
            &self.git,
            primary,
            branch,
            proof == MergeProof::PullRequest,
            cancel,
        )
        .await
        {
            Ok(()) => Ok(format!("branch {branch} deleted")),
            Err(GitError::Cancelled) => Err(ReapError::Cancelled),
            Err(why) => Ok(format!("branch {branch} kept ({why})")),
        }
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
    ) -> Result<Option<Refusal>, ReapError> {
        let ignored = worktree::managed_ignored(&self.git, folder, cancel).await;
        let ignored = match ignored {
            Ok(ignored) => ignored,
            Err(GitError::Cancelled) => return Err(ReapError::Cancelled),
            Err(err) => {
                return Ok(Some(Refusal::new(format!(
                    "could not read its git status: {err}"
                ))));
            }
        };
        let exclude = ignored.excludes();
        match is_dirty(&self.git, folder, &exclude, cancel).await {
            Ok(false) => Ok(None),
            Ok(true) => Ok(Some(Refusal {
                why: "it has uncommitted changes".to_owned(),
                local_changes: true,
            })),
            Err(GitError::Cancelled) => Err(ReapError::Cancelled),
            Err(err) => Ok(Some(Refusal::new(format!(
                "could not read its git status: {err}"
            )))),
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
                            && is_ancestor(&self.git, &dir, &tip, &pr.head_ref_oid, cancel)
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
        if !is_ancestor(&self.git, &dir, &tip, &upstream, cancel).await? {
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

/// Whether `path` is a directory itself, not a symlink to one.
fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// How many directory entries a size walk reads before it gives up, and how long it may take.
const MEASURE_MAX_ENTRIES: u64 = 300_000;
const MEASURE_MAX_TIME: Duration = Duration::from_secs(3);

/// The size of the files under `dir` and whether the walk finished: it stops at
/// [`MEASURE_MAX_ENTRIES`] entries or [`MEASURE_MAX_TIME`], never follows a symlink, and runs off
/// the async threads.
async fn measure(dir: &Path) -> (u64, bool) {
    let dir = dir.to_owned();
    tokio::task::spawn_blocking(move || {
        let started = Instant::now();
        let (mut bytes, mut seen) = (0_u64, 0_u64);
        let mut stack = vec![dir];
        while let Some(next) = stack.pop() {
            let Ok(read) = std::fs::read_dir(&next) else {
                continue;
            };
            for item in read.flatten() {
                seen += 1;
                if seen > MEASURE_MAX_ENTRIES || started.elapsed() > MEASURE_MAX_TIME {
                    return (bytes, false);
                }
                let Ok(meta) = item.metadata() else { continue };
                if meta.is_dir() {
                    stack.push(item.path());
                } else {
                    bytes += meta.len();
                }
            }
        }
        (bytes, true)
    })
    .await
    .unwrap_or((0, false))
}

/// Counted in 1024s, as the app's own sizes are. "28.1 GB", or "at least 4.0 GB" when the walk stopped early.
fn describe_size(bytes: u64, complete: bool) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    #[allow(clippy::cast_precision_loss)]
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let text = if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    };
    if complete {
        text
    } else {
        format!("at least {text}")
    }
}

/// What the guards found about a worktree they let through.
struct Guarded {
    folder_exists: bool,
    primary: Option<PathBuf>,
}

/// Why a worktree is kept.
struct Refusal {
    why: String,
    /// It has uncommitted changes, and no guard before that one objected.
    local_changes: bool,
}

impl Refusal {
    fn new(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            local_changes: false,
        }
    }
}

/// What the guards and git decided.
enum Outcome {
    Refused(Refusal),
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
            .reap(
                SettingsScope::Global,
                ReapMode::Apply,
                UnixMillis::now(),
                &cancel,
            )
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
