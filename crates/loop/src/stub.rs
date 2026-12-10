//! The stub run: the placeholder executor for runs whose driver is `stub`, kept so the job
//! machinery, crash recovery, cancellation and the status subscription can be exercised without
//! an agent or a repository.

use std::time::Duration;

use ot_jobs::{Handler, HandlerError, Job};
use ot_store::domain::{PlanId, PlanPatch, RunId, RunStatus, TaskPatch, WorkStatus};
use ot_store::{Store, StoreError};
use tokio_util::sync::CancellationToken;

use crate::{PLAN_RUN, PlanRunPayload};

/// The stub run: each unresolved task goes `IN_PROGRESS`, waits `step`, then `COMPLETED`, and the
/// run settles `COMPLETED`.
///
/// It heartbeats the run and honours a stop request (`run.requestCancel`, or the run settled from
/// outside) between tasks and, every [`CANCEL_POLL`], during a task's wait, settling `CANCELLED`
/// (a task stopped mid-wait goes back to `PENDING`). Safe to re-run after a crash: resolved tasks
/// are skipped, and a task a crash left `IN_PROGRESS` is simply done again.
/// How often a task's wait checks for a stop request: as the real runner's `cancel_poll`, a stop
/// lands within a fraction of a second rather than at the end of a long `step`.
const CANCEL_POLL: Duration = Duration::from_millis(250);

#[derive(Clone, Debug)]
pub struct StubPlanRunner {
    store: Store,
    step: Duration,
}

impl StubPlanRunner {
    #[must_use]
    pub const fn new(store: Store, step: Duration) -> Self {
        Self { store, step }
    }

    async fn run(
        &self,
        plan_id: PlanId,
        run_id: RunId,
        cancel: &CancellationToken,
    ) -> Result<(), RunStop> {
        // Counts this attempt. A run settled while it waited in the queue is not run at all.
        if self.store.start_run(run_id).await?.status.is_settled() {
            return Ok(());
        }
        self.store
            .update_plan(plan_id, plan_status(WorkStatus::InProgress))
            .await?;
        for task in self.store.list_tasks(plan_id).await? {
            if cancel.is_cancelled() {
                return Err(RunStop::LeaseLost);
            }
            if self.stop_requested(run_id).await? {
                self.settle(run_id, RunStatus::Cancelled, "cancelled")
                    .await?;
                return Ok(());
            }
            if task.status.is_resolved() {
                continue;
            }
            self.store
                .update_task(task.id, TaskPatch::status(WorkStatus::InProgress))
                .await?;
            let stopped = tokio::select! {
                () = tokio::time::sleep(self.step) => false,
                () = cancel.cancelled() => return Err(RunStop::LeaseLost),
                watched = self.watch_stop(run_id) => watched?,
            };
            if stopped {
                self.store
                    .update_task(task.id, TaskPatch::status(WorkStatus::Pending))
                    .await?;
                self.settle(run_id, RunStatus::Cancelled, "cancelled")
                    .await?;
                return Ok(());
            }
            self.store
                .update_task(task.id, TaskPatch::status(WorkStatus::Completed))
                .await?;
            self.store.heartbeat_run(run_id).await?;
            tracing::info!(task_id = %task.id, "stub task completed");
        }
        if self.stop_requested(run_id).await? {
            self.settle(run_id, RunStatus::Cancelled, "cancelled")
                .await?;
            return Ok(());
        }
        self.store
            .update_plan(plan_id, plan_status(WorkStatus::Completed))
            .await?;
        self.settle(run_id, RunStatus::Completed, "").await?;
        Ok(())
    }

    /// Whether the run should stop: a cancel was requested, or something settled it already.
    async fn stop_requested(&self, run_id: RunId) -> Result<bool, StoreError> {
        let run = self.store.heartbeat_run(run_id).await?;
        Ok(run.cancel_requested_at.is_some() || run.status.is_settled())
    }

    /// Return once a stop is requested, polling every [`CANCEL_POLL`].
    async fn watch_stop(&self, run_id: RunId) -> Result<bool, StoreError> {
        loop {
            tokio::time::sleep(CANCEL_POLL).await;
            if self.stop_requested(run_id).await? {
                return Ok(true);
            }
        }
    }

    /// Settle the run; a no-op if it is already settled.
    async fn settle(
        &self,
        run_id: RunId,
        status: RunStatus,
        reason: &str,
    ) -> Result<(), StoreError> {
        let reason = (!reason.is_empty()).then_some(reason);
        self.store
            .settle_run(run_id, status, None, None, None, reason)
            .await?;
        Ok(())
    }
}

/// Why the stub run stopped early.
enum RunStop {
    /// The job's lease was lost; the new owner re-runs it.
    LeaseLost,
    Store(StoreError),
}

impl From<StoreError> for RunStop {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

fn plan_status(status: WorkStatus) -> PlanPatch {
    PlanPatch {
        status: Some(status),
        ..PlanPatch::default()
    }
}

impl Handler for StubPlanRunner {
    async fn handle(&self, job: Job, cancel: CancellationToken) -> Result<(), HandlerError> {
        if job.kind != PLAN_RUN {
            return Err(HandlerError::fatal(format!(
                "unknown job kind {:?}",
                job.kind
            )));
        }
        let last_attempt = job.attempts >= job.max_attempts;
        let payload: PlanRunPayload = serde_json::from_value(job.payload)
            .map_err(|err| HandlerError::fatal(format!("bad plan_run payload: {err}")))?;
        let outcome = self.run(payload.plan_id, payload.run_id, &cancel).await;
        let error = match outcome {
            Ok(()) => return Ok(()),
            Err(RunStop::LeaseLost) => {
                return Err(HandlerError::retry("lease lost; run cancelled"));
            }
            Err(RunStop::Store(err)) => err,
        };
        let retryable = !matches!(
            error,
            StoreError::NotFound(_) | StoreError::Corrupt(_) | StoreError::Invalid(_)
        );
        if !retryable || last_attempt {
            // No further attempt will settle the run, so do it here.
            if let Err(err) = self
                .store
                .settle_run(
                    payload.run_id,
                    RunStatus::Failed,
                    None,
                    None,
                    None,
                    Some(&error.to_string()),
                )
                .await
            {
                tracing::error!(run_id = %payload.run_id, %err, "could not settle a failed run");
            }
        }
        Err(if retryable {
            HandlerError::retry(error.to_string())
        } else {
            HandlerError::fatal(error.to_string())
        })
    }
}
