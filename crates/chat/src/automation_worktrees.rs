//! The per-run worktrees automation runs leave behind (plan 9be2c046, D5 and its follow-ups):
//! listing them with what git says about each, measuring them, removing them, pruning their
//! branches, and the automatic cleanup that runs after an automation's run settles.
//!
//! **The one rule.** A worktree with uncommitted or unpushed work is never removed unless the
//! caller says `force`, which the API only passes for a worktree the user confirmed by name. The
//! automatic cleanup and "remove clean" never force. Even then a worktree a run is working in
//! is left alone.
//!
//! **Teardown.** Before a removal the worktree's approved `teardown` list runs, forced or not, and
//! the rule above is checked again after it. A list that is not approved, or that fails, keeps the
//! worktree.
//!
//! **Branches.** A removed worktree's `automation/...` branch (`schedule/...` before plan
//! 73054dd5) is deleted only when it is an ancestor of its base (merged, or nothing was ever
//! committed beyond it) and no remote-tracking copy holds anything the base lacks. The head of the
//! pull request a run checked out counts as a base of its branch. A branch with commits that are not
//! merged stays, pushed or not.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ot_api::{
    AutomationWorktree, AutomationWorktreeSize, AutomationWorktreeState, KeptWorktree,
    PrunedBranch, RemovedAutomationWorktree, WorktreeRemoval,
};
use ot_automation::{WORKTREE_BRANCH_PREFIXES, is_worktree_branch};
use ot_git::custom_worktree::{CommandRunner, RemoveTarget, remove_with_custom, tear_down};
use ot_git::{
    Git, GitError, branch_of, delete_branch, has_unpushed, is_ancestor, is_dirty,
    remote_tracking_copies, resolves,
};
use ot_store::domain::{
    Automation, AutomationId, AutomationRun, Checkout, CheckoutId, CheckoutKind, Repository,
    UnixMillis, Workspace, WorktreeCommandKind,
};
use ot_store::{Store, StoreError};
use tokio_util::sync::CancellationToken;

use crate::worktrees::{PULL_REFS, WorktreeError, primary_checkout};

/// The remote a base is read from.
const REMOTE: &str = "origin";
/// Most entries a size walk visits before it reports what it has so far.
pub const SIZE_WALK_ENTRIES: usize = 200_000;
/// The longest all the size walks of one call run together, however many folders there are. Well
/// under the 60 s a client waits for an answer.
pub const SIZE_WALK_TIME: Duration = Duration::from_secs(10);
/// Folders walked at once.
const SIZE_WALKS_AT_ONCE: usize = 3;
/// Worktrees inspected at once while listing.
const INSPECT_PARALLEL: usize = 8;
const DAY_MILLIS: i64 = 24 * 60 * 60 * 1000;
/// Why a worktree stays while a settled thread's `runOnSettle` action has yet to finish in it.
const SETTLE_SCRIPT_OPEN: &str = "has an action that runs when a thread settles to finish";

/// What git said about one worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inspection {
    pub state: AutomationWorktreeState,
    pub dirty: bool,
    pub unpushed: bool,
}

/// Ask git about a worktree: is the folder there, still on its run's branch, free of uncommitted
/// changes and of commits no remote-tracking ref has.
pub async fn inspect(git: &Git, checkout: &Checkout, cancel: &CancellationToken) -> Inspection {
    let path = Path::new(&checkout.path);
    if !path.is_dir() {
        return Inspection {
            state: AutomationWorktreeState::Missing,
            dirty: false,
            unpushed: false,
        };
    }
    let unknown = Inspection {
        state: AutomationWorktreeState::Unknown,
        dirty: true,
        unpushed: false,
    };
    let Some(on) = branch_of(git, path, cancel).await else {
        return unknown;
    };
    let (Ok(dirty), Ok(unpushed)) = (
        is_dirty(git, path, &[], cancel).await,
        has_unpushed(git, path, cancel).await,
    ) else {
        return unknown;
    };
    let state = if checkout.branch.as_deref() != Some(on.as_str()) {
        AutomationWorktreeState::Moved
    } else if dirty {
        AutomationWorktreeState::Dirty
    } else if unpushed {
        AutomationWorktreeState::Unpushed
    } else {
        AutomationWorktreeState::Clean
    };
    Inspection {
        state,
        dirty,
        unpushed,
    }
}

