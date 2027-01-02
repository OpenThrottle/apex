//! The run's git worktree: where it goes, creating or reusing it, and the git steps a run takes in
//! it (status, stash, commit, squash). The shared git rules (slugs, branch names, the base ref) are
//! `ot-git`'s. Every command is a typed argv through [`Git`].

use std::path::{Path, PathBuf};

use ot_store::domain::{
    PlanId, RepositoryId, Submodules, TaskId, TaskReviewId, parse_commit_footers,
};
use tokio_util::sync::CancellationToken;

use crate::forge::ResolvedForge;
use crate::hooks::MANAGED_FILES;
#[cfg(test)]
use crate::hooks::SETTINGS_FILE;
use ot_git::custom_worktree::{
    CommandContext, CommandError, CommandRunner, clean_failed_create, verify_worktree,
};
use ot_git::{
    Git, GitError, NewWorktree, Prepared, Sparse, add_worktree, branch_of, delete_branch,
    init_submodules, is_ancestor, lock_repository, resolves, slug, stage_all,
};

/// Separates a commit's fields in `git log` output, and its records.
const FIELD: char = '\u{1f}';
const RECORD: char = '\u{1e}';

/// The ref that keeps one of a task's commits alive past the squash: in the repository the
/// worktree belongs to, until the worktree is removed (see the reaper).
pub(crate) fn task_ref(task_id: TaskId, sha: &str) -> String {
    format!("{TASK_REFS}{task_id}/{sha}")
}

/// Where [`task_ref`]s live.
pub(crate) const TASK_REFS: &str = "refs/openthrottle/tasks/";

/// A run's worktree.
#[derive(Clone, Debug)]
pub(crate) struct Workspace {
    pub(crate) path: PathBuf,
    pub(crate) branch: String,
    /// The ref the branch started from and the pull request targets: the default branch (as
    /// `origin/main`, say), or a stacked-on loop's branch.
    pub(crate) base: String,
    /// The commit `base` pointed at when the run first prepared its worktree (recorded on the run
    /// row). Every merge-base starts from this, and `base` by name only narrows it when it resolves
    /// ([`Self::base_refs`]), so the base branch being deleted locally or on the remote cannot fail
    /// the run.
    pub(crate) base_sha: String,
    /// Set when `base` is an earlier loop's branch (a chain's stacking): before the pull request
    /// opens, the runner checks whether that loop's pull request merged or its branch is gone,
    /// and if so rebases onto the default branch.
    pub(crate) stacked: Option<StackedBase>,
    /// The repository's primary checkout: fetches of the default branch run there.
    pub(crate) primary: PathBuf,
    /// The default branch's name (`main`), what a retarget moves the pull request to.
    pub(crate) default_branch: Option<String>,
    /// The forge the run's pull request goes to, and the settings it is opened under.
    pub(crate) forge: ResolvedForge,
    /// Which of the runner's own files a gitignore already ignores, so which exclude pathspecs
    /// are used: git refuses a pathspec naming an ignored file.
    pub(crate) managed_ignored: ManagedScope,
}

/// The earlier loop's branch a stacked run started from.
#[derive(Clone, Debug)]
pub(crate) struct StackedBase {
    pub(crate) branch: String,
    /// That loop's pull request, when it opened one.
    pub(crate) pr: Option<i64>,
}

/// How a rebase went.
#[derive(Debug)]
pub(crate) enum Rebased {
    /// HEAD is at this commit, on top of the new base.
    Sha(String),
    /// Git stopped on a conflict (or refused); the rebase was aborted and the branch is as it
    /// was. What git printed.
    Conflict(String),
}

/// Where a reused worktree stands against the run's base (see [`Workspace::standing`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Standing {
    /// The branch already descends from the base.
    OnBase,
    /// The branch is off the base and the tree is dirty, so aligning would lose work: the
    /// message the run is refused with.
    Refused(String),
    /// The branch is off the base with a clean tree, at `head`: aligning may move it.
    Movable { head: String },
}

/// What [`Workspace::align`] did to put a worktree's branch on the run's recorded base.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Aligned {
    /// The branch already descends from the base: nothing moved.
    OnBase,
    /// The branch had no commits of its own and was behind (or beside) the base: it was reset to
    /// the base. The commit it was at.
    Reset { from: String },
    /// The branch's own commits (those after `from`, where it left the base's history) were
    /// rebased onto the base; HEAD is now `head`.
    Rebased { from: String, head: String },
    /// Rebasing the branch's commits onto the base conflicted, so the rebase was aborted and the
    /// branch is as it was. `kept` is the base the branch really has (its merge-base with the
    /// recorded base); what git printed is `output`.
    Conflict { kept: String, output: String },
}

/// What [`Workspace::uncommit_since`] did after an agent turn.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Uncommitted {
    /// HEAD had not moved.
    Nothing,
    /// The agent's own commits since the task started were undone, their changes kept.
    Undone,
    /// The agent rebased the branch onto `onto`, a newer commit of the base branch: HEAD was
    /// kept, except `undone` commits beyond the branch's own, undone with their changes kept.
    Rebased { onto: String, undone: usize },
}

/// What [`Workspace::refresh`] did when asked to bring the branch up to date with its base branch.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refreshed {
    /// The base branch's tip (`base` at `base_sha`) is already in the branch's history: nothing
    /// moved.
    UpToDate { base: String, base_sha: String },
    /// The branch's own commits (those after `from`) were rebased onto the base branch's tip
    /// (`base` at `base_sha`); HEAD is now `head`.
    Rebased {
        base: String,
        base_sha: String,
        from: String,
        head: String,
    },
    /// Rebasing onto the base branch's tip (`base` at `base_sha`) conflicted, so the rebase was
    /// aborted (left stopped when asked to keep it) and the branch is as it was. What git printed.
    Conflict {
        base: String,
        base_sha: String,
        output: String,
    },
}

/// The pathspecs every status, add and stash is limited to: the whole tree but the runner's own
/// files ([`MANAGED_FILES`]), each left out by an exclude pathspec unless a gitignore already
/// ignores it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ManagedScope {
    /// The managed files a gitignore ignores.
    ignored: Vec<&'static str>,
}

impl ManagedScope {
    /// `.` and an exclude for each managed file no gitignore hides.
    pub(crate) fn pathspecs(&self) -> Vec<&'static str> {
        let mut specs = vec!["."];
        specs.extend(
            MANAGED_FILES
                .iter()
                .filter(|(file, _)| !self.ignored.contains(file))
                .map(|(_, exclude)| *exclude),
        );
        specs
    }

    /// Only the excludes ([`Self::pathspecs`] without `.`).
    pub(crate) fn excludes(&self) -> Vec<&'static str> {
        self.pathspecs().split_off(1)
    }
}

/// Which of the runner's own files a gitignore ignores in `worktree`.
pub(crate) async fn managed_ignored(
    git: &Git,
    worktree: &Path,
    cancel: &CancellationToken,
) -> Result<ManagedScope, GitError> {
    let mut args = vec!["check-ignore", "--"];
    args.extend(MANAGED_FILES.iter().map(|(file, _)| *file));
    let out = git.output(worktree, &args, cancel).await?;
    let ignored = MANAGED_FILES
        .iter()
        .map(|(file, _)| *file)
        .filter(|file| out.stdout.lines().any(|line| line.trim() == *file))
        .collect();
    Ok(ManagedScope { ignored })
}

/// Delete the runner's own untracked files, so that git agrees to remove `worktree`.
pub(crate) async fn remove_own_files(
    git: &Git,
    worktree: &Path,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    let mut args = vec!["ls-files", "--"];
    args.extend(MANAGED_FILES.iter().map(|(file, _)| *file));
    let tracked = git.run(worktree, &args, cancel).await?;
    let tracked: Vec<&str> = tracked.lines().map(str::trim).collect();
    crate::hooks::remove_own_files(worktree, &tracked);
    Ok(())
}

/// One commit on the run's branch.
#[derive(Clone, Debug)]
pub(crate) struct Commit {
    pub(crate) sha: String,
    pub(crate) subject: String,
    pub(crate) message: String,
}

/// How a commit attempt went.
#[derive(Debug)]
pub(crate) enum Committed {
    /// HEAD moved to this commit.
    Sha(String),
    /// Nothing changed, so nothing was committed.
    Nothing,
    /// Git or a hook refused; what it printed.
    Refused(String),
    /// The repository's commit-msg hook refused the message, even after the corrected tries; what
    /// the hook printed. A message problem, never one for the agent's fix turn.
    MessageRefused(String),
}

/// `~` and `~/…` expanded against `home`; anything else as it is.
pub(crate) fn expand_home(location: &str, home: Option<&Path>) -> PathBuf {
    let location = location.trim();
    match (location, home) {
        ("~", Some(home)) => home.to_path_buf(),
        (rest, Some(home)) if rest.starts_with("~/") => home.join(&rest[2..]),
        _ => PathBuf::from(location),
    }
}

/// `text` as one folder name: characters outside `[A-Za-z0-9._-]` become `-`. `.`, `..` and an
/// empty name are refused.
fn segment(text: &str) -> Result<String, GitError> {
    let clean: String = text
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if clean.is_empty() || clean == "." || clean == ".." {
        return Err(GitError::Failed(format!(
            "{text:?} cannot be used as a worktree folder name"
        )));
    }
    Ok(clean)
}

/// Where a new worktree goes (OT plan 4ae66d2c): `<root>/<org>/<repo>/<branch-slug>`, with org and repo from
/// the normalized remote (`https://host/org/repo`), or `<root>/<repo-name>/<branch-slug>` for a
/// repository with no remote. A remote path deeper than two levels joins its leading parts with
/// `-` into the org.
pub(crate) fn layout(
    root: &Path,
    remote_url: Option<&str>,
    repository_name: &str,
    branch: &str,
) -> Result<PathBuf, GitError> {
    let from_remote = remote_url
        .and_then(|url| url.strip_prefix("https://"))
        .and_then(|rest| rest.split_once('/'))
        .map(|(_, path)| {
            path.split('/')
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|parts| !parts.is_empty());
    let mut path = root.to_path_buf();
    match from_remote {
        Some(parts) => {
            let (repo, org) = parts.split_last().map_or(("", &[][..]), |(r, o)| (*r, o));
            if !org.is_empty() {
                let org = org
                    .iter()
                    .map(|p| segment(p))
                    .collect::<Result<Vec<_>, _>>()?;
                path.push(org.join("-"));
            }
            path.push(segment(repo)?);
        }
        None => path.push(segment(&slug(repository_name, 60))?),
    }
    let leaf = slug(branch, 80);
    path.push(if leaf.is_empty() { "branch" } else { &leaf });
    Ok(path)
}

/// Where a run's worktree goes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Placement<'a> {
    /// The repository's primary checkout, where `git worktree add` runs.
    pub(crate) primary: &'a Path,
    /// The folder a new worktree is created at (see [`layout`]).
    pub(crate) path: &'a Path,
    /// Worktrees an earlier attempt or earlier layout may have left: the first that is still on
    /// the branch is reused, wherever it is.
    pub(crate) existing: &'a [PathBuf],
    pub(crate) branch: &'a str,
    pub(crate) base: &'a str,
    pub(crate) submodules: Submodules,
    /// Which files a worktree made here holds; a reused one stays as it is.
    pub(crate) sparse: Sparse<'a>,
    /// Fill a worktree made here from this repository's cache (the `fast_clone` setting).
    pub(crate) fast_clone: Option<RepositoryId>,
}

/// Reuse the run's worktree if it still exists on its branch, else create one at the path: a new
/// branch from the base, or the existing branch when an earlier run left it. Returns the path and
/// whether it was created. Holds the repository's lock ([`lock_repository`]) throughout, so
/// concurrent loops in one repository take turns at the primary checkout.
#[cfg(test)]
pub(crate) async fn prepare(
    git: &Git,
    placement: Placement<'_>,
    cancel: &CancellationToken,
) -> Result<(PathBuf, bool), GitError> {
    // Held through the checks too: two loops of one branch must not both see no worktree and
    // both add one.
    let _locked = lock_repository(placement.primary, cancel).await?;
    if let Some(own) = own(git, &placement, cancel).await? {
        return Ok((own, false));
    }
    let made = create(git, placement, cancel).await?;
    Ok((made.path, made.created))
}

/// The first of the placement's `existing` worktrees, or the one at its path, that is still on
/// its branch. The caller holds the repository's lock.
pub(crate) async fn own(
    git: &Git,
    placement: &Placement<'_>,
    cancel: &CancellationToken,
) -> Result<Option<PathBuf>, GitError> {
    for candidate in placement
        .existing
        .iter()
        .map(PathBuf::as_path)
        .chain([placement.path])
    {
        if candidate.is_dir()
            && branch_of(git, candidate, cancel).await.as_deref() == Some(placement.branch)
        {
            return Ok(Some(candidate.to_path_buf()));
        }
    }
    Ok(None)
}

