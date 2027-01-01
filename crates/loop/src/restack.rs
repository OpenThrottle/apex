//! Restacking (OT plan 01a27fb1): when a loop's pull request merges, each open pull request
//! stacked on its branch is rebased onto the default branch, pushed, and retargeted.
//!
//! The pull request watch calls [`Restacker::restack_children`] for a merge it just recorded. One
//! level only: a grandchild is restacked when its own parent merges. A squash-merge leaves the
//! child's branch holding the parent's original commits under its own, so the forge sees a
//! conflict; `git rebase --onto <default tip> <the parent's recorded tip>` drops exactly those.
//!
//! Nothing is pushed unless the rebase was clean and the branch on the remote is still the loop's
//! own. A refusal is reported on the run and, when the forge can, as a pull request comment, and
//! the pull request is left as it was.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ot_git::{Git, GitError};
use ot_store::domain::{CheckoutKind, PlanRun, Repository, RepositoryId};
use ot_store::{StackedRunPullRequest, Store};
use tokio_util::sync::CancellationToken;

use crate::commands::resolve_loop_commands;
use crate::config::RunConfig;
use crate::forge::{ForgeError, ForgeRegistry, ResolvedForge};
use crate::pr_body::with_testing_note;
use crate::runner::run_command;
use crate::worktree::{self, Placement, Rebased, Workspace};

/// What restacking the children of one merged pull request did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RestackReport {
    /// Pull requests rebased, pushed and retargeted.
    pub restacked: usize,
    /// Pull requests left as they were: a conflict, a moved branch, a failure.
    pub refused: usize,
}

/// Why a restack stopped short of a clean result.
enum Stop {
    /// The job's lease was lost.
    Cancelled,
    /// Left as it was, for this reason (also the comment's text).
    Refused(String),
}

impl From<GitError> for Stop {
    fn from(err: GitError) -> Self {
        match err {
            GitError::Cancelled => Self::Cancelled,
            other => Self::Refused(other.to_string()),
        }
    }
}

impl From<ForgeError> for Stop {
    fn from(err: ForgeError) -> Self {
        match err {
            ForgeError::Cancelled => Self::Cancelled,
            ForgeError::Failed(why) => Self::Refused(why),
        }
    }
}

impl From<ot_store::StoreError> for Stop {
    fn from(err: ot_store::StoreError) -> Self {
        Self::Refused(err.to_string())
    }
}

/// What every child of one merged pull request is moved onto.
struct Target {
    forge: ResolvedForge,
    primary: PathBuf,
    default_branch: String,
    /// The default branch's ref (`origin/main`) and the commit it was at when fetched.
    onto: String,
    onto_sha: String,
}

/// Restacks the pull requests stacked on a merged one.
#[derive(Clone, Debug)]
pub(crate) struct Restacker {
    store: Store,
    forges: Arc<ForgeRegistry>,
    git: Git,
}

