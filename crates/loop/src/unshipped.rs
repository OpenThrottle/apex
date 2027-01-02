//! The work a plan's earlier runs committed and never shipped: a run that failed after its tasks
//! committed leaves them on a local branch no pull request has, and a rerun must neither start
//! over beside it nor report success over it. Read-only.
//!
//! Ancestry of the default branch proves nothing either way (a squash-merged branch's commits are
//! not ancestors of it), so what shipped is what the run rows say shipped. When in doubt a branch
//! counts as unshipped: a loud failure can be recovered from, a false success cannot.

use std::path::Path;

use ot_git::{Git, GitError, is_ancestor, resolves};
use ot_store::domain::{PlanId, PlanRun, RunId, RunStatus};
use ot_store::{Store, StoreError};
use tokio_util::sync::CancellationToken;

use crate::forge::{Forge, ForgeError, PullRequestState};

/// A branch an earlier run of the plan left with commits that never shipped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnshippedBranch {
    pub(crate) branch: String,
    /// The commit the branch points at now.
    pub(crate) head_sha: String,
    /// The newest run that left it.
    pub(crate) run_id: RunId,
    /// How that run ended: only a `FAILED` one can have a pull request recorded on it later.
    pub(crate) run_status: RunStatus,
    /// The folder that run worked in, if it recorded one.
    pub(crate) checkout: Option<String>,
}

impl UnshippedBranch {
    /// The folder to look for the branch's worktree in: [`Self::checkout`], unless it is the
    /// primary checkout, which no loop works in.
    pub(crate) fn worktree(&self, primary: &Path) -> Option<&str> {
        let real = |path: &Path| {
            ot_platform::files::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
        };
        self.checkout
            .as_deref()
            .filter(|c| real(Path::new(c)) != real(primary))
    }
}

/// The branch of a plan's newest settled run whose pull request is still open: where a rerun
/// continues, so it pushes to the same pull request instead of opening a second one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpenPullRequestBranch {
    pub(crate) branch: String,
    pub(crate) pr_number: i64,
    pub(crate) run_id: RunId,
    /// The commit that run ended on, as it recorded it.
    pub(crate) head_sha: Option<String>,
    /// The base the run recorded, kept: the loop pushes without force, so it is not rebased.
    pub(crate) base_branch: Option<String>,
    pub(crate) base_sha: Option<String>,
    /// The folder that run worked in, if it recorded one.
    pub(crate) checkout: Option<String>,
}

impl OpenPullRequestBranch {
    /// The folder to look for the branch's worktree in, unless it is the primary checkout.
    pub(crate) fn worktree(&self, primary: &Path) -> Option<&str> {
        let real = |path: &Path| {
            ot_platform::files::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
        };
        self.checkout
            .as_deref()
            .filter(|c| real(Path::new(c)) != real(primary))
    }

    /// The base that run recorded, when it recorded both parts.
    pub(crate) fn base(&self) -> Option<(String, String)> {
        let branch = self
            .base_branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())?;
        let sha = self
            .base_sha
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())?;
        Some((branch.to_owned(), sha.to_owned()))
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum UnshippedError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Git(#[from] GitError),
    /// The forge could not say whether a pull request is open. Guessing either way could fork a
    /// second pull request or push to a merged one.
    #[error("could not ask the forge whether pull request #{number} is open: {source}")]
    Forge {
        number: i64,
        #[source]
        source: ForgeError,
    },
}

/// The plan's open pull request branch, if any: walks the settled runs newest first (never
/// `current`), stops at the first with both a pull request and a branch, and asks the forge for
/// it. A merged or closed one moves on to the next older run with a pull request. A forge that
/// cannot answer is an error naming the pull request.
pub(crate) async fn open_pull_request_branch(
    store: &Store,
    forge: &dyn Forge,
    primary: &Path,
    plan_id: PlanId,
    current: Option<RunId>,
    cancel: &CancellationToken,
) -> Result<Option<OpenPullRequestBranch>, UnshippedError> {
    let runs = store.list_runs(plan_id).await?;
    for run in &runs {
        if Some(run.id) == current || !run.status.is_settled() {
            continue;
        }
        let (Some(number), Some(branch)) = (
            run.pr_number,
            run.branch.as_deref().filter(|b| !b.trim().is_empty()),
        ) else {
            continue;
        };
        let pull = forge
            .pull_request(primary, number, cancel)
            .await
            .map_err(|source| UnshippedError::Forge { number, source })?;
        if pull.state != PullRequestState::Open {
            continue;
        }
        return Ok(Some(OpenPullRequestBranch {
            branch: branch.to_owned(),
            pr_number: number,
            run_id: run.id,
            head_sha: run.head_sha.clone(),
            base_branch: run.base_branch.clone(),
            base_sha: run.base_sha.clone(),
            checkout: run.checkout.clone(),
        }));
    }
    Ok(None)
}

