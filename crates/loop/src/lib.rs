//! The OT Loop: plan-run orchestration over jobs and agents.
//!
//! A plan run is a `plan_runs` row plus the `plan_run` job that executes it, created together in
//! one transaction ([`PlanRuns::start`]). [`PlanRunner`] is the job's handler: it gives the run a
//! git worktree, works the plan's tasks one at a time through an agent driver (`ot-agents`),
//! validates and commits each, squashes the branch into one commit, hands it to a [`Forge`] for a
//! pull request and settles the run. A run whose driver is `stub` is executed by
//! [`StubPlanRunner`] instead, which only moves task statuses.

mod availability;
mod browser_sites;
mod caveat_report;
mod caveats;
mod commands;
mod config;
mod context;
mod context_file;
mod forge;
mod gate;
mod guard;
mod harvest;
mod hooks;
mod output;
mod pr_body;
mod pr_watch;
mod prompt;
mod race;
mod reaper;
mod restack;
mod routing;
mod runner;
pub mod screenshots;
mod scripted;
mod search;
mod share;
mod stub;
mod summary;
mod task_usage;
mod timing;
mod unshipped;
mod worktree;

use ot_jobs::{Jobs, JobsError};
use ot_store::domain::{
    ChatAccess, JobId, LoopId, LoopOrigin, PlanId, PlanRun, RunId, RunStatus, slot_priority,
};
use ot_store::{NewRun, Store, StoreError};
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

pub use availability::{
    AssumeRoom, BrowserCheck, DiskCheck, DriverCheck, PermissionCheck, RegistryCheck,
    screen_recording_refusal,
};
pub use browser_sites::{BrowserSitesError, LoopBrowserSites, loop_browser_sites};
pub use commands::{
    FILE_APPROVAL_PLACE, ListSource, ResolveError, ResolvedCommands, ResolvedList, ResolvedVerify,
    resolve_loop_commands,
};
pub use config::{CommandList, RunConfig, RunConfigError, configured_driver, configured_model};
pub use context::{CONTEXT_DIR, McpVisualRenderer, PromptContext, VisualRenderer};
pub use context_file::{ContextFile, read_context_file};
pub use forge::{
    Auth, AzureForge, AzureRepo, BITBUCKET_API_URL, BitbucketForge, BoxFuture, CACHE_TTL, CliInfo,
    FailedCheck, FakeForge, FakeForgeCall, FakePullRequest, Forge, ForgeAvailability,
    ForgeCredential, ForgeError, ForgeProbe, ForgeRegistry, ForgeUnavailable, ForgejoForge,
    GhForge, GlabForge, Probe, PullRequest, PullRequestActivity, PullRequestRequest,
    PullRequestReviewNote, PullRequestState, PullRequestStatus, REMOTE_REPOSITORY_LIMIT_MAX,
    ResolvedForge, SystemProbe, credential_ref, probe, read_credential, saved_credential,
    saved_exact_credential,
};
pub use harvest::{HarvestError, HarvestReport, HarvestRunner, LEDGER_HARVEST, LedgerHarvests};
pub use hooks::{HOOK_EVENTS, HookConfig, LOOP_ID_ENV, RUN_ID_ENV, SOCKET_ENV, hook_event};
pub use ot_agents::Drivers;
pub use ot_search::default_model_dir;
pub use pr_watch::{
    PR_WATCH, PR_WATCH_MAX_AGE, PrWatchConfig, PrWatchEvent, PrWatchEventKind, PrWatchSink,
    PrWatchSubject, PullRequestWatcher, PullRequestWatches, WatchError, WatchReport,
};
pub use prompt::{CONTEXT_BUDGET, CONTEXT_SECTION_MAX, PromptInput, PromptVerify, build_prompt};
pub use race::{RaceCandidate, RaceConfig, Tiebreak};
pub use reaper::{MergeProof, Pick, ReapError, ReapMode, Reaper, ReaperConfig, WORKTREE_REAP};
pub use restack::{LayerRebase, StackRebaseLayer, rebase_stack};
pub use runner::{PlanRunner, RunnerConfig};
pub use scripted::{FIX_LINE, SCRIPTED_FILE, ScriptedDriver};
pub use search::{SEARCH_INDEX, Search, SearchError, SearchQueue};
pub use share::gates_running;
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
    /// What the start asked of the run beyond its row, kept in the job so a resumed attempt
    /// runs the same way. Absent in jobs queued before these existed.
    #[serde(default, skip_serializing_if = "RunOverrides::is_empty")]
    pub(crate) overrides: RunOverrides,
}

