//! Worktrees for chat turns (plan 9be2c046, D5; OT plan a2a61f62 for several repositories):
//! creating the ones a turn runs in. Keeping an automation's old ones in check is
//! [`crate::automation_worktrees`].
//!
//! A turn that carries a worktree request (`chat_turns.worktree`) gets a new git worktree per
//! selected repository when it starts, before the agent runs: from `origin/<default branch>`
//! after a fetch (or the local default branch, while Start from remote is off), from a named branch of `origin` (`origin/<branch>`, also fetched first: a
//! prompt link's pull request, plan 01a29e9e), or from a named local branch. Each is registered as a `worktree` checkout and
//! written into the turn's (and its chat's) targets, in selection order.
//!
//! **One repository** keeps its layout: `<root>/<repo>-<branch slug>`, the agent's working
//! directory. **Two or more** (OT plan a2a61f62, decisions 7, 8 and 10) share one branch name and
//! one thread folder, `<root>/<thread slug>/<repo name>/`, recorded on the chat and used as the
//! agent's working directory:
//!
//! - The branch is the request's branch, named once: what the user typed, else what the first
//!   selected repository's branch naming settings give (the static name in the service, a
//!   generated one in the runner). If any
//!   selected repository already has it, as a local branch or checked out in a worktree, the
//!   whole set moves to the first `-2`, `-3`... free in every repository.
//! - The root is the first selected repository's effective worktree location (the runner's root
//!   when that is unset). The thread slug comes from the branch name, with a suffix when the
//!   folder is taken.
//! - A repository that is a submodule of another selected one is dropped: the parent's worktree
//!   holds it.
//! - It is all or nothing: a failure removes the worktrees, branches, checkout rows and the empty
//!   thread folder this call made, and returns the error naming the repository.
//!
//! **A repository's own layout** (OT plan a2a61f62, decisions 14 and 15): when the primary
//! checkout's `.openthrottle/worktree.json` has a `create` command and the user approved exactly
//! that text, [`create_repo_worktree`] runs it in place of `git worktree add`, then checks the
//! result is a git working tree on the branch. Without approval git is used and the turn gets a
//! notice. A rollback (and every other removal) runs an approved `remove` command the same way,
//! after the worktree's approved `teardown` list; in a rollback that list is best effort.
//!
//! **Start and submodules** (plan 01a2bf50): each repository's effective `start_from_remote` and
//! `submodules` count its `project.json`, after the settings and before the built-in default.
//!
//! **Setup** (decisions 2, 3, 4 and 8 of the worktree setup plan): once the worktree is there,
//! [`create_repo_worktree`] runs the approved `setup` list from the worktree's own
//! `.openthrottle/worktree.json`, and a later turn that reuses the worktree runs it again
//! ([`set_up_reused_worktrees`]). Without approval the worktree is kept and the turn gets a
//! notice. A command that fails is the error, with its output; a worktree this call made is
//! rolled back, one that was already there stays.
//!
//! **Prepared worktrees** (OT plan 01a2bf4f, decision 13): one made while the message was typed
//! ([`crate::prepared`]) is moved into place instead, and registered before its setup runs.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use ot_api::domain::{ProjectWorktreeDefaults, WorktreeSettings, expand_home};
use ot_git::custom_worktree::{
    CONFIG_PATH, CommandContext, CommandError, CommandKind, CommandRunner, Decision, ListDecision,
    ListKind, RemoveTarget, clean_failed_create, decide, decide_list, read_config,
    remove_with_custom, tear_down, verify_worktree,
};
use ot_git::project_config::read_worktree_defaults;
use ot_git::{
    Git, GitError, Placement, Sparse, base_ref, delete_branch, init_submodules, lock_repository,
    prepare, resolves, slug, submodule_paths, valid_branch, worktree_turn,
};
use ot_store::domain::{
    AutomationRunId, ChatTurnId, Checkout, CheckoutId, CheckoutKind, NewCheckout, Repository,
    RepositoryId, WorktreeCommandKind, WorktreeRepository, WorktreeRequest,
};
use ot_store::{Store, StoreError};
use tokio_util::sync::CancellationToken;

use crate::prepared::{PreparedRepo, Recipe};

/// The remote a new worktree's base comes from.
const REMOTE: &str = "origin";
/// Where the heads of pull requests are fetched into, each under its number.
pub(crate) const PULL_REFS: &str = "refs/remotes/origin/pr/";
/// How many `-2`, `-3`... suffixes are tried before giving up on a taken branch name.
const MAX_COLLISIONS: u32 = 99;

/// Why a turn's worktree could not be made.
#[derive(Debug)]
pub enum WorktreeError {
    /// The lease was lost while git ran.
    Cancelled,
    /// No branch name from the request's own to `-<tried>` is free in every selected repository.
    BranchesTaken { branch: String, tried: u32 },
    /// The run must not check out its pull request, by its automation's settings now: it is skipped.
    CheckOutRefused(String),
    /// Refused or failed; the text is shown on the failed turn.
    Failed(String),
}

impl std::fmt::Display for WorktreeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("cancelled"),
            Self::BranchesTaken { branch, tried } => write!(
                f,
                "every branch name from {branch:?} to -{tried} is taken in the selected repositories"
            ),
            Self::CheckOutRefused(message) | Self::Failed(message) => f.write_str(message),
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

/// A line for a turn to show as a warning. `unapproved_create` names the repository when the line
/// is that its own `create` command or `setup` list was not run because it is not approved, so the
/// warning event carries it as a field instead of leaving clients to read the text (OT plan
/// a2a61f62).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub unapproved_create: Option<RepositoryId>,
}