/// The branch a plan keeps across runs once one has pushed it: the newest settled run's branch
/// when `<remote>/<branch>` exists and no run recorded a pull request on it that is now merged or
/// closed. Covers a run that pushed and failed before its pull request opened. `None` otherwise,
/// so a new name is chosen. A forge that cannot report a recorded pull request is an error naming
/// it.
#[allow(
    clippy::too_many_arguments,
    reason = "mirrors the sibling lookups plus the remote"
)]
pub(crate) async fn pushed_branch(
    store: &Store,
    git: &Git,
    forge: &dyn Forge,
    primary: &Path,
    remote: &str,
    plan_id: PlanId,
    current: Option<RunId>,
    cancel: &CancellationToken,
) -> Result<Option<String>, UnshippedError> {
    let runs = store.list_runs(plan_id).await?;
    let Some(branch) = runs
        .iter()
        .filter(|r| Some(r.id) != current && r.status.is_settled())
        .find_map(|r| r.branch.as_deref().filter(|b| !b.trim().is_empty()))
    else {
        return Ok(None);
    };
    if !on_remote(git, primary, remote, branch, cancel).await {
        return Ok(None);
    }
    let mut asked = Vec::new();
    for number in runs
        .iter()
        .filter(|r| r.branch.as_deref() == Some(branch))
        .filter_map(|r| r.pr_number)
    {
        if asked.contains(&number) {
            continue;
        }
        asked.push(number);
        let pull = forge
            .pull_request(primary, number, cancel)
            .await
            .map_err(|source| UnshippedError::Forge { number, source })?;
        if matches!(
            pull.state,
            PullRequestState::Merged | PullRequestState::Closed
        ) {
            return Ok(None);
        }
    }
    Ok(Some(branch.to_owned()))
}

/// The merged or closed pull request of this plan whose head is what `remote` has under
/// `branch`, if any: nothing more may be pushed to that name. Decided by the head each run
/// recorded and the state the forge reports, never by ancestry (a squash-merged head is no
/// ancestor of the base). `None` when the remote does not have the branch, or its tip is not a
/// recorded head (it may be a person's commit, which the push refuses), or the pull request is
/// open. A forge that cannot report the pull request is an error naming it.
#[allow(
    clippy::too_many_arguments,
    reason = "mirrors the sibling lookups plus the remote"
)]
pub(crate) async fn spent_pull_request(
    store: &Store,
    git: &Git,
    forge: &dyn Forge,
    primary: &Path,
    remote: &str,
    plan_id: PlanId,
    branch: &str,
    cancel: &CancellationToken,
) -> Result<Option<i64>, UnshippedError> {
    let runs = store.list_runs(plan_id).await?;
    let mut numbers = Vec::new();
    for number in runs
        .iter()
        .filter(|r| r.branch.as_deref() == Some(branch))
        .filter_map(|r| r.pr_number)
    {
        if !numbers.contains(&number) {
            numbers.push(number);
        }
    }
    if numbers.is_empty() || branch.starts_with('-') || remote.starts_with('-') {
        return Ok(None);
    }
    let name = format!("refs/heads/{branch}");
    // Not the tracking ref when the remote cannot be asked: it may be behind a person's commit,
    // and nothing can be pushed then anyway.
    let listed = match git
        .run(primary, &["ls-remote", "--heads", remote, &name], cancel)
        .await
    {
        Ok(listed) => listed,
        Err(GitError::Cancelled) => return Err(GitError::Cancelled.into()),
        Err(_) => return Ok(None),
    };
    let Some(remote_tip) = listed
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find(|(_, found)| *found == name)
        .map(|(sha, _)| sha)
    else {
        return Ok(None);
    };
    // Any run's: one recovered by hand records the pull request on a run of another branch.
    if !runs
        .iter()
        .any(|r| r.head_sha.as_deref() == Some(remote_tip))
    {
        return Ok(None);
    }
    for number in numbers {
        let pull = forge
            .pull_request(primary, number, cancel)
            .await
            .map_err(|source| UnshippedError::Forge { number, source })?;
        if pull.state == PullRequestState::Open {
            return Ok(None);
        }
        let headed_here = runs
            .iter()
            .any(|r| r.pr_number == Some(number) && r.head_sha.as_deref() == Some(remote_tip));
        if headed_here {
            return Ok(Some(number));
        }
    }
    Ok(None)
}

