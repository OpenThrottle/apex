//! The pull request watch (OT plan 700f39eb): asks the forge about each unmerged pull request a
//! chat or a plan run opened, and records the ones that merged.
//!
//! It is a job (`pr_watch`) that otd queues on an interval. Each pass reads the unmerged pull
//! requests from the store, asks the forge about each by number from the repository's primary
//! checkout, and records a merge once (`set_chat_pr_merged`, `set_run_pr_merged`), which tells
//! clients. Watching ends by age, not by a closed state: a closed pull request can be reopened and
//! merged. A forge that cannot be resolved or asked, or a repository with no folder, skips that
//! pull request until the next pass; it never fails the job.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ot_git::Git;
use ot_jobs::{Handler, HandlerError, Job, Jobs, JobsError};
use ot_store::domain::{CheckoutKind, RepositoryId, UnixMillis, pr_number};
use ot_store::{Store, StoreError};
use tokio_util::sync::CancellationToken;

use crate::forge::{Forge, ForgeError, ForgeRegistry, PullRequest, PullRequestState};
use crate::restack::Restacker;

/// The job kind of a pull request watch.
pub const PR_WATCH: &str = "pr_watch";

/// How long a pull request is watched by default: a month after its chat last recorded it, or its
/// run settled.
pub const PR_WATCH_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// How the watch decides what to ask about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrWatchConfig {
    /// A pull request recorded (chat) or settled (run) longer ago than this is no longer asked
    /// about.
    pub max_age: Duration,
}

impl Default for PrWatchConfig {
    fn default() -> Self {
        Self {
            max_age: PR_WATCH_MAX_AGE,
        }
    }
}

/// Queueing pull request watches.
#[derive(Clone, Debug)]
pub struct PullRequestWatches {
    jobs: Jobs,
}

impl PullRequestWatches {
    #[must_use]
    pub const fn new(jobs: Jobs) -> Self {
        Self { jobs }
    }

    /// Queue a watch.
    pub async fn enqueue(&self) -> Result<Job, JobsError> {
        self.jobs.enqueue(PR_WATCH, &serde_json::json!({})).await
    }

    /// Queue a watch unless one is already waiting (it will ask about the same pull requests).
    /// Returns whether it queued one.
    pub async fn enqueue_if_idle(&self) -> Result<bool, JobsError> {
        if self.jobs.has_queued(PR_WATCH).await? {
            return Ok(false);
        }
        self.enqueue().await?;
        Ok(true)
    }
}

/// What one watch did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WatchReport {
    /// Pull requests the forge was asked about.
    pub asked: usize,
    /// Merges recorded.
    pub merged: usize,
    /// Open pull requests stacked on a merged one that were moved onto the default branch.
    pub restacked: usize,
    /// Stacked pull requests left as they were, with the reason on the run.
    pub restack_refused: usize,
    /// Pull requests not asked about or not recorded: no forge, no folder, a forge error, or (for
    /// a chat) an answer about another pull request.
    pub skipped: usize,
}

/// Why a watch stopped.
#[derive(Debug, thiserror::Error)]
pub enum WatchError {
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The job's lease was lost.
    #[error("cancelled")]
    Cancelled,
}

/// Runs `pr_watch` jobs.
#[derive(Clone, Debug)]
pub struct PullRequestWatcher {
    store: Store,
    forges: Arc<ForgeRegistry>,
    config: PrWatchConfig,
    restacker: Restacker,
}

impl PullRequestWatcher {
    #[must_use]
    pub fn new(store: Store, forges: Arc<ForgeRegistry>, config: PrWatchConfig) -> Self {
        let restacker = Restacker::new(store.clone(), Arc::clone(&forges), Git::new("git"));
        Self {
            store,
            forges,
            config,
            restacker,
        }
    }