impl Notice {
    /// A plain line.
    #[must_use]
    pub const fn text(text: String) -> Self {
        Self {
            text,
            unapproved_create: None,
        }
    }
}

impl std::ops::Deref for Notice {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

/// The worktrees a turn got.
#[derive(Clone, Debug)]
pub struct ThreadWorktrees {
    /// One checkout per repository, in selection order (submodules covered by a selected parent
    /// are not among them).
    pub checkouts: Vec<Checkout>,
    /// The folder holding them, for two or more; `None` for one, which is its own folder.
    pub thread_folder: Option<PathBuf>,
    /// The branch every worktree is on.
    pub branch: String,
    /// Lines for the turn to show as warnings, each naming its repository: a command of the
    /// repository's own that was not used because it is not approved, or a config file problem.
    pub notices: Vec<Notice>,
}

/// Where and how one repository's worktree is made: the single step both a new thread and a
/// repository added to an existing one go through (OT plan a2a61f62).
#[derive(Clone, Copy, Debug)]
pub struct RepoWorktree<'a> {
    pub repository: &'a Repository,
    /// The built-in worktree settings the repository's own resolve against.
    pub defaults: &'a WorktreeSettings,
    /// The repository's primary checkout, where `git worktree add` runs.
    pub primary: &'a Path,
    /// The branch or ref to start from; `None` is the default branch: `origin/<default branch>`,
    /// fetched first, or the local one while Start from remote is off.
    pub base: Option<&'a str>,
    /// The new branch; the caller has made sure no selected repository has it.
    pub branch: &'a str,
    /// The folder the worktree's own folder goes in: the runner's root, or a thread folder.
    pub root: &'a Path,
    /// The worktree's folder name under `root`.
    pub folder: &'a str,
    /// One made for this repository while the message was typed, to take over if it still is
    /// what would be made here.
    pub prepared: Option<&'a PreparedRepo>,
}

/// A worktree [`create_repo_worktree`] made.
#[derive(Clone, Debug)]
pub struct MadeWorktree {
    pub checkout: Checkout,
    /// The primary checkout it was made from.
    pub primary: PathBuf,
    /// Whether this call created the branch (it did not exist in the repository before).
    pub branch_created: bool,
    /// Whether the repository's own approved `create` command made it.
    pub custom: bool,
    /// Lines for the turn to show as warnings (see [`ThreadWorktrees::notices`]).
    pub notices: Vec<Notice>,
}

/// Make one repository's worktree and register it as a managed `worktree` checkout.
///
/// The base is the given branch or ref (a local branch, or its `origin/` copy), or with none the
/// repository's default branch: from `origin`, fetched first (a failed fetch is logged and the
/// last-fetched ref is used), or the local one while Start from remote is off. The worktree holds
/// what the sparse checkout setting says and gets its submodules as set, before the setup list. Nothing is written to a turn or chat here. On a failure after the
/// worktree was made, it is removed again (and the branch, if this call created it).
///
/// The repository's own approved `create` command, if it has one, makes the worktree instead of
/// git, and its approved `setup` list then runs in it (see the module docs).
pub async fn create_repo_worktree(
    store: &Store,
    git: &Git,
    spec: RepoWorktree<'_>,
    cancel: &CancellationToken,
) -> Result<MadeWorktree, WorktreeError> {
    let runner = CommandRunner::new(ot_agents::search_path::host_env());
    create_repo_worktree_with(store, git, &runner, spec, cancel).await
}

