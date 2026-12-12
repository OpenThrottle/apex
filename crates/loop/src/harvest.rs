//! The footer harvest: reads a repository's default branch and puts the commits that name a plan
//! or task in a `Plan-Id:` / `Task-Id:` footer on the work ledger.
//!
//! It is a job (`ledger_harvest`, one per repository) so it survives a crash and runs beside the
//! plan runs. Each repository has a cursor, the last commit read; a harvest reads only what came
//! after it, so a second one with nothing new records nothing. Recording is idempotent, so a
//! harvest interrupted before it moved the cursor is simply run again.
//!
//! Git is run in the repository's primary checkout with a typed argv, never through a shell.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use crate::forge::ForgeRegistry;
use ot_jobs::{Handler, HandlerError, Job, Jobs, JobsError};
use ot_store::domain::{
    ArtifactKind, CheckoutKind, ForgeKind, NewArtifact, PlanId, RepositoryId, TaskId,
    is_commit_sha, parse_commit_footers,
};
use ot_store::{Store, StoreError};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::LoopError;
use ot_git::{Git, GitError};

/// The job kind of a footer harvest.
pub const LEDGER_HARVEST: &str = "ledger_harvest";

/// Separates a commit's fields in `git log` output, and its records.
const FIELD: char = '\u{1f}';
const RECORD: char = '\u{1e}';

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HarvestPayload {
    repository_id: RepositoryId,
}

/// Queueing harvests.
#[derive(Clone, Debug)]
pub struct LedgerHarvests {
    store: Store,
    jobs: Jobs,
}

impl LedgerHarvests {
    #[must_use]
    pub const fn new(store: Store, jobs: Jobs) -> Self {
        Self { store, jobs }
    }

    /// Queue a harvest of one repository; returns the job.
    pub async fn enqueue(&self, repository_id: RepositoryId) -> Result<Job, LoopError> {
        if self.store.get_repository(repository_id).await?.is_none() {
            return Err(LoopError::RepositoryNotFound);
        }
        let payload =
            serde_json::to_value(HarvestPayload { repository_id }).map_err(JobsError::from)?;
        Ok(self.jobs.enqueue(LEDGER_HARVEST, &payload).await?)
    }

    /// Queue a harvest of every registered repository; returns how many.
    pub async fn enqueue_all(&self) -> Result<usize, LoopError> {
        let repositories = self.store.list_repositories(false).await?;
        for repository in &repositories {
            self.enqueue(repository.id).await?;
        }
        Ok(repositories.len())
    }
}

/// What one harvest did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HarvestReport {
    /// Commits read since the cursor.
    pub commits: usize,
    /// Artifact subjects recorded (an already-recorded one counts again; recording is idempotent).
    pub recorded: usize,
    /// Footer ids that named no plan or task here.
    pub skipped: usize,
    /// The repository's forge could not be resolved (unknown host, or turned off), so no commit
    /// was given a pull request number. Logged once per harvest.
    pub forge_unresolved: bool,
}

/// Why a harvest stopped.
#[derive(Debug, thiserror::Error)]
pub enum HarvestError {
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Git could not be run, or refused: a missing branch, a folder that is not a repository.
    #[error("git: {0}")]
    Git(String),
    /// The job's lease was lost.
    #[error("cancelled")]
    Cancelled,
}

/// Runs `ledger_harvest` jobs.
#[derive(Clone, Debug)]
pub struct HarvestRunner {
    store: Store,
    git: Git,
    forges: Arc<ForgeRegistry>,
}

impl HarvestRunner {
    /// A runner that runs `git` from the `PATH`.
    #[must_use]
    pub fn new(store: Store, forges: Arc<ForgeRegistry>) -> Self {
        Self::with_git(store, forges, "git")
    }

    /// A runner that runs the given git program.
    #[must_use]
    pub fn with_git(store: Store, forges: Arc<ForgeRegistry>, git: impl Into<OsString>) -> Self {
        Self {
            store,
            git: Git::new(git),
            forges,
        }
    }

