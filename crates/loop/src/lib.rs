//! The OT Loop: plan-run orchestration over jobs and agents.
//!
//! A plan run is a `plan_runs` row plus the `plan_run` job that executes it, created together in
//! one transaction ([`PlanRuns::start`]). [`PlanRunner`] is the job's handler: it gives the run a
//! git worktree, works the plan's tasks one at a time through an agent driver (`ot-agents`),
//! validates and commits each, squashes the branch into one commit, hands it to a [`Forge`] for a
//! pull request and settles the run. A run whose driver is `stub` is executed by
//! [`StubPlanRunner`] instead, which only moves task statuses.

mod availability;
mod config;
mod forge;
mod harvest;
mod hooks;
mod output;
mod pr_watch;
mod prompt;
mod reaper;
mod routing;
mod runner;
mod search;
mod stub;
mod summary;
mod worktree;

use ot_jobs::{Jobs, JobsError};
use ot_store::domain::{JobId, PlanId, PlanRun, RunId, RunStatus};
use ot_store::{NewRun, Store, StoreError};
use serde::{Deserialize, Serialize};

pub use availability::{DriverCheck, RegistryCheck};
pub use config::{RunConfig, RunConfigError, configured_driver, configured_model};
pub use forge::{
    Auth, AzureForge, AzureRepo, BITBUCKET_API_URL, BitbucketForge, BoxFuture, CACHE_TTL, CliInfo,
    FakeForge, FakeForgeCall, FakePullRequest, Forge, ForgeAvailability, ForgeCredential,
    ForgeError, ForgeProbe, ForgeRegistry, ForgeUnavailable, ForgejoForge, GhForge, GlabForge,
    Probe, PullRequest, PullRequestRequest, PullRequestState, PullRequestStatus,
    REMOTE_REPOSITORY_LIMIT_MAX, ResolvedForge, SystemProbe, credential_ref, probe,
    read_credential, read_exact_credential,
};
pub use harvest::{HarvestError, HarvestReport, HarvestRunner, LEDGER_HARVEST, LedgerHarvests};
pub use hooks::{HOOK_EVENTS, HookConfig, RUN_ID_ENV, SOCKET_ENV, hook_event};
pub use ot_agents::Drivers;
pub use ot_search::default_model_dir;
pub use pr_watch::{
    PR_WATCH, PR_WATCH_MAX_AGE, PrWatchConfig, PullRequestWatcher, PullRequestWatches, WatchError,
    WatchReport,
};
pub use prompt::{PromptInput, build_prompt};
pub use reaper::{MergeProof, Pick, ReapError, ReapMode, Reaper, ReaperConfig, WORKTREE_REAP};
pub use runner::{PlanRunner, RunnerConfig};
pub use search::{SEARCH_INDEX, Search, SearchError, SearchQueue};
pub use stub::StubPlanRunner;

/// The job kind of a plan run.
pub const PLAN_RUN: &str = "plan_run";

/// The driver of a run that only moves task statuses ([`StubPlanRunner`]). Tests ask for it.
pub const STUB_DRIVER: &str = "stub";

/// The driver a run gets when it names none.
pub const DEFAULT_DRIVER: &str = "claude";

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanRunPayload {
    pub(crate) plan_id: PlanId,
    pub(crate) run_id: RunId,
}

/// What a loop call can fail with.
#[derive(Debug, thiserror::Error)]
pub enum LoopError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Jobs(#[from] JobsError),
    #[error("plan not found")]
    PlanNotFound,
    #[error("repository not found")]
    RepositoryNotFound,
}

/// What a started run records beyond its plan. Anything left `None` takes its default.
#[derive(Clone, Debug, Default)]
pub struct StartOptions {
    /// Defaults to the plan's `run_config` `run.model`, which the runner pins every task to.
    pub model: Option<String>,
    pub branch: Option<String>,
    /// Defaults to the plan's `run_config` `run.driver`, then [`DEFAULT_DRIVER`].
    pub driver: Option<String>,
}

/// Starting and reading plan runs.
#[derive(Clone, Debug)]
pub struct PlanRuns {
    store: Store,
    jobs: Jobs,
}

impl PlanRuns {
    #[must_use]
    pub const fn new(store: Store, jobs: Jobs) -> Self {
        Self { store, jobs }
    }

    /// Queue a run of `plan_id`: the `plan_runs` row and the job that executes it are written in
    /// one transaction, so there is never a run nobody will execute or a job for a run that
    /// does not exist. A start that names no driver or model takes the ones the plan's run config
    /// names, so the row says what the run will use.
    pub async fn start(
        &self,
        plan_id: PlanId,
        options: StartOptions,
    ) -> Result<PlanRun, LoopError> {
        let Some(plan) = self.store.get_plan(plan_id).await? else {
            return Err(LoopError::PlanNotFound);
        };
        let driver = options
            .driver
            .or_else(|| configured_driver(plan.run_config.as_ref()))
            .unwrap_or_else(|| DEFAULT_DRIVER.to_owned());
        let model = options
            .model
            .or_else(|| configured_model(plan.run_config.as_ref()));
        let run_id = RunId::new_v7();
        let payload =
            serde_json::to_value(PlanRunPayload { plan_id, run_id }).map_err(JobsError::from)?;
        let mut tx = self.store.begin().await?;
        let job = self.jobs.enqueue_in(&mut tx, PLAN_RUN, &payload).await?;
        let run = self
            .store
            .create_run_in(
                &mut tx,
                NewRun {
                    id: run_id,
                    plan_id,
                    driver,
                    model,
                    branch: options.branch,
                    status: RunStatus::Queued,
                    job_id: Some(JobId::from(job.id)),
                },
            )
            .await
            .map_err(|err| match err {
                StoreError::NotFound("plan") => LoopError::PlanNotFound,
                other => LoopError::Store(other),
            })?;
        tx.commit().await.map_err(StoreError::from)?;
        Ok(run)
    }

    pub async fn get(&self, id: RunId) -> Result<Option<PlanRun>, LoopError> {
        Ok(self.store.get_run(id).await?)
    }
}