/// [`create_repo_worktree`] with the given command environment and timeout.
pub async fn create_repo_worktree_with(
    store: &Store,
    git: &Git,
    runner: &CommandRunner,
    spec: RepoWorktree<'_>,
    cancel: &CancellationToken,
) -> Result<MadeWorktree, WorktreeError> {
    let RepoWorktree {
        repository,
        defaults,
        primary,
        base,
        branch,
        root,
        folder,
        prepared,
    } = spec;
    if !valid_branch(git, primary, branch, cancel).await? {
        return Err(WorktreeError::Failed(format!(
            "{branch:?} is not a valid branch name"
        )));
    }
    let settings = store
        .resolve_worktree_settings(
            Some(repository.id),
            read_worktree_defaults(primary),
            defaults,
        )
        .await?
        .settings;
    let existed = resolves(git, primary, &format!("refs/heads/{branch}"), cancel).await;

    // The file is read from the primary checkout now, and a command runs only when an approval
    // holds the hash of exactly the text just read.
    let config = read_config(primary);
    let named = |line: &String| Notice::text(format!("{}: {line}", repository.name));
    let mut notices: Vec<Notice> = config.warnings.iter().map(named).collect();
    let approved = store
        .worktree_command_approved_hash(repository.id, WorktreeCommandKind::Create)
        .await?;
    let custom = match decide(&config, CommandKind::Create, approved.as_deref()) {
        Decision::Approved { command } => Some(command),
        Decision::Unapproved { .. } => {
            notices.push(Notice {
                text: format!(
                    "{}: .openthrottle/worktree.json has a create command that is not approved; used git worktree. Approve it in the repository's worktree settings.",
                    repository.name
                ),
                unapproved_create: Some(repository.id),
            });
            None
        }
        Decision::Absent => None,
    };

    let taken = match prepared {
        // The repository's own command makes its worktrees, approved since this one was made.
        Some(ready) if custom.is_none() && !existed => {
            let now = Recipe::new(repository, primary, base, &settings);
            ready
                .take_over(store, git, &now, (&root.join(folder), branch), cancel)
                .await?
        }
        _ => None,
    };
    let base = match &taken {
        Some(_) => String::new(),
        None => {
            resolve_base(
                git,
                repository,
                primary,
                base,
                settings.start_from_remote,
                cancel,
            )
            .await?
        }
    };

    let (path, created, custom_made) = match (taken, custom) {
        (Some(taken), _) => {
            notices.extend(taken.iter().map(named));
            (root.join(folder), true, false)
        }
        (None, Some(command)) => {
            let (path, created) = custom_create(
                git,
                runner,
                &command,
                Placement {
                    primary,
                    root,
                    folder,
                    existing: None,
                    branch,
                    base: &base,
                    // The repository's own command decides what its worktrees hold.
                    sparse: Sparse::Off,
                    fast_clone: None,
                },
                existed,
                cancel,
            )
            .await?;
            (path, created, true)
        }
        (None, None) => {
            // Two threads starting at once, or a loop beside one, take turns at the repository's
            // configuration.
            let _locked = lock_repository(primary, cancel).await?;
            let made = prepare(
                git,
                Placement {
                    primary,
                    root,
                    folder,
                    existing: None,
                    branch,
                    base: &base,
                    sparse: sparse_of(&settings),
                    fast_clone: settings.fast_clone.then_some(repository.id),
                },
                cancel,
            )
            .await?;
            notices.extend(made.notices.iter().map(named));
            (made.path, made.created, false)
        }
    };
    let branch_created = created && !existed;
    let undo = async || {
        if created {
            undo_made(
                store,
                git,
                runner,
                repository.id,
                &path,
                primary,
                branch,
                branch_created,
            )
            .await;
        }
    };
    // Before the setup list, which can take minutes: an otd that stops meanwhile still knows the
    // worktree is its own.
    let registered = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Worktree,
            path: path.to_string_lossy().into_owned(),
            branch: Some(branch.to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            // The daemon made it, so worktree cleanup may consider it.
            managed: true,
        })
        .await;
    let checkout = match registered {
        Ok(checkout) => checkout,
        Err(err) => {
            undo().await;
            return Err(err.into());
        }
    };
    let set_up = async {
        // A folder that was already a worktree on the branch keeps what it has.
        let submodules = if created {
            init_submodules(git, &path, settings.submodules, cancel).await?
        } else {
            None
        };
        let more = run_setup(store, runner, repository, primary, &path, branch, cancel).await?;
        Ok::<_, WorktreeError>((submodules, more))
    };
    match set_up.await {
        Ok((submodules, more)) => {
            notices.extend(submodules.iter().map(named));
            // A file that cannot be read at all warns the same from both checkouts.
            for notice in more {
                if !notices.contains(&notice) {
                    notices.push(notice);
                }
            }
        }
        Err(err) => {
            undo().await;
            if created && let Err(err) = store.deregister_checkout(&checkout.path).await {
                tracing::warn!(%err, path = %checkout.path, "could not deregister a checkout while rolling back");
            }
            return Err(err);
        }
    }
    Ok(MadeWorktree {
        checkout,
        primary: primary.to_path_buf(),
        branch_created,
        custom: custom_made,
        notices,
    })
}

/// [`undo_git`] for a worktree [`create_repo_worktree`] is still making.
#[allow(clippy::too_many_arguments)]
async fn undo_made(
    store: &Store,
    git: &Git,
    runner: &CommandRunner,
    repository: RepositoryId,
    path: &Path,
    primary: &Path,
    branch: &str,
    branch_created: bool,
) {
    let mut undo = path_only(path, primary, branch, branch_created);
    undo.read_approvals(store, repository).await;
    undo_git(git, runner, &undo).await;
}

/// Run the `setup` list of `worktree`'s own `.openthrottle/worktree.json`, if the user approved
/// exactly these commands for the repository. A list that is not approved, or a file that cannot
/// be read, runs nothing and is a notice; a command that fails is the error.
async fn run_setup(
    store: &Store,
    runner: &CommandRunner,
    repository: &Repository,
    primary: &Path,
    worktree: &Path,
    branch: &str,
    cancel: &CancellationToken,
) -> Result<Vec<Notice>, WorktreeError> {
    let approved = store
        .worktree_command_approved_hash(repository.id, WorktreeCommandKind::WorktreeSetup)
        .await?;
    let config = read_config(worktree);
    match decide_list(&config, ListKind::Setup, approved.as_deref()) {
        ListDecision::Absent => Ok(Vec::new()),
        ListDecision::Malformed { why } => {
            Ok(vec![Notice::text(format!("{}: {why}", repository.name))])
        }
        ListDecision::Unapproved { .. } => Ok(vec![Notice {
            text: format!(
                "{}: {CONFIG_PATH} has a setup list that is not approved; it was not run. Approve it in the repository's worktree settings.",
                repository.name
            ),
            unapproved_create: Some(repository.id),
        }]),
        ListDecision::Approved { commands, timeout } => {
            let ctx = CommandContext {
                repo: primary,
                worktree,
                branch,
                base_ref: "",
            };
            match runner.run_list(&commands, timeout, ctx, cancel).await {
                Ok(()) => Ok(Vec::new()),
                Err(err) if matches!(err.error, CommandError::Cancelled) => {
                    Err(WorktreeError::Cancelled)
                }
                Err(err) => Err(WorktreeError::Failed(format!(
                    "the repository's worktree setup failed: {err}"
                ))),
            }
        }
    }
}