    /// Harvest one repository now. A repository that is gone, or has no primary checkout, is
    /// logged and harvests nothing.
    pub async fn harvest(
        &self,
        repository_id: RepositoryId,
        cancel: &CancellationToken,
    ) -> Result<HarvestReport, HarvestError> {
        let mut report = HarvestReport::default();
        let Some(repository) = self.store.get_repository(repository_id).await? else {
            tracing::warn!(%repository_id, "harvest: repository no longer exists");
            return Ok(report);
        };
        let checkouts = self.store.list_checkouts(Some(repository_id)).await?;
        let Some(primary) = checkouts
            .iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
        else {
            tracing::info!(%repository_id, name = %repository.name, "harvest: no primary checkout");
            return Ok(report);
        };
        let dir = Path::new(&primary.path);
        let branch = repository
            .default_branch
            .as_deref()
            .map(str::trim)
            .filter(|branch| !branch.is_empty())
            .unwrap_or("HEAD");
        if branch.starts_with('-') {
            return Err(HarvestError::Git(format!(
                "{branch:?} is not a branch name"
            )));
        }

        // Which forge's squash form to read, once per sweep: a repository on an unknown or
        // disabled forge still has its footers harvested, just with no pull request number.
        let forge = match self.forges.squash_kind(&repository).await {
            Ok(kind) => Some(kind),
            Err(reason) => {
                tracing::info!(
                    %repository_id,
                    reason = %reason,
                    "harvest: no forge for this repository; commits get no pull request number"
                );
                report.forge_unresolved = true;
                None
            }
        };

        let range = match self.store.harvest_cursor(repository_id).await? {
            Some(cursor) if self.has_commit(dir, &cursor, cancel).await? => {
                format!("{cursor}..{branch}")
            }
            Some(cursor) => {
                tracing::warn!(%repository_id, %cursor, "harvest: cursor commit is gone; reading the whole branch");
                branch.to_owned()
            }
            None => branch.to_owned(),
        };
        let log = self
            .git(
                dir,
                &[
                    "log",
                    "--reverse",
                    "--no-show-signature",
                    "--encoding=UTF-8",
                    "--format=%H%x1f%s%x1f%B%x1e",
                    "--end-of-options",
                    &range,
                ],
                cancel,
            )
            .await?;

        let mut newest = None;
        for record in log.split(RECORD) {
            let record = record.trim_start_matches('\n');
            let mut fields = record.splitn(3, FIELD);
            let (Some(sha), Some(_subject), Some(message)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            if !is_commit_sha(sha) {
                continue;
            }
            if cancel.is_cancelled() {
                return Err(HarvestError::Cancelled);
            }
            report.commits += 1;
            newest = Some(sha);
            self.record_commit(repository_id, forge, sha, message, &mut report)
                .await?;
        }
        if let Some(sha) = newest {
            self.store.set_harvest_cursor(repository_id, sha).await?;
        }
        tracing::info!(
            %repository_id,
            commits = report.commits,
            recorded = report.recorded,
            skipped = report.skipped,
            "harvest finished"
        );
        Ok(report)
    }

    /// Record a commit against each plan and task its footers name that exist.
    async fn record_commit(
        &self,
        repository_id: RepositoryId,
        forge: Option<ForgeKind>,
        sha: &str,
        message: &str,
        report: &mut HarvestReport,
    ) -> Result<(), HarvestError> {
        let footers = parse_commit_footers(message);
        if footers.plan_ids.is_empty() && footers.task_ids.is_empty() {
            return Ok(());
        }
        // A task belongs to the plan it is in, whichever plans the message names.
        let mut subjects: Vec<(PlanId, Option<TaskId>)> = Vec::new();
        for task_id in footers.task_ids {
            if let Some(task) = self.store.get_task(task_id).await? {
                subjects.push((task.plan_id, Some(task_id)));
            } else {
                tracing::info!(%sha, %task_id, "harvest: footer names an unknown task; skipped");
                report.skipped += 1;
            }
        }
        for plan_id in footers.plan_ids {
            if self.store.get_plan(plan_id).await?.is_none() {
                tracing::info!(%sha, %plan_id, "harvest: footer names an unknown plan; skipped");
                report.skipped += 1;
            } else if !subjects.iter().any(|(plan, _)| *plan == plan_id) {
                subjects.push((plan_id, None));
            }
        }
        let pr_number = forge.and_then(|kind| ForgeRegistry::parse_squash(kind, message));
        for (plan_id, task_id) in subjects {
            // A forge's squash commit names its pull request N (`... (#N)` on GitHub): if this plan has a settled run that
            // opened pull request N, that run is what shipped this commit.
            let run_id = match pr_number {
                Some(number) => {
                    self.store
                        .pull_request_run(repository_id, number, plan_id)
                        .await?
                }
                None => None,
            };
            let recorded = self
                .store
                .record_artifact(NewArtifact {
                    plan_id,
                    task_id,
                    run_id,
                    kind: ArtifactKind::GitCommit,
                    repository_id,
                    sha: Some(sha.to_owned()),
                    pr_number: None,
                    path: None,
                })
                .await;
            match recorded {
                Ok(_) => report.recorded += 1,
                Err(StoreError::NotFound(what)) => {
                    // Deleted since we looked.
                    tracing::info!(%sha, %plan_id, what, "harvest: subject vanished; skipped");
                    report.skipped += 1;
                }
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    }

    async fn has_commit(
        &self,
        dir: &Path,
        sha: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, HarvestError> {
        if !is_commit_sha(sha) {
            return Ok(false);
        }
        let object = format!("{sha}^{{commit}}");
        match self.git(dir, &["cat-file", "-e", &object], cancel).await {
            Ok(_) => Ok(true),
            Err(HarvestError::Git(_)) => Ok(false),
            Err(other) => Err(other),
        }
    }

    /// Run `git -C dir <args>` and return its stdout. Killed if the job's lease is lost.
    async fn git(
        &self,
        dir: &Path,
        args: &[&str],
        cancel: &CancellationToken,
    ) -> Result<String, HarvestError> {
        self.git
            .run(dir, args, cancel)
            .await
            .map_err(|err| match err {
                GitError::Cancelled => HarvestError::Cancelled,
                other => HarvestError::Git(other.to_string()),
            })
    }
}

impl Handler for HarvestRunner {
    async fn handle(&self, job: Job, cancel: CancellationToken) -> Result<(), HandlerError> {
        if job.kind != LEDGER_HARVEST {
            return Err(HandlerError::fatal(format!(
                "unknown job kind {:?}",
                job.kind
            )));
        }
        let payload: HarvestPayload = serde_json::from_value(job.payload)
            .map_err(|err| HandlerError::fatal(format!("bad ledger_harvest payload: {err}")))?;
        match self.harvest(payload.repository_id, &cancel).await {
            Ok(_) => Ok(()),
            Err(HarvestError::Cancelled) => Err(HandlerError::retry("lease lost; harvest stopped")),
            Err(HarvestError::Git(why)) => Err(HandlerError::fatal(format!("git: {why}"))),
            Err(HarvestError::Store(err)) => Err(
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
