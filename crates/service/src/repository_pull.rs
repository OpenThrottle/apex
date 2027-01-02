//! Keeping each repository's default branch up to date (OT plan 01a2bf4f, decision 15): the
//! `repository_pull` job, which goes over every repository `sourceControl.autoPull` is on for, and
//! `repository.pullNow`, which pulls one under the same rules.
//!
//! Only the registered primary checkout is pulled, only while it is on its default branch with
//! nothing in it, and only by fast-forward ([`ot_git::check_pull`]). A turn or run working in it
//! counts as something in it. Whatever happened is kept for the repository's page; it is never a
//! notification.
//!
//! The job has a lane of its own: a fetch waits on the network, and cleanup must not wait behind it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use jsonrpsee::core::RpcResult;
use ot_api::domain::{CheckoutId, CheckoutKind, RepositoryId, SettingKey, UnixMillis};
use ot_api::{PullOutcome, PullResult, RepositoryPullStatus};
use ot_git::{Git, PullError, Pulled};
use ot_jobs::{HandlerError, Job};
use ot_store::{RepositoryPull, StoreError};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::background::Background;
use crate::rpc::store_error;

/// The job kind of a pass over every repository.
pub const REPOSITORY_PULL: &str = "repository_pull";

/// How many repositories are pulled at once.
const AT_ONCE: usize = 2;

/// The longest a repository that keeps failing is left alone.
const MAX_BACKOFF: Duration = Duration::from_secs(4 * 60 * 60);

/// The most of git's own words shown for a failure.
const REASON_CHARS: usize = 200;

/// The pulls under way.
#[derive(Clone, Debug)]
pub(crate) struct Pulls {
    /// Each repository being pulled or waiting to be, and whether the user asked for it.
    running: Arc<Mutex<HashMap<RepositoryId, bool>>>,
    slots: Arc<Semaphore>,
}

impl Default for Pulls {
    fn default() -> Self {
        Self {
            running: Arc::default(),
            slots: Arc::new(Semaphore::new(AT_ONCE)),
        }
    }
}

/// One repository's place in [`Pulls::running`], given up when dropped.
struct Running {
    pulls: Pulls,
    id: RepositoryId,
    ended: bool,
}

impl Running {
    /// Whether the user asked for this pull, or for one while it ran. Later asks start another.
    fn end(mut self) -> bool {
        self.ended = true;
        self.pulls.with(|running| running.remove(&self.id)) == Some(true)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.ended {
            self.pulls.with(|running| running.remove(&self.id));
        }
    }
}

