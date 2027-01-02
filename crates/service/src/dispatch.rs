//! The worker's handler: routes each claimed job to the handler for its kind.

use crate::Service;
use crate::automation_queue::Resume;
use crate::clone::{CloneRunner, REPOSITORY_CLONE};
use crate::context_summary::ContextSummaries;
use crate::model_fetch::{MODEL_FETCH, ModelFetchRunner};
use crate::repository_pull::{REPOSITORY_PULL, RepositoryPulls};
use crate::settle_actions::SettleScripts;
use ot_chat::{CHAT_TURN_JOB, ChatRunner};
use ot_jobs::{Handler, HandlerError, Job};
use ot_loop::{
    HarvestRunner, LEDGER_HARVEST, PLAN_RUN, PR_WATCH, PlanRunner, PullRequestWatcher, Reaper,
    SEARCH_INDEX, Search, WORKTREE_REAP,
};
use ot_store::{CONTEXT_SUMMARY_JOB, SETTLE_SCRIPT_JOB};
use ot_usage::{USAGE_SCAN, UsageScanner};
use tokio_util::sync::CancellationToken;

/// Dispatches on [`Job::kind`]. A kind nobody handles fails the job for good.
#[derive(Debug)]
pub(crate) struct Dispatch {
    pub(crate) service: Service,
    pub(crate) plan_runs: PlanRunner,
    pub(crate) chats: ChatRunner,
    pub(crate) harvests: HarvestRunner,
    pub(crate) pr_watch: PullRequestWatcher,
    pub(crate) reaper: Reaper,
    pub(crate) search: Search,
    pub(crate) usage: UsageScanner,
    pub(crate) clones: CloneRunner,
    pub(crate) model_fetches: ModelFetchRunner,
    pub(crate) context_summaries: ContextSummaries,
    pub(crate) repository_pulls: RepositoryPulls,
    pub(crate) settle_scripts: SettleScripts,
}

impl Handler for Dispatch {
    async fn handle(&self, job: Job, cancel: CancellationToken) -> Result<(), HandlerError> {
        match job.kind.as_str() {
            PLAN_RUN => self.plan_runs.handle(job, cancel).await,
            CHAT_TURN_JOB => {
                // A usage-limited run that goes on waits its turn like any other start.
                let admitted = match self.service.admit_resume(&job).await {
                    Ok(Resume::Held) => return Ok(()),
                    Ok(Resume::Goes(run)) => Some(run),
                    Ok(Resume::NotOne) => None,
                    Err(err) => return Err(HandlerError::retry(err.to_string())),
                };
                let handled = self.chats.handle(job, cancel).await;
                if let Some(run) = admitted {
                    self.service.forget_admitted(run);
                }
                handled
            }
            LEDGER_HARVEST => self.harvests.handle(job, cancel).await,
            PR_WATCH => self.pr_watch.handle(job, cancel).await,
            WORKTREE_REAP => self.reaper.handle(job, cancel).await,
            SEARCH_INDEX => self.search.handle(job, cancel).await,
            USAGE_SCAN => self.usage.handle(job, cancel).await,
            REPOSITORY_CLONE => self.clones.handle(job, cancel).await,
            MODEL_FETCH => self.model_fetches.handle(job, cancel).await,
            CONTEXT_SUMMARY_JOB => self.context_summaries.handle(job, cancel).await,
            REPOSITORY_PULL => self.repository_pulls.handle(job, cancel).await,
            SETTLE_SCRIPT_JOB => self.settle_scripts.handle(job, cancel).await,
            other => Err(HandlerError::fatal(format!("unknown job kind {other:?}"))),
        }
    }
}