/// Run setup again in each of a turn's targets that is a worktree the daemon made earlier (see
/// [`run_setup`]'s rules). Other targets, and ones whose folder is gone, are left alone. Nothing
/// is removed on a failure.
pub async fn set_up_reused_worktrees(
    store: &Store,
    targets: &[CheckoutId],
    cancel: &CancellationToken,
) -> Result<Vec<Notice>, WorktreeError> {
    let runner = CommandRunner::new(ot_agents::search_path::host_env());
    let mut notices = Vec::new();
    for id in targets {
        let Some(checkout) = store.get_checkout(*id).await? else {
            continue;
        };
        let path = Path::new(&checkout.path);
        if checkout.kind != CheckoutKind::Worktree || !checkout.managed || !path.is_dir() {
            continue;
        }
        let Some(repository) = store.get_repository(checkout.repository_id).await? else {
            continue;
        };
        let Some(primary) = primary_checkout(store, repository.id).await? else {
            continue;
        };
        let more = run_setup(
            store,
            &runner,
            &repository,
            Path::new(&primary.path),
            path,
            checkout.branch.as_deref().unwrap_or_default(),
            cancel,
        )
        .await
        .map_err(|err| name_repository(err, targets.len() > 1, &repository.name))?;
        notices.extend(more);
    }
    Ok(notices)
}

/// Make the worktree with the repository's approved `create` command. Returns the path and
/// whether this call made it (a folder that already is a worktree on the branch is reused, as the
/// built-in path does). A command that fails, times out, or leaves anything but a git working
/// tree on the branch at the path fails with its output, after taking back what it left.
async fn custom_create(
    git: &Git,
    runner: &CommandRunner,
    command: &str,
    placement: Placement<'_>,
    branch_existed: bool,
    cancel: &CancellationToken,
) -> Result<(PathBuf, bool), WorktreeError> {
    let Placement {
        primary,
        root,
        folder,
        branch,
        base,
        ..
    } = placement;
    let path = root.join(folder);
    if path.exists() {
        return match verify_worktree(git, &path, branch, cancel).await {
            Ok(()) => Ok((path, false)),
            Err(why) => Err(WorktreeError::Failed(format!(
                "{} exists but is not a worktree on {branch}: {why}",
                path.display()
            ))),
        };
    }
    std::fs::create_dir_all(root).map_err(|err| {
        WorktreeError::Failed(format!("could not create {}: {err}", root.display()))
    })?;
    let ctx = CommandContext {
        repo: primary,
        worktree: &path,
        branch,
        base_ref: base,
    };
    let turn = worktree_turn(primary, cancel).await?;
    let ran = runner.run(command, ctx, cancel).await;
    drop(turn);
    let output = match ran {
        Ok(output) => output,
        Err(err) => {
            take_back_failed_create(git, primary, &path, branch, branch_existed).await;
            return Err(match err {
                CommandError::Cancelled => WorktreeError::Cancelled,
                other => WorktreeError::Failed(format!(
                    "the repository's create command failed: {other}"
                )),
            });
        }
    };
    if let Err(why) = verify_worktree(git, &path, branch, cancel).await {
        take_back_failed_create(git, primary, &path, branch, branch_existed).await;
        let output = output.trim();
        let shown = if output.is_empty() {
            String::new()
        } else {
            format!("\ncommand output:\n{output}")
        };
        return Err(WorktreeError::Failed(format!(
            "the repository's create command did not make a worktree on {branch}: {why}{shown}"
        )));
    }
    Ok((path, true))
}

/// Built-in cleanup after a create command that failed or made the wrong thing: a worktree of the
/// repository at the path goes, and a branch the command made that was not there before.
async fn take_back_failed_create(
    git: &Git,
    primary: &Path,
    path: &Path,
    branch: &str,
    branch_existed: bool,
) {
    clean_failed_create(git, primary, path).await;
    let cancel = CancellationToken::new();
    if !branch_existed
        && resolves(git, primary, &format!("refs/heads/{branch}"), &cancel).await
        && let Err(err) = delete_branch(git, primary, branch, true, &cancel).await
    {
        tracing::warn!(%err, branch, "could not delete a branch a failed create command made");
    }
}

/// Which files the settings say a new worktree holds.
pub(crate) fn sparse_of(settings: &WorktreeSettings) -> Sparse<'_> {
    match settings.sparse_patterns_path.as_str() {
        "" => Sparse::Off,
        file => Sparse::File(file),
    }
}

/// The ref a new worktree starts from.
pub(crate) async fn resolve_base(
    git: &Git,
    repository: &Repository,
    primary: &Path,
    base: Option<&str>,
    start_from_remote: bool,
    cancel: &CancellationToken,
) -> Result<String, WorktreeError> {
    if let Some(named) = base.map(str::trim).filter(|b| !b.is_empty()) {
        // A pull request's head (`refs/pull/<n>/head`), fetched from the forge's own ref: a fork's
        // branch needs no remote of its own.
        if let Some(head) = PullBase::parse(named) {
            return fetch_pull_request_head(git, primary, &head, cancel).await;
        }
        // A branch of the remote (`origin/<branch>`, a pull request's head) is fetched first,
        // as the default branch is, so a branch this clone has never seen can be started from.
        if let Some(branch) = named
            .strip_prefix(REMOTE)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|b| !b.is_empty() && !b.starts_with('-'))
        {
            fetch_remote_branch(git, repository, primary, branch, cancel).await?;
        }
        return Ok(base_ref(git, primary, Some(named), REMOTE, false, cancel).await?);
    }
    let default = match repository.default_branch.as_deref().map(str::trim) {
        Some(branch) if !branch.is_empty() => branch.to_owned(),
        _ => git
            .run(primary, &["symbolic-ref", "--short", "HEAD"], cancel)
            .await?
            .trim()
            .to_owned(),
    };
    if default.starts_with('-') {
        return Err(WorktreeError::Failed(format!(
            "{default:?} is not a branch name"
        )));
    }
    if !start_from_remote {
        return Ok(base_ref(git, primary, Some(&default), REMOTE, false, cancel).await?);
    }
    fetch_remote_branch(git, repository, primary, &default, cancel).await?;
    let remote_ref = format!("{REMOTE}/{default}");
    if resolves(git, primary, &remote_ref, cancel).await {
        Ok(remote_ref)
    } else {
        Ok(base_ref(git, primary, Some(&default), REMOTE, false, cancel).await?)
    }
}