impl Pulls {
    fn with<T>(&self, act: impl FnOnce(&mut HashMap<RepositoryId, bool>) -> T) -> T {
        act(&mut self.running.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Take the repository's place, unless it is being pulled already; then that pull also counts
    /// as asked for when this one is.
    fn begin(&self, id: RepositoryId, asked: bool) -> Option<Running> {
        self.with(|running| {
            if let Some(known) = running.get_mut(&id) {
                *known |= asked;
                return None;
            }
            running.insert(id, asked);
            Some(Running {
                pulls: self.clone(),
                id,
                ended: false,
            })
        })
    }

    fn is_running(&self, id: RepositoryId) -> bool {
        self.with(|running| running.contains_key(&id))
    }
}

/// How one pull went, before it is recorded.
struct Outcome {
    outcome: PullOutcome,
    commits: u32,
    reason: Option<String>,
    /// The remote answered, so earlier failures no longer count.
    reached: bool,
}

impl Outcome {
    fn skipped(reason: impl std::fmt::Display, reached: bool) -> Self {
        Self {
            outcome: PullOutcome::Skipped,
            commits: 0,
            reason: Some(reason.to_string()),
            reached,
        }
    }

    fn of(pulled: Pulled) -> Self {
        let (outcome, commits) = match pulled {
            Pulled::Updated(commits) => (PullOutcome::Updated, commits),
            Pulled::UpToDate => (PullOutcome::UpToDate, 0),
            Pulled::Skipped(skip) => return Self::skipped(skip, true),
        };
        Self {
            outcome,
            commits,
            reason: None,
            reached: true,
        }
    }
}

/// Why a pull ended without an outcome to record.
enum Stop {
    /// The job lost its lease or otd is stopping.
    Cancelled,
    Failed(String),
    Store(StoreError),
}

impl From<StoreError> for Stop {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

impl From<ot_git::GitError> for Stop {
    fn from(err: ot_git::GitError) -> Self {
        PullError::Git(err).into()
    }
}

impl From<PullError> for Stop {
    fn from(err: PullError) -> Self {
        match err {
            PullError::Git(ot_git::GitError::Cancelled) => Self::Cancelled,
            PullError::TimedOut(after) => {
                Self::Failed(format!("no answer within {} seconds", after.as_secs()))
            }
            other => Self::Failed(failure_reason(&other.to_string())),
        }
    }
}

/// What git said, as a phrase for the repository's page.
fn failure_reason(said: &str) -> String {
    const SIGN_IN: [&str; 7] = [
        // What `credential.interactive=false` makes a git that knows it say.
        "unable to get password from user",
        "terminal prompts disabled",
        "could not read Username",
        "could not read Password",
        "Authentication failed",
        "Permission denied (publickey",
        "Host key verification failed",
    ];
    if SIGN_IN.iter().any(|needle| said.contains(needle)) {
        return "the remote needs a sign-in that git does not have".to_owned();
    }
    let line = said
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("fatal:") || line.starts_with("error:"))
        .or_else(|| said.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or("git gave no reason");
    let line = line
        .trim_start_matches("fatal:")
        .trim_start_matches("error:")
        .trim();
    line.chars().take(REASON_CHARS).collect()
}

/// How long automatic pulls leave a repository alone after `failures` in a row: twice the pass
/// interval, then twice that, up to [`MAX_BACKOFF`].
fn backoff(every: Duration, failures: u32) -> Duration {
    every
        .saturating_mul(2u32.saturating_pow(failures))
        .min(MAX_BACKOFF)
}

/// Runs the `repository_pull` job.
#[derive(Debug)]
pub(crate) struct RepositoryPulls {
    pub(crate) service: Service,
    /// Cancelled when `otd` shuts down, so quitting never waits for a fetch.
    pub(crate) stop: CancellationToken,
}

impl RepositoryPulls {
    pub(crate) async fn handle(
        &self,
        _job: Job,
        cancel: CancellationToken,
    ) -> Result<(), HandlerError> {
        // Dropping the pass ends its fetches; a fast-forward under way finishes by itself.
        tokio::select! {
            passed = self.service.pull_pass() => {
                passed.map_err(|err| HandlerError::retry(err.to_string()))
            }
            () = cancel.cancelled() => Err(HandlerError::retry("the lease was lost")),
            // The next start begins with a pass anyway.
            () = self.stop.cancelled() => Ok(()),
        }
    }
}

impl Service {
    /// Queue a pass at start and every [`crate::Config::pull_every`] after it (as `power.profile`
    /// paces it), unless the last one is still queued or running.
    pub(crate) async fn repository_pull_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let mut pace = self.pace(
            Background::RepositoryPull,
            self.config.pull_every,
            self.config.pull_first,
        );
        while !*shutdown.borrow() {
            tokio::select! {
                () = pace.due() => {
                    match self.jobs.has_open(REPOSITORY_PULL).await {
                        Ok(true) => {}
                        Ok(false) => self.enqueue_pull_pass().await,
                        Err(err) => tracing::warn!(%err, "could not check for a pull pass"),
                    }
                }
                _ = shutdown.changed() => {}
            }
        }
    }

    /// `sourceControl.autoPull` changed: pull now rather than at the next pass. One already
    /// running may have gone past the repository, so only a queued one is enough.
    pub(crate) async fn auto_pull_changed(&self) {
        match self.jobs.has_queued(REPOSITORY_PULL).await {
            Ok(true) => {}
            Ok(false) => self.enqueue_pull_pass().await,
            Err(err) => tracing::warn!(%err, "could not check for a pull pass"),
        }
    }

    async fn enqueue_pull_pass(&self) {
        if let Err(err) = self
            .jobs
            .enqueue(REPOSITORY_PULL, &serde_json::json!({}))
            .await
        {
            tracing::warn!(%err, "could not queue a pull pass");
        }
    }

    async fn auto_pull(&self, id: RepositoryId) -> Result<bool, StoreError> {
        let resolved = self
            .store
            .resolve_setting(SettingKey::SourceControlAutoPull, Some(id))
            .await?;
        Ok(resolved.value.as_bool().unwrap_or(false))
    }

    /// Pull every repository that is not archived, has the setting on and is not backed off.
    async fn pull_pass(&self) -> Result<(), StoreError> {
        let mut pulls = JoinSet::new();
        for repository in self.store.list_repositories(false).await? {
            let id = repository.id;
            if !self.auto_pull(id).await? {
                continue;
            }
            let last = self.store.repository_pull(id).await?;
            if last
                .and_then(|pull| pull.retry_at)
                .is_some_and(|at| at > UnixMillis::now())
            {
                continue;
            }
            let service = self.clone();
            pulls.spawn(async move {
                let Ok(_slot) = service.pulls.slots.acquire().await else {
                    return;
                };
                // Already being pulled: the user asked for it.
                if let Some(running) = service.pulls.begin(id, false) {
                    service.pull_repository(running).await;
                }
            });
        }
        while pulls.join_next().await.is_some() {}
        Ok(())
    }

    /// Pull one repository and record what happened.
    async fn pull_repository(&self, running: Running) {
        let id = running.id;
        let recorded = match self.pull_checkout(id).await {
            Ok(outcome) => self.record_pull(outcome, running).await,
            Err(Stop::Failed(reason)) => {
                tracing::info!(repository_id = %id, %reason, "could not pull the default branch");
                let failed = Outcome {
                    outcome: PullOutcome::Failed,
                    commits: 0,
                    reason: Some(reason),
                    reached: false,
                };
                self.record_pull(failed, running).await
            }
            Err(Stop::Cancelled) => Ok(()),
            Err(Stop::Store(err)) => Err(err),
        };
        match recorded {
            // Deleted meanwhile.
            Ok(()) | Err(StoreError::NotFound(_)) => {}
            Err(err) => tracing::warn!(repository_id = %id, %err, "could not record a pull"),
        }
    }

    async fn record_pull(&self, outcome: Outcome, running: Running) -> Result<(), StoreError> {
        let id = running.id;
        let last = self.store.repository_pull(id).await?;
        let failures = match (&last, outcome.outcome) {
            (last, PullOutcome::Failed) => last.as_ref().map_or(0, |last| last.failures) + 1,
            (Some(last), _) if !outcome.reached => last.failures,
            _ => 0,
        };
        let now = UnixMillis::now();
        let retry_at = (outcome.outcome == PullOutcome::Failed).then(|| {
            let wait = backoff(self.config.pull_every, failures);
            now.plus_millis(i64::try_from(wait.as_millis()).unwrap_or(i64::MAX))
        });
        let result = PullResult {
            outcome: outcome.outcome,
            commits: outcome.commits,
            reason: outcome.reason,
            at: now,
        };
        let news = result.outcome == PullOutcome::Updated
            || last.is_none_or(|last| {
                (last.result.outcome, &last.result.reason) != (result.outcome, &result.reason)
            });
        // Ended before it is announced, so whoever reads the status on that news sees it ended.
        let asked = running.end();
        let pull = RepositoryPull {
            result,
            failures,
            retry_at,
        };
        self.store
            .record_repository_pull(id, &pull, news || asked)
            .await
    }

    async fn pull_checkout(&self, id: RepositoryId) -> Result<Outcome, Stop> {
        let repository = self
            .store
            .get_repository(id)
            .await?
            .ok_or(StoreError::NotFound("repository"))?;
        if repository.archived_at.is_some() {
            return Ok(Outcome::skipped("the repository is archived", false));
        }
        let checkouts = self.store.list_checkouts(Some(id)).await?;
        let Some(primary) = checkouts.iter().find(|c| c.kind == CheckoutKind::Primary) else {
            return Ok(Outcome::skipped("it has no primary checkout", false));
        };
        let dir = PathBuf::from(&primary.path);
        if !dir.is_dir() {
            return Ok(Outcome::skipped("its folder is missing", false));
        }
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let default_branch = match repository.default_branch {
            Some(branch) => Some(branch),
            None => ot_git::remote_default_branch(&git, &dir, "origin", &cancel).await,
        };
        let Some(branch) = default_branch else {
            return Ok(Outcome::skipped("its default branch is not known", false));
        };
        let upstream = match ot_git::check_pull(&git, &dir, &branch, &cancel).await? {
            Ok(upstream) => upstream,
            Err(skip) => return Ok(Outcome::skipped(skip, false)),
        };
        if let Some(user) = self.working_in(primary.id).await? {
            return Ok(Outcome::skipped(user, false));
        }
        let timeout = self.config.pull_fetch_timeout;
        let fetched = ot_git::fetch_for_pull(&git, &dir, upstream, timeout, &cancel).await?;
        // Only now: nobody who makes a worktree waits for the network.
        let _locked = ot_git::lock_repository(&dir, &cancel).await?;
        if let Some(user) = self.working_in(primary.id).await? {
            return Ok(Outcome::skipped(user, true));
        }
        let pulled = ot_git::fast_forward(&git, &dir, &branch, &fetched, &cancel).await?;
        if let Pulled::Updated(commits) = pulled {
            tracing::info!(repository_id = %id, commits, branch, "pulled the default branch");
        }
        Ok(Outcome::of(pulled))
    }

    /// What is working in the checkout, as a reason to leave it alone.
    async fn working_in(&self, id: CheckoutId) -> Result<Option<&'static str>, StoreError> {
        let usage = self.store.checkout_usage(id, UnixMillis::now()).await?;
        Ok(if usage.active_turns > 0 {
            Some("a thread is working in it")
        } else if usage.open_plan_runs > 0 {
            Some("a run is working in it")
        } else if usage.open_command_runs > 0 {
            Some("an automation command is running in it")
        } else {
            None
        })
    }

    pub(crate) async fn repository_pull_status(
        &self,
        id: RepositoryId,
    ) -> RpcResult<RepositoryPullStatus> {
        let known = self.store.get_repository(id).await.map_err(store_error)?;
        if known.is_none() {
            return Err(store_error(StoreError::NotFound("repository")));
        }
        // Before the last result: one that ends in between is then read with its result.
        let running = self.pulls.is_running(id);
        let last = self.store.repository_pull(id).await.map_err(store_error)?;
        Ok(RepositoryPullStatus {
            repository_id: id,
            automatic: self.auto_pull(id).await.map_err(store_error)?,
            running,
            retry_at: last.as_ref().and_then(|pull| pull.retry_at),
            last: last.map(|pull| pull.result),
        })
    }

    pub(crate) async fn repository_pull_now(
        &self,
        id: RepositoryId,
    ) -> RpcResult<RepositoryPullStatus> {
        // Refuses a repository that is not there before anything starts.
        self.repository_pull_status(id).await?;
        if let Some(running) = self.pulls.begin(id, true) {
            let service = self.clone();
            tokio::spawn(async move {
                let slots = Arc::clone(&service.pulls.slots);
                if let Ok(_slot) = slots.acquire().await {
                    service.pull_repository(running).await;
                }
            });
        }
        self.repository_pull_status(id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_that_keeps_failing_is_left_alone_for_longer() {
        let every = Duration::from_secs(15 * 60);
        assert_eq!(backoff(every, 1), every * 2);
        assert_eq!(backoff(every, 2), every * 4);
        assert_eq!(backoff(every, 40), MAX_BACKOFF);
    }

    #[test]
    fn a_failure_is_one_short_line() {
        assert_eq!(
            failure_reason(
                "fatal: could not read Username for 'https://x': terminal prompts disabled"
            ),
            "the remote needs a sign-in that git does not have"
        );
        assert_eq!(
            failure_reason("fatal: unable to get password from user"),
            "the remote needs a sign-in that git does not have"
        );
        assert_eq!(
            failure_reason("warning: x\nfatal: couldn't find remote ref refs/heads/main\nmore"),
            "couldn't find remote ref refs/heads/main"
        );
        assert_eq!(failure_reason(""), "git gave no reason");
    }

    #[test]
    fn asking_for_a_pull_under_way_marks_it_and_starts_no_second() {
        let pulls = Pulls::default();
        let id = RepositoryId::new_v7();
        let running = pulls.begin(id, false).expect("free");
        assert!(pulls.is_running(id));
        assert!(pulls.begin(id, true).is_none());
        assert!(running.end(), "it now counts as asked for");
        assert!(!pulls.is_running(id));
        drop(pulls.begin(id, false).expect("free again"));
        assert!(!pulls.is_running(id));
    }
}