/// Whether a run's recorded base (`feat`, or `origin/feat`) names `branch`.
fn base_names(base: &str, branch: &str) -> bool {
    base == branch
        || base
            .strip_suffix(branch)
            .is_some_and(|rest| rest.ends_with('/'))
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

impl Restacker {
    pub(crate) const fn new(store: Store, forges: Arc<ForgeRegistry>, git: Git) -> Self {
        Self { store, forges, git }
    }

    /// Restack every open pull request stacked on `merged`'s branch.
    pub(crate) async fn restack_children(
        &self,
        merged: &PlanRun,
        repository_id: RepositoryId,
        cancel: &CancellationToken,
    ) -> Result<RestackReport, ot_store::StoreError> {
        let mut report = RestackReport::default();
        let Some(branch) = merged.branch.as_deref() else {
            return Ok(report);
        };
        let children: Vec<_> = self
            .store
            .open_stacked_run_pull_requests()
            .await?
            .into_iter()
            .filter(|child| {
                child.run_id != merged.id
                    && child.repository_id == Some(repository_id)
                    && base_names(&child.base_branch, branch)
            })
            .collect();
        if children.is_empty() {
            return Ok(report);
        }
        let Some(repository) = self.store.get_repository(repository_id).await? else {
            return Ok(report);
        };
        let target = match self.target(&repository, cancel).await {
            Ok(target) => target,
            Err(Stop::Cancelled) => return Ok(report),
            Err(Stop::Refused(why)) => {
                for child in &children {
                    self.refuse(child, None, &why, cancel).await;
                    report.refused += 1;
                }
                return Ok(report);
            }
        };
        for child in &children {
            if cancel.is_cancelled() {
                break;
            }
            match self.restack_one(merged, child, &target, cancel).await {
                Ok(()) => report.restacked += 1,
                Err(Stop::Cancelled) => break,
                Err(Stop::Refused(why)) => {
                    self.refuse(child, Some(&target), &why, cancel).await;
                    report.refused += 1;
                }
            }
        }
        Ok(report)
    }

    /// The forge, the primary checkout and the freshly fetched default branch.
    async fn target(
        &self,
        repository: &Repository,
        cancel: &CancellationToken,
    ) -> Result<Target, Stop> {
        let forge = self
            .forges
            .resolve(repository, None)
            .await
            .map_err(|err| Stop::Refused(err.to_string()))?;
        let checkouts = self.store.list_checkouts(Some(repository.id)).await?;
        let primary = checkouts
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
            .map(|checkout| PathBuf::from(checkout.path))
            .filter(|path| path.is_dir())
            .ok_or_else(|| Stop::Refused("the repository has no primary checkout".to_owned()))?;
        let default_branch = match forge
            .base
            .clone()
            .or_else(|| repository.default_branch.clone())
        {
            Some(branch) => branch,
            None => ot_git::remote_default_branch(&self.git, &primary, &forge.remote, cancel)
                .await
                .ok_or_else(|| {
                    Stop::Refused(format!(
                        "the repository has no default branch to retarget onto (none is \
                         recorded, and {}/HEAD is not set)",
                        forge.remote
                    ))
                })?,
        };
        let _locked = ot_git::lock_repository(&primary, cancel).await?;
        let onto = ot_git::base_ref(
            &self.git,
            &primary,
            Some(&default_branch),
            &forge.remote,
            true,
            cancel,
        )
        .await?;
        let onto_sha = self.commit_of(&primary, &onto, cancel).await?;
        Ok(Target {
            forge,
            primary,
            default_branch,
            onto,
            onto_sha,
        })
    }

    async fn commit_of(
        &self,
        dir: &Path,
        rev: &str,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        let object = format!("{rev}^{{commit}}");
        Ok(self
            .git
            .run(
                dir,
                &["rev-parse", "--verify", "--end-of-options", &object],
                cancel,
            )
            .await?
            .trim()
            .to_owned())
    }

    async fn is_ancestor(
        &self,
        dir: &Path,
        ancestor: &str,
        of: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        Ok(self
            .git
            .output(dir, &["merge-base", "--is-ancestor", ancestor, of], cancel)
            .await?
            .success)
    }

    async fn restack_one(
        &self,
        merged: &PlanRun,
        child: &StackedRunPullRequest,
        target: &Target,
        cancel: &CancellationToken,
    ) -> Result<(), Stop> {
        let git = &self.git;
        let remote = target.forge.remote.as_str();
        let branch = child.branch.as_str();
        let parent_tip = child
            .base_sha
            .as_deref()
            .or(merged.head_sha.as_deref())
            .ok_or_else(|| {
                Stop::Refused("the run recorded no commit for the base it stacked on".to_owned())
            })?
            .to_owned();
        let branch_ref = format!("refs/heads/{branch}");

        // What the remote has now: the loop's own push, or someone else's.
        let listed = git
            .run(
                &target.primary,
                &["ls-remote", "--", remote, &branch_ref],
                cancel,
            )
            .await?;
        let remote_tip = listed
            .lines()
            .find_map(|line| line.split_whitespace().next())
            .map(str::to_owned)
            .ok_or_else(|| Stop::Refused(format!("{branch} is no longer on {remote}")))?;

        let (path, ws) = self.workspace(child, target, cancel).await?;
        if ws.dirty(git, cancel).await? {
            return Err(Stop::Refused(format!(
                "the worktree {} has uncommitted changes, so it was not rebased",
                path.display()
            )));
        }
        let head = ws.head(git, cancel).await?;
        // The remote tip must be this worktree's own history (fetch it if the object is missing).
        let mut owned = self.is_ancestor(&path, &remote_tip, &head, cancel).await?;
        if !owned {
            git.output(&path, &["fetch", "--", remote, &branch_ref], cancel)
                .await?;
            owned = self.is_ancestor(&path, &remote_tip, &head, cancel).await?;
        }
        if !owned {
            return Err(Stop::Refused(format!(
                "{branch} on {remote} is at {}, which is not in the loop's own history: someone \
                 else moved it, so it was not overwritten",
                short(&remote_tip)
            )));
        }
        if !self.is_ancestor(&path, &parent_tip, &head, cancel).await? {
            return Err(Stop::Refused(format!(
                "the recorded base {} is not in {branch}'s history, so the parent's commits \
                 cannot be told apart",
                short(&parent_tip)
            )));
        }

        match ws
            .rebase_onto_keeping(git, &target.onto_sha, &parent_tip, true, cancel)
            .await?
        {
            Rebased::Conflict(output) => {
                let files = ws.conflicted_files(git, cancel).await.unwrap_or_default();
                ws.abort_rebase(git, cancel).await?;
                let named = if files.is_empty() {
                    output.trim().to_owned()
                } else {
                    files.join(", ")
                };
                return Err(Stop::Refused(format!(
                    "rebasing {branch}'s own commits (after {}) onto {} conflicted in: {named}",
                    short(&parent_tip),
                    target.onto
                )));
            }
            Rebased::Sha(_) => {}
        }
        let new_head = ws.head(git, cancel).await?;
        let tree = git
            .run(
                &path,
                &["rev-parse", "--verify", &format!("{new_head}^{{tree}}")],
                cancel,
            )
            .await?
            .trim()
            .to_owned();
        let carried = self.store.tree_passed_for_run(child.run_id, &tree).await?;
        let old_head = child.head_sha.as_deref().unwrap_or(&parent_tip);
        let validation = if carried {
            format!(
                "tree unchanged by restack: validation from {} carried forward",
                short(old_head)
            )
        } else {
            match self.validate(child, &path, cancel).await {
                Ok(note) => note,
                Err(Stop::Refused(why)) => {
                    git.output(&path, &["reset", "--hard", &head], cancel)
                        .await?;
                    return Err(Stop::Refused(why));
                }
                Err(stop) => return Err(stop),
            }
        };

        let lease = format!("--force-with-lease={branch_ref}:{remote_tip}");
        let refspec = format!("HEAD:{branch_ref}");
        let pushed = git
            .output(&path, &["push", &lease, "--", remote, &refspec], cancel)
            .await?;
        if !pushed.success {
            // Put the worktree back, so it matches the pull request that was left as it was.
            git.output(&path, &["reset", "--hard", &head], cancel)
                .await?;
            return Err(Stop::Refused(format!(
                "pushing the restacked {branch} was refused, so nothing changed: {}",
                pushed.combined.trim()
            )));
        }
        target
            .forge
            .forge
            .update_pull_request_base(&path, child.pr_number, &target.default_branch, cancel)
            .await?;
        self.store
            .retarget_run(
                child.run_id,
                &target.onto,
                &target.onto_sha,
                &target.default_branch,
            )
            .await?;
        self.store
            .carry_run_validated_tree(child.run_id, &tree)
            .await?;
        self.note_testing(child, target, &path, &validation, cancel)
            .await;
        self.line(
            child,
            &format!(
                "[loop] restacked: {branch} was rebased onto {} ({}) after #{} merged, and \
                 pull request #{} now targets {}; the branch is at {}; {validation}",
                target.onto,
                short(&target.onto_sha),
                merged.pr_number.unwrap_or_default(),
                child.pr_number,
                target.default_branch,
                short(&new_head),
            ),
        )
        .await;
        Ok(())
    }

    /// The repository's final validation list, run on the restacked head in `path`. `Ok` says
    /// what ran; a red command, or a list the user has not approved, refuses the push.
    async fn validate(
        &self,
        child: &StackedRunPullRequest,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<String, Stop> {
        let plan = self.store.get_plan(child.plan_id).await?;
        let config = RunConfig::from_plan(plan.as_ref().and_then(|plan| plan.run_config.as_ref()))
            .map_err(|err| Stop::Refused(err.to_string()))?;
        let repository = child
            .repository_id
            .ok_or_else(|| Stop::Refused("the run has no repository".to_owned()))?;
        let commands = resolve_loop_commands(&self.store, repository, &config, path)
            .await
            .map_err(|err| Stop::Refused(format!("the final validation list: {err:?}")))?;
        if let Some(reason) = commands.refusal() {
            return Err(Stop::Refused(reason));
        }
        let list = commands.final_validation.command_list();
        if list.commands.is_empty() {
            return Ok(
                "tree changed by restack; the repository has no final validation list, \
                       so none ran"
                    .to_owned(),
            );
        }
        for command in &list.commands {
            self.line(child, &format!("[final] {command} (restack)"))
                .await;
            let env = ot_agents::child_env::current(ot_agents::HostEnv::NONE, &[]).vars;
            let run = run_command(command, list.timeout, path, env);
            let failure = tokio::select! {
                failure = run => failure,
                () = cancel.cancelled() => return Err(Stop::Cancelled),
            };
            if let Err((code, text)) = failure {
                let code = code.map_or_else(|| "on a signal".to_owned(), |c| c.to_string());
                let tail: Vec<&str> = text.lines().rev().take(20).collect();
                let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
                return Err(Stop::Refused(format!(
                    "the restacked tree changed, so the final validation ran on it, and \
                     `{command}` failed (exit {code}):\n{tail}"
                )));
            }
        }
        Ok(format!(
            "tree changed by restack: the final validation list passed on the new head ({})",
            list.commands
                .iter()
                .map(|command| format!("`{command}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }

    /// Add `note` to the pull request's Testing section; a forge that cannot read or edit the
    /// body gets it as a comment, and failing that it stays on the run.
    async fn note_testing(
        &self,
        child: &StackedRunPullRequest,
        target: &Target,
        path: &Path,
        note: &str,
        cancel: &CancellationToken,
    ) {
        let forge = &target.forge.forge;
        let edited = match forge.pull_request_body(path, child.pr_number, cancel).await {
            Ok(body) => {
                forge
                    .update_pull_request_body(
                        path,
                        child.pr_number,
                        &with_testing_note(&body, note),
                        cancel,
                    )
                    .await
            }
            Err(err) => Err(err),
        };
        if let Err(err) = edited {
            tracing::info!(run_id = %child.run_id, ?err, "restack: could not edit the body");
            if forge
                .comment_on_pull_request(path, child.pr_number, note, cancel)
                .await
                .is_err()
            {
                self.line(
                    child,
                    &format!(
                        "[loop] the pull request's Testing section could not be updated: {note}"
                    ),
                )
                .await;
            }
        }
    }

    /// The run's worktree on its branch: where the run left it, or one made again at that path
    /// from the branch on the remote.
    async fn workspace(
        &self,
        child: &StackedRunPullRequest,
        target: &Target,
        cancel: &CancellationToken,
    ) -> Result<(PathBuf, Workspace), Stop> {
        let git = &self.git;
        let remote = target.forge.remote.as_str();
        let branch = child.branch.as_str();
        let recorded = child
            .checkout
            .as_deref()
            .map(PathBuf::from)
            .ok_or_else(|| Stop::Refused("the run recorded no worktree".to_owned()))?;
        let tracking = format!("{remote}/{branch}");
        let _locked = ot_git::lock_repository(&target.primary, cancel).await?;
        let fetched = format!("+refs/heads/{branch}:refs/remotes/{tracking}");
        git.output(&target.primary, &["fetch", "--", remote, &fetched], cancel)
            .await?;
        let placement = Placement {
            primary: &target.primary,
            path: &recorded,
            existing: &[],
            branch,
            base: &tracking,
            submodules: ot_store::domain::Submodules::None,
            sparse: ot_git::Sparse::Off,
            fast_clone: None,
        };
        let path = match worktree::own(git, &placement, cancel).await? {
            Some(path) => path,
            None => worktree::create(git, placement, cancel).await?.path,
        };
        let managed_ignored = worktree::managed_ignored(git, &path, cancel).await?;
        let ws = Workspace {
            path: path.clone(),
            branch: branch.to_owned(),
            base: target.onto.clone(),
            base_sha: target.onto_sha.clone(),
            stacked: None,
            primary: target.primary.clone(),
            default_branch: Some(target.default_branch.clone()),
            forge: target.forge.clone(),
            managed_ignored,
        };
        Ok((path, ws))
    }

    /// Report a refusal on the run and, when the forge takes comments, on the pull request.
    async fn refuse(
        &self,
        child: &StackedRunPullRequest,
        target: Option<&Target>,
        why: &str,
        cancel: &CancellationToken,
    ) {
        self.line(
            child,
            &format!(
                "[loop] not restacked: the pull request under #{} merged, but {why}; pull \
                 request #{} was left as it was",
                child.pr_number, child.pr_number
            ),
        )
        .await;
        let (Some(target), Some(dir)) = (target, child.checkout.as_deref()) else {
            return;
        };
        let dir = Path::new(dir);
        let dir = if dir.is_dir() { dir } else { &target.primary };
        let body = format!(
            "The pull request this one was stacked on merged, but it could not be restacked onto \
             `{}` automatically: {why}.\n\nNothing was pushed and this pull request is unchanged.",
            target.default_branch
        );
        if let Err(err) = target
            .forge
            .forge
            .comment_on_pull_request(dir, child.pr_number, &body, cancel)
            .await
        {
            tracing::info!(run_id = %child.run_id, ?err, "restack: could not comment");
        }
    }

    async fn line(&self, child: &StackedRunPullRequest, line: &str) {
        if let Err(err) = self
            .store
            .append_output(child.plan_id, None, None, line)
            .await
        {
            tracing::warn!(run_id = %child.run_id, %err, "restack: could not append plan output");
        }
    }
}

/// One layer of a stack to rebase, bottom layer first (plan 01a2a1b0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackRebaseLayer {
    pub number: u64,
    /// The layer's branch, on the remote.
    pub branch: String,
    /// The layer's own base: the branch under it, or the stack's base for the bottom one.
    pub base: String,
}

/// What rebasing one layer came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayerRebase {
    /// Rebased and pushed: the branch was at `old` and is now at `new`.
    Rebased { old: String, new: String },
    /// Already on its base: nothing was pushed.
    UpToDate,
    /// It conflicts with its base; nothing of it was pushed, and the layers above were not tried.
    Conflict { files: Vec<String>, output: String },
    /// Git or the remote refused it: left as it was, and the layers above were not tried.
    Failed(String),
    /// A layer under it stopped the rebase.
    NotAttempted,
}

/// Rebase every layer of a stack onto its base now, bottom first, each onto the layer under it
/// as it is after its own rebase, and push each with `--force-with-lease` against the commit it
/// was fetched at. It works in a throwaway worktree of `primary`, so no checkout of the user's is
/// touched, and it is the same for a stack the loop made and for one made by hand: only the
/// branches on `remote` matter. The first layer that conflicts (or whose push is refused) stops
/// the rest, and the layers above it are not touched. One answer per layer.
pub async fn rebase_stack(
    git: &Git,
    primary: &Path,
    remote: &str,
    layers: &[StackRebaseLayer],
    cancel: &CancellationToken,
) -> Vec<LayerRebase> {
    let mut out: Vec<LayerRebase> = Vec::with_capacity(layers.len());
    match rebase_stack_in(git, primary, remote, layers, &mut out, cancel).await {
        Ok(()) | Err(GitError::Cancelled) => {}
        Err(err) => {
            // Whatever layer was next could not even start.
            if out.len() < layers.len() {
                out.push(LayerRebase::Failed(err.to_string()));
            }
        }
    }
    while out.len() < layers.len() {
        out.push(LayerRebase::NotAttempted);
    }
    out
}

async fn rebase_stack_in(
    git: &Git,
    primary: &Path,
    remote: &str,
    layers: &[StackRebaseLayer],
    out: &mut Vec<LayerRebase>,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    let Some(bottom) = layers.first() else {
        return Ok(());
    };
    let _locked = ot_git::lock_repository(primary, cancel).await?;
    // Every branch of the stack and the one under it, as the remote has them now.
    let mut refspecs: Vec<String> = layers
        .iter()
        .map(|l| format!("+refs/heads/{0}:refs/remotes/{remote}/{0}", l.branch))
        .collect();
    refspecs.push(format!(
        "+refs/heads/{0}:refs/remotes/{remote}/{0}",
        bottom.base
    ));
    let mut fetch = vec!["fetch", "--", remote];
    fetch.extend(refspecs.iter().map(String::as_str));
    git.run(primary, &fetch, cancel).await?;

    let parent = tempfile::Builder::new()
        .prefix("ot-stack-rebase-")
        .tempdir()
        .map_err(|err| GitError::Failed(format!("could not make a worktree folder: {err}")))?;
    let dir = parent.path().join("wt");
    let dir_text = dir.to_string_lossy().into_owned();
    let start = format!("{remote}/{}", bottom.base);
    git.run(
        primary,
        &["worktree", "add", "--detach", "--", &dir_text, &start],
        cancel,
    )
    .await?;
    let done = rebase_layers(git, &dir, remote, layers, out, cancel).await;
    // Take the throwaway worktree away whatever happened.
    let gone = CancellationToken::new();
    let _ = git.output(&dir, &["rebase", "--abort"], &gone).await;
    let _ = git
        .output(
            primary,
            &["worktree", "remove", "--force", "--", &dir_text],
            &gone,
        )
        .await;
    done
}

async fn rev(
    git: &Git,
    dir: &Path,
    rev: &str,
    cancel: &CancellationToken,
) -> Result<String, GitError> {
    let object = format!("{rev}^{{commit}}");
    Ok(git
        .run(
            dir,
            &["rev-parse", "--verify", "--end-of-options", &object],
            cancel,
        )
        .await?
        .trim()
        .to_owned())
}

async fn rebase_layers(
    git: &Git,
    dir: &Path,
    remote: &str,
    layers: &[StackRebaseLayer],
    out: &mut Vec<LayerRebase>,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    // The tip of the layer under, before and after its own rebase.
    let mut below: Option<(String, String)> = None;
    for layer in layers {
        let branch = layer.branch.as_str();
        let old_tip = match rev(git, dir, &format!("{remote}/{branch}"), cancel).await {
            Ok(sha) => sha,
            Err(GitError::Cancelled) => return Err(GitError::Cancelled),
            Err(_) => {
                out.push(LayerRebase::Failed(format!(
                    "{branch} is not on {remote}, so it cannot be rebased"
                )));
                return Ok(());
            }
        };
        let (old_base, new_base) = match &below {
            Some((old, new)) => (Some(old.clone()), new.clone()),
            None => (
                None,
                rev(git, dir, &format!("{remote}/{}", layer.base), cancel).await?,
            ),
        };
        // Already on its base: nothing to replay.
        let on_base = git
            .output(
                dir,
                &["merge-base", "--is-ancestor", &new_base, &old_tip],
                cancel,
            )
            .await?
            .success;
        if on_base {
            out.push(LayerRebase::UpToDate);
            below = Some((old_tip.clone(), old_tip));
            continue;
        }
        git.run(dir, &["checkout", "--detach", "--force", &old_tip], cancel)
            .await?;
        // Replay only the layer's own commits: those after the old tip of the layer under it,
        // when that is in its history, else after the point it forked from its base.
        let own_base = match &old_base {
            Some(old)
                if git
                    .output(dir, &["merge-base", "--is-ancestor", old, &old_tip], cancel)
                    .await?
                    .success =>
            {
                Some(old.clone())
            }
            _ => None,
        };
        let rebase = match &own_base {
            Some(old) => {
                git.output(dir, &["rebase", "--onto", &new_base, old, &old_tip], cancel)
                    .await?
            }
            None => {
                git.output(dir, &["rebase", &new_base, &old_tip], cancel)
                    .await?
            }
        };
        if !rebase.success {
            let files = git
                .output(dir, &["diff", "--name-only", "--diff-filter=U"], cancel)
                .await
                .map(|o| o.stdout.lines().map(str::to_owned).collect::<Vec<_>>())
                .unwrap_or_default();
            git.output(dir, &["rebase", "--abort"], cancel).await?;
            out.push(LayerRebase::Conflict {
                files,
                output: rebase.combined.trim().to_owned(),
            });
            return Ok(());
        }
        let new_tip = rev(git, dir, "HEAD", cancel).await?;
        let branch_ref = format!("refs/heads/{branch}");
        let lease = format!("--force-with-lease={branch_ref}:{old_tip}");
        let refspec = format!("HEAD:{branch_ref}");
        let pushed = git
            .output(dir, &["push", &lease, "--", remote, &refspec], cancel)
            .await?;
        if !pushed.success {
            out.push(LayerRebase::Failed(format!(
                "pushing {branch} was refused, so nothing of it changed: {}",
                pushed.combined.trim()
            )));
            return Ok(());
        }
        out.push(LayerRebase::Rebased {
            old: short(&old_tip).to_owned(),
            new: short(&new_tip).to_owned(),
        });
        below = Some((old_tip, new_tip));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_base_names_its_branch_with_or_without_a_remote() {
        assert!(base_names("feat", "feat"));
        assert!(base_names("origin/feat", "feat"));
        assert!(base_names("origin/ot/feat", "ot/feat"));
        assert!(!base_names("origin/xfeat", "feat"));
        assert!(!base_names("main", "feat"));
    }

    async fn sh(dir: &Path, args: &[&str]) -> String {
        Git::new("git")
            .run(dir, args, &CancellationToken::new())
            .await
            .unwrap_or_else(|err| panic!("git {args:?}: {err}"))
    }

    async fn commit(dir: &Path, file: &str, text: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        sh(dir, &["add", "."]).await;
        sh(
            dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-m",
                file,
            ],
        )
        .await;
    }

    /// A remote with `main` and the stack `a` ← `b` ← `c`, one file each, and a clone of it.
    async fn stack_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let remote = root.path().join("remote.git");
        let work = root.path().join("work");
        std::fs::create_dir_all(&remote).unwrap();
        sh(&remote, &["init", "--bare", "-b", "main"]).await;
        sh(root.path(), &["clone", remote.to_str().unwrap(), "work"]).await;
        // The rebase commits as the user of the repository.
        sh(&work, &["config", "user.name", "t"]).await;
        sh(&work, &["config", "user.email", "t@example.com"]).await;
        sh(&work, &["checkout", "-b", "main"]).await;
        commit(&work, "base.txt", "base\n").await;
        sh(&work, &["push", "origin", "main"]).await;
        for (branch, from) in [("a", "main"), ("b", "a"), ("c", "b")] {
            sh(&work, &["checkout", "-b", branch, from]).await;
            commit(&work, &format!("{branch}.txt"), branch).await;
            sh(&work, &["push", "origin", branch]).await;
        }
        (root, work, remote)
    }

    fn layers() -> Vec<StackRebaseLayer> {
        [("a", "main"), ("b", "a"), ("c", "b")]
            .iter()
            .enumerate()
            .map(|(i, (branch, base))| StackRebaseLayer {
                number: i as u64 + 1,
                branch: (*branch).to_owned(),
                base: (*base).to_owned(),
            })
            .collect()
    }

    #[tokio::test]
    async fn a_stack_rebases_bottom_up_and_pushes_with_a_lease() {
        let (_root, work, remote) = stack_fixture().await;
        // main moves on, in a file the stack does not touch.
        sh(&work, &["checkout", "main"]).await;
        commit(&work, "more.txt", "more\n").await;
        sh(&work, &["push", "origin", "main"]).await;
        let git = Git::new("git");
        let out = rebase_stack(&git, &work, "origin", &layers(), &CancellationToken::new()).await;
        assert!(
            out.iter().all(|l| matches!(l, LayerRebase::Rebased { .. })),
            "{out:?}"
        );
        // Each branch is now on main's new tip, one commit apiece.
        let main = sh(&remote, &["rev-parse", "main"]).await;
        for (branch, ahead) in [("a", "1"), ("b", "2"), ("c", "3")] {
            let count = sh(
                &remote,
                &["rev-list", "--count", &format!("main..{branch}")],
            )
            .await;
            assert_eq!(count.trim(), ahead, "{branch}");
            let base = sh(&remote, &["merge-base", "main", branch]).await;
            assert_eq!(base, main, "{branch} is on main's tip");
        }
        // A second time there is nothing to do.
        let again = rebase_stack(&git, &work, "origin", &layers(), &CancellationToken::new()).await;
        assert_eq!(again, vec![LayerRebase::UpToDate; 3]);
    }

    #[tokio::test]
    async fn a_conflicting_layer_stops_the_ones_above_it_untouched() {
        let (_root, work, remote) = stack_fixture().await;
        // main changes b's file, so layer b conflicts; a does not.
        sh(&work, &["checkout", "main"]).await;
        commit(&work, "b.txt", "main wrote this\n").await;
        sh(&work, &["push", "origin", "main"]).await;
        let c_before = sh(&remote, &["rev-parse", "c"]).await;
        let b_before = sh(&remote, &["rev-parse", "b"]).await;
        let git = Git::new("git");
        let out = rebase_stack(&git, &work, "origin", &layers(), &CancellationToken::new()).await;
        assert!(matches!(out[0], LayerRebase::Rebased { .. }), "{out:?}");
        match &out[1] {
            LayerRebase::Conflict { files, .. } => assert_eq!(files, &["b.txt"]),
            other => panic!("{other:?}"),
        }
        assert_eq!(out[2], LayerRebase::NotAttempted);
        // b and c are exactly as they were on the remote.
        assert_eq!(sh(&remote, &["rev-parse", "b"]).await, b_before);
        assert_eq!(sh(&remote, &["rev-parse", "c"]).await, c_before);
    }

    #[tokio::test]
    async fn a_refused_push_leaves_the_branch_and_stops_the_rest() {
        let (_root, work, remote) = stack_fixture().await;
        sh(&work, &["checkout", "main"]).await;
        commit(&work, "more.txt", "more\n").await;
        sh(&work, &["push", "origin", "main"]).await;
        // The remote refuses every push.
        let hook = remote.join("hooks/pre-receive");
        std::fs::write(&hook, "#!/bin/sh\necho nope >&2\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            ot_platform::files::set_mode(&hook, 0o755).unwrap();
        }
        let a_before = sh(&remote, &["rev-parse", "a"]).await;
        let git = Git::new("git");
        let out = rebase_stack(&git, &work, "origin", &layers(), &CancellationToken::new()).await;
        assert!(
            matches!(&out[0], LayerRebase::Failed(why) if why.contains("refused")),
            "{out:?}"
        );
        assert_eq!(out[1], LayerRebase::NotAttempted);
        assert_eq!(sh(&remote, &["rev-parse", "a"]).await, a_before);
    }
}