/// The number in `refs/pull/<n>/head`, the base that asks for a pull request's head commit.
#[must_use]
pub fn pull_request_ref_number(base: &str) -> Option<u64> {
    base.trim()
        .strip_prefix("refs/pull/")?
        .strip_suffix("/head")?
        .parse()
        .ok()
}

/// The start of the refspec [`pull_request_base`] gives for a forge that serves no head ref.
const BRANCH_REFSPEC: &str = "+refs/heads/";

/// The base that asks for pull request `number`'s head commit: the forge's own ref for it, or for a
/// forge that serves none (Azure DevOps) `branch` of `origin`, as a refspec into the same local ref.
/// So neither way makes the new branch track the pull request's.
#[must_use]
pub fn pull_request_base(number: u64, branch: Option<&str>) -> String {
    match branch {
        None => format!("refs/pull/{number}/head"),
        Some(branch) => format!(
            "{BRANCH_REFSPEC}{branch}:{}",
            pull_request_local_ref(number)
        ),
    }
}

/// Where a pull request's head is fetched into.
fn pull_request_local_ref(number: u64) -> String {
    format!("{PULL_REFS}{number}")
}

/// A base made by [`pull_request_base`].
struct PullBase<'a> {
    number: u64,
    /// The refspec that fetches it, when it is not the forge's own ref.
    refspec: Option<&'a str>,
}

impl<'a> PullBase<'a> {
    fn parse(base: &'a str) -> Option<Self> {
        let base = base.trim();
        if let Some(number) = pull_request_ref_number(base) {
            return Some(Self {
                number,
                refspec: None,
            });
        }
        let (_, local) = base.strip_prefix(BRANCH_REFSPEC)?.split_once(':')?;
        Some(Self {
            number: local.strip_prefix(PULL_REFS)?.parse().ok()?,
            refspec: Some(base),
        })
    }
}

/// Fetch a pull request's head from `origin` into `refs/remotes/origin/pr/<n>` and name
/// it. GitHub and Forgejo/Gitea serve `refs/pull/<n>/head`, GitLab `refs/merge-requests/<n>/head`;
/// both work for a fork's branch too. Unlike a branch, a failed fetch is an error: there is no
/// last-fetched ref to fall back on.
async fn fetch_pull_request_head(
    git: &Git,
    primary: &Path,
    head: &PullBase<'_>,
    cancel: &CancellationToken,
) -> Result<String, WorktreeError> {
    let number = head.number;
    let local = pull_request_local_ref(number);
    let refspecs = match head.refspec {
        Some(refspec) => vec![refspec.to_owned()],
        None => vec![
            format!("+refs/pull/{number}/head:{local}"),
            format!("+refs/merge-requests/{number}/head:{local}"),
        ],
    };
    let mut last = None;
    for refspec in refspecs {
        match git.run(primary, &["fetch", REMOTE, &refspec], cancel).await {
            Ok(_) => return Ok(local),
            Err(GitError::Cancelled) => return Err(WorktreeError::Cancelled),
            Err(err) => last = Some(err),
        }
    }
    Err(WorktreeError::Failed(format!(
        "could not fetch the head of pull request #{number} from {REMOTE}: {}",
        last.map_or_else(String::new, |err| err.to_string())
    )))
}

/// `git fetch origin <branch>`, updating `origin/<branch>`. A failure is a warning: the
/// last-fetched ref is used. Only a cancel is an error.
async fn fetch_remote_branch(
    git: &Git,
    repository: &Repository,
    primary: &Path,
    branch: &str,
    cancel: &CancellationToken,
) -> Result<(), WorktreeError> {
    // The explicit refspec writes `origin/<branch>` even in a clone whose fetch refspec is
    // narrower (a single-branch clone).
    let refspec = format!("+refs/heads/{branch}:refs/remotes/{REMOTE}/{branch}");
    match git.run(primary, &["fetch", REMOTE, &refspec], cancel).await {
        Ok(_) => Ok(()),
        Err(GitError::Cancelled) => Err(WorktreeError::Cancelled),
        Err(err) => {
            tracing::warn!(
                %err,
                repository = %repository.name,
                "could not fetch {REMOTE}/{branch}; using the last-fetched ref"
            );
            Ok(())
        }
    }
}

/// What it takes to take one made worktree back.
struct Undo {
    primary: PathBuf,
    path: PathBuf,
    branch: String,
    delete_branch: bool,
    /// The hash of the approved `remove` command, if the repository has one.
    remove_hash: Option<String>,
    /// The hash of the approved `teardown` list, if the repository has one.
    teardown_hash: Option<String>,
}

impl Undo {
    /// Fill in the repository's approvals; one that cannot be read counts as none.
    async fn read_approvals(&mut self, store: &Store, repository: RepositoryId) {
        let approved = async |kind| {
            store
                .worktree_command_approved_hash(repository, kind)
                .await
                .ok()
                .flatten()
        };
        self.remove_hash = approved(WorktreeCommandKind::Remove).await;
        self.teardown_hash = approved(WorktreeCommandKind::WorktreeTeardown).await;
    }
}

fn path_only(path: &Path, primary: &Path, branch: &str, delete_branch: bool) -> Undo {
    Undo {
        primary: primary.to_path_buf(),
        path: path.to_path_buf(),
        branch: branch.to_owned(),
        delete_branch,
        remove_hash: None,
        teardown_hash: None,
    }
}