/// Why a worktree needs the user's say-so, in a sentence.
fn needs_confirm_reason(inspection: Inspection) -> String {
    match inspection.state {
        AutomationWorktreeState::Moved => "is on a different branch than its run's".to_owned(),
        AutomationWorktreeState::Unknown => "could not be checked with git".to_owned(),
        _ => match (inspection.dirty, inspection.unpushed) {
            (true, true) => "has uncommitted changes and unpushed commits".to_owned(),
            (true, false) => "has uncommitted changes".to_owned(),
            _ => "has commits that are not pushed".to_owned(),
        },
    }
}

/// The worktrees removed with `checkout`: every worktree of its multi-repository thread (OT plan
/// a2a61f62, decision 8), or just itself.
async fn thread_of(store: &Store, checkout: &Checkout) -> Result<Vec<Checkout>, StoreError> {
    Ok(match store.thread_worktrees(checkout.id).await? {
        Some(thread) if thread.checkouts.len() > 1 => thread.checkouts,
        _ => command_worktrees(store, checkout).await?,
    })
}

/// The worktrees made for one command run. It has no chat to list them, so they are told by how
/// they are made: on one branch, in a folder of their own named after it. `checkout` comes first.
async fn command_worktrees(
    store: &Store,
    checkout: &Checkout,
) -> Result<Vec<Checkout>, StoreError> {
    let mut members = vec![checkout.clone()];
    let folder = Path::new(&checkout.path).parent();
    let own_folder = checkout.branch.as_deref().is_some_and(|branch| {
        folder
            .and_then(Path::file_name)
            .is_some_and(|name| name == ot_git::slug(branch, 80).as_str())
    });
    if is_per_run(checkout) && own_folder {
        members.extend(store.list_checkouts(None).await?.into_iter().filter(|c| {
            c.id != checkout.id
                && c.kind == CheckoutKind::Worktree
                && c.branch == checkout.branch
                && Path::new(&c.path).parent() == folder
        }));
    }
    Ok(members)
}

/// The inspection that needs more care: a thread is as dirty as its dirtiest worktree.
fn worse(a: Inspection, b: Inspection) -> Inspection {
    let state = match (a.state.needs_confirm(), b.state.needs_confirm()) {
        (true, _) => a.state,
        (false, true) => b.state,
        (false, false) if a.state == AutomationWorktreeState::Missing => b.state,
        (false, false) => a.state,
    };
    Inspection {
        state,
        dirty: a.dirty || b.dirty,
        unpushed: a.unpushed || b.unpushed,
    }
}

/// A per-run worktree: one the daemon made on an `automation/` (or older `schedule/`) branch.
fn is_per_run(checkout: &Checkout) -> bool {
    checkout.kind == CheckoutKind::Worktree
        && checkout.branch.as_deref().is_some_and(is_worktree_branch)
}

/// Every registered per-run worktree with the newest run that worked in it, newest first;
/// `automation` narrows to one automation's.
async fn per_run_worktrees(
    store: &Store,
    automation: Option<AutomationId>,
) -> Result<Vec<(Checkout, AutomationRun)>, StoreError> {
    Ok(store
        .automation_run_checkouts()
        .await?
        .into_iter()
        .filter(|(checkout, run)| {
            is_per_run(checkout) && automation.is_none_or(|id| run.automation_id == id)
        })
        .collect())
}

fn run_time(run: &AutomationRun) -> UnixMillis {
    run.started_at.unwrap_or(run.created_at)
}