/// A start's asks that the `plan_runs` row does not record: the effort its turns use, the branch
/// the worktree starts from and the pull request targets (with the stacked-on loop's pull request,
/// so the runner can tell when it merged), and whether the pull request must be a draft.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) base_branch: Option<String>,
    /// The pull request of the loop whose branch `base_branch` is. Once it has merged, the run
    /// rebases onto the default branch and opens its pull request there instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) base_pr: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) draft: bool,
    /// The loop the run is an attempt of, as on the run's row. The attempt's processes get it as
    /// `OT_LOOP_ID`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) loop_id: Option<LoopId>,
    /// The most its agents may do (a delegated loop's [`ot_store::domain::Loop::access_cap`]):
    /// the plan's run config `permissionMode` is lowered to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) access_cap: Option<ChatAccess>,
}

impl RunOverrides {
    fn is_empty(&self) -> bool {
        self == &Self::default()
    }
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
    /// The effort every turn uses unless the plan's `run_config` pins `run.effort`; it beats the
    /// routed one. `None` keeps those.
    pub effort: Option<String>,
    /// The branch the run's worktree starts from and its pull request targets, instead of the
    /// repository's default branch: the loop queue's stacking (a local branch an earlier run
    /// made, used as it is, never fetched). `None` keeps the default branch.
    pub base_branch: Option<String>,
    /// The pull request of the loop whose branch `base_branch` is, when it has one. Before the
    /// run opens its own pull request it asks the forge whether this one merged (or whether the
    /// base branch is gone); if so it rebases its own commits onto the default branch and targets
    /// that instead (OT plan 01a25266).
    pub base_pr: Option<i64>,
    /// Open the pull request as a draft. Every loop pull request is one now, whatever this or
    /// `sourceControl.draft` says (OT plan 01a26736); kept so a start that asks still parses.
    pub draft: bool,
    /// Who started the loop the run is an attempt of. A free loop slot goes to a user's run
    /// before an agent's, then to the oldest ([`LoopOrigin::slot_rank`]).
    pub origin: LoopOrigin,
    /// The loop the run is an attempt of, written on the run's row as it is created (the loop
    /// must exist by then); its processes get it as [`LOOP_ID_ENV`].
    pub loop_id: Option<LoopId>,
    /// The most the run's agents may do: a delegated loop's access cap (OT plan 01a25266). `None`
    /// leaves the plan's run config `permissionMode` as it is.
    pub access_cap: Option<ChatAccess>,
    /// The critical path of the entry this run starts, in ms: the job's priority becomes
    /// [`slot_priority`]`(origin, path)`, so a longer path is claimed first within an origin (OT
    /// plan 01a2678b). `None` ranks by origin alone, as a chain with `keepOrder` does.
    pub critical_path_ms: Option<u64>,
}

/// A run checked by [`PlanRuns::prepare`], ready for [`PlanRuns::create_in`].
#[derive(Debug)]
pub struct PreparedRun {
    new: NewRun,
    payload: serde_json::Value,
    rank: i64,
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
    /// names, so the row says what the run will use. An agent driver's start is refused, with
    /// nothing written, when the plan has no repository to run in or several
    /// ([`StoreError::Refused`] with `RunTargetNone` or `RunTargetAmbiguous`).
    pub async fn start(
        &self,
        plan_id: PlanId,
        options: StartOptions,
    ) -> Result<PlanRun, LoopError> {
        let prepared = self.prepare(plan_id, options).await?;
        let mut tx = self.store.begin().await?;
        let run = self.create_in(&mut tx, prepared).await?;
        tx.commit().await.map_err(StoreError::from)?;
        self.wake();
        Ok(run)
    }