/// Remove a worktree this call made and the branch it created: with the repository's approved
/// `remove` command when it has one, else git, after its approved `teardown` list. Best effort: a
/// failure is logged and the rollback goes on, since the caller is already returning the error
/// that started it.
async fn undo_git(git: &Git, runner: &CommandRunner, undo: &Undo) {
    let cancel = CancellationToken::new();
    let path = undo.path.to_string_lossy();
    let target = RemoveTarget {
        primary: &undo.primary,
        path: &path,
        branch: &undo.branch,
        force: true,
    };
    if let Err(err) = tear_down(runner, target, undo.teardown_hash.as_deref(), &cancel).await {
        tracing::warn!(%err, path = %path, "could not tear down a worktree while rolling back");
    }
    if let Err(err) =
        remove_with_custom(git, runner, target, undo.remove_hash.as_deref(), &cancel).await
    {
        tracing::warn!(%err, path = %path, "could not remove a worktree while rolling back");
    }
    if let Err(err) = git
        .run(&undo.primary, &["worktree", "prune"], &cancel)
        .await
    {
        tracing::warn!(%err, "could not prune worktrees while rolling back");
    }
    if undo.delete_branch
        && let Err(err) = delete_branch(git, &undo.primary, &undo.branch, true, &cancel).await
    {
        tracing::warn!(%err, branch = %undo.branch, "could not delete a branch while rolling back");
    }
}

/// Take back everything a failed set made: worktrees, branches, checkout rows, the empty thread
/// folder.
async fn roll_back(
    store: &Store,
    git: &Git,
    runner: &CommandRunner,
    made: &[MadeWorktree],
    thread_folder: Option<&Path>,
) {
    for one in made.iter().rev() {
        let mut undo = path_only(
            Path::new(&one.checkout.path),
            &one.primary,
            one.checkout.branch.as_deref().unwrap_or_default(),
            one.branch_created,
        );
        undo.read_approvals(store, one.checkout.repository_id).await;
        undo_git(git, runner, &undo).await;
        if let Err(err) = store.deregister_checkout(&one.checkout.path).await {
            tracing::warn!(%err, path = %one.checkout.path, "could not deregister a checkout while rolling back");
        }
    }
    if let Some(folder) = thread_folder {
        // Only an empty folder goes; anything left in it is not ours to delete.
        let _ = std::fs::remove_dir(folder);
    }
}

/// A repository of the request, found in the store.
pub(crate) struct Selected {
    pub(crate) repository: Repository,
    pub(crate) primary: PathBuf,
    pub(crate) base: Option<String>,
}

pub(crate) async fn select(
    store: &Store,
    git: &Git,
    wanted: Vec<WorktreeRepository>,
    cancel: &CancellationToken,
) -> Result<Vec<Selected>, WorktreeError> {
    let mut selected = Vec::new();
    for wanted in wanted {
        let repository = store
            .get_repository(wanted.repository_id)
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
        selected.push(Selected {
            repository,
            primary: PathBuf::from(primary.path),
            base: wanted.base,
        });
    }
    Ok(without_covered_submodules(git, selected, cancel).await)
}

/// Drop each repository that is a submodule of another selected one (OT plan a2a61f62, decision
/// 10): its primary checkout lies inside the parent's and the parent's `git submodule status`
/// lists that path. The parent's worktree holds it.
async fn without_covered_submodules(
    git: &Git,
    selected: Vec<Selected>,
    cancel: &CancellationToken,
) -> Vec<Selected> {
    if selected.len() < 2 {
        return selected;
    }
    let mut listed: Vec<Option<Vec<PathBuf>>> = vec![None; selected.len()];
    let mut covered = vec![false; selected.len()];
    for (i, child) in selected.iter().enumerate() {
        for (j, parent) in selected.iter().enumerate() {
            let Ok(relative) = child.primary.strip_prefix(&parent.primary) else {
                continue;
            };
            if i == j || relative.as_os_str().is_empty() {
                continue;
            }
            if listed[j].is_none() {
                listed[j] = Some(
                    submodule_paths(git, &parent.primary, cancel)
                        .await
                        .unwrap_or_default(),
                );
            }
            if listed[j]
                .as_deref()
                .is_some_and(|paths| paths.iter().any(|path| path == relative))
            {
                covered[i] = true;
                break;
            }
        }
    }
    selected
        .into_iter()
        .zip(covered)
        .filter_map(|(one, covered)| (!covered).then_some(one))
        .collect()
}

/// Whether the repository whose primary checkout is `child` is a submodule of one of the
/// repositories whose primary checkouts are `parents` (OT plan a2a61f62, decision 10), by the
/// rule [`create_turn_worktrees`] drops covered submodules with. A parent's own path never covers
/// itself.
pub async fn is_submodule_of_any(
    git: &Git,
    child: &Path,
    parents: &[PathBuf],
    cancel: &CancellationToken,
) -> bool {
    for parent in parents {
        let Ok(relative) = child.strip_prefix(parent) else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let listed = submodule_paths(git, parent, cancel)
            .await
            .unwrap_or_default();
        if listed.iter().any(|path| path == relative) {
            return true;
        }
    }
    false
}

/// Whether `branch` exists in the repository: a local branch, or checked out in a worktree.
pub(crate) async fn branch_taken(
    git: &Git,
    primary: &Path,
    branch: &str,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    let local = format!("refs/heads/{branch}");
    if git
        .output(
            primary,
            &["show-ref", "--verify", "--quiet", &local],
            cancel,
        )
        .await?
        .success
    {
        return Ok(true);
    }
    Ok(ot_git::list_worktrees(git, primary, cancel)
        .await?
        .iter()
        .any(|entry| entry.branch.as_deref() == Some(branch)))
}

