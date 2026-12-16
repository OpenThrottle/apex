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
        };
        let path = match worktree::own(git, &placement, cancel).await? {
            Some(path) => path,
            None => worktree::create(git, placement, cancel).await?.0,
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

#[cfg(test)]
mod tests {
    use super::base_names;

    #[test]
    fn a_base_names_its_branch_with_or_without_a_remote() {
        assert!(base_names("feat", "feat"));
        assert!(base_names("origin/feat", "feat"));
        assert!(base_names("origin/ot/feat", "ot/feat"));
        assert!(!base_names("origin/xfeat", "feat"));
        assert!(!base_names("main", "feat"));
    }
}