/// The automation-run worktrees, each inspected with git (a few at a time). No sizes.
pub async fn list(
    store: &Store,
    git: &Git,
    automation: Option<AutomationId>,
) -> Result<Vec<AutomationWorktree>, StoreError> {
    let found = per_run_worktrees(store, automation).await?;
    let mut out = Vec::with_capacity(found.len());
    for chunk in found.chunks(INSPECT_PARALLEL) {
        let mut tasks = tokio::task::JoinSet::new();
        for (index, (checkout, _)) in chunk.iter().enumerate() {
            let (git, checkout) = (git.clone(), checkout.clone());
            tasks.spawn(async move {
                (
                    index,
                    inspect(&git, &checkout, &CancellationToken::new()).await,
                )
            });
        }
        let mut inspections = vec![None; chunk.len()];
        while let Some(done) = tasks.join_next().await {
            if let Ok((index, inspection)) = done {
                inspections[index] = Some(inspection);
            }
        }
        for ((checkout, run), inspection) in chunk.iter().zip(inspections) {
            let inspection = inspection.unwrap_or(Inspection {
                state: AutomationWorktreeState::Unknown,
                dirty: true,
                unpushed: false,
            });
            // A thread of several repositories is one entry that covers every worktree.
            let members = thread_of(store, checkout).await?;
            let mut inspection = inspection;
            let mut in_use = !store
                .open_runs_on_checkout(checkout.id, None)
                .await?
                .is_empty()
                || checkout.busy;
            let mut thread_checkout_ids = Vec::new();
            if members.len() > 1 {
                for member in members.iter().filter(|m| m.id != checkout.id) {
                    inspection = worse(
                        inspection,
                        inspect(git, member, &CancellationToken::new()).await,
                    );
                    in_use |= !store
                        .open_runs_on_checkout(member.id, None)
                        .await?
                        .is_empty()
                        || member.busy;
                }
                thread_checkout_ids = members.iter().map(|m| m.id).collect();
            }
            let repository = store.get_repository(checkout.repository_id).await?;
            let automation_name = store
                .get_automation(run.automation_id)
                .await?
                .map(|automation| automation.draft.name);
            out.push(AutomationWorktree {
                checkout_id: checkout.id,
                path: checkout.path.clone(),
                branch: checkout.branch.clone(),
                repository_id: checkout.repository_id,
                repository_name: repository.map_or_else(String::new, |r| r.name),
                automation_id: run.automation_id,
                automation_name,
                run_id: run.id,
                run_status: run.status,
                run_at: run_time(run),
                chat_id: run.chat_id,
                state: inspection.state,
                dirty: inspection.dirty,
                unpushed: inspection.unpushed,
                in_use,
                thread_checkout_ids,
            });
        }
    }
    Ok(out)
}

/// The bytes under `path` and whether the walk stopped at `max_entries` or at `until` first.
/// Symlinks are counted, never followed.
#[must_use]
pub fn walk_size(path: &Path, max_entries: usize, until: Instant) -> (u64, bool) {
    let mut bytes = 0_u64;
    let mut seen = 0_usize;
    let mut pending: Vec<PathBuf> = vec![path.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > max_entries || Instant::now() >= until {
                return (bytes, true);
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                pending.push(entry.path());
            } else if let Ok(meta) = entry.metadata() {
                bytes = bytes.saturating_add(meta.len());
            }
        }
    }
    (bytes, false)
}

/// [`walk_size`] of each of `paths`, a few at a time and all of them over by `until`; `None` for a
/// folder that is gone. It blocks.
#[must_use]
pub fn walk_sizes(
    paths: &[PathBuf],
    max_entries: usize,
    until: Instant,
) -> Vec<Option<(u64, bool)>> {
    let next = AtomicUsize::new(0);
    let walk = || {
        let mut walked = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(path) = paths.get(index) else {
                return walked;
            };
            let size = path.is_dir().then(|| walk_size(path, max_entries, until));
            walked.push((index, size));
        }
    };
    // What a walker that panicked had is unknown, never an exact size.
    let mut sizes = vec![Some((0, true)); paths.len()];
    std::thread::scope(|scope| {
        let walkers: Vec<_> = (0..SIZE_WALKS_AT_ONCE.min(paths.len()))
            .map(|_| scope.spawn(walk))
            .collect();
        for (index, size) in walkers.into_iter().filter_map(|w| w.join().ok()).flatten() {
            sizes[index] = size;
        }
    });
    sizes
}

/// The folders of the worktrees [`list`] reports, without asking git about any.
pub async fn folders(store: &Store) -> Result<Vec<PathBuf>, StoreError> {
    Ok(per_run_worktrees(store, None)
        .await?
        .into_iter()
        .map(|(checkout, _)| PathBuf::from(checkout.path))
        .collect())
}

/// The sizes of some worktrees, walked on the blocking pool within [`SIZE_WALK_TIME`] in all. An
/// id that is not a registered worktree is left out.
pub async fn sizes(
    store: &Store,
    ids: &[CheckoutId],
) -> Result<Vec<AutomationWorktreeSize>, StoreError> {
    let mut found = Vec::new();
    for id in ids {
        if let Some(checkout) = store.get_checkout(*id).await?.filter(is_per_run) {
            found.push((*id, PathBuf::from(checkout.path)));
        }
    }
    let (ids, paths): (Vec<_>, Vec<_>) = found.into_iter().unzip();
    let until = Instant::now() + SIZE_WALK_TIME;
    let walked = tokio::task::spawn_blocking(move || walk_sizes(&paths, SIZE_WALK_ENTRIES, until))
        .await
        .map_err(|err| StoreError::Invalid(err.to_string()))?;
    Ok(ids
        .into_iter()
        .zip(walked)
        .map(|(checkout_id, size)| AutomationWorktreeSize {
            checkout_id,
            bytes: size.map(|(bytes, _)| bytes),
            capped: size.is_some_and(|(_, capped)| capped),
        })
        .collect())
}