    /// Ask the forge about every unmerged pull request inside the watch's age, and record the
    /// merged ones.
    pub async fn watch(&self, cancel: &CancellationToken) -> Result<WatchReport, WatchError> {
        let mut report = WatchReport::default();
        let max_age = i64::try_from(self.config.max_age.as_millis()).unwrap_or(i64::MAX);
        let since = UnixMillis(UnixMillis::now().0.saturating_sub(max_age));

        for chat in self.store.unmerged_chat_pull_requests(since).await? {
            if cancel.is_cancelled() {
                return Err(WatchError::Cancelled);
            }
            let Some(number) = chat.number.or_else(|| pr_number(&chat.url)) else {
                tracing::debug!(chat_id = %chat.chat_id, url = %chat.url, "pr_watch: no number");
                report.skipped += 1;
                continue;
            };
            let Some(answer) = self
                .ask(chat.repository_id, number, cancel, &mut report)
                .await?
            else {
                continue;
            };
            // The chat may name a pull request in another repository than the one asked.
            if !same_url(&answer.url, &chat.url) {
                tracing::debug!(
                    chat_id = %chat.chat_id,
                    url = %chat.url,
                    answered = %answer.url,
                    "pr_watch: the forge answered about another pull request"
                );
                report.skipped += 1;
                continue;
            }
            if answer.state == PullRequestState::Merged
                && self
                    .store
                    .set_chat_pr_merged(
                        chat.chat_id,
                        chat.repository_id,
                        &chat.url,
                        UnixMillis::now(),
                    )
                    .await?
            {
                report.merged += 1;
            }
        }

        for run in self.store.unmerged_run_pull_requests(since).await? {
            if cancel.is_cancelled() {
                return Err(WatchError::Cancelled);
            }
            let Some(repository_id) = run.repository_id else {
                tracing::debug!(run_id = %run.run_id, "pr_watch: the run has no repository");
                report.skipped += 1;
                continue;
            };
            let Some(answer) = self
                .ask(repository_id, run.pr_number, cancel, &mut report)
                .await?
            else {
                continue;
            };
            if answer.state == PullRequestState::Merged
                && let Some(merged) = self
                    .store
                    .set_run_pr_merged(run.run_id, &answer.url, UnixMillis::now())
                    .await?
            {
                report.merged += 1;
                let restacked = self
                    .restacker
                    .restack_children(&merged, repository_id, cancel)
                    .await?;
                report.restacked += restacked.restacked;
                report.restack_refused += restacked.refused;
            }
        }
        Ok(report)
    }

    /// Ask the forge of `repository_id` about pull request `number`, from its primary checkout.
    /// `None` (counted as skipped) when there is no forge or folder, or the forge cannot answer.
    async fn ask(
        &self,
        repository_id: RepositoryId,
        number: i64,
        cancel: &CancellationToken,
        report: &mut WatchReport,
    ) -> Result<Option<PullRequest>, WatchError> {
        let Some((forge, dir)) = self.forge_and_folder(repository_id).await? else {
            report.skipped += 1;
            return Ok(None);
        };
        report.asked += 1;
        match forge.pull_request(&dir, number, cancel).await {
            Ok(answer) => Ok(Some(answer)),
            Err(ForgeError::Cancelled) => Err(WatchError::Cancelled),
            Err(ForgeError::Failed(why)) => {
                tracing::debug!(%repository_id, number, %why, "pr_watch: the forge could not answer");
                report.skipped += 1;
                Ok(None)
            }
        }
    }

    async fn forge_and_folder(
        &self,
        repository_id: RepositoryId,
    ) -> Result<Option<(Arc<dyn Forge>, PathBuf)>, WatchError> {
        let Some(repository) = self.store.get_repository(repository_id).await? else {
            tracing::debug!(%repository_id, "pr_watch: the repository is gone");
            return Ok(None);
        };
        let Some(forge) = self.forges.for_status(&repository).await else {
            tracing::debug!(%repository_id, "pr_watch: no forge for the repository");
            return Ok(None);
        };
        let checkouts = self.store.list_checkouts(Some(repository_id)).await?;
        let Some(primary) = checkouts
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
        else {
            tracing::debug!(%repository_id, "pr_watch: no primary checkout");
            return Ok(None);
        };
        let dir = PathBuf::from(primary.path);
        if !dir.is_dir() {
            tracing::debug!(%repository_id, path = %dir.display(), "pr_watch: the folder is missing");
            return Ok(None);
        }
        Ok(Some((forge, dir)))
    }
}

/// Whether two pull request addresses are the same, ignoring case and a trailing slash.
fn same_url(a: &str, b: &str) -> bool {
    a.trim_end_matches('/')
        .eq_ignore_ascii_case(b.trim_end_matches('/'))
}

impl Handler for PullRequestWatcher {
    async fn handle(&self, job: Job, cancel: CancellationToken) -> Result<(), HandlerError> {
        if job.kind != PR_WATCH {
            return Err(HandlerError::fatal(format!(
                "unknown job kind {:?}",
                job.kind
            )));
        }
        match self.watch(&cancel).await {
            Ok(report) => {
                if report.merged > 0 {
                    tracing::info!(
                        job_id = %job.id,
                        asked = report.asked,
                        merged = report.merged,
                        skipped = report.skipped,
                        "pull request watch recorded merges"
                    );
                }
                Ok(())
            }
            Err(WatchError::Cancelled) => Err(HandlerError::retry("lease lost; watch stopped")),
            Err(WatchError::Store(err)) => Err(HandlerError::retry(err.to_string())),
        }
    }
}