/// The name a run that continues no branch takes: `name`, else the first of `<name>-2`,
/// `<name>-3`, ... that neither a local branch nor `remote` has. A taken name may hold a merged
/// pull request's commits, or a person's, which the run could never push over.
pub(crate) async fn free_branch(
    git: &Git,
    primary: &Path,
    remote: &str,
    name: &str,
    cancel: &CancellationToken,
) -> Result<String, GitError> {
    let numbered = (2..100).map(|n| format!("{name}-{n}"));
    for candidate in std::iter::once(name.to_owned()).chain(numbered) {
        if tip(git, primary, &candidate, cancel).await?.is_none()
            && !on_remote(git, primary, remote, &candidate, cancel).await
        {
            return Ok(candidate);
        }
    }
    Err(GitError::Failed(format!(
        "no free branch name after {name}: delete old branches, or name a branch to work on"
    )))
}

/// Whether `remote` has the branch: asked of the remote, else (it cannot be reached) of the
/// remote-tracking ref a fetch or push left.
async fn on_remote(
    git: &Git,
    primary: &Path,
    remote: &str,
    branch: &str,
    cancel: &CancellationToken,
) -> bool {
    if branch.starts_with('-') || remote.starts_with('-') {
        return false;
    }
    let name = format!("refs/heads/{branch}");
    match git
        .run(primary, &["ls-remote", "--heads", remote, &name], cancel)
        .await
    {
        Ok(out) => out.lines().any(|l| l.ends_with(&name)),
        Err(_) => {
            resolves(
                git,
                primary,
                &format!("refs/remotes/{remote}/{branch}"),
                cancel,
            )
            .await
        }
    }
}

/// The unshipped branch of the newest settled run of `plan_id` that has one, if any.
///
/// `current` is the run that is asking, which is never its own answer; `base_sha` is the commit
/// it starts from, so that what the base already has does not count as a branch's own work.
/// `primary` is the repository's primary checkout.
pub(crate) async fn newest_unshipped(
    store: &Store,
    git: &Git,
    plan_id: PlanId,
    current: Option<RunId>,
    primary: &Path,
    base_sha: &str,
    cancel: &CancellationToken,
) -> Result<Option<UnshippedBranch>, UnshippedError> {
    // Newest first, and only this plan's: a branch name's id suffix is shared by plans created
    // close together, so it says nothing about whose branch it is.
    let runs = store.list_runs(plan_id).await?;
    for run in &runs {
        if Some(run.id) == current || !run.status.is_settled() {
            continue;
        }
        let Some(branch) = run.branch.as_deref().filter(|b| !b.trim().is_empty()) else {
            continue;
        };
        let Some(head_sha) = tip(git, primary, branch, cancel).await? else {
            continue;
        };
        let bases = [Some(base_sha), run.base_sha.as_deref()];
        if !has_own_commits(git, primary, &head_sha, bases, cancel).await?
            || has_shipped(git, primary, &runs, branch, &head_sha, cancel).await?
        {
            continue;
        }
        return Ok(Some(UnshippedBranch {
            branch: branch.to_owned(),
            head_sha,
            run_id: run.id,
            run_status: run.status,
            checkout: run.checkout.clone(),
        }));
    }
    Ok(None)
}

/// The commit the local branch `branch` points at, or `None` when there is no such branch. A
/// repository git cannot read is an error, not a missing branch.
async fn tip(
    git: &Git,
    primary: &Path,
    branch: &str,
    cancel: &CancellationToken,
) -> Result<Option<String>, GitError> {
    let name = format!("refs/heads/{branch}");
    let refs = git
        .run(
            primary,
            &["for-each-ref", "--format=%(refname) %(objectname)", &name],
            cancel,
        )
        .await?;
    // The pattern also matches the refs under `<name>/`.
    Ok(refs
        .lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(found, _)| *found == name)
        .map(|(_, sha)| sha.to_owned()))
}