/// Bring the local copy of an open PR's branch in line with `remote` before a worktree is placed
/// for it. Fetches `<remote> <branch>` (a failed fetch, or a branch the remote no longer has,
/// leaves the local branch as it is), then:
/// - no local branch: creates it at the remote tip, so [`create`] makes a worktree of it;
/// - behind the remote: fast-forwards it, in its worktree when one exists and is clean (a dirty
///   one is left as it is);
/// - ahead of the remote: keeps it, those are commits an earlier run made after its last push;
/// - diverged only by the loop's own squash ([`only_resquashed`]): moves it to the remote tip, with
///   the worktree's uncommitted changes kept, and returns what was done for the run's output;
/// - diverged otherwise: fails, naming both shas and the worktree.
///
/// The caller holds the repository's lock.
pub(crate) async fn sync_open_branch(
    git: &Git,
    placement: &Placement<'_>,
    plan: PlanId,
    remote: &str,
    cancel: &CancellationToken,
) -> Result<Option<String>, GitError> {
    let branch = placement.branch;
    let tracking = format!("refs/remotes/{remote}/{branch}");
    let refspec = format!("+refs/heads/{branch}:{tracking}");
    let fetched = git
        .output(
            placement.primary,
            &["fetch", "--quiet", remote, &refspec],
            cancel,
        )
        .await?;
    if !fetched.success {
        tracing::warn!(branch, remote, "could not fetch the open PR's branch");
        return Ok(None);
    }
    let tip = git
        .run(
            placement.primary,
            &["rev-parse", "--verify", &format!("{tracking}^{{commit}}")],
            cancel,
        )
        .await?
        .trim()
        .to_owned();
    let local_ref = format!("refs/heads/{branch}");
    if !resolves(git, placement.primary, &local_ref, cancel).await {
        git.run(placement.primary, &["branch", branch, &tip], cancel)
            .await?;
        return Ok(None);
    }
    let local = git
        .run(
            placement.primary,
            &["rev-parse", "--verify", &format!("{local_ref}^{{commit}}")],
            cancel,
        )
        .await?
        .trim()
        .to_owned();
    if local == tip || is_ancestor(git, placement.primary, &tip, &local, cancel).await? {
        return Ok(None);
    }
    let checkout = own(git, placement, cancel).await?;
    if !is_ancestor(git, placement.primary, &local, &tip, cancel).await? {
        if only_resquashed(git, placement.primary, plan, &local, &tip, cancel).await?
            && move_to_same_tree(git, placement, checkout.as_deref(), &local, &tip, cancel).await?
        {
            return Ok(Some(format!(
                "branch {branch} had diverged from {remote}/{branch} only by the loop's own \
                 squash, with the same files: moved it from {local} to the pushed {tip}"
            )));
        }
        let at = checkout.as_deref().unwrap_or(placement.path);
        return Err(GitError::Failed(format!(
            "branch {branch} has diverged from {remote}/{branch}: local {local}, remote {tip}, \
             worktree {}",
            at.display()
        )));
    }
    match checkout {
        Some(dir) => {
            let status = git.run(&dir, &["status", "--porcelain"], cancel).await?;
            if status.trim().is_empty() {
                git.run(&dir, &["merge", "--ff-only", &tip], cancel).await?;
            }
        }
        None => {
            git.run(placement.primary, &["branch", "-f", branch, &tip], cancel)
                .await?;
        }
    }
    Ok(None)
}

/// Whether a diverged branch may go back to the remote's `tip` with nothing lost, as after a run
/// that squashed pushed work again and stopped before its push: both commits have the same tree, and
/// every commit only `local` has carries this plan's `Plan-Id:` footer, which the loop writes on all
/// of its commits. One without it is a person's.
async fn only_resquashed(
    git: &Git,
    primary: &Path,
    plan: PlanId,
    local: &str,
    tip: &str,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    let trees = git
        .run(
            primary,
            &[
                "rev-parse",
                &format!("{local}^{{tree}}"),
                &format!("{tip}^{{tree}}"),
            ],
            cancel,
        )
        .await?;
    let mut trees = trees.lines();
    if trees.next() != trees.next() {
        return Ok(false);
    }
    let log = git
        .run(
            primary,
            &[
                "log",
                "--no-show-signature",
                "--encoding=UTF-8",
                "--format=%B%x1e",
                "--end-of-options",
                &format!("{tip}..{local}"),
            ],
            cancel,
        )
        .await?;
    Ok(log
        .trim_end()
        .trim_end_matches(RECORD)
        .split(RECORD)
        .all(|message| parse_commit_footers(message).plan_ids.contains(&plan)))
}

/// Move the placement's branch from `local` to `tip`, which has the same tree. In its worktree that
/// is a soft reset: neither the index nor a file is touched, so staged and unstaged changes both stay
/// as they are. Returns false, with nothing moved, when git refuses: a merge is in progress there, or
/// the branch is checked out in a worktree the run does not know.
async fn move_to_same_tree(
    git: &Git,
    placement: &Placement<'_>,
    checkout: Option<&Path>,
    local: &str,
    tip: &str,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    let branch = placement.branch;
    let out = match checkout {
        Some(dir) => git.output(dir, &["reset", "--soft", tip], cancel).await?,
        None => {
            git.output(placement.primary, &["branch", "-f", branch, tip], cancel)
                .await?
        }
    };
    if !out.success {
        tracing::warn!(
            branch,
            local,
            tip,
            "could not move the diverged branch to the remote tip: {}",
            out.combined.trim()
        );
    }
    Ok(out.success)
}

/// Add a worktree for the placement's branch: the existing branch when an earlier run left one,
/// else a new one from the base, holding the files and submodules the settings say. The caller holds the repository's
/// lock.
///
/// A folder at the placement's path that is a worktree on another branch (a kept loop slot that
/// moved on to another plan, see [`take_over`]) is not touched: the worktree goes at the first
/// free `<path>-2`, `<path>-3`, ... instead. A folder that is not a worktree is an error.
pub(crate) async fn create(
    git: &Git,
    placement: Placement<'_>,
    cancel: &CancellationToken,
) -> Result<Prepared, GitError> {
    let Placement {
        primary,
        path,
        branch,
        base,
        submodules,
        sparse,
        fast_clone,
        ..
    } = placement;
    let mut target = path.to_path_buf();
    if path.is_dir() {
        match branch_of(git, path, cancel).await {
            Some(_) => target = free_sibling(path)?,
            None => {
                return Err(GitError::Failed(format!(
                    "{} exists but is not a worktree on {branch}",
                    path.display()
                )));
            }
        }
    }
    let path = target.as_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            GitError::Failed(format!("could not create {}: {err}", parent.display()))
        })?;
    }
    // A worktree folder deleted by hand is still registered until pruned.
    git.run(primary, &["worktree", "prune"], cancel).await?;
    let new = NewWorktree {
        primary,
        path,
        branch,
        base,
        sparse,
        fast_clone,
    };
    let mut notices = add_worktree(git, new, cancel).await?;
    notices.extend(init_submodules(git, path, submodules, cancel).await?);
    Ok(Prepared {
        path: path.to_path_buf(),
        created: true,
        notices,
    })
}

/// Make the worktree with the repository's approved `create` command instead of `git worktree
/// add`, as a chat thread does. What it holds is the command's to say. `None` when the placement's path
/// already exists, which [`create`] handles (a kept slot on another branch, or a stray folder).
/// A command that fails, times out, or leaves anything but a git working tree on the branch at the
/// path fails with its output, after taking back what it left. The caller holds the repository's
/// lock.
pub(crate) async fn create_custom(
    git: &Git,
    runner: &CommandRunner,
    command: &str,
    placement: &Placement<'_>,
    cancel: &CancellationToken,
) -> Result<Option<Prepared>, GitError> {
    let Placement {
        primary,
        path,
        branch,
        base,
        submodules,
        ..
    } = *placement;
    if path.exists() {
        return Ok(None);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            GitError::Failed(format!("could not create {}: {err}", parent.display()))
        })?;
    }
    let branch_existed = resolves(git, primary, &format!("refs/heads/{branch}"), cancel).await;
    let ctx = CommandContext {
        repo: primary,
        worktree: path,
        branch,
        base_ref: base,
    };
    let failure = match runner.run(command, ctx, cancel).await {
        Err(CommandError::Cancelled) => Some(GitError::Cancelled),
        Err(err) => Some(GitError::Failed(format!(
            "the repository's create command failed: {err}"
        ))),
        Ok(output) => match verify_worktree(git, path, branch, cancel).await {
            Ok(()) => None,
            Err(why) => {
                let output = output.trim();
                let shown = if output.is_empty() {
                    String::new()
                } else {
                    format!("\ncommand output:\n{output}")
                };
                Some(GitError::Failed(format!(
                    "the repository's create command did not make a worktree on {branch}: {why}{shown}"
                )))
            }
        },
    };
    if let Some(err) = failure {
        clean_failed_create(git, primary, path).await;
        let fresh = CancellationToken::new();
        if !branch_existed
            && resolves(git, primary, &format!("refs/heads/{branch}"), &fresh).await
            && let Err(err) = delete_branch(git, primary, branch, true, &fresh).await
        {
            tracing::warn!(%err, branch, "could not delete a branch a failed create command made");
        }
        return Err(err);
    }
    let notices = init_submodules(git, path, submodules, cancel).await?;
    Ok(Some(Prepared {
        path: path.to_path_buf(),
        created: true,
        notices: notices.into_iter().collect(),
    }))
}

/// `<path>-2`, `<path>-3`, ...: the first that does not exist.
fn free_sibling(path: &Path) -> Result<PathBuf, GitError> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    (2..100)
        .map(|n| path.with_file_name(format!("{name}-{n}")))
        .find(|candidate| !candidate.exists())
        .ok_or_else(|| {
            GitError::Failed(format!(
                "no free folder next to {} for a new worktree",
                path.display()
            ))
        })
}

/// A worktree another plan's run left behind, offered for a run to take over.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Candidate<'a> {
    pub(crate) path: &'a Path,
    /// The head commit of a settled run of it that opened a pull request, when there is one.
    pub(crate) pr_head: Option<&'a str>,
}

/// What taking a worktree over needs besides the candidate.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Takeover<'a> {
    pub(crate) primary: &'a Path,
    /// The remote the pushed check compares against, and fetches.
    pub(crate) remote: &'a str,
    /// The run's branch and the commit it starts from (the recorded base).
    pub(crate) branch: &'a str,
    pub(crate) base_sha: &'a str,
    pub(crate) submodules: Submodules,
}

/// A worktree taken over.
#[derive(Debug)]
pub(crate) struct TakenOver {
    /// The branch it was on.
    pub(crate) was: String,
    /// What `target/` held, in words ("21.3 GB", "size unknown", "none").
    pub(crate) target: String,
}

/// Move a finished plan's worktree to this run's branch, keeping its ignored files (`target/`):
/// `git checkout` of the branch from the recorded base, never a reset. A plan is finished when it
/// is `COMPLETED`, `CANCELED` or `SKIPPED` (or deleted): the caller (`take_over_slot` in the
/// runner) never offers a worktree where any plan with a run in it is `BLOCKED`, `IN_PROGRESS`,
/// `PENDING` or `QUEUED`, as that plan still expects its branch there. `Ok(Err(why))` says why
/// the worktree was left alone. It is taken only when all hold: the folder is a worktree on a
/// branch; nothing is uncommitted or untracked (ignored files and the runner's own settings file
/// aside); no `ot-loop ` stash of that branch is waiting (the runner stashes an unfinished task
/// so); and the branch is pushed: its tip is `candidate.pr_head`, or is in
/// `refs/remotes/<remote>/<branch>` (fetched first, once per `fetched`). The caller holds the
/// repository's lock and has checked that nothing in the store uses the worktree.
pub(crate) async fn take_over(
    git: &Git,
    candidate: Candidate<'_>,
    takeover: Takeover<'_>,
    fetched: &mut bool,
    cancel: &CancellationToken,
) -> Result<Result<TakenOver, String>, GitError> {
    let path = candidate.path;
    if !path.is_dir() {
        return Ok(Err("its folder is gone".to_owned()));
    }
    let Some(was) = branch_of(git, path, cancel).await else {
        return Ok(Err("it is not on a branch".to_owned()));
    };
    if was == takeover.branch {
        return Ok(Err("it is already on the run's branch".to_owned()));
    }
    let scope = managed_ignored(git, path, cancel).await?.pathspecs();
    let mut status = vec!["status", "--porcelain", "--untracked-files=all", "--"];
    status.extend_from_slice(&scope);
    if !git.run(path, &status, cancel).await?.trim().is_empty() {
        return Ok(Err("it has uncommitted or untracked changes".to_owned()));
    }
    let stashes = git
        .run(path, &["stash", "list", "--format=%gs"], cancel)
        .await?;
    let on = format!("On {was}");
    if stashes.lines().any(|line| {
        line.split_once(": ")
            .is_some_and(|(head, message)| head == on && message.starts_with("ot-loop "))
    }) {
        return Ok(Err("an unfinished task's work is stashed in it".to_owned()));
    }
    let tip = ot_git::head(git, path, cancel).await?;
    if candidate.pr_head != Some(tip.as_str()) {
        if !*fetched {
            *fetched = true;
            // Best effort: a repository with no remote, or no network, falls back to the
            // remote-tracking refs it has.
            let out = git
                .output(
                    takeover.primary,
                    &["fetch", "--quiet", takeover.remote],
                    cancel,
                )
                .await?;
            if !out.success {
                tracing::debug!(remote = takeover.remote, output = %out.combined.trim(), "fetch before taking over a worktree failed");
            }
        }
        let remote_ref = format!("refs/remotes/{}/{was}", takeover.remote);
        if !(resolves(git, path, &remote_ref, cancel).await
            && is_ancestor(git, path, &tip, &remote_ref, cancel).await?)
        {
            return Ok(Err(format!("{was} has commits that are not pushed")));
        }
    }
    let local = format!("refs/heads/{}", takeover.branch);
    // A branch an earlier run left keeps its commits: it is checked out as it is, and the
    // runner aligns it to the base like any reused branch.
    let args: Vec<&str> = if resolves(git, takeover.primary, &local, cancel).await {
        vec!["checkout", "-q", takeover.branch]
    } else {
        vec!["checkout", "-q", "-B", takeover.branch, takeover.base_sha]
    };
    let out = git.output(path, &args, cancel).await?;
    if !out.success {
        return Ok(Err(format!(
            "git could not check out {}: {}",
            takeover.branch,
            out.combined.trim()
        )));
    }
    init_submodules(git, path, takeover.submodules, cancel).await?;
    let target = match build_output_dir(path) {
        Some(dir) => target_size(dir).await,
        None => "no target/".to_owned(),
    };
    Ok(Ok(TakenOver { was, target }))
}