    /// The checks and defaults of [`Self::start`], with nothing written: what
    /// [`Self::create_in`] then writes inside a caller's transaction, such as the one that makes
    /// a loop run the attempt.
    pub async fn prepare(
        &self,
        plan_id: PlanId,
        options: StartOptions,
    ) -> Result<PreparedRun, LoopError> {
        let Some(plan) = self.store.get_plan(plan_id).await? else {
            return Err(LoopError::PlanNotFound);
        };
        let driver = options
            .driver
            .or_else(|| configured_driver(plan.run_config.as_ref()))
            .unwrap_or_else(|| DEFAULT_DRIVER.to_owned());
        // An agent run needs a repository to work in: refuse now, with the typed refusal, rather
        // than queue a run the runner can only settle FAILED. The runner checks again at claim,
        // since the target can change in between. The stub driver never touches a repository.
        if driver != STUB_DRIVER {
            self.store.resolve_run_target(plan_id).await?;
        }
        let overrides = RunOverrides {
            effort: options.effort,
            base_branch: options.base_branch,
            base_pr: options.base_pr,
            draft: options.draft,
            loop_id: options.loop_id,
            access_cap: options.access_cap,
        };
        let model = options
            .model
            .or_else(|| configured_model(plan.run_config.as_ref()));
        let run_id = RunId::new_v7();
        let payload = serde_json::to_value(PlanRunPayload {
            plan_id,
            run_id,
            overrides,
        })
        .map_err(JobsError::from)?;
        Ok(PreparedRun {
            new: NewRun {
                id: run_id,
                plan_id,
                driver,
                model,
                branch: options.branch,
                status: RunStatus::Queued,
                job_id: None,
                loop_id: options.loop_id,
            },
            payload,
            rank: slot_priority(options.origin, options.critical_path_ms),
        })
    }

    /// Write a [`PreparedRun`]: its job and its `QUEUED` row, carrying its loop, on `conn`, a
    /// transaction the caller commits. Call [`Self::wake`] after the commit.
    pub async fn create_in(
        &self,
        conn: &mut SqliteConnection,
        prepared: PreparedRun,
    ) -> Result<PlanRun, LoopError> {
        let PreparedRun { new, payload, rank } = prepared;
        let job = self
            .jobs
            .enqueue_ranked_in(conn, PLAN_RUN, &payload, rank)
            .await?;
        self.store
            .create_run_in(
                conn,
                NewRun {
                    job_id: Some(JobId::from(job.id)),
                    ..new
                },
            )
            .await
            .map_err(|err| match err {
                StoreError::NotFound("plan") => LoopError::PlanNotFound,
                other => LoopError::Store(other),
            })
    }

    /// Wake the job runner's idle workers, after a commit that queued a run.
    pub fn wake(&self) {
        self.jobs.wake();
    }

    pub async fn get(&self, id: RunId) -> Result<Option<PlanRun>, LoopError> {
        Ok(self.store.get_run(id).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_payload_without_overrides_still_reads_and_writes_none() -> Result<(), serde_json::Error> {
        let (plan_id, run_id) = (PlanId::new_v7(), RunId::new_v7());
        let old = serde_json::json!({ "planId": plan_id, "runId": run_id });
        let payload: PlanRunPayload = serde_json::from_value(old.clone())?;
        assert_eq!(payload.overrides, RunOverrides::default());
        assert_eq!(serde_json::to_value(&payload)?, old);
        let stacked = PlanRunPayload {
            plan_id,
            run_id,
            overrides: RunOverrides {
                base_branch: Some("ot/first-0123abcd".to_owned()),
                base_pr: Some(126),
                draft: true,
                ..RunOverrides::default()
            },
        };
        let json = serde_json::to_value(&stacked)?;
        assert_eq!(json["overrides"]["baseBranch"], "ot/first-0123abcd");
        assert_eq!(json["overrides"]["basePr"], 126);
        assert_eq!(json["overrides"]["draft"], true);
        let back: PlanRunPayload = serde_json::from_value(json)?;
        assert_eq!(back.overrides, stacked.overrides);
        Ok(())
    }
}