/// Whether `head` has commits that none of `bases` has. Both the asking run's base and the
/// leaving run's are needed: the latter alone counts the default branch's commits after a rebase,
/// the former alone counts those of a branch the run was stacked on. A base that no longer
/// resolves excludes nothing.
async fn has_own_commits(
    git: &Git,
    primary: &Path,
    head: &str,
    bases: [Option<&str>; 2],
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    let mut args = vec!["rev-list".to_owned(), "--count".to_owned(), head.to_owned()];
    for base in bases.into_iter().flatten() {
        if !base.is_empty() && !base.starts_with('-') && resolves(git, primary, base, cancel).await
        {
            args.push(format!("^{base}"));
        }
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let count = git.run(primary, &args, cancel).await?;
    Ok(count.trim() != "0")
}

/// Whether the run rows say `branch`, now at `head`, shipped: its newest settled run has a pull
/// request (a recovery by hand records one too), or some pull request's head already holds
/// `head`.
async fn has_shipped(
    git: &Git,
    primary: &Path,
    runs: &[PlanRun],
    branch: &str,
    head: &str,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    let on_branch = || runs.iter().filter(|r| r.branch.as_deref() == Some(branch));
    if on_branch()
        .find(|r| r.status.is_settled())
        .is_some_and(|r| r.pr_number.is_some())
    {
        return Ok(true);
    }
    for run in on_branch().filter(|r| r.pr_number.is_some()) {
        let Some(shipped) = run.head_sha.as_deref().filter(|s| !s.starts_with('-')) else {
            continue;
        };
        if shipped == head || is_ancestor(git, primary, head, shipped, cancel).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;
    use ot_store::domain::NewPlan;

    use super::*;
    use crate::forge::FakeForge;

    struct Fixture {
        dir: tempfile::TempDir,
        store: Store,
        git: Git,
        plan: PlanId,
    }

    impl Fixture {
        async fn new() -> anyhow::Result<Self> {
            let dir = tempfile::tempdir()?;
            let store = Store::open(&dir.path().join("otd.db")).await?;
            let plan = new_plan(&store).await?;
            let fixture = Self {
                dir,
                store,
                git: Git::new("git"),
                plan,
            };
            std::fs::create_dir(fixture.repo())?;
            fixture.git(&["init", "--quiet", "-b", "main"]).await?;
            fixture.git(&["config", "user.name", "t"]).await?;
            fixture
                .git(&["config", "user.email", "t@example.com"])
                .await?;
            fixture.git(&["config", "commit.gpgsign", "false"]).await?;
            fixture
                .git(&["config", "core.hooksPath", "/dev/null"])
                .await?;
            fixture.commit("base").await?;
            Ok(fixture)
        }

        fn repo(&self) -> std::path::PathBuf {
            self.dir.path().join("repo")
        }

        async fn git(&self, args: &[&str]) -> anyhow::Result<String> {
            let out = self
                .git
                .run(&self.repo(), args, &CancellationToken::new())
                .await?;
            Ok(out.trim().to_owned())
        }

        /// An empty commit on the current branch.
        async fn commit(&self, message: &str) -> anyhow::Result<String> {
            self.git(&["commit", "--quiet", "--allow-empty", "-m", message])
                .await?;
            self.git(&["rev-parse", "HEAD"]).await
        }

        /// A new branch off `main` with `commits` commits; its tip.
        async fn branch(&self, name: &str, commits: usize) -> anyhow::Result<String> {
            self.git(&["checkout", "--quiet", "-b", name, "main"])
                .await?;
            for n in 0..commits {
                self.commit(&format!("{name} {n}")).await?;
            }
            let tip = self.git(&["rev-parse", "HEAD"]).await?;
            self.git(&["checkout", "--quiet", "main"]).await?;
            Ok(tip)
        }

        async fn main_sha(&self) -> anyhow::Result<String> {
            self.git(&["rev-parse", "main"]).await
        }

        /// An open run of `plan` on `branch`, based on `main` as it is now.
        async fn open_run(&self, plan: PlanId, branch: &str) -> anyhow::Result<RunId> {
            let run = self
                .store
                .register_run(plan, "claude".to_owned(), None, branch.to_owned())
                .await?;
            self.store
                .set_run_base(run.id, "main", &self.main_sha().await?)
                .await?;
            Ok(run.id)
        }

        async fn settle(
            &self,
            run: RunId,
            status: RunStatus,
            head: Option<&str>,
            pr: Option<i64>,
        ) -> anyhow::Result<()> {
            self.store
                .settle_run(run, status, head, pr, None, None)
                .await?;
            Ok(())
        }

        async fn failed_run(&self, branch: &str) -> anyhow::Result<RunId> {
            let run = self.open_run(self.plan, branch).await?;
            self.settle(run, RunStatus::Failed, None, None).await?;
            Ok(run)
        }

        async fn find(&self, current: Option<RunId>) -> anyhow::Result<Option<UnshippedBranch>> {
            Ok(newest_unshipped(
                &self.store,
                &self.git,
                self.plan,
                current,
                &self.repo(),
                &self.main_sha().await?,
                &CancellationToken::new(),
            )
            .await?)
        }
    }

    async fn new_plan(store: &Store) -> anyhow::Result<PlanId> {
        Ok(store
            .create_plan(NewPlan {
                title: "p".to_owned(),
                author: "visormatt".to_owned(),
                category: "feature".to_owned(),
                ..NewPlan::default()
            })
            .await?
            .id)
    }

    #[tokio::test]
    async fn a_failed_runs_commits_are_found() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        let tip = f.branch("ot/work", 2).await?;
        let run = f.failed_run("ot/work").await?;
        f.store.set_run_checkout(run, "/tmp/ot-work").await?;
        let current = f.open_run(f.plan, "ot/rerun").await?;

        let found = f.find(Some(current)).await?;

        assert_eq!(
            found,
            Some(UnshippedBranch {
                branch: "ot/work".to_owned(),
                head_sha: tip,
                run_id: run,
                run_status: RunStatus::Failed,
                checkout: Some("/tmp/ot-work".to_owned()),
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_asking_run_and_open_runs_are_skipped() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        f.branch("ot/work", 1).await?;
        let open = f.open_run(f.plan, "ot/work").await?;

        assert_eq!(f.find(None).await?, None);
        f.settle(open, RunStatus::Failed, None, None).await?;
        assert_eq!(f.find(Some(open)).await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_squash_merged_pull_request_has_shipped() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        let tip = f.branch("ot/work", 2).await?;
        let run = f.open_run(f.plan, "ot/work").await?;
        f.settle(run, RunStatus::Completed, Some(&tip), Some(7))
            .await?;
        // The squash lands on main under a sha of its own.
        let squash = f.commit("squashed (#7)").await?;
        assert_ne!(squash, tip);

        assert_eq!(f.find(None).await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_run_recovered_by_hand_has_shipped() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        f.branch("ot/work", 2).await?;
        let by_hand = f.branch("by-hand", 1).await?;
        let run = f.failed_run("ot/work").await?;
        f.settle(run, RunStatus::Completed, Some(&by_hand), Some(8))
            .await?;

        assert_eq!(f.find(None).await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_tip_inside_a_pull_requests_head_has_shipped() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        let tip = f.branch("ot/work", 2).await?;
        let opened = f.open_run(f.plan, "ot/work").await?;
        f.settle(opened, RunStatus::Completed, Some(&tip), Some(9))
            .await?;
        // A later run on the branch opened nothing, and added nothing.
        f.failed_run("ot/work").await?;

        assert_eq!(f.find(None).await?, None);

        // Until the branch moves past what the pull request has.
        f.git(&["checkout", "--quiet", "ot/work"]).await?;
        let moved = f.commit("more").await?;
        f.git(&["checkout", "--quiet", "main"]).await?;
        let found = f.find(None).await?.context("the new commit is unshipped")?;
        assert_eq!(found.head_sha, moved);
        Ok(())
    }

    #[tokio::test]
    async fn a_deleted_branch_and_an_empty_one_are_not_found() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        f.branch("ot/gone", 1).await?;
        f.failed_run("ot/gone").await?;
        f.git(&["branch", "--quiet", "-D", "ot/gone"]).await?;
        f.branch("ot/empty", 0).await?;
        f.failed_run("ot/empty").await?;
        // A branch under the deleted one's name is not it.
        f.branch("ot/gone/other", 1).await?;

        assert_eq!(f.find(None).await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn what_either_base_has_is_not_the_branchs_own() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        // Stacked: the run's base is another branch's tip, which main does not have.
        let under = f.branch("ot/under", 1).await?;
        f.git(&["branch", "ot/stacked", &under]).await?;
        let stacked = f.open_run(f.plan, "ot/stacked").await?;
        f.store.set_run_base(stacked, "ot/under", &under).await?;
        f.settle(stacked, RunStatus::Failed, None, None).await?;
        // Rebased: main moved after the run recorded its base, and the branch moved with it.
        f.failed_run("ot/rebased").await?;
        f.commit("main moves").await?;
        f.git(&["branch", "ot/rebased", "main"]).await?;

        assert_eq!(f.find(None).await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_base_that_no_longer_resolves_is_left_out() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        f.branch("ot/work", 1).await?;
        let run = f.open_run(f.plan, "ot/work").await?;
        f.store.set_run_base(run, "main", &"0".repeat(40)).await?;
        f.settle(run, RunStatus::Failed, None, None).await?;

        let found = f.find(None).await?.context("still unshipped")?;
        assert_eq!(found.run_id, run);
        Ok(())
    }

    #[tokio::test]
    async fn the_newest_unshipped_branch_wins_over_older_and_empty_ones() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        f.branch("ot/older", 1).await?;
        let older = f.failed_run("ot/older").await?;
        f.branch("ot/newer", 1).await?;
        let newer = f.failed_run("ot/newer").await?;
        assert_eq!(f.find(None).await?.map(|u| u.run_id), Some(newer));

        f.git(&["branch", "--quiet", "-D", "ot/newer"]).await?;
        f.branch("ot/empty", 0).await?;
        f.failed_run("ot/empty").await?;
        assert_eq!(f.find(None).await?.map(|u| u.run_id), Some(older));
        Ok(())
    }

    #[tokio::test]
    async fn another_plans_branch_with_the_same_id_suffix_is_not_found() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        let other = new_plan(&f.store).await?;
        let suffix = &f.plan.to_string()[..8];
        let branch = format!("ot/theirs-{suffix}");
        f.branch(&branch, 1).await?;
        let run = f.open_run(other, &branch).await?;
        f.settle(run, RunStatus::Failed, None, None).await?;

        assert_eq!(f.find(None).await?, None);
        Ok(())
    }

    async fn pr_run(
        f: &Fixture,
        branch: &str,
        status: RunStatus,
        pr: Option<i64>,
    ) -> anyhow::Result<RunId> {
        let run = f.open_run(f.plan, branch).await?;
        f.store.set_run_checkout(run, "/tmp/ot-pr").await?;
        f.settle(run, status, Some("abc123"), pr).await?;
        Ok(run)
    }

    async fn open_pr(
        f: &Fixture,
        forge: &FakeForge,
        current: Option<RunId>,
    ) -> Result<Option<OpenPullRequestBranch>, UnshippedError> {
        open_pull_request_branch(
            &f.store,
            forge,
            &f.repo(),
            f.plan,
            current,
            &CancellationToken::new(),
        )
        .await
    }

    #[tokio::test]
    async fn the_open_pull_request_wins_over_an_older_unshipped_branch() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        f.branch("ot/older", 1).await?;
        f.failed_run("ot/older").await?;
        let run = pr_run(&f, "ot/pr", RunStatus::Failed, Some(319)).await?;
        let forge = FakeForge::default();
        let current = f.open_run(f.plan, "ot/rerun").await?;

        let found = open_pr(&f, &forge, Some(current)).await?.context("open")?;

        assert_eq!(found.branch, "ot/pr");
        assert_eq!(found.pr_number, 319);
        assert_eq!(found.run_id, run);
        assert_eq!(found.head_sha.as_deref(), Some("abc123"));
        assert_eq!(found.base_branch.as_deref(), Some("main"));
        assert_eq!(found.base_sha, Some(f.main_sha().await?));
        assert_eq!(found.checkout.as_deref(), Some("/tmp/ot-pr"));
        Ok(())
    }

    #[tokio::test]
    async fn a_merged_or_closed_pull_request_is_passed_over() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        let oldest = pr_run(&f, "ot/open", RunStatus::Completed, Some(1)).await?;
        pr_run(&f, "ot/closed", RunStatus::Completed, Some(2)).await?;
        pr_run(&f, "ot/merged", RunStatus::Completed, Some(3)).await?;
        let forge = FakeForge::default();
        forge.set_pull_request_state(2, PullRequestState::Closed);
        forge.set_pull_request_state(3, PullRequestState::Merged);

        let found = open_pr(&f, &forge, None).await?.context("open")?;
        assert_eq!(found.run_id, oldest);

        forge.set_pull_request_state(1, PullRequestState::Merged);
        assert_eq!(open_pr(&f, &forge, None).await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_forge_error_names_the_pull_request() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        pr_run(&f, "ot/pr", RunStatus::Failed, Some(319)).await?;
        let forge = FakeForge::default();
        forge.fail_pull_request(319, "gh is not signed in");

        let err = open_pr(&f, &forge, None).await.err().context("an error")?;

        assert!(matches!(err, UnshippedError::Forge { number: 319, .. }));
        assert!(err.to_string().contains("#319"), "{err}");
        Ok(())
    }

    #[tokio::test]
    async fn the_asking_run_and_unsettled_runs_are_never_the_answer() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        let asking = pr_run(&f, "ot/asking", RunStatus::Failed, Some(5)).await?;
        let open = f.open_run(f.plan, "ot/running").await?;
        f.store
            .settle_run(open, RunStatus::Failed, None, Some(6), None, None)
            .await?;
        // A settled run with no branch or no pull request is not either.
        pr_run(&f, "ot/none", RunStatus::Failed, None).await?;
        let forge = FakeForge::default();

        let found = open_pr(&f, &forge, Some(asking)).await?.context("open")?;
        assert_eq!(found.pr_number, 6);
        assert_ne!(found.run_id, asking);
        let found = open_pr(&f, &forge, Some(open)).await?.context("open")?;
        assert_eq!(found.run_id, asking);
        Ok(())
    }

    /// A bare remote `origin` for the fixture, holding `branches` pushed from it.
    async fn remote_with(f: &Fixture, branches: &[&str]) -> anyhow::Result<()> {
        let bare = f.dir.path().join("remote.git");
        let bare = bare.to_string_lossy().into_owned();
        f.git(&["init", "--quiet", "--bare", &bare]).await?;
        f.git(&["remote", "add", "origin", &bare]).await?;
        for branch in branches {
            f.git(&["push", "--quiet", "origin", branch]).await?;
        }
        Ok(())
    }

    async fn pushed(f: &Fixture, forge: &FakeForge) -> Result<Option<String>, UnshippedError> {
        pushed_branch(
            &f.store,
            &f.git,
            forge,
            &f.repo(),
            "origin",
            f.plan,
            None,
            &CancellationToken::new(),
        )
        .await
    }

    #[tokio::test]
    async fn a_branch_that_reached_the_remote_keeps_its_name() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        f.branch("ot/pushed", 1).await?;
        remote_with(&f, &["ot/pushed"]).await?;
        f.failed_run("ot/pushed").await?;

        let found = pushed(&f, &FakeForge::default()).await?;

        assert_eq!(found.as_deref(), Some("ot/pushed"));
        Ok(())
    }

    #[tokio::test]
    async fn a_branch_that_never_reached_the_remote_does_not_pin_the_name() -> anyhow::Result<()> {
        let f = Fixture::new().await?;
        f.branch("ot/local", 1).await?;
        f.branch("ot/other", 1).await?;
        remote_with(&f, &["ot/other"]).await?;
        f.failed_run("ot/local").await?;

        assert_eq!(pushed(&f, &FakeForge::default()).await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_merged_or_closed_pull_request_releases_the_name() -> anyhow::Result<()> {
        for state in [PullRequestState::Merged, PullRequestState::Closed] {
            let f = Fixture::new().await?;
            f.branch("ot/done", 1).await?;
            remote_with(&f, &["ot/done"]).await?;
            let run = f.open_run(f.plan, "ot/done").await?;
            f.settle(run, RunStatus::Completed, Some("abc"), Some(7))
                .await?;
            let later = f.failed_run("ot/done").await?;
            assert_ne!(run, later);
            let forge = FakeForge::default();
            forge.set_pull_request_state(7, state);

            assert_eq!(pushed(&f, &forge).await?, None);
        }
        Ok(())
    }
}