/// Move a worktree taken over (see [`take_over`]) from `from` to the folder a new worktree for
/// the run's branch would get: `path` when it is free, else the first free `<path>-2`,
/// `<path>-3`, ... (the rule [`create`] follows), with `git worktree move`, so nobody going by
/// the folder's name takes it for the plan that left it. `Ok(Ok(new))` is where it is now
/// (`from` itself when that already is the name); `Ok(Err(why))` says why it stayed at `from`
/// (a process holds the folder, the worktree is locked or has submodules, no name is free).
/// The caller holds the repository's lock.
pub(crate) async fn move_to(
    git: &Git,
    primary: &Path,
    from: &Path,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<Result<PathBuf, String>, GitError> {
    if from == path {
        return Ok(Ok(from.to_path_buf()));
    }
    let target = if path.exists() {
        match free_sibling(path) {
            Ok(target) => target,
            Err(err) => return Ok(Err(err.to_string())),
        }
    } else {
        path.to_path_buf()
    };
    if let Some(parent) = target.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        return Ok(Err(format!(
            "could not move it to {}: could not create {}: {err}",
            target.display(),
            parent.display()
        )));
    }
    let from_text = from.to_string_lossy();
    let target_text = target.to_string_lossy();
    let out = git
        .output(
            primary,
            &["worktree", "move", &from_text, &target_text],
            cancel,
        )
        .await?;
    if !out.success {
        return Ok(Err(format!(
            "could not move it to {}: {}",
            target.display(),
            out.combined.trim()
        )));
    }
    Ok(Ok(target))
}

/// The names cargo's build folder goes by in a worktree, in the order they are looked for:
/// the default, and the one a repository picks (`build.target-dir`) to keep macOS Spotlight out.
const BUILD_OUTPUT_DIRS: [&str; 2] = ["target", "target.noindex"];

/// The worktree's build folder: the first of [`BUILD_OUTPUT_DIRS`] in `folder` that is a real
/// directory (a symlink is never followed), or `None`.
pub(crate) fn build_output_dir(folder: &Path) -> Option<PathBuf> {
    BUILD_OUTPUT_DIRS
        .iter()
        .map(|name| folder.join(name))
        .find(|dir| std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir()))
}