/// A folder name for a repository: its name with anything but letters, digits, `.`, `_` and `-`
/// turned into `-`; `repo` when nothing is left.
pub(crate) fn folder_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let clean = clean.trim_matches(['.', '-']);
    if clean.is_empty() {
        "repo".to_owned()
    } else {
        clean.to_owned()
    }
}

/// One folder name per repository, equal names told apart with `-2`, `-3`...
pub(crate) fn repo_folders(selected: &[Selected]) -> Vec<String> {
    let mut used: Vec<String> = Vec::new();
    selected
        .iter()
        .map(|one| {
            let base = folder_name(&one.repository.name);
            let mut name = base.clone();
            let mut n = 1;
            while used.iter().any(|u| u.eq_ignore_ascii_case(&name)) {
                n += 1;
                name = format!("{base}-{n}");
            }
            used.push(name.clone());
            name
        })
        .collect()
}

/// Where a set of worktrees goes, once its branch is chosen.
enum Layout {
    /// One repository: `<root>/<folder>`.
    Single { folder: String },
    /// Several: `<root>/<thread>/<repo folder>`.
    Thread { folder: PathBuf, repos: Vec<String> },
}

/// Who a set of worktrees is made for, and so where it is recorded.
#[derive(Clone, Copy, Debug)]
enum Owner {
    Turn(ChatTurnId),
    Command(AutomationRunId),
}

/// Create the worktrees `request` asks for under `root`, register them, and record them as the
/// turn's targets (and its chat's, with the thread folder, and on the turn's automation run).
/// See the module docs for the rules. `defaults` are the built-in worktree settings each
/// repository's own resolve against.
pub async fn create_turn_worktrees(
    store: &Store,
    git: &Git,
    root: &Path,
    defaults: &WorktreeSettings,
    turn_id: ChatTurnId,
    request: &WorktreeRequest,
    cancel: &CancellationToken,
) -> Result<ThreadWorktrees, WorktreeError> {
    let owner = Owner::Turn(turn_id);
    create_worktrees(store, git, root, defaults, owner, request, &[], cancel).await
}

/// [`create_turn_worktrees`], taking over those of `prepared` that are still what the request
/// asks for (OT plan 01a2bf4f, decision 13) instead of making them.
#[allow(clippy::too_many_arguments)]
pub async fn create_turn_worktrees_from(
    store: &Store,
    git: &Git,
    root: &Path,
    defaults: &WorktreeSettings,
    turn_id: ChatTurnId,
    request: &WorktreeRequest,
    prepared: &[PreparedRepo],
    cancel: &CancellationToken,
) -> Result<ThreadWorktrees, WorktreeError> {
    let owner = Owner::Turn(turn_id);
    create_worktrees(store, git, root, defaults, owner, request, prepared, cancel).await
}

/// [`create_turn_worktrees`] for an automation command run, which has no turn: the first worktree is
/// recorded on the run.
pub async fn create_command_worktrees(
    store: &Store,
    git: &Git,
    root: &Path,
    defaults: &WorktreeSettings,
    run_id: AutomationRunId,
    request: &WorktreeRequest,
    cancel: &CancellationToken,
) -> Result<ThreadWorktrees, WorktreeError> {
    let owner = Owner::Command(run_id);
    create_worktrees(store, git, root, defaults, owner, request, &[], cancel).await
}