/// The refs a branch's merge is judged against: the automation's base branch, the repository's
/// default branch and its checked-out one, each as `origin/<name>` or the local branch, whichever
/// exists.
async fn base_refs(
    git: &Git,
    primary: &Path,
    repository: &Repository,
    bases: &[Option<String>],
    cancel: &CancellationToken,
) -> Vec<String> {
    let mut names: Vec<String> = bases.iter().flatten().cloned().collect();
    if let Some(default) = repository.default_branch.as_deref() {
        names.push(default.trim().to_owned());
    }
    if let Some(head) = branch_of(git, primary, cancel).await {
        names.push(head);
    }
    let mut refs: Vec<String> = Vec::new();
    for name in names {
        if name.is_empty() || name.starts_with('-') {
            continue;
        }
        for candidate in [format!("{REMOTE}/{name}"), name] {
            if resolves(git, primary, &candidate, cancel).await {
                if !refs.contains(&candidate) {
                    refs.push(candidate);
                }
                break;
            }
        }
    }
    refs
}

/// Whether `commit` is contained in any of `bases`.
async fn merged_into(
    git: &Git,
    primary: &Path,
    commit: &str,
    bases: &[String],
    cancel: &CancellationToken,
) -> bool {
    for base in bases {
        if is_ancestor(git, primary, commit, base, cancel)
            .await
            .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

/// What to do with an `automation/...` or `schedule/...` branch once nothing has it checked out.
#[derive(Debug, PartialEq, Eq)]
enum BranchVerdict {
    /// It is gone already.
    Absent,
    Delete,
    Keep(String),
}

/// The pull request's head that the branch `local` was made from, which git keeps as its upstream.
async fn pull_request_start(
    git: &Git,
    primary: &Path,
    local: &str,
    cancel: &CancellationToken,
) -> Result<Option<String>, GitError> {
    let args = ["for-each-ref", "--format=%(upstream)", local];
    let upstream = git.run(primary, &args, cancel).await?.trim().to_owned();
    Ok(
        (upstream.starts_with(PULL_REFS) && resolves(git, primary, &upstream, cancel).await)
            .then_some(upstream),
    )
}

async fn branch_verdict(
    git: &Git,
    primary: &Path,
    branch: &str,
    bases: &[String],
    cancel: &CancellationToken,
) -> Result<BranchVerdict, GitError> {
    let local = format!("refs/heads/{branch}");
    if !resolves(git, primary, &local, cancel).await {
        return Ok(BranchVerdict::Absent);
    }
    // One that began at a pull request's head has nothing of its own until something is committed on it.
    let mut bases = bases.to_vec();
    bases.extend(pull_request_start(git, primary, &local, cancel).await?);
    let bases = bases.as_slice();
    if bases.is_empty() {
        return Ok(BranchVerdict::Keep(
            "its base branch cannot be found".to_owned(),
        ));
    }
    if !merged_into(git, primary, &local, bases, cancel).await {
        let pushed = remote_tracking_copies(git, primary, branch, cancel).await?;
        return Ok(BranchVerdict::Keep(if pushed.is_empty() {
            "it has commits that were never pushed or merged".to_owned()
        } else {
            "it has pushed commits that are not merged".to_owned()
        }));
    }
    // The local tip is merged; a remote copy may still hold more.
    for copy in remote_tracking_copies(git, primary, branch, cancel).await? {
        if !merged_into(git, primary, &copy, bases, cancel).await {
            return Ok(BranchVerdict::Keep(
                "its pushed copy has commits that are not merged".to_owned(),
            ));
        }
    }
    Ok(BranchVerdict::Delete)
}

/// The bases to judge one automation's branches against.
async fn bases_for(
    store: &Store,
    git: &Git,
    primary: &Path,
    repository: &Repository,
    automation: Option<AutomationId>,
    cancel: &CancellationToken,
) -> Result<Vec<String>, StoreError> {
    let mut named: Vec<Option<String>> = Vec::new();
    match automation {
        Some(id) => {
            if let Some(automation) = store.get_automation(id).await? {
                named.push(automation_base(&automation));
            }
        }
        None => {
            for automation in store.list_automations().await? {
                if automation.draft.workspace.repository_id() == repository.id {
                    named.push(automation_base(&automation));
                }
            }
        }
    }
    Ok(base_refs(git, primary, repository, &named, cancel).await)
}

fn automation_base(automation: &Automation) -> Option<String> {
    match &automation.draft.workspace {
        Workspace::NewWorktree { base_branch, .. } => base_branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .map(str::to_owned),
        Workspace::Checkout { .. } => None,
    }
}

/// What removing one worktree came to.
enum Outcome {
    Removed(RemovedAutomationWorktree),
    Kept(String),
}

/// Remove one per-run worktree, and with it the rest of its thread when it has one (OT plan
/// a2a61f62, decision 8): all of them go or none. Without `force` one that needs a confirm keeps
/// the whole thread, reported once. A worktree a run is using is always kept.
async fn remove_one(
    store: &Store,
    git: &Git,
    checkout: &Checkout,
    automation: Option<AutomationId>,
    force: bool,
    cancel: &CancellationToken,
) -> Result<Vec<Outcome>, WorktreeError> {
    let members = thread_of(store, checkout).await?;
    let several = members.len() > 1;
    let mut inspections = match guard_all(store, git, &members, force, cancel).await? {
        Ok(inspections) => inspections,
        Err(reason) => return Ok(vec![Outcome::Kept(reason)]),
    };
    // Every teardown before any removal, so one that fails keeps the whole thread.
    let mut torn_down = false;
    for member in &members {
        match tear_down_one(store, member, cancel).await? {
            Ok(ran) => torn_down |= ran,
            Err(reason) => {
                let reason = name_member(store, member, several, reason).await?;
                return Ok(vec![Outcome::Kept(reason)]);
            }
        }
    }
    // A script may take minutes: look again.
    if torn_down {
        inspections = match guard_all(store, git, &members, force, cancel).await? {
            Ok(inspections) => inspections,
            Err(reason) => return Ok(vec![Outcome::Kept(reason)]),
        };
    }
    let mut out = Vec::with_capacity(members.len());
    for (member, inspection) in members.iter().zip(inspections) {
        out.push(perform(store, git, member, automation, inspection, cancel).await?);
    }
    if several {
        // The folder goes when nothing else is in it.
        if let Some(thread) = store.thread_of_checkout(checkout.id).await? {
            let _ = std::fs::remove_dir(&thread.folder);
        } else if let Some(folder) = Path::new(&checkout.path).parent() {
            let _ = std::fs::remove_dir(folder);
        }
    }
    Ok(out)
}

/// A reason about one worktree of a thread names its repository.
async fn name_member(
    store: &Store,
    member: &Checkout,
    several: bool,
    reason: String,
) -> Result<String, StoreError> {
    if !several {
        return Ok(reason);
    }
    let name = store
        .get_repository(member.repository_id)
        .await?
        .map_or_else(String::new, |r| r.name);
    Ok(format!("{name}: {reason}"))
}

/// [`guard`] for every worktree that would go together: `Err(reason)` keeps them all.
async fn guard_all(
    store: &Store,
    git: &Git,
    members: &[Checkout],
    force: bool,
    cancel: &CancellationToken,
) -> Result<Result<Vec<Inspection>, String>, WorktreeError> {
    let mut inspections = Vec::with_capacity(members.len());
    for member in members {
        match guard(store, git, member, force, cancel).await? {
            Ok(inspection) => inspections.push(inspection),
            Err(reason) => {
                let reason = name_member(store, member, members.len() > 1, reason).await?;
                return Ok(Err(reason));
            }
        }
    }
    Ok(Ok(inspections))
}

/// Run one worktree's approved `teardown` list: `Ok(true)` when commands ran, `Err(reason)` keeps
/// the worktree.
async fn tear_down_one(
    store: &Store,
    checkout: &Checkout,
    cancel: &CancellationToken,
) -> Result<Result<bool, String>, WorktreeError> {
    // A missing folder has nothing to tear down, with or without a primary checkout.
    if !Path::new(&checkout.path).is_dir() {
        return Ok(Ok(false));
    }
    let primary = primary_checkout(store, checkout.repository_id)
        .await?
        .map(|c| PathBuf::from(c.path))
        .ok_or_else(|| WorktreeError::Failed("the repository has no primary checkout".into()))?;
    let approved = store
        .worktree_command_approved_hash(
            checkout.repository_id,
            WorktreeCommandKind::WorktreeTeardown,
        )
        .await?;
    let runner = CommandRunner::new(ot_agents::search_path::host_env());
    let target = RemoveTarget {
        primary: &primary,
        path: &checkout.path,
        branch: checkout.branch.as_deref().unwrap_or_default(),
        force: false,
    };
    match tear_down(&runner, target, approved.as_deref(), cancel).await {
        Ok(ran) => Ok(Ok(ran)),
        Err(GitError::Cancelled) => Err(WorktreeError::Cancelled),
        Err(err) => Ok(Err(err.to_string())),
    }
}

/// Whether one worktree may go: `Err(reason)` keeps it.
async fn guard(
    store: &Store,
    git: &Git,
    checkout: &Checkout,
    force: bool,
    cancel: &CancellationToken,
) -> Result<Result<Inspection, String>, WorktreeError> {
    if checkout.branch.is_none() {
        return Ok(Err("has no branch".to_owned()));
    }
    if checkout.busy
        || !store
            .open_runs_on_checkout(checkout.id, None)
            .await?
            .is_empty()
    {
        return Ok(Err("a run is working in it".to_owned()));
    }
    if store.settle_script_open(checkout.id).await? {
        return Ok(Err(SETTLE_SCRIPT_OPEN.to_owned()));
    }
    let inspection = inspect(git, checkout, cancel).await;
    if inspection.state.needs_confirm() && !force {
        return Ok(Err(needs_confirm_reason(inspection)));
    }
    Ok(Ok(inspection))
}

/// Remove one worktree that [`guard`] let through, then judge its branch.
async fn perform(
    store: &Store,
    git: &Git,
    checkout: &Checkout,
    automation: Option<AutomationId>,
    inspection: Inspection,
    cancel: &CancellationToken,
) -> Result<Outcome, WorktreeError> {
    let Some(branch) = checkout.branch.clone() else {
        return Ok(Outcome::Kept("has no branch".to_owned()));
    };
    let repository = store
        .get_repository(checkout.repository_id)
        .await?
        .ok_or_else(|| WorktreeError::Failed("the repository is gone".into()))?;
    let primary = primary_checkout(store, checkout.repository_id)
        .await?
        .map(|c| PathBuf::from(c.path))
        .ok_or_else(|| WorktreeError::Failed("the repository has no primary checkout".into()))?;

    let confirm = inspection.state.needs_confirm();
    // A thread may have settled since the guard looked. Its script starts under this lock too, so it
    // either shows here or finds the worktree gone.
    let locked = ot_git::lock_repository(&primary, cancel).await?;
    if store.settle_script_open(checkout.id).await? {
        return Ok(Outcome::Kept(SETTLE_SCRIPT_OPEN.to_owned()));
    }
    if inspection.state == AutomationWorktreeState::Missing {
        git.run(&primary, &["worktree", "prune"], cancel).await?;
    } else {
        // Confirmed by the user: git is told to drop the changes too. Not forced: git itself
        // refuses a worktree that turns out dirty or locked.
        // The repository's own approved `remove` command runs in place of git when it has one
        // (OT plan a2a61f62, decision 15); one that fails keeps the worktree.
        let remove_hash = store
            .worktree_command_approved_hash(repository.id, WorktreeCommandKind::Remove)
            .await?;
        let runner = CommandRunner::new(ot_agents::search_path::host_env());
        let target = RemoveTarget {
            primary: &primary,
            path: &checkout.path,
            branch: &branch,
            force: confirm,
        };
        remove_with_custom(git, &runner, target, remove_hash.as_deref(), cancel).await?;
    }
    drop(locked);

    let bases = bases_for(store, git, &primary, &repository, automation, cancel).await?;
    let branch_deleted = match branch_verdict(git, &primary, &branch, &bases, cancel).await {
        Ok(BranchVerdict::Delete) => {
            // The verdict proved it merged into a base (maybe not the one `-d` checks).
            match delete_branch(git, &primary, &branch, true, cancel).await {
                Ok(_) => true,
                Err(err) => {
                    tracing::warn!(%err, %branch, "could not delete an automation run's branch");
                    false
                }
            }
        }
        Ok(BranchVerdict::Keep(reason)) => {
            tracing::info!(%branch, reason, "kept an automation run's branch");
            false
        }
        Ok(BranchVerdict::Absent) => false,
        Err(GitError::Cancelled) => return Err(WorktreeError::Cancelled),
        Err(err) => {
            tracing::warn!(%err, %branch, "could not judge an automation run's branch");
            false
        }
    };
    store.deregister_checkout(&checkout.path).await?;
    crate::snapshots::discard_worktree_snapshots(store, git, &checkout.path, &primary, cancel)
        .await;
    Ok(Outcome::Removed(RemovedAutomationWorktree {
        checkout_id: checkout.id,
        path: checkout.path.clone(),
        branch: Some(branch),
        branch_deleted,
    }))
}

/// Remove the named worktrees; see [`remove_one`] for what `force` means. An id that is not a
/// registered per-run worktree is reported kept.
pub async fn remove(
    store: &Store,
    git: &Git,
    ids: &[CheckoutId],
    force: bool,
) -> Result<WorktreeRemoval, StoreError> {
    let cancel = CancellationToken::new();
    let mut report = WorktreeRemoval::default();
    for id in ids {
        let Some(checkout) = store.get_checkout(*id).await? else {
            report.kept.push(KeptWorktree {
                checkout_id: *id,
                path: String::new(),
                reason: "is not a registered worktree".to_owned(),
            });
            continue;
        };
        if !is_per_run(&checkout) {
            report.kept.push(KeptWorktree {
                checkout_id: *id,
                path: checkout.path,
                reason: "is not an automation run's worktree".to_owned(),
            });
            continue;
        }
        let automation = store
            .automation_run_checkouts()
            .await?
            .into_iter()
            .find(|(c, _)| c.id == checkout.id)
            .map(|(_, run)| run.automation_id);
        match remove_one(store, git, &checkout, automation, force, &cancel).await {
            Ok(outcomes) => {
                for outcome in outcomes {
                    match outcome {
                        Outcome::Removed(gone) => report.removed.push(gone),
                        Outcome::Kept(reason) => report.kept.push(KeptWorktree {
                            checkout_id: checkout.id,
                            path: checkout.path.clone(),
                            reason,
                        }),
                    }
                }
            }
            Err(err) => report.kept.push(KeptWorktree {
                checkout_id: checkout.id,
                path: checkout.path,
                reason: format!("could not be removed: {err}"),
            }),
        }
    }
    Ok(report)
}

/// Remove every clean (or already missing) worktree, one automation's with `automation`. Never forces.
pub async fn remove_clean(
    store: &Store,
    git: &Git,
    automation: Option<AutomationId>,
) -> Result<WorktreeRemoval, StoreError> {
    let mut clean = Vec::new();
    for worktree in list(store, git, automation).await? {
        if !worktree.in_use
            && matches!(
                worktree.state,
                AutomationWorktreeState::Clean | AutomationWorktreeState::Missing
            )
        {
            clean.push(worktree.checkout_id);
        }
    }
    remove(store, git, &clean, false).await
}

/// Delete the `automation/...` and `schedule/...` branches nothing has checked out any more, in
/// every repository: the ones [`branch_verdict`] allows. Branches of existing worktrees are never touched.
pub async fn prune_branches(store: &Store, git: &Git) -> Result<Vec<PrunedBranch>, StoreError> {
    let cancel = CancellationToken::new();
    let mut out = Vec::new();
    for repository in store.list_repositories(true).await? {
        let Some(primary) = primary_checkout(store, repository.id)
            .await?
            .map(|c| PathBuf::from(c.path))
            .filter(|path| path.is_dir())
        else {
            continue;
        };
        match prune_repository(store, git, &primary, &repository, &cancel).await {
            Ok(mut pruned) => out.append(&mut pruned),
            Err(err) => {
                tracing::warn!(%err, repository = %repository.name, "could not prune branches")
            }
        }
    }
    Ok(out)
}

async fn prune_repository(
    store: &Store,
    git: &Git,
    primary: &Path,
    repository: &Repository,
    cancel: &CancellationToken,
) -> Result<Vec<PrunedBranch>, WorktreeError> {
    let mut in_use: HashSet<String> = store
        .list_checkouts(Some(repository.id))
        .await?
        .into_iter()
        .filter_map(|c| c.branch)
        .collect();
    in_use.extend(
        ot_git::list_worktrees(git, primary, cancel)
            .await?
            .into_iter()
            .filter_map(|entry| entry.branch),
    );
    let patterns = WORKTREE_BRANCH_PREFIXES.map(|prefix| format!("refs/heads/{prefix}"));
    let mut args = vec!["for-each-ref", "--format=%(refname:short)"];
    args.extend(patterns.iter().map(String::as_str));
    let branches = git.run(primary, &args, cancel).await?;
    let bases = bases_for(store, git, primary, repository, None, cancel).await?;
    let mut out = Vec::new();
    for branch in branches.lines().map(str::trim).filter(|b| !b.is_empty()) {
        if in_use.contains(branch) {
            continue;
        }
        match branch_verdict(git, primary, branch, &bases, cancel).await? {
            BranchVerdict::Absent => {}
            BranchVerdict::Delete => {
                let deleted = delete_branch(git, primary, branch, true, cancel).await;
                out.push(PrunedBranch {
                    repository_id: repository.id,
                    branch: branch.to_owned(),
                    deleted: deleted.is_ok(),
                    reason: match deleted {
                        Ok(_) => "merged, or nothing beyond its base".to_owned(),
                        Err(err) => err.to_string(),
                    },
                });
            }
            BranchVerdict::Keep(reason) => out.push(PrunedBranch {
                repository_id: repository.id,
                branch: branch.to_owned(),
                deleted: false,
                reason,
            }),
        }
    }
    Ok(out)
}

/// How many per-run worktrees an automation keeps and for how long.
#[derive(Clone, Copy, Debug)]
pub struct KeepPolicy {
    /// The newest this many stay whatever their age.
    pub keep: usize,
    /// A worktree whose run is older than this many days goes too, if set.
    pub keep_days: Option<u32>,
    pub now: UnixMillis,
}

/// D5: after a run settles, remove an automation's old per-run worktrees by `policy`: those beyond
/// the newest `keep`, and those older than `keep_days`. Only clean ones (nothing uncommitted,
/// every commit on a remote-tracking ref) and ones whose folder is already gone are removed;
/// anything else stays for the user, as does a worktree a run is working in. A problem with one
/// worktree is logged and leaves it in place; the rest go on.
pub async fn cleanup_automation(
    store: &Store,
    git: &Git,
    automation_id: AutomationId,
    policy: KeepPolicy,
) -> Result<Vec<RemovedAutomationWorktree>, StoreError> {
    let cancel = CancellationToken::new();
    let found = per_run_worktrees(store, Some(automation_id)).await?;
    let oldest_kept = policy
        .keep_days
        .map(|days| policy.now.0.saturating_sub(i64::from(days) * DAY_MILLIS));
    let mut removed = Vec::new();
    for (index, (checkout, run)) in found.iter().enumerate() {
        let too_many = index >= policy.keep;
        let too_old = oldest_kept.is_some_and(|limit| run_time(run).0 < limit);
        if !(too_many || too_old) {
            continue;
        }
        let inspection = inspect(git, checkout, &cancel).await;
        if inspection.state.needs_confirm() {
            continue;
        }
        match remove_one(store, git, checkout, Some(automation_id), false, &cancel).await {
            Ok(outcomes) => {
                for outcome in outcomes {
                    match outcome {
                        Outcome::Removed(gone) => removed.push(gone),
                        Outcome::Kept(reason) => tracing::info!(
                            path = %checkout.path,
                            reason,
                            "kept an automation run's worktree"
                        ),
                    }
                }
            }
            Err(err) => tracing::warn!(
                %err,
                path = %checkout.path,
                "could not clean up an automation run's worktree"
            ),
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_walk_adds_up_files_and_stops_at_its_cap() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("sub")).expect("dir");
        std::fs::write(dir.path().join("a"), vec![0_u8; 100]).expect("file");
        std::fs::write(dir.path().join("sub/b"), vec![0_u8; 50]).expect("file");
        assert_eq!(
            walk_size(dir.path(), 100, Instant::now() + Duration::from_secs(5)),
            (150, false)
        );
        let (bytes, capped) = walk_size(dir.path(), 1, Instant::now() + Duration::from_secs(5));
        assert!(capped && bytes <= 150);
    }

    #[test]
    fn only_a_clean_or_missing_worktree_needs_no_confirm() {
        use AutomationWorktreeState as S;
        for state in [S::Dirty, S::Unpushed, S::Moved, S::Unknown] {
            assert!(state.needs_confirm(), "{state:?}");
        }
        for state in [S::Clean, S::Missing] {
            assert!(!state.needs_confirm(), "{state:?}");
        }
    }
}