/// A folder's last component, for messages (`target`, `target.noindex`).
pub(crate) fn folder_name(dir: &Path) -> String {
    dir.file_name().map_or_else(
        || "target".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// How long measuring a `target/` folder may take before it is reported as unknown.
const TARGET_WALK: std::time::Duration = std::time::Duration::from_millis(300);

/// What a `target/` folder holds, for a log line: a quick walk that gives up after
/// [`TARGET_WALK`].
async fn target_size(target: PathBuf) -> String {
    let name = folder_name(&target);
    let unknown = format!("{name}/ size unknown");
    let fallback = unknown.clone();
    tokio::task::spawn_blocking(move || {
        if !target.is_dir() {
            return format!("no {name}/");
        }
        let deadline = std::time::Instant::now() + TARGET_WALK;
        let mut total = 0_u64;
        let mut pending = vec![target];
        while let Some(dir) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if std::time::Instant::now() > deadline {
                    return unknown;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if meta.is_dir() {
                    pending.push(entry.path());
                } else {
                    total += meta.len();
                }
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let gb = total as f64 / 1_000_000_000.0;
        if gb >= 1.0 {
            format!("{name}/ {gb:.1} GB")
        } else {
            #[allow(clippy::cast_precision_loss)]
            let mb = total as f64 / 1_000_000.0;
            format!("{name}/ {mb:.0} MB")
        }
    })
    .await
    .unwrap_or(fallback)
}

/// A commit's short form, for messages.
fn short_sha(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

impl Workspace {
    /// `args`, then `--` and the pathspecs that keep the runner's own files out.
    fn scoped<'a>(&self, args: &[&'a str]) -> Vec<&'a str> {
        let mut all = args.to_vec();
        all.push("--");
        all.extend(self.managed_ignored.pathspecs());
        all
    }

    /// HEAD's sha.
    pub(crate) async fn head(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        ot_git::head(git, &self.path, cancel).await
    }

    /// Whether anything (tracked or not, outside the runner's own files) is uncommitted.
    pub(crate) async fn dirty(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        let args = self.scoped(&["status", "--porcelain", "--untracked-files=all"]);
        let status = git.run(&self.path, &args, cancel).await?;
        Ok(!status.trim().is_empty())
    }

    /// The paths with uncommitted changes (untracked files included); empty when it cannot say.
    pub(crate) async fn dirty_paths(&self, git: &Git, cancel: &CancellationToken) -> Vec<String> {
        let args = self.scoped(&["status", "--porcelain", "--untracked-files=all"]);
        match git.run(&self.path, &args, cancel).await {
            Ok(status) => status
                .lines()
                .filter_map(|line| line.get(3..))
                .map(|path| {
                    path.rsplit(" -> ")
                        .next()
                        .unwrap_or(path)
                        .trim_matches('"')
                        .to_owned()
                })
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Stash every uncommitted change, untracked files included, as `message`. Returns whether
    /// there was anything to stash.
    pub(crate) async fn stash(
        &self,
        git: &Git,
        message: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        if !self.dirty(git, cancel).await? {
            return Ok(false);
        }
        let args = self.scoped(&["stash", "push", "--include-untracked", "-m", message]);
        git.run(&self.path, &args, cancel).await?;
        Ok(true)
    }

    /// Commit everything with `message`, the repository's hooks running. Verifies HEAD moved.
    pub(crate) async fn commit(
        &self,
        git: &Git,
        message: &str,
        cancel: &CancellationToken,
    ) -> Result<Committed, GitError> {
        if !self.dirty(git, cancel).await? {
            return Ok(Committed::Nothing);
        }
        let rest = self.scoped(&[]);
        stage_all(git, &self.path, &rest, &[], cancel).await?;
        let before = self.head(git, cancel).await?;
        let out = git
            .output(&self.path, &["commit", "-m", message], cancel)
            .await?;
        if !out.success {
            return Ok(Committed::Refused(out.combined));
        }
        let after = self.head(git, cancel).await?;
        if after == before {
            return Ok(Committed::Refused(format!(
                "git commit succeeded but HEAD did not move: {}",
                out.combined.trim()
            )));
        }
        Ok(Committed::Sha(after))
    }

    /// Where the branch left the base: the merge-base of HEAD and the recorded base commit
    /// ([`Self::base_sha`]), which needs no branch to exist.
    pub(crate) async fn merge_base(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        Ok(git
            .run(&self.path, &["merge-base", "HEAD", &self.base_sha], cancel)
            .await?
            .trim()
            .to_owned())
    }

    /// The base branch's name, without the remote (`main` for `origin/main`).
    fn base_name(&self) -> &str {
        self.base
            .strip_prefix(self.forge.remote.as_str())
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(&self.base)
    }

    /// The refs that say what the base branch has now: [`Self::base`] and its copy on the remote,
    /// those that resolve here. Unlike [`Self::base_sha`] they move with it, so they also cover a
    /// base merged into the branch by hand. None when the base is the branch itself.
    async fn base_refs(&self, git: &Git, cancel: &CancellationToken) -> Vec<String> {
        let name = self.base_name();
        let mut refs = Vec::new();
        if name.is_empty() || name == self.branch || self.base.starts_with('-') {
            return refs;
        }
        for candidate in [self.base.clone(), format!("{}/{name}", self.forge.remote)] {
            if !refs.contains(&candidate) && resolves(git, &self.path, &candidate, cancel).await {
                refs.push(candidate);
            }
        }
        refs
    }

    /// Fetch the base branch, so [`Self::base_refs`] know what it has now. The branch does not
    /// move, and a failed fetch leaves what is local.
    pub(crate) async fn fetch_base(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<(), GitError> {
        let _locked = lock_repository(&self.primary, cancel).await?;
        let remote = self.forge.remote.as_str();
        match ot_git::base_ref(
            git,
            &self.primary,
            Some(self.base_name()),
            remote,
            true,
            cancel,
        )
        .await
        {
            Err(GitError::Cancelled) => Err(GitError::Cancelled),
            Err(err) => {
                tracing::warn!(base = self.base, %err, "could not fetch the base branch");
                Ok(())
            }
            Ok(_) => Ok(()),
        }
    }

    /// The last commit the branch shares with the base: [`Self::merge_base`], or the merge-base with
    /// one of `bases` when that is further along the branch, as after a merge of the base into it.
    async fn fork_point(
        &self,
        git: &Git,
        bases: &[String],
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        let mut fork = self.merge_base(git, cancel).await?;
        for base in bases {
            let out = git
                .output(&self.path, &["merge-base", "HEAD", base], cancel)
                .await?;
            let shared = out.stdout.trim();
            if out.success && is_ancestor(git, &self.path, &fork, shared, cancel).await? {
                shared.clone_into(&mut fork);
            }
        }
        Ok(fork)
    }

    /// `git diff --stat` of the branch's changes since it left the base ([`Self::fork_point`]).
    pub(crate) async fn diff_stat(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        let bases = self.base_refs(git, cancel).await;
        let base = self.fork_point(git, &bases, cancel).await?;
        let range = format!("{base}..HEAD");
        Ok(git
            .run(
                &self.path,
                &["diff", "--stat", "--no-color", "--end-of-options", &range],
                cancel,
            )
            .await?
            .trim_end()
            .to_owned())
    }

    /// Move the branch's own commits (those after `upstream`) onto `onto`: `git rebase --onto
    /// <onto> <upstream>`. A conflict aborts the rebase, leaving the branch as it was.
    pub(crate) async fn rebase_onto(
        &self,
        git: &Git,
        onto: &str,
        upstream: &str,
        cancel: &CancellationToken,
    ) -> Result<Rebased, GitError> {
        self.rebase_onto_keeping(git, onto, upstream, false, cancel)
            .await
    }

    /// [`Self::rebase_onto`]; with `keep_conflict` a conflict leaves the rebase stopped in the
    /// worktree for an agent to resolve (see [`Self::abort_rebase`]).
    pub(crate) async fn rebase_onto_keeping(
        &self,
        git: &Git,
        onto: &str,
        upstream: &str,
        keep_conflict: bool,
        cancel: &CancellationToken,
    ) -> Result<Rebased, GitError> {
        let out = git
            .output(
                &self.path,
                &["rebase", "--no-autostash", "--onto", onto, upstream],
                cancel,
            )
            .await?;
        if out.success {
            return Ok(Rebased::Sha(self.head(git, cancel).await?));
        }
        if !keep_conflict {
            self.abort_rebase(git, cancel).await?;
        }
        Ok(Rebased::Conflict(out.combined))
    }

    /// `git rebase --abort`, logging a failure (there may be no rebase to abort).
    pub(crate) async fn abort_rebase(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<(), GitError> {
        let aborted = git
            .output(&self.path, &["rebase", "--abort"], cancel)
            .await?;
        if !aborted.success {
            tracing::warn!(path = %self.path.display(), output = %aborted.combined.trim(), "could not abort a failed rebase");
        }
        Ok(())
    }

    /// Whether a rebase is stopped in this worktree.
    pub(crate) async fn rebase_in_progress(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        for dir in ["rebase-merge", "rebase-apply"] {
            let path = git
                .run(&self.path, &["rev-parse", "--git-path", dir], cancel)
                .await?;
            if self.path.join(path.trim()).exists() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The paths a stopped rebase left conflicted.
    pub(crate) async fn conflicted_files(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, GitError> {
        Ok(git
            .run(
                &self.path,
                &["diff", "--name-only", "--diff-filter=U"],
                cancel,
            )
            .await?
            .lines()
            .map(str::to_owned)
            .collect())
    }

    /// Bring the branch up to date with its base branch: fetch it (from the forge's remote, unless
    /// the base is a stacked-on loop's local branch, which is this daemon's own work), resolve its
    /// tip, and rebase the branch's own commits (those after where it left the recorded base)
    /// onto it. A conflict aborts the rebase and leaves the branch as it was. The caller records
    /// the new base; this only moves the branch.
    pub(crate) async fn refresh(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<Refreshed, GitError> {
        self.refresh_noting(git, false, cancel)
            .await
            .map(|(refreshed, _)| refreshed)
    }

    /// [`Self::refresh`], also returning why the fetch failed when it did: the branch is then
    /// rebased onto what is local.
    pub(crate) async fn refresh_noting(
        &self,
        git: &Git,
        keep_conflict: bool,
        cancel: &CancellationToken,
    ) -> Result<(Refreshed, Option<String>), GitError> {
        let remote = self.forge.remote.as_str();
        let (name, from_remote) = match &self.stacked {
            Some(stacked) => (stacked.branch.as_str(), false),
            None => (self.base_name(), true),
        };
        // Fetching writes the primary checkout's refs and `FETCH_HEAD`: one loop at a time.
        let locked = lock_repository(&self.primary, cancel).await?;
        let (base, fetch_failure) =
            ot_git::base_ref_noting(git, &self.primary, Some(name), remote, from_remote, cancel)
                .await?;
        let object = format!("{base}^{{commit}}");
        let base_sha = git
            .run(
                &self.primary,
                &["rev-parse", "--verify", "--end-of-options", &object],
                cancel,
            )
            .await?
            .trim()
            .to_owned();
        drop(locked);
        let head = self.head(git, cancel).await?;
        if is_ancestor(git, &self.path, &base_sha, &head, cancel).await? {
            return Ok((Refreshed::UpToDate { base, base_sha }, fetch_failure));
        }
        // Commits the base already has, merged in by hand, are not replayed: a copy with a new sha
        // would count as the branch's own.
        let from = self
            .fork_point(git, std::slice::from_ref(&base_sha), cancel)
            .await?;
        Ok((
            match self
                .rebase_onto_keeping(git, &base_sha, &from, keep_conflict, cancel)
                .await?
            {
                Rebased::Sha(head) => Refreshed::Rebased {
                    base,
                    base_sha,
                    from,
                    head,
                },
                Rebased::Conflict(output) => Refreshed::Conflict {
                    base,
                    base_sha,
                    output,
                },
            },
            fetch_failure,
        ))
    }

    /// Where a reused worktree stands against the run's recorded base, read only: nothing is
    /// fetched, reset, checked out or rebased. [`Self::align`] acts on it at claim time, and
    /// `loop.start` asks it first so a refusal is heard when the user presses Start.
    pub(crate) async fn standing(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<Standing, GitError> {
        let head = self.head(git, cancel).await?;
        if is_ancestor(git, &self.path, &self.base_sha, &head, cancel).await? {
            return Ok(Standing::OnBase);
        }
        if self.dirty(git, cancel).await? {
            return Ok(Standing::Refused(format!(
                "the reused worktree {} has uncommitted changes and its branch {} is at {}, not \
                 on the run's base {}: commit, stash or discard them, then retry",
                self.path.display(),
                self.branch,
                short_sha(&head),
                short_sha(&self.base_sha)
            )));
        }
        Ok(Standing::Movable { head })
    }

    /// Put a reused branch on the recorded base ([`Self::base_sha`]). A branch that already
    /// descends from it is left alone. Otherwise, with a clean tree: a branch with no commits
    /// beyond the base's history is reset to it, and one with commits has them rebased onto it
    /// (a conflict aborts the rebase and reports the base the branch really has). A dirty tree
    /// that would have to move is refused, so nothing uncommitted is lost.
    ///
    /// The branch's own commits are those after the merge-base with the base, or after the first
    /// of `forked_at` (bases earlier runs recorded for the branch, newest first) that is further
    /// along the branch than that: the commits of a stacked-on branch, squash-merged since, are
    /// not replayed.
    pub(crate) async fn align(
        &self,
        git: &Git,
        forked_at: &[String],
        cancel: &CancellationToken,
    ) -> Result<Aligned, GitError> {
        let head = match self.standing(git, cancel).await? {
            Standing::OnBase => return Ok(Aligned::OnBase),
            Standing::Refused(why) => return Err(GitError::Failed(why)),
            Standing::Movable { head } => head,
        };
        let mut fork = self.merge_base(git, cancel).await?;
        for sha in forked_at {
            if *sha != fork
                && resolves(git, &self.path, sha, cancel).await
                && is_ancestor(git, &self.path, &fork, sha, cancel).await?
                && is_ancestor(git, &self.path, sha, &head, cancel).await?
            {
                fork.clone_from(sha);
                break;
            }
        }
        if fork == head {
            git.run(
                &self.path,
                &["reset", "-q", "--hard", &self.base_sha],
                cancel,
            )
            .await?;
            return Ok(Aligned::Reset { from: head });
        }
        match self.rebase_onto(git, &self.base_sha, &fork, cancel).await? {
            Rebased::Sha(moved) => Ok(Aligned::Rebased {
                from: fork,
                head: moved,
            }),
            Rebased::Conflict(output) => Ok(Aligned::Conflict { kept: fork, output }),
        }
    }

    /// The branch's own commits, oldest first: those neither the recorded base nor the base branch
    /// as it is now ([`Self::base_refs`]) has. The recorded base alone is not enough: a branch with
    /// an open pull request keeps it, and a later merge of the base would then bring in everyone
    /// else's commits.
    ///
    /// A merge commit is left out, since what it merged is listed or on the base, unless it carries
    /// a `Task-Id:`: the runner made that one, committing a task whose agent left a merge open.
    pub(crate) async fn commits(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<Vec<Commit>, GitError> {
        let base = self.merge_base(git, cancel).await?;
        let mut args = vec![
            "log".to_owned(),
            "--reverse".to_owned(),
            "--no-show-signature".to_owned(),
            "--encoding=UTF-8".to_owned(),
            "--format=%H%x1f%P%x1f%s%x1f%B%x1e".to_owned(),
            "--end-of-options".to_owned(),
            format!("{base}..HEAD"),
        ];
        for known in self.base_refs(git, cancel).await {
            args.push(format!("^{known}"));
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let log = git.run(&self.path, &args, cancel).await?;
        Ok(log
            .split(RECORD)
            .filter_map(|record| {
                let mut fields = record.trim_start_matches('\n').splitn(4, FIELD);
                let (Some(sha), Some(parents), Some(subject), Some(message)) =
                    (fields.next(), fields.next(), fields.next(), fields.next())
                else {
                    return None;
                };
                if parents.contains(' ') && parse_commit_footers(message).task_ids.is_empty() {
                    return None;
                }
                Some(Commit {
                    sha: sha.to_owned(),
                    subject: subject.to_owned(),
                    message: message.trim().to_owned(),
                })
            })
            .collect())
    }

    /// Keep `sha` alive as the task's work, whatever becomes of the branch: the squash at the end
    /// of a run and a rebase both leave it behind.
    pub(crate) async fn keep_task_commit(
        &self,
        git: &Git,
        task_id: TaskId,
        sha: &str,
        cancel: &CancellationToken,
    ) -> Result<(), GitError> {
        let name = task_ref(task_id, sha);
        git.run(&self.path, &["update-ref", &name, sha], cancel)
            .await?;
        Ok(())
    }

    /// Whether a commit on the branch carries `Task-Id: <task_id>`.
    pub(crate) async fn has_task_commit(
        &self,
        git: &Git,
        task_id: TaskId,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        Ok(self.commits(git, cancel).await?.iter().any(|commit| {
            parse_commit_footers(&commit.message)
                .task_ids
                .contains(&task_id)
        }))
    }

    /// Whether a commit on the branch answers review round `round`: it carries
    /// `Review-Id: <round>`.
    pub(crate) async fn has_review_commit(
        &self,
        git: &Git,
        round: TaskReviewId,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        let footer = format!("Review-Id: {round}");
        Ok(self
            .commits(git, cancel)
            .await?
            .iter()
            .any(|commit| commit.message.lines().any(|line| line.trim() == footer)))
    }

    /// Undo commits the agent made on its own since `start` (the task's starting HEAD), keeping
    /// their changes in the tree. Only commits that descend from `start` are undone. When `start`
    /// is no longer in HEAD's history but HEAD sits on a newer commit of the base branch
    /// ([`Self::base`]) that descends from the recorded base, the agent rebased: HEAD is kept,
    /// bar any commits beyond the branch's own (rebased) ones, and the new base is reported for
    /// the caller to record.
    pub(crate) async fn uncommit_since(
        &self,
        git: &Git,
        start: &str,
        cancel: &CancellationToken,
    ) -> Result<Uncommitted, GitError> {
        let head = self.head(git, cancel).await?;
        if head == start {
            return Ok(Uncommitted::Nothing);
        }
        if !is_ancestor(git, &self.path, start, &head, cancel).await?
            && let Some(onto) = self.rebased_onto(git, &head, cancel).await?
        {
            let own = self.count(git, &self.base_sha, start, cancel).await?;
            let now = self.count(git, &onto, &head, cancel).await?;
            let undone = now.saturating_sub(own);
            if undone > 0 {
                let back = format!("HEAD~{undone}");
                git.run(&self.path, &["reset", "--soft", &back], cancel)
                    .await?;
            }
            return Ok(Uncommitted::Rebased { onto, undone });
        }
        git.run(&self.path, &["reset", "--soft", start], cancel)
            .await?;
        Ok(Uncommitted::Undone)
    }

    /// The newer base commit `head` was rebased onto: its merge-base with the base branch, when
    /// that descends from (and is not) the recorded base. `None` when the base branch does not
    /// resolve here or HEAD is not on a newer commit of it.
    async fn rebased_onto(
        &self,
        git: &Git,
        head: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, GitError> {
        let out = git
            .output(&self.path, &["merge-base", head, &self.base], cancel)
            .await?;
        if !out.success {
            return Ok(None);
        }
        let onto = out.stdout.trim().to_owned();
        if onto.is_empty()
            || onto == self.base_sha
            || !is_ancestor(git, &self.path, &self.base_sha, &onto, cancel).await?
        {
            return Ok(None);
        }
        Ok(Some(onto))
    }

    /// How many commits are in `to` but not in `from`.
    async fn count(
        &self,
        git: &Git,
        from: &str,
        to: &str,
        cancel: &CancellationToken,
    ) -> Result<usize, GitError> {
        let range = format!("{from}..{to}");
        let out = git
            .run(&self.path, &["rev-list", "--count", &range], cancel)
            .await?;
        out.trim()
            .parse()
            .map_err(|err| GitError::Failed(format!("git rev-list --count {range}: {err}")))
    }

    /// The tip of the branch on its remote, as last fetched or pushed here; `None` when the
    /// branch was never seen there.
    async fn pushed_tip(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, GitError> {
        let tracking = format!(
            "refs/remotes/{}/{}^{{commit}}",
            self.forge.remote, self.branch
        );
        let out = git
            .output(
                &self.path,
                &["rev-parse", "--verify", "--quiet", &tracking],
                cancel,
            )
            .await?;
        Ok(out.success.then(|| out.stdout.trim().to_owned()))
    }

    /// Whether there is nothing to squash because the remote has it all: HEAD is the pushed tip
    /// and nothing is staged on top. Squashing then would only give pushed commits a new sha, and
    /// a run stopped before its push would leave the branch diverged from the remote.
    pub(crate) async fn already_pushed(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        let head = self.head(git, cancel).await?;
        if self.pushed_tip(git, cancel).await?.as_deref() != Some(head.as_str()) {
            return Ok(false);
        }
        let staged = git
            .run(&self.path, &["diff", "--cached", "--name-only"], cancel)
            .await?;
        Ok(staged.trim().is_empty())
    }

    /// HEAD's whole commit message.
    pub(crate) async fn head_message(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        let args = [
            "log",
            "-1",
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=%B",
        ];
        Ok(git.run(&self.path, &args, cancel).await?.trim().to_owned())
    }

    /// The commit the squash goes on: the branch's pushed tip when that sits between the base
    /// ([`Self::own_base`]) and HEAD, else the base. Commits already pushed are never squashed
    /// away, since the push does not force.
    pub(crate) async fn squash_base(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        let base = self.own_base(git, cancel).await?;
        if let Some(pushed) = self.pushed_tip(git, cancel).await?
            && is_ancestor(git, &self.path, &base, &pushed, cancel).await?
            && is_ancestor(git, &self.path, &pushed, "HEAD", cancel).await?
        {
            return Ok(pushed);
        }
        Ok(base)
    }

    /// Where the branch's own commits start: the run's recorded base ([`Self::base_sha`], moved by
    /// an alignment or a kept rebase), when HEAD descends from it. With no base recorded, or one
    /// HEAD does not descend from, it falls back to the merge-base, so the squash never rewrites
    /// the tree back to a commit outside the branch's history.
    async fn own_base(&self, git: &Git, cancel: &CancellationToken) -> Result<String, GitError> {
        let recorded = self.base_sha.trim();
        if !recorded.is_empty() {
            if is_ancestor(git, &self.path, recorded, "HEAD", cancel).await? {
                return Ok(recorded.to_owned());
            }
            tracing::warn!(
                path = %self.path.display(),
                base = recorded,
                "HEAD does not descend from the recorded base; squashing onto the merge-base"
            );
            return self.merge_base(git, cancel).await;
        }
        let out = git
            .output(&self.path, &["merge-base", "HEAD", &self.base], cancel)
            .await?;
        if !out.success {
            return Err(GitError::Failed(format!(
                "no base is recorded and HEAD has no merge-base with {:?}: {}",
                self.base,
                out.combined.trim()
            )));
        }
        Ok(out.stdout.trim().to_owned())
    }

    /// Whether HEAD is the only commit after the base ([`Self::own_base`]), merges and the base's own
    /// commits counted: the branch already has the shape a squash gives it.
    pub(crate) async fn is_one_commit(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        let base = self.own_base(git, cancel).await?;
        Ok(self.count(git, &base, "HEAD", cancel).await? == 1)
    }

    /// Squash the branch's commits into one with `message`: a soft reset to
    /// [`Self::squash_base`], then one commit. If the commit is refused, the branch is put
    /// back as it was.
    pub(crate) async fn squash(
        &self,
        git: &Git,
        message: &str,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        let base = self.squash_base(git, cancel).await?;
        let before = self.head(git, cancel).await?;
        git.run(&self.path, &["reset", "--soft", &base], cancel)
            .await?;
        let out = git
            .output(&self.path, &["commit", "-m", message], cancel)
            .await?;
        if !out.success {
            git.run(&self.path, &["reset", "--soft", &before], cancel)
                .await?;
            return Err(GitError::Failed(format!(
                "the squash commit was refused: {}",
                out.combined.trim()
            )));
        }
        self.head(git, cancel).await
    }
}

/// Whether `output` (a refused `git commit`'s) says the **commit-msg** hook refused the message,
/// as opposed to a pre-commit hook (lint-staged, a formatter) refusing the code. Git itself does
/// not name the hook; husky does (`husky - commit-msg script failed`), and commitlint prints
/// one `✖ … [rule]` line per broken rule. A pre-commit failure is never a message problem.
pub(crate) fn commit_msg_refused(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    if lower.contains("pre-commit script failed") || lower.contains("pre-commit hook") {
        return false;
    }
    lower.contains("commit-msg") || !failed_rules(output).is_empty()
}

/// The rules a commit lint reported broken in `output`: the `[rule]` at the end of each `✖` line
/// (`✖ scope may not be empty [scope-empty]` is `scope-empty`).
pub(crate) fn failed_rules(output: &str) -> Vec<String> {
    let mut rules: Vec<String> = Vec::new();
    for line in output.lines() {
        let line = line.trim_end();
        if !line.contains(['✖', '✗', '×']) {
            continue;
        }
        let Some(inner) = line.strip_suffix(']').and_then(|l| l.rsplit_once('[')) else {
            continue;
        };
        let rule = inner.1;
        if !rule.is_empty()
            && rule
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && !rules.iter().any(|r| r == rule)
        {
            rules.push(rule.to_owned());
        }
    }
    rules
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMITLINT: &str = "💬 Pre Commit\n  - Lint Staged\n💬 Commit Lint\n⧗   input: docs: add x\n\
        ✖   scope may not be empty [scope-empty]\n\
        ✖   header must not be longer than 100 characters, current length is 105 [header-max-length]\n\
        ✖   found 2 problems, 0 warnings\nhusky - commit-msg script failed (code 1)";

    #[test]
    fn a_commit_lint_refusal_is_a_commit_msg_refusal_with_its_rules() {
        assert!(commit_msg_refused(COMMITLINT));
        assert_eq!(
            failed_rules(COMMITLINT),
            ["scope-empty", "header-max-length"]
        );
    }

    #[test]
    fn a_pre_commit_failure_is_not_a_message_refusal() {
        let output =
            "💬 Pre Commit\n✖ eslint found 3 errors\nhusky - pre-commit script failed (code 1)";
        assert!(!commit_msg_refused(output));
        assert!(!commit_msg_refused("fatal: unable to write new index file"));
        assert!(failed_rules(output).is_empty());
    }

    use std::process::Command;
    use std::sync::Arc;

    use ot_git::base_ref;

    use anyhow::{Context, ensure};

    /// Run real git in `dir`, with an identity set.
    fn sh(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .output()?;
        ensure!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    fn commit(dir: &Path, file: &str, text: &str) -> anyhow::Result<String> {
        std::fs::write(dir.join(file), text)?;
        sh(dir, &["add", "."])?;
        sh(dir, &["commit", "-q", "-m", text])?;
        sh(dir, &["rev-parse", "HEAD"])
    }

    /// A git that allows `file://` submodules, as a developer's machine may.
    fn test_git(dir: &Path) -> anyhow::Result<Git> {
        let script = dir.join("git-test");
        std::fs::write(
            &script,
            "#!/bin/sh\nexec git -c protocol.file.allow=always -c user.name=T \
             -c user.email=t@example.com \"$@\"\n",
        )?;
        ot_platform::files::set_mode(&script, 0o755)?;
        Ok(Git::new(script))
    }

    /// A bare remote `remote.git` and a clone `repo` of it on `main`, one commit each.
    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        remote: PathBuf,
        repo: PathBuf,
    }

    fn fixture() -> anyhow::Result<Fixture> {
        let dir = tempfile::tempdir()?;
        let root = ot_platform::files::canonicalize(dir.path())?;
        let remote = root.join("remote.git");
        let repo = root.join("repo");
        std::fs::create_dir_all(&remote)?;
        sh(&remote, &["init", "-q", "--bare", "-b", "main"])?;
        std::fs::create_dir_all(&repo)?;
        sh(&repo, &["init", "-q", "-b", "main"])?;
        commit(&repo, "a.txt", "first")?;
        sh(
            &repo,
            &["remote", "add", "origin", &remote.to_string_lossy()],
        )?;
        sh(&repo, &["push", "-q", "-u", "origin", "main"])?;
        Ok(Fixture {
            _dir: dir,
            root,
            remote,
            repo,
        })
    }

    /// Move the remote's main ahead by one commit, from a second clone. Returns the new tip.
    fn advance_remote(f: &Fixture) -> anyhow::Result<String> {
        let other = f.root.join("other");
        sh(
            &f.root,
            &[
                "clone",
                "-q",
                &f.remote.to_string_lossy(),
                &other.to_string_lossy(),
            ],
        )?;
        let tip = commit(&other, "b.txt", "second")?;
        sh(&other, &["push", "-q", "origin", "main"])?;
        Ok(tip)
    }

    async fn base(f: &Fixture, from_remote: bool) -> anyhow::Result<String> {
        Ok(base_ref(
            &Git::new("git"),
            &f.repo,
            Some("main"),
            "origin",
            from_remote,
            &CancellationToken::new(),
        )
        .await?)
    }

    #[tokio::test]
    async fn create_custom_runs_the_command_and_verifies_the_worktree() -> anyhow::Result<()> {
        let f = fixture()?;
        let path = f.root.join("custom-wt");
        let runner = CommandRunner::new(vec![(
            "PATH".into(),
            std::env::var_os("PATH").unwrap_or_default(),
        )]);
        let placement = Placement {
            primary: &f.repo,
            path: &path,
            existing: &[],
            branch: "ot/custom",
            base: "main",
            submodules: Submodules::None,
            sparse: Sparse::Off,
            fast_clone: None,
        };
        let command = r#"git worktree add -b "$OT_BRANCH" "$OT_WORKTREE_PATH" "$OT_BASE_REF" && touch "$OT_WORKTREE_PATH/made-by-stub""#;
        let made = create_custom(
            &Git::new("git"),
            &runner,
            command,
            &placement,
            &CancellationToken::new(),
        )
        .await?;
        assert_eq!(
            made,
            Some(Prepared {
                path: path.clone(),
                created: true,
                notices: Vec::new(),
            })
        );
        assert!(path.join("made-by-stub").exists());

        // A path that exists is left to the built-in create.
        let again = create_custom(
            &Git::new("git"),
            &runner,
            command,
            &placement,
            &CancellationToken::new(),
        )
        .await?;
        assert_eq!(again, None);

        // A command that makes nothing fails, and a branch it made is taken back.
        let other = f.root.join("nothing");
        let placement = Placement {
            path: &other,
            branch: "ot/nothing",
            ..placement
        };
        let err = create_custom(
            &Git::new("git"),
            &runner,
            "git branch \"$OT_BRANCH\" \"$OT_BASE_REF\"",
            &placement,
            &CancellationToken::new(),
        )
        .await
        .expect_err("no worktree was made");
        assert!(err.to_string().contains("did not make a worktree"), "{err}");
        assert!(
            !resolves(
                &Git::new("git"),
                &f.repo,
                "refs/heads/ot/nothing",
                &CancellationToken::new()
            )
            .await
        );
        Ok(())
    }

    #[tokio::test]
    async fn start_from_remote_branches_at_the_remote_tip() -> anyhow::Result<()> {
        let f = fixture()?;
        let tip = advance_remote(&f)?;
        assert_ne!(sh(&f.repo, &["rev-parse", "main"])?, tip);

        let base_on = base(&f, true).await?;
        assert_eq!(base_on, "origin/main");
        assert_eq!(sh(&f.repo, &["rev-parse", &base_on])?, tip);

        let path = f.root.join("wt");
        let (path, created) = prepare(
            &Git::new("git"),
            Placement {
                primary: &f.repo,
                path: &path,
                existing: &[],
                branch: "ot/x",
                base: &base_on,
                submodules: Submodules::None,
                sparse: Sparse::Off,
                fast_clone: None,
            },
            &CancellationToken::new(),
        )
        .await?;
        assert!(created);
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, tip);
        Ok(())
    }

    #[tokio::test]
    async fn without_start_from_remote_the_local_branch_is_used() -> anyhow::Result<()> {
        let f = fixture()?;
        let tip = advance_remote(&f)?;
        assert_eq!(base(&f, false).await?, "main");
        // Nothing was fetched.
        assert_ne!(sh(&f.repo, &["rev-parse", "origin/main"])?, tip);
        Ok(())
    }

    #[tokio::test]
    async fn the_base_falls_back_upstream_then_remote_then_local() -> anyhow::Result<()> {
        let f = fixture()?;
        // Upstream: main tracks a differently named remote branch.
        sh(&f.repo, &["push", "-q", "origin", "main:trunk"])?;
        sh(
            &f.repo,
            &["branch", "-q", "--set-upstream-to=origin/trunk", "main"],
        )?;
        sh(&f.repo, &["fetch", "-q", "origin", "trunk"])?;
        assert_eq!(base(&f, true).await?, "origin/trunk");

        // <remote>/<name>: no upstream configured.
        sh(&f.repo, &["branch", "-q", "--unset-upstream", "main"])?;
        assert_eq!(base(&f, true).await?, "origin/main");

        // Local: the remote is gone.
        sh(&f.repo, &["remote", "remove", "origin"])?;
        assert_eq!(base(&f, true).await?, "main");
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_fetch_falls_back_instead_of_failing() -> anyhow::Result<()> {
        let f = fixture()?;
        std::fs::remove_dir_all(&f.remote)?;
        // The remote is configured but unreachable: the stale tracking ref is used.
        assert_eq!(base(&f, true).await?, "origin/main");
        // With no tracking ref either, the local branch is.
        sh(&f.repo, &["update-ref", "-d", "refs/remotes/origin/main"])?;
        sh(&f.repo, &["branch", "-q", "--unset-upstream", "main"])?;
        assert_eq!(base(&f, true).await?, "main");
        Ok(())
    }

    /// A repository whose `main` has a submodule that itself has one.
    fn with_submodules(f: &Fixture) -> anyhow::Result<()> {
        let leaf = f.root.join("leaf");
        let mid = f.root.join("mid");
        for dir in [&leaf, &mid] {
            std::fs::create_dir_all(dir)?;
            sh(dir, &["init", "-q", "-b", "main"])?;
        }
        commit(&leaf, "leaf.txt", "leaf")?;
        sh(
            &mid,
            &["submodule", "add", "-q", &leaf.to_string_lossy(), "leaf"],
        )?;
        sh(&mid, &["commit", "-q", "-m", "add leaf"])?;
        sh(
            &f.repo,
            &["submodule", "add", "-q", &mid.to_string_lossy(), "mid"],
        )?;
        sh(&f.repo, &["commit", "-q", "-m", "add mid"])?;
        Ok(())
    }

    async fn worktree_with(
        f: &Fixture,
        git: &Git,
        name: &str,
        submodules: Submodules,
    ) -> anyhow::Result<PathBuf> {
        let path = f.root.join(name);
        let (path, _) = prepare(
            git,
            Placement {
                primary: &f.repo,
                path: &path,
                existing: &[],
                branch: name,
                base: "main",
                submodules,
                sparse: Sparse::Off,
                fast_clone: None,
            },
            &CancellationToken::new(),
        )
        .await?;
        Ok(path)
    }

    #[tokio::test]
    async fn submodules_are_initialised_as_set() -> anyhow::Result<()> {
        let f = fixture()?;
        with_submodules(&f)?;
        let git = test_git(&f.root)?;

        let none = worktree_with(&f, &git, "none", Submodules::None).await?;
        assert!(!none.join("mid/.git").exists());

        let top = worktree_with(&f, &git, "top", Submodules::Top).await?;
        assert!(top.join("mid/.git").exists());
        assert!(!top.join("mid/leaf/leaf.txt").exists());

        let deep = worktree_with(&f, &git, "deep", Submodules::Recursive).await?;
        assert!(deep.join("mid/leaf/leaf.txt").exists());
        Ok(())
    }

    #[tokio::test]
    async fn a_submodule_failure_does_not_fail_the_worktree() -> anyhow::Result<()> {
        let f = fixture()?;
        with_submodules(&f)?;
        // The default git refuses file:// submodules; the worktree is still made.
        let path = worktree_with(&f, &Git::new("git"), "plain", Submodules::Top).await?;
        assert!(path.join("a.txt").exists());
        Ok(())
    }

    #[test]
    fn layout_is_org_repo_branch_with_sanitised_segments() -> anyhow::Result<()> {
        let root = Path::new(ot_platform::abs!("/w"));
        assert_eq!(
            layout(
                root,
                Some("https://github.com/acme/app"),
                "app",
                "ot/Fix It-1a2b"
            )?,
            Path::new(ot_platform::abs!("/w/acme/app/ot-fix-it-1a2b"))
        );
        assert_eq!(
            layout(root, None, "My Repo!", "ot/x")?,
            Path::new(ot_platform::abs!("/w/my-repo/ot-x"))
        );
        assert_eq!(
            layout(root, Some("https://gitlab.com/g/sub/app"), "app", "b")?,
            Path::new(ot_platform::abs!("/w/g-sub/app/b"))
        );
        assert_eq!(
            layout(root, Some("https://h/a b/c$d"), "x", "b")?,
            Path::new(ot_platform::abs!("/w/a-b/c-d/b"))
        );
        assert!(layout(root, Some("https://h/org/.."), "x", "b").is_err());
        assert!(layout(root, Some("https://h/../repo"), "x", "b").is_err());
        assert!(layout(root, Some("https://h/./repo"), "x", "b").is_err());
        Ok(())
    }

    #[test]
    fn home_is_expanded() {
        let home = Path::new("/home/me");
        assert_eq!(
            expand_home("~/.openthrottle/worktrees", Some(home)),
            Path::new("/home/me/.openthrottle/worktrees")
        );
        assert_eq!(expand_home("~", Some(home)), home);
        assert_eq!(expand_home("/srv/w", Some(home)), Path::new("/srv/w"));
        assert_eq!(expand_home("~x/w", Some(home)), Path::new("~x/w"));
    }

    #[tokio::test]
    async fn an_old_layout_worktree_is_still_reused() -> anyhow::Result<()> {
        let f = fixture()?;
        let old = f.root.join("old-root/repo-ot-x");
        std::fs::create_dir_all(old.parent().context("parent")?)?;
        sh(
            &f.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "ot/x",
                &old.to_string_lossy(),
                "main",
            ],
        )?;
        let new = layout(
            &f.root.join("new-root"),
            Some("https://github.com/acme/app"),
            "app",
            "ot/x",
        )?;
        let (path, created) = prepare(
            &Git::new("git"),
            Placement {
                primary: &f.repo,
                path: &new,
                existing: &[f.root.join("missing"), old.clone()],
                branch: "ot/x",
                base: "main",
                submodules: Submodules::None,
                sparse: Sparse::Off,
                fast_clone: None,
            },
            &CancellationToken::new(),
        )
        .await?;
        assert!(!created);
        assert_eq!(path, old);
        assert!(!new.exists());
        Ok(())
    }

    /// Prepare `branch` at `<root>/wt/<branch slug>` in `f.repo`, from main.
    async fn prepare_branch(
        f: &Fixture,
        branch: &'static str,
    ) -> Result<(PathBuf, bool), GitError> {
        let path = f.root.join("wt").join(slug(branch, 80));
        prepare(
            &Git::new("git"),
            Placement {
                primary: &f.repo,
                path: &path,
                existing: &[],
                branch,
                base: "main",
                submodules: Submodules::None,
                sparse: Sparse::Off,
                fast_clone: None,
            },
            &CancellationToken::new(),
        )
        .await
    }

    /// A bare-remote branch `ot/pr` with one commit pushed from a second clone. Returns its sha.
    fn push_branch(f: &Fixture, clone: &str, file: &str) -> anyhow::Result<String> {
        let other = f.root.join(clone);
        if !other.exists() {
            sh(
                &f.root,
                &[
                    "clone",
                    "-q",
                    &f.remote.to_string_lossy(),
                    &other.to_string_lossy(),
                ],
            )?;
            sh(&other, &["checkout", "-q", "-B", "ot/pr", "origin/main"])?;
        } else {
            sh(&other, &["checkout", "-q", "ot/pr"])?;
        }
        let tip = commit(&other, file, "pushed")?;
        sh(&other, &["push", "-q", "origin", "ot/pr"])?;
        Ok(tip)
    }

    /// The plan [`sync`] runs for.
    const SYNC_PLAN: &str = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8";

    async fn sync(f: &Fixture, path: &Path) -> Result<Option<String>, GitError> {
        sync_open_branch(
            &Git::new("git"),
            &Placement {
                primary: &f.repo,
                path,
                existing: &[],
                branch: "ot/pr",
                base: "main",
                submodules: Submodules::None,
                sparse: Sparse::Off,
                fast_clone: None,
            },
            SYNC_PLAN
                .parse()
                .map_err(|_| GitError::Failed("not a plan id".to_owned()))?,
            "origin",
            &CancellationToken::new(),
        )
        .await
    }

    #[tokio::test]
    async fn a_missing_local_branch_is_made_at_the_remote_tip() -> anyhow::Result<()> {
        let f = fixture()?;
        identity(&f)?;
        let tip = push_branch(&f, "pusher", "a.txt")?;
        let path = f.root.join("wt").join("ot-pr");
        sync(&f, &path).await?;
        let (made, created) = prepare_branch(&f, "ot/pr").await?;
        assert!(created);
        assert_eq!(sh(&made, &["rev-parse", "HEAD"])?, tip);
        Ok(())
    }

    #[tokio::test]
    async fn a_local_branch_behind_the_remote_is_fast_forwarded() -> anyhow::Result<()> {
        let f = fixture()?;
        identity(&f)?;
        let first = push_branch(&f, "pusher", "a.txt")?;
        let path = f.root.join("wt").join("ot-pr");
        sync(&f, &path).await?;
        let (made, _) = prepare_branch(&f, "ot/pr").await?;
        assert_eq!(sh(&made, &["rev-parse", "HEAD"])?, first);
        let second = push_branch(&f, "pusher", "b.txt")?;
        sync(&f, &path).await?;
        assert_eq!(sh(&made, &["rev-parse", "HEAD"])?, second);
        assert!(made.join("b.txt").exists());
        Ok(())
    }

    #[tokio::test]
    async fn a_local_branch_ahead_of_the_remote_is_kept() -> anyhow::Result<()> {
        let f = fixture()?;
        identity(&f)?;
        push_branch(&f, "pusher", "a.txt")?;
        let path = f.root.join("wt").join("ot-pr");
        sync(&f, &path).await?;
        let (made, _) = prepare_branch(&f, "ot/pr").await?;
        let ahead = commit(&made, "c.txt", "local")?;
        sync(&f, &path).await?;
        assert_eq!(sh(&made, &["rev-parse", "HEAD"])?, ahead);
        Ok(())
    }

    #[tokio::test]
    async fn a_diverged_branch_is_refused_naming_both_shas_and_the_worktree() -> anyhow::Result<()>
    {
        let f = fixture()?;
        identity(&f)?;
        push_branch(&f, "pusher", "a.txt")?;
        let path = f.root.join("wt").join("ot-pr");
        sync(&f, &path).await?;
        let (made, _) = prepare_branch(&f, "ot/pr").await?;
        let local = commit(&made, "c.txt", "local")?;
        let remote = push_branch(&f, "pusher", "b.txt")?;
        let err = sync(&f, &path).await.err().map(|e| e.to_string());
        let err = err.unwrap_or_default();
        assert!(err.contains(&local) && err.contains(&remote), "{err}");
        assert!(err.contains(&made.display().to_string()), "{err}");
        Ok(())
    }

    /// The worktree of `ot/pr` on its pushed tip, then that tip's commit made again under `message`,
    /// as a run stopped between its squash and its push leaves it. Returns the worktree, the local
    /// sha and the pushed one.
    async fn resquashed(f: &Fixture, message: &str) -> anyhow::Result<(PathBuf, String, String)> {
        identity(f)?;
        let tip = push_branch(f, "pusher", "a.txt")?;
        let path = f.root.join("wt").join("ot-pr");
        sync(f, &path).await?;
        let (made, _) = prepare_branch(f, "ot/pr").await?;
        sh(&made, &["commit", "-q", "--amend", "-m", message])?;
        let local = sh(&made, &["rev-parse", "HEAD"])?;
        ensure!(local != tip);
        Ok((made, local, tip))
    }

    fn loop_message() -> String {
        format!("chore: squashed again\n\nPlan-Id: {SYNC_PLAN}")
    }

    /// The branch is refused as diverged and left at `local`.
    async fn refused(f: &Fixture, made: &Path, local: &str, remote: &str) -> anyhow::Result<()> {
        let err = sync(f, made).await.err().map(|e| e.to_string());
        let err = err.unwrap_or_default();
        assert!(err.contains("has diverged from origin/ot/pr"), "{err}");
        assert!(err.contains(local) && err.contains(remote), "{err}");
        assert!(err.contains(&made.display().to_string()), "{err}");
        assert_eq!(sh(&f.repo, &["rev-parse", "ot/pr"])?, local);
        Ok(())
    }

    #[tokio::test]
    async fn a_branch_squashed_again_goes_back_to_the_remote_tip_keeping_changes()
    -> anyhow::Result<()> {
        let f = fixture()?;
        let (made, local, tip) = resquashed(&f, &loop_message()).await?;
        // Staged, then changed again; and a file git does not know.
        std::fs::write(made.join("a.txt"), "staged")?;
        sh(&made, &["add", "a.txt"])?;
        std::fs::write(made.join("a.txt"), "unstaged")?;
        std::fs::write(made.join("new.txt"), "untracked")?;
        let status = sh(&made, &["status", "--porcelain"])?;

        let line = sync(&f, &made).await?.context("nothing was said")?;

        assert!(line.contains(&local) && line.contains(&tip), "{line}");
        assert_eq!(sh(&made, &["rev-parse", "HEAD"])?, tip);
        assert_eq!(sh(&made, &["symbolic-ref", "--short", "HEAD"])?, "ot/pr");
        assert_eq!(sh(&made, &["status", "--porcelain"])?, status);
        assert_eq!(sh(&made, &["show", ":a.txt"])?, "staged");
        assert_eq!(std::fs::read_to_string(made.join("a.txt"))?, "unstaged");
        assert_eq!(std::fs::read_to_string(made.join("new.txt"))?, "untracked");
        assert_eq!(sync(&f, &made).await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_branch_squashed_again_without_a_worktree_is_moved_too() -> anyhow::Result<()> {
        let f = fixture()?;
        let (made, _, tip) = resquashed(&f, &loop_message()).await?;
        sh(
            &f.repo,
            &["worktree", "remove", "--force", &made.to_string_lossy()],
        )?;
        assert!(sync(&f, &made).await?.is_some());
        assert_eq!(sh(&f.repo, &["rev-parse", "ot/pr"])?, tip);
        Ok(())
    }

    #[tokio::test]
    async fn a_persons_commit_on_either_side_of_a_squash_is_refused() -> anyhow::Result<()> {
        // Local, with the same files: only its message would be lost.
        let f = fixture()?;
        let (made, local, tip) = resquashed(&f, "chore: said by hand").await?;
        refused(&f, &made, &local, &tip).await?;

        // Local, on top of the loop's squash.
        let f = fixture()?;
        let (made, _, tip) = resquashed(&f, &loop_message()).await?;
        let local = commit(&made, "c.txt", "by hand")?;
        refused(&f, &made, &local, &tip).await?;

        // Remote, on top of the pushed squash.
        let f = fixture()?;
        let (made, local, _) = resquashed(&f, &loop_message()).await?;
        let remote = push_branch(&f, "pusher", "b.txt")?;
        refused(&f, &made, &local, &remote).await
    }

    /// Git will not move a branch in the middle of a merge, and forcing it would drop the merge.
    #[tokio::test]
    async fn a_branch_squashed_again_with_a_merge_in_progress_is_refused() -> anyhow::Result<()> {
        let f = fixture()?;
        let (made, local, tip) = resquashed(&f, &loop_message()).await?;
        commit(&f.repo, "m.txt", "main moved on")?;
        sh(&made, &["merge", "--no-ff", "--no-commit", "main"])?;
        refused(&f, &made, &local, &tip).await?;
        assert!(made.join("m.txt").exists());
        sh(&made, &["rev-parse", "--verify", "MERGE_HEAD"])?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_prepares_in_one_repository_take_turns() -> anyhow::Result<()> {
        let f = Arc::new(fixture()?);
        let branches: [&'static str; 6] = ["ot/a", "ot/b", "ot/c", "ot/d", "ot/e", "ot/f"];
        let tasks: Vec<_> = branches
            .into_iter()
            .map(|branch| {
                let f = Arc::clone(&f);
                tokio::spawn(async move { prepare_branch(&f, branch).await })
            })
            .collect();
        for (task, branch) in tasks.into_iter().zip(branches) {
            let (path, created) = task.await??;
            ensure!(created, "{branch} was not created");
            assert_eq!(sh(&path, &["symbolic-ref", "--short", "HEAD"])?, branch);
        }
        let listed = sh(&f.repo, &["worktree", "list", "--porcelain"])?;
        assert_eq!(
            listed
                .lines()
                .filter(|l| l.starts_with("worktree "))
                .count(),
            branches.len() + 1
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_concurrent_prepares_of_one_branch_make_one_worktree() -> anyhow::Result<()> {
        let f = Arc::new(fixture()?);
        let (first, second) = tokio::join!(
            tokio::spawn({
                let f = Arc::clone(&f);
                async move { prepare_branch(&f, "ot/same").await }
            }),
            tokio::spawn({
                let f = Arc::clone(&f);
                async move { prepare_branch(&f, "ot/same").await }
            }),
        );
        let (first, second) = (first??, second??);
        assert_eq!(first.0, second.0);
        // Exactly one created it; the other found it there and reused it.
        assert!(first.1 ^ second.1, "created: {} and {}", first.1, second.1);
        Ok(())
    }

    /// A run's worktree on `ot/x`, branched from main's first commit, with the run's base
    /// recorded as `base_sha`.
    fn workspace(f: &Fixture, path: &Path, base_sha: &str) -> Workspace {
        Workspace {
            path: path.to_path_buf(),
            branch: "ot/x".to_owned(),
            base: "main".to_owned(),
            base_sha: base_sha.to_owned(),
            stacked: None,
            primary: f.repo.clone(),
            default_branch: Some("main".to_owned()),
            forge: ResolvedForge {
                kind: ot_store::domain::ForgeKind::GitHub,
                remote: "origin".to_owned(),
                draft: true,
                base: None,
                forge: Arc::new(crate::forge::FakeForge::new(None)),
            },
            managed_ignored: ManagedScope::default(),
        }
    }

    /// A worktree on `ot/x` left at main's first commit (by a cancelled run, say), then main
    /// moved on by one commit that changes `a.txt`. Returns the worktree, the old base and the
    /// new one.
    async fn stale_worktree(f: &Fixture) -> anyhow::Result<(PathBuf, String, String)> {
        let old = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(f, "ot/x").await?;
        let new = commit(&f.repo, "a.txt", "main moved on")?;
        Ok((path, old, new))
    }

    #[tokio::test]
    async fn a_reused_worktree_without_commits_is_reset_to_the_base() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, old, new) = stale_worktree(&f).await?;
        let ws = workspace(&f, &path, &new);
        let aligned = ws
            .align(&Git::new("git"), &[], &CancellationToken::new())
            .await?;
        assert_eq!(aligned, Aligned::Reset { from: old });
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, new);
        assert_eq!(
            std::fs::read_to_string(path.join("a.txt"))?,
            "main moved on"
        );
        assert_eq!(sh(&path, &["symbolic-ref", "--short", "HEAD"])?, "ot/x");
        Ok(())
    }

    #[tokio::test]
    async fn a_reused_worktree_with_commits_is_rebased_onto_the_base() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, old, new) = stale_worktree(&f).await?;
        commit(&path, "task.txt", "task work")?;
        let ws = workspace(&f, &path, &new);
        let aligned = ws
            .align(&Git::new("git"), &[], &CancellationToken::new())
            .await?;
        let head = sh(&path, &["rev-parse", "HEAD"])?;
        assert_eq!(
            aligned,
            Aligned::Rebased {
                from: old,
                head: head.clone()
            }
        );
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, new);
        assert_eq!(std::fs::read_to_string(path.join("task.txt"))?, "task work");
        assert_eq!(
            std::fs::read_to_string(path.join("a.txt"))?,
            "main moved on"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_conflicting_rebase_is_aborted_and_keeps_the_real_base() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, old, new) = stale_worktree(&f).await?;
        let before = commit(&path, "a.txt", "the task's own a")?;
        let ws = workspace(&f, &path, &new);
        let aligned = ws
            .align(&Git::new("git"), &[], &CancellationToken::new())
            .await?;
        let Aligned::Conflict { kept, .. } = aligned else {
            anyhow::bail!("expected a conflict, got {aligned:?}");
        };
        assert_eq!(kept, old);
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, before);
        assert_eq!(sh(&path, &["status", "--porcelain"])?, "");
        assert_eq!(sh(&path, &["symbolic-ref", "--short", "HEAD"])?, "ot/x");
        Ok(())
    }

    #[tokio::test]
    async fn a_dirty_reused_worktree_off_the_base_is_refused() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, old, new) = stale_worktree(&f).await?;
        std::fs::write(path.join("wip.txt"), "uncommitted")?;
        let ws = workspace(&f, &path, &new);
        let err = ws
            .align(&Git::new("git"), &[], &CancellationToken::new())
            .await
            .err()
            .context("a dirty tree off the base must be refused")?;
        assert!(err.to_string().contains("uncommitted changes"), "{err}");
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, old);
        assert!(path.join("wip.txt").exists());
        Ok(())
    }

    #[tokio::test]
    async fn a_worktree_already_on_the_base_is_left_alone() -> anyhow::Result<()> {
        let f = fixture()?;
        let base = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(&f, "ot/x").await?;
        let head = commit(&path, "task.txt", "task work")?;
        // Uncommitted work is fine while nothing has to move: a resumed attempt stashes it later.
        std::fs::write(path.join("wip.txt"), "uncommitted")?;
        let ws = workspace(&f, &path, &base);
        let aligned = ws
            .align(&Git::new("git"), &[], &CancellationToken::new())
            .await?;
        assert_eq!(aligned, Aligned::OnBase);
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, head);
        Ok(())
    }
    /// Give the fixture's repository an identity, so the workspace's own `git commit` works.
    fn identity(f: &Fixture) -> anyhow::Result<()> {
        sh(&f.repo, &["config", "user.name", "T"])?;
        sh(&f.repo, &["config", "user.email", "t@example.com"])?;
        sh(&f.repo, &["config", "commit.gpgsign", "false"])?;
        Ok(())
    }

    /// A worktree on `ot/x` with one task commit on the run's base (main's first commit), then
    /// main moved on and the agent rebased the branch onto it. Returns the worktree, the task's
    /// starting HEAD (before the rebase), the old base and main's new commit.
    async fn rebased_worktree(f: &Fixture) -> anyhow::Result<(PathBuf, String, String, String)> {
        identity(f)?;
        let old = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(f, "ot/x").await?;
        let start = commit(&path, "task.txt", "first task")?;
        let new = commit(&f.repo, "a.txt", "main moved on")?;
        sh(&path, &["rebase", "main"])?;
        Ok((path, start, old, new))
    }

    #[tokio::test]
    async fn an_agent_rebase_onto_a_newer_base_survives_the_next_task_commit() -> anyhow::Result<()>
    {
        let f = fixture()?;
        let (path, start, old, new) = rebased_worktree(&f).await?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let rebased = sh(&path, &["rev-parse", "HEAD"])?;
        let mut ws = workspace(&f, &path, &old);
        let undone = ws.uncommit_since(&git, &start, &cancel).await?;
        assert_eq!(
            undone,
            Uncommitted::Rebased {
                onto: new.clone(),
                undone: 0
            }
        );
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, rebased);
        // The runner records the new base on the workspace, as it does on the run.
        ws.base_sha = new.clone();
        std::fs::write(path.join("next.txt"), "next task")?;
        let Committed::Sha(head) = ws.commit(&git, "feat: next task", &cancel).await? else {
            anyhow::bail!("the next task's commit did not land");
        };
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, rebased);
        assert_eq!(sh(&path, &["rev-parse", "HEAD~2"])?, new);
        // Only the branch's own commits are in it, and nothing of main's leaks into the squash.
        assert_eq!(ws.commits(&git, &cancel).await?.len(), 2);
        let squashed = ws.squash(&git, "feat: the plan", &cancel).await?;
        assert_ne!(squashed, head);
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, new);
        assert_eq!(
            sh(&path, &["diff", "--name-only", &new, "HEAD"])?,
            "next.txt\ntask.txt"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_squash_goes_on_the_recorded_base_after_a_mid_run_rebase() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, _, old, new) = rebased_worktree(&f).await?;
        commit(&path, "next.txt", "next task")?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        // The kept rebase moved the run's recorded base to main's new commit.
        let ws = workspace(&f, &path, &new);
        assert_eq!(ws.squash_base(&git, &cancel).await?, new);
        ws.squash(&git, "feat: the plan", &cancel).await?;
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, new);
        assert_ne!(new, old);
        assert_eq!(
            sh(&path, &["diff", "--name-only", "HEAD~1", "HEAD"])?,
            "next.txt\ntask.txt"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_squash_keeps_what_the_remote_already_has() -> anyhow::Result<()> {
        let f = fixture()?;
        identity(&f)?;
        let base = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(&f, "ot/x").await?;
        let pushed = commit(&path, "task.txt", "first task")?;
        sh(&path, &["update-ref", "refs/remotes/origin/ot/x", &pushed])?;
        commit(&path, "next.txt", "next task")?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let ws = workspace(&f, &path, &base);
        assert_eq!(ws.squash_base(&git, &cancel).await?, pushed);
        ws.squash(&git, "feat: more", &cancel).await?;
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, pushed);
        Ok(())
    }

    /// `ot/x` with a task's commit, main merged in by hand after it moved on, and another plan's
    /// commit main does not have. The recorded base is still the old one, as with an open pull
    /// request. Returns the worktree, the old base and main's tip.
    async fn base_merged_in(f: &Fixture) -> anyhow::Result<(PathBuf, String, String)> {
        identity(f)?;
        let old = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(f, "ot/x").await?;
        commit(&path, "task.txt", "own task")?;
        let new = commit(&f.repo, "a.txt", "main moved on")?;
        sh(&path, &["merge", "-q", "--no-ff", "--no-edit", "main"])?;
        commit(&path, "other.txt", "another plan's")?;
        Ok((path, old, new))
    }

    fn subjects(commits: &[Commit]) -> Vec<&str> {
        commits.iter().map(|c| c.subject.as_str()).collect()
    }

    #[tokio::test]
    async fn a_merged_in_bases_commits_are_not_the_branchs() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, old, _) = base_merged_in(&f).await?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let mut ws = workspace(&f, &path, &old);
        let own = ["own task", "another plan's"];
        assert_eq!(subjects(&ws.commits(&git, &cancel).await?), own);
        let stat = ws.diff_stat(&git, &cancel).await?;
        assert!(
            stat.contains("task.txt") && !stat.contains("a.txt"),
            "{stat}"
        );

        // The local base is behind: the remote's copy has what was merged.
        sh(&f.repo, &["push", "-q", "origin", "main"])?;
        sh(&f.repo, &["reset", "-q", "--hard", &old])?;
        assert_eq!(subjects(&ws.commits(&git, &cancel).await?), own);

        // The branch itself as the base excludes nothing.
        ws.base = "ot/x".to_owned();
        assert_eq!(ws.commits(&git, &cancel).await?.len(), 3);
        Ok(())
    }

    #[tokio::test]
    async fn a_branch_that_only_merged_its_base_has_no_commits_of_its_own() -> anyhow::Result<()> {
        let f = fixture()?;
        identity(&f)?;
        let old = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(&f, "ot/x").await?;
        commit(&f.repo, "a.txt", "main moved on")?;
        sh(&path, &["merge", "-q", "--no-ff", "--no-edit", "main"])?;
        let ws = workspace(&f, &path, &old);
        let commits = ws
            .commits(&Git::new("git"), &CancellationToken::new())
            .await?;
        assert!(commits.is_empty(), "{:?}", subjects(&commits));
        Ok(())
    }

    /// The runner's commit concludes a merge its agent left open, and is still the task's.
    #[tokio::test]
    async fn a_task_commit_that_concludes_a_merge_is_the_branchs() -> anyhow::Result<()> {
        let f = fixture()?;
        identity(&f)?;
        let old = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(&f, "ot/x").await?;
        commit(&path, "task.txt", "own task")?;
        commit(&f.repo, "a.txt", "main moved on")?;
        sh(&path, &["merge", "--no-ff", "--no-commit", "main"])?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let ws = workspace(&f, &path, &old);
        let message = format!("feat: next\n\nTask-Id: {SYNC_PLAN}");
        ws.commit(&git, &message, &cancel).await?;
        let task = SYNC_PLAN
            .parse()
            .map_err(|_| GitError::Failed("not a task id".to_owned()))?;
        assert!(ws.has_task_commit(&git, task, &cancel).await?);
        assert_eq!(ws.commits(&git, &cancel).await?.len(), 2);
        Ok(())
    }

    /// Main changed a line twice and only the first change was merged in: replaying that commit
    /// onto main's tip would conflict.
    #[tokio::test]
    async fn a_refresh_does_not_replay_a_merged_in_bases_commits() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, old, merged) = base_merged_in(&f).await?;
        commit(&f.repo, "a.txt", "main moved on again")?;
        sh(&f.repo, &["push", "-q", "origin", "main"])?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let mut ws = workspace(&f, &path, &old);
        let Refreshed::Rebased { base_sha, from, .. } = ws.refresh(&git, &cancel).await? else {
            anyhow::bail!("not rebased");
        };
        assert_eq!(from, merged);
        ws.base_sha = base_sha;
        assert_eq!(
            subjects(&ws.commits(&git, &cancel).await?),
            ["own task", "another plan's"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_squash_falls_back_to_the_merge_base_off_the_recorded_base() -> anyhow::Result<()> {
        let f = fixture()?;
        identity(&f)?;
        let old = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(&f, "ot/x").await?;
        commit(&path, "task.txt", "first task")?;
        // Main moved on, but the branch was never rebased onto it.
        let new = commit(&f.repo, "b.txt", "main moved on")?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let stale = workspace(&f, &path, &new);
        assert_eq!(stale.squash_base(&git, &cancel).await?, old);
        // No base recorded: the merge-base with the base ref.
        let unrecorded = workspace(&f, &path, "");
        assert_eq!(unrecorded.squash_base(&git, &cancel).await?, old);
        stale.squash(&git, "feat: the plan", &cancel).await?;
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, old);
        assert_eq!(
            sh(&path, &["diff", "--name-only", "HEAD~1", "HEAD"])?,
            "task.txt"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_commit_on_top_of_an_agent_rebase_is_undone_and_the_rebase_kept() -> anyhow::Result<()>
    {
        let f = fixture()?;
        let (path, start, old, new) = rebased_worktree(&f).await?;
        let rebased = sh(&path, &["rev-parse", "HEAD"])?;
        commit(&path, "stray.txt", "the agent's own commit")?;
        let ws = workspace(&f, &path, &old);
        let undone = ws
            .uncommit_since(&Git::new("git"), &start, &CancellationToken::new())
            .await?;
        assert_eq!(
            undone,
            Uncommitted::Rebased {
                onto: new,
                undone: 1
            }
        );
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, rebased);
        assert_eq!(sh(&path, &["status", "--porcelain"])?, "A  stray.txt");
        Ok(())
    }

    #[tokio::test]
    async fn a_stray_agent_commit_is_undone_with_its_changes_kept() -> anyhow::Result<()> {
        let f = fixture()?;
        let base = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(&f, "ot/x").await?;
        let start = commit(&path, "task.txt", "first task")?;
        // main moving on is not a rebase: the agent's commit still descends from `start`.
        commit(&f.repo, "a.txt", "main moved on")?;
        commit(&path, "stray.txt", "the agent's own commit")?;
        let ws = workspace(&f, &path, &base);
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let undone = ws.uncommit_since(&git, &start, &cancel).await?;
        assert_eq!(undone, Uncommitted::Undone);
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, start);
        assert_eq!(sh(&path, &["status", "--porcelain"])?, "A  stray.txt");
        assert_eq!(
            ws.uncommit_since(&git, &start, &cancel).await?,
            Uncommitted::Nothing
        );
        Ok(())
    }

    /// Push a commit writing `file` to the remote's main from a second clone named `clone`, as
    /// another pull request landing would. Returns the new tip.
    fn land_on_remote(f: &Fixture, clone: &str, file: &str, text: &str) -> anyhow::Result<String> {
        let other = f.root.join(clone);
        sh(
            &f.root,
            &[
                "clone",
                "-q",
                &f.remote.to_string_lossy(),
                &other.to_string_lossy(),
            ],
        )?;
        let tip = commit(&other, file, text)?;
        sh(&other, &["push", "-q", "origin", "main"])?;
        Ok(tip)
    }

    /// A worktree on `ot/x` from `origin/main` with one task commit writing `file`, the run's
    /// base recorded as `origin/main` at its first commit. Returns the worktree, its workspace and
    /// the task commit.
    async fn run_on_origin(
        f: &Fixture,
        file: &str,
    ) -> anyhow::Result<(PathBuf, Workspace, String)> {
        identity(f)?;
        let base_sha = sh(&f.repo, &["rev-parse", "origin/main"])?;
        let (path, _) = prepare_branch(f, "ot/x").await?;
        let task = commit(&path, file, "first task")?;
        let mut ws = workspace(f, &path, &base_sha);
        ws.base = "origin/main".to_owned();
        Ok((path, ws, task))
    }

    #[tokio::test]
    async fn a_refresh_fetches_and_rebases_onto_the_base_branch_tip() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, ws, _) = run_on_origin(&f, "task.txt").await?;
        let old = ws.base_sha.clone();
        let tip = land_on_remote(&f, "other", "b.txt", "landed on main")?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let refreshed = ws.refresh(&git, &cancel).await?;
        let head = sh(&path, &["rev-parse", "HEAD"])?;
        assert_eq!(
            refreshed,
            Refreshed::Rebased {
                base: "origin/main".to_owned(),
                base_sha: tip.clone(),
                from: old,
                head,
            }
        );
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, tip);
        assert_eq!(sh(&path, &["symbolic-ref", "--short", "HEAD"])?, "ot/x");
        assert_eq!(
            sh(&path, &["diff", "--name-only", &tip, "HEAD"])?,
            "task.txt"
        );
        assert!(path.join("b.txt").exists());
        // Asked again with nothing new on main: nothing moves.
        assert_eq!(
            ws.refresh(&git, &cancel).await?,
            Refreshed::UpToDate {
                base: "origin/main".to_owned(),
                base_sha: tip,
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_conflicting_refresh_is_aborted_and_leaves_the_branch_as_it_was() -> anyhow::Result<()>
    {
        let f = fixture()?;
        let (path, ws, task) = run_on_origin(&f, "a.txt").await?;
        let tip = land_on_remote(&f, "other", "a.txt", "main's own a")?;
        let refreshed = ws
            .refresh(&Git::new("git"), &CancellationToken::new())
            .await?;
        let Refreshed::Conflict { base, base_sha, .. } = refreshed else {
            anyhow::bail!("expected a conflict, got {refreshed:?}");
        };
        assert_eq!((base.as_str(), base_sha), ("origin/main", tip));
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, task);
        assert_eq!(sh(&path, &["status", "--porcelain"])?, "");
        assert_eq!(sh(&path, &["symbolic-ref", "--short", "HEAD"])?, "ot/x");
        assert_eq!(std::fs::read_to_string(path.join("a.txt"))?, "first task");
        Ok(())
    }
    /// A worktree on `branch` of a finished plan: one commit, pushed to the remote, with a
    /// `target/` marker (ignored through the repository's exclude file).
    async fn finished_worktree(f: &Fixture, branch: &'static str) -> anyhow::Result<PathBuf> {
        let (path, _) = prepare_branch(f, branch).await?;
        commit(&path, "work.txt", branch)?;
        sh(&path, &["push", "-q", "origin", branch])?;
        std::fs::create_dir_all(path.join("target"))?;
        std::fs::write(path.join("target/marker"), "warm")?;
        std::fs::write(f.repo.join(".git/info/exclude"), "target/\n")?;
        Ok(path)
    }

    /// Take `path` over for `ot/next` from main, or say why not.
    async fn take(
        f: &Fixture,
        path: &Path,
        pr_head: Option<&str>,
    ) -> anyhow::Result<Result<TakenOver, String>> {
        let base_sha = sh(&f.repo, &["rev-parse", "main"])?;
        Ok(take_over(
            &Git::new("git"),
            Candidate { path, pr_head },
            Takeover {
                primary: &f.repo,
                remote: "origin",
                branch: "ot/next",
                base_sha: &base_sha,
                submodules: Submodules::None,
            },
            &mut false,
            &CancellationToken::new(),
        )
        .await?)
    }

    #[tokio::test]
    async fn a_clean_pushed_worktree_is_taken_over_keeping_target() -> anyhow::Result<()> {
        let f = fixture()?;
        let path = finished_worktree(&f, "ot/done").await?;
        let taken = take(&f, &path, None).await?.map_err(anyhow::Error::msg)?;
        assert_eq!(taken.was, "ot/done");
        assert!(taken.target.starts_with("target/"), "{}", taken.target);
        assert_eq!(sh(&path, &["symbolic-ref", "--short", "HEAD"])?, "ot/next");
        assert_eq!(
            sh(&path, &["rev-parse", "HEAD"])?,
            sh(&f.repo, &["rev-parse", "main"])?
        );
        assert_eq!(std::fs::read_to_string(path.join("target/marker"))?, "warm");
        // The old branch and its commit are untouched.
        assert!(sh(&f.repo, &["rev-parse", "--verify", "refs/heads/ot/done"]).is_ok());
        Ok(())
    }

    /// A worktree taken over keeps the sparse state it was made with, whichever that is.
    #[tokio::test]
    async fn a_taken_over_worktree_stays_as_sparse_as_it_was() -> anyhow::Result<()> {
        let f = fixture()?;
        commit(&f.repo, "left-out.txt", "left out")?;
        commit(&f.repo, "patterns", "/a.txt\n/work.txt\n")?;
        sh(&f.repo, &["push", "-q", "origin", "main"])?;
        let path = f.root.join("sparse");
        let placement = Placement {
            primary: &f.repo,
            path: &path,
            existing: &[],
            branch: "ot/done",
            base: "main",
            submodules: Submodules::None,
            sparse: Sparse::File("patterns"),
            fast_clone: None,
        };
        let cancel = CancellationToken::new();
        let git = Git::new("git");
        prepare(&git, placement, &cancel).await?;
        // A reused one too, though it is asked for in full this time.
        let again = Placement {
            sparse: Sparse::Off,
            ..placement
        };
        assert_eq!(prepare(&git, again, &cancel).await?, (path.clone(), false));
        assert!(!path.join("left-out.txt").exists());
        commit(&path, "work.txt", "work")?;
        sh(&path, &["push", "-q", "origin", "ot/done"])?;
        take(&f, &path, None).await?.map_err(anyhow::Error::msg)?;
        assert!(path.join("a.txt").exists() && !path.join("left-out.txt").exists());
        assert_eq!(sh(&path, &["status", "--porcelain"])?, "");
        assert!(f.repo.join("left-out.txt").exists());
        Ok(())
    }

    #[tokio::test]
    async fn an_existing_run_branch_is_checked_out_not_reset() -> anyhow::Result<()> {
        let f = fixture()?;
        let path = finished_worktree(&f, "ot/done").await?;
        let (other, _) = prepare_branch(&f, "ot/next").await?;
        let kept = commit(&other, "next.txt", "an earlier run's work")?;
        sh(
            &f.repo,
            &["worktree", "remove", "--force", &other.to_string_lossy()],
        )?;
        take(&f, &path, None).await?.map_err(anyhow::Error::msg)?;
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, kept);
        Ok(())
    }

    #[tokio::test]
    async fn a_worktree_with_work_in_progress_is_left_alone() -> anyhow::Result<()> {
        let f = fixture()?;
        // Uncommitted changes.
        let path = finished_worktree(&f, "ot/dirty").await?;
        std::fs::write(path.join("work.txt"), "edited")?;
        let why = take(&f, &path, None).await?.err().context("taken")?;
        assert!(why.contains("uncommitted"), "{why}");
        // An untracked file.
        let path = finished_worktree(&f, "ot/untracked").await?;
        std::fs::write(path.join("scratch.txt"), "new")?;
        let why = take(&f, &path, None).await?.err().context("taken")?;
        assert!(why.contains("untracked"), "{why}");
        // A stash of an unfinished task.
        let path = finished_worktree(&f, "ot/stashed").await?;
        std::fs::write(path.join("work.txt"), "unfinished")?;
        sh(&path, &["stash", "push", "-m", "ot-loop 1234 blocked"])?;
        let why = take(&f, &path, None).await?.err().context("taken")?;
        assert!(why.contains("stashed"), "{why}");
        // Someone's own stash does not hold it.
        let path = finished_worktree(&f, "ot/own-stash").await?;
        std::fs::write(path.join("work.txt"), "mine")?;
        sh(&path, &["stash", "push", "-m", "my idea"])?;
        take(&f, &path, None).await?.map_err(anyhow::Error::msg)?;
        // `ot/next` is free again for the next one.
        sh(&path, &["checkout", "-q", "--detach"])?;
        // Ignored files are not changes, and the runner's settings file is its own.
        let path = finished_worktree(&f, "ot/ignored").await?;
        std::fs::create_dir_all(path.join(".claude"))?;
        std::fs::write(path.join(SETTINGS_FILE), "{}")?;
        take(&f, &path, None).await?.map_err(anyhow::Error::msg)?;
        // Nothing moved in the refused ones.
        assert_eq!(sh(&f.repo, &["branch", "--show-current"])?, "main");
        Ok(())
    }

    #[tokio::test]
    async fn unpushed_commits_and_a_detached_head_are_never_taken() -> anyhow::Result<()> {
        let f = fixture()?;
        let path = finished_worktree(&f, "ot/ahead").await?;
        let tip = commit(&path, "more.txt", "not pushed")?;
        let why = take(&f, &path, None).await?.err().context("taken")?;
        assert!(why.contains("not pushed"), "{why}");
        // A pull request recorded at the tip is as good as a push.
        take(&f, &path, Some(&tip))
            .await?
            .map_err(anyhow::Error::msg)?;
        // Behind the remote counts as pushed; a detached HEAD never does.
        let path = finished_worktree(&f, "ot/detached").await?;
        sh(&path, &["checkout", "-q", "--detach"])?;
        let why = take(&f, &path, None).await?.err().context("taken")?;
        assert!(why.contains("not on a branch"), "{why}");
        Ok(())
    }

    #[tokio::test]
    async fn a_worktree_on_another_branch_at_the_path_gets_a_sibling_folder() -> anyhow::Result<()>
    {
        let f = fixture()?;
        // A kept slot at the layout path of `ot/old`, moved on to another plan's branch.
        let path = finished_worktree(&f, "ot/old").await?;
        take(&f, &path, None).await?.map_err(anyhow::Error::msg)?;
        let (made, created) = prepare_branch_at(&f, "ot/old", &path).await?;
        assert!(created);
        assert_eq!(made, f.root.join("wt/ot-old-2"));
        assert_eq!(sh(&made, &["symbolic-ref", "--short", "HEAD"])?, "ot/old");
        // The earlier branch's commit is there: the pull request fix continues the branch.
        assert_eq!(std::fs::read_to_string(made.join("work.txt"))?, "ot/old");
        // The moved folder is untouched.
        assert_eq!(sh(&path, &["symbolic-ref", "--short", "HEAD"])?, "ot/next");
        // A folder that is no worktree at all is still an error.
        let plain = f.root.join("wt/ot-plain");
        std::fs::create_dir_all(&plain)?;
        let err = prepare_branch_at(&f, "ot/plain", &plain).await.err();
        assert!(err.is_some_and(|e| e.to_string().contains("not a worktree")));
        Ok(())
    }

    /// Prepare `branch` with `path` as its layout path.
    async fn prepare_branch_at(
        f: &Fixture,
        branch: &str,
        path: &Path,
    ) -> Result<(PathBuf, bool), GitError> {
        prepare(
            &Git::new("git"),
            Placement {
                primary: &f.repo,
                path,
                existing: &[],
                branch,
                base: "main",
                submodules: Submodules::None,
                sparse: Sparse::Off,
                fast_clone: None,
            },
            &CancellationToken::new(),
        )
        .await
    }
}