/// Ask again, before anything is fetched, whether an automation's run may check out its pull request:
/// the settings may have changed since the run was written. A thread's own pull request always may.
async fn may_check_out(store: &Store, owner: &Owner) -> Result<(), WorktreeError> {
    let run = match owner {
        Owner::Command(run_id) => Some(*run_id),
        Owner::Turn(turn_id) => store
            .automation_run_for_turn(*turn_id)
            .await?
            .map(|run| run.id),
    };
    if let Some(run) = run
        && let Some(why) = store.pull_check_out_refusal(run).await?
    {
        return Err(WorktreeError::CheckOutRefused(why));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn create_worktrees(
    store: &Store,
    git: &Git,
    root: &Path,
    defaults: &WorktreeSettings,
    owner: Owner,
    request: &WorktreeRequest,
    prepared: &[PreparedRepo],
    cancel: &CancellationToken,
) -> Result<ThreadWorktrees, WorktreeError> {
    if request.base.as_deref().and_then(PullBase::parse).is_some() {
        may_check_out(store, &owner).await?;
    }
    let selected = select(store, git, request.repositories(), cancel).await?;
    let Some(first) = selected.first() else {
        return Err(WorktreeError::Failed(
            "the request names no repository".to_owned(),
        ));
    };
    if !valid_branch(git, &first.primary, &request.branch, cancel).await? {
        return Err(WorktreeError::Failed(format!(
            "{:?} is not a valid branch name",
            request.branch
        )));
    }
    let several = selected.len() > 1;
    let root = if several {
        thread_root(store, first.repository.id, root, defaults).await?
    } else {
        root.to_path_buf()
    };
    let names = repo_folders(&selected);

    // The name is held until the worktrees are there.
    let (branch, layout, _reserved) =
        choose_branch(git, &selected, &names, &root, &request.branch, cancel).await?;
    let thread_folder = match &layout {
        Layout::Thread { folder, .. } => Some(folder.clone()),
        Layout::Single { .. } => None,
    };

    let runner = CommandRunner::new(ot_agents::search_path::host_env());
    let mut made: Vec<MadeWorktree> = Vec::new();
    for (index, one) in selected.iter().enumerate() {
        let (spec_root, folder) = match &layout {
            Layout::Single { folder } => (root.clone(), folder.clone()),
            Layout::Thread { folder, repos } => (folder.clone(), repos[index].clone()),
        };
        let result = create_repo_worktree_with(
            store,
            git,
            &runner,
            RepoWorktree {
                repository: &one.repository,
                defaults,
                primary: &one.primary,
                base: one.base.as_deref(),
                branch: &branch,
                root: &spec_root,
                folder: &folder,
                prepared: prepared
                    .iter()
                    .find(|ready| ready.repository_id() == one.repository.id),
            },
            cancel,
        )
        .await;
        match result {
            Ok(done) => made.push(done),
            Err(err) => {
                roll_back(store, git, &runner, &made, thread_folder.as_deref()).await;
                return Err(name_repository(err, several, &one.repository.name));
            }
        }
    }

    let checkouts: Vec<Checkout> = made.iter().map(|m| m.checkout.clone()).collect();
    let ids: Vec<_> = checkouts.iter().map(|c| c.id).collect();
    let folder_text = thread_folder
        .as_deref()
        .map(|folder| folder.to_string_lossy().into_owned());
    let recorded = async {
        let run = match owner {
            Owner::Turn(turn_id) => {
                store
                    .set_turn_targets_in_folder(turn_id, &ids, folder_text.as_deref())
                    .await?;
                store
                    .automation_run_for_turn(turn_id)
                    .await?
                    .map(|run| run.id)
            }
            Owner::Command(run_id) => Some(run_id),
        };
        if let Some(run) = run {
            store
                .set_automation_run_checkout(run, checkouts[0].id, &checkouts[0].path)
                .await?;
        }
        Ok::<(), StoreError>(())
    }
    .await;
    if let Err(err) = recorded {
        roll_back(store, git, &runner, &made, thread_folder.as_deref()).await;
        return Err(err.into());
    }
    let notices = made.into_iter().flat_map(|one| one.notices).collect();
    Ok(ThreadWorktrees {
        checkouts,
        thread_folder,
        branch,
        notices,
    })
}

/// A single failure inside a set names its repository.
fn name_repository(err: WorktreeError, several: bool, repository: &str) -> WorktreeError {
    match err {
        WorktreeError::Failed(message) if several => {
            WorktreeError::Failed(format!("{repository}: {message}"))
        }
        other => other,
    }
}

/// The root a thread folder goes under: the first repository's effective worktree location, or
/// the runner's root when it has none.
pub(crate) async fn thread_root(
    store: &Store,
    first: RepositoryId,
    fallback: &Path,
    defaults: &WorktreeSettings,
) -> Result<PathBuf, WorktreeError> {
    let settings = store
        // Only the location is used, which the project file never gives.
        .resolve_worktree_settings(Some(first), ProjectWorktreeDefaults::default(), defaults)
        .await?
        .settings;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    Ok(match settings.location.as_deref().map(str::trim) {
        Some(location) if !location.is_empty() => expand_home(location, home.as_deref()),
        _ => fallback.to_path_buf(),
    })
}

/// The first of `branch`, `branch-2`... that is free in every selected repository and whose
/// folder is free on disk, with the layout it gets.
/// The branch names being made worktrees of right now, by repository: git knows a branch only once
/// it is there, so two made at once could otherwise both pick the same one.
static TAKING: Mutex<BTreeSet<(RepositoryId, String)>> = Mutex::new(BTreeSet::new());

/// Holds a branch name in every selected repository until dropped.
#[derive(Debug)]
struct Reserved(Vec<(RepositoryId, String)>);

impl Reserved {
    /// `None` when another worktree with that branch is being made in one of the repositories.
    fn take(selected: &[Selected], branch: &str) -> Option<Self> {
        let names: Vec<_> = selected
            .iter()
            .map(|one| (one.repository.id, branch.to_owned()))
            .collect();
        let mut taking = TAKING.lock().unwrap_or_else(PoisonError::into_inner);
        if names.iter().any(|name| taking.contains(name)) {
            return None;
        }
        taking.extend(names.iter().cloned());
        Some(Self(names))
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        let mut taking = TAKING.lock().unwrap_or_else(PoisonError::into_inner);
        for name in &self.0 {
            taking.remove(name);
        }
    }
}

async fn choose_branch(
    git: &Git,
    selected: &[Selected],
    names: &[String],
    root: &Path,
    branch: &str,
    cancel: &CancellationToken,
) -> Result<(String, Layout, Reserved), WorktreeError> {
    'attempts: for attempt in 1..=MAX_COLLISIONS {
        let candidate = if attempt == 1 {
            branch.to_owned()
        } else {
            format!("{branch}-{attempt}")
        };
        let Some(reserved) = Reserved::take(selected, &candidate) else {
            continue;
        };
        for one in selected {
            if branch_taken(git, &one.primary, &candidate, cancel).await? {
                continue 'attempts;
            }
        }
        let layout = if selected.len() > 1 {
            let mut thread = slug(&candidate, 80);
            if thread.is_empty() {
                thread = "thread".to_owned();
            }
            Layout::Thread {
                folder: root.join(thread),
                repos: names.to_vec(),
            }
        } else {
            Layout::Single {
                folder: format!(
                    "{}-{}",
                    slug(&selected[0].repository.name, 40),
                    slug(&candidate, 80)
                ),
            }
        };
        let path = match &layout {
            Layout::Single { folder } => root.join(folder),
            Layout::Thread { folder, .. } => folder.clone(),
        };
        if path.exists() {
            continue;
        }
        return Ok((candidate, layout, reserved));
    }
    Err(WorktreeError::BranchesTaken {
        branch: branch.to_owned(),
        tried: MAX_COLLISIONS,
    })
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
