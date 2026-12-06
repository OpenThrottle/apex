//! The loop queue's runner (plan 5d8063eb): drives the queue top to bottom, one plan at a time,
//! each entry an ordinary plan run started through the same path as `run.start` (ADR-04's run
//! and job, ADR-25's run target).
//!
//! [`Service::loop_queue_step`] holds the whole policy, and is safe to call any number of times:
//!
//! - **Begin.** The queue is `RUNNING` and no entry runs: the first queued entry's run starts with
//!   the queue's driver, model and effort, a draft pull request, and, when it stacks
//!   ([`stack_base`]), the earlier entry's branch as the base of both its worktree and its pull
//!   request. Unstacked, the run takes the repository's default branch as a single run does.
//! - **Settle.** The running entry's run settled: its branch and pull request are recorded, and
//!   it is `DONE` (completed) or `FAILED`. A failure stops the queue under `STOP` and is passed
//!   over under `SKIP`, where the next entry stacks on the last completed one, never this one. A
//!   `STALE` run stops the queue whatever the setting; the plan shows Needs you from its run.
//! - **Stop.** A stop found an entry running: its run is cancelled the way Cancel run does
//!   (`request_run_cancel`), and the entry settles `FAILED` when the run does.
//! - **Boundaries.** With nothing running, `PAUSING` becomes `PAUSED`, and `RUNNING` with nothing
//!   queued becomes `IDLE`.
//!
//! The Mac is held awake while the queue runs or an entry does. Every write goes through the
//! store's `loop_queue_*` calls, each of which records a `loop.queueChanged` event, so clients
//! follow along live. The loop around the step wakes on those events and polls for run settles.
//! At startup, [`Service::recover_loop_queue`] marks an entry a restart interrupted and settles
//! its run, so the job worker never resumes it.

use ot_api::domain::{
    LoopQueueState, OnFailure, PlanRun, QueueCommand, QueueEntryState, RunStatus, StackSlot,
    stack_base,
};
use ot_api::{Change, LoopQueue, LoopQueueItem};
use ot_loop::StartOptions;
use ot_store::{INTERRUPTED_REASON, QueueEntryStart, StoreError};
use tokio::sync::{broadcast, watch};

use crate::Service;

/// The reason an entry the user's stop cancelled records.
pub const STOPPED_REASON: &str = "stopped: the loop was stopped while it ran";

/// The most moves one step makes; each finishes or begins an entry, so this only bounds a bug.
const MAX_MOVES: usize = 64;

/// Whether `state` accepts the runner's stop (not from `IDLE`, nor a stop already made).
fn can_stop(state: LoopQueueState) -> bool {
    state != LoopQueueState::Stopped && state.apply(QueueCommand::Stop).is_ok()
}

/// What a settled run means for its entry.
enum Verdict {
    Done,
    /// Failed or cancelled: the queue's `on_failure` decides what comes next.
    Failed(String),
    /// Cancelled by the user's stop: the queue is already stopped.
    Stopped,
    /// Contact was lost: the queue stops whatever `on_failure` says.
    Stale(String),
}

fn verdict(run: &PlanRun, stop_requested: bool) -> Verdict {
    let reason = run
        .settled_reason
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty());
    match run.status {
        RunStatus::Completed => Verdict::Done,
        RunStatus::Stale => Verdict::Stale(format!(
            "stale: {}",
            reason.unwrap_or("contact was lost with the run")
        )),
        RunStatus::Cancelled if stop_requested => Verdict::Stopped,
        RunStatus::Cancelled => Verdict::Failed(format!(
            "cancelled{}",
            reason
                .filter(|r| *r != "cancelled")
                .map(|r| format!(": {r}"))
                .unwrap_or_default()
        )),
        RunStatus::Failed | RunStatus::Queued | RunStatus::InProgress => {
            Verdict::Failed(reason.unwrap_or("its run failed").to_owned())
        }
    }
}

/// Wait for the next `loop.queueChanged` (or a lag, which may have hidden one). A closed channel
/// never answers; the loop's poll carries on.
async fn queue_changed(changes: &mut broadcast::Receiver<ot_api::EntityChanged>) {
    loop {
        match changes.recv().await {
            Ok(changed) if changed.change == Change::LoopQueueChanged => return,
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(_)) => return,
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}

impl Service {
    /// Once at startup, before the job worker claims anything: if the queue was mid-loop, the
    /// entry it was running is marked failed and interrupted and the queue is left `PAUSED`
    /// (`Store::loop_queue_mark_interrupted`). The entry's run is settled `FAILED` too, so the
    /// worker's orphan release does not resume it behind the user's back.
    pub async fn recover_loop_queue(&self) -> Result<(), StoreError> {
        let (interrupted, queue) = self.store.loop_queue_mark_interrupted().await?;
        let Some(plan_id) = interrupted else {
            return Ok(());
        };
        let run_id = queue
            .entries
            .iter()
            .find(|item| item.entry.plan_id == plan_id)
            .and_then(|item| item.entry.run_id);
        tracing::warn!(%plan_id, ?run_id, "otd restarted mid-loop: the loop queue is paused");
        if let Some(run_id) = run_id {
            self.store
                .settle_run(
                    run_id,
                    RunStatus::Failed,
                    None,
                    None,
                    None,
                    Some(INTERRUPTED_REASON),
                )
                .await?;
        }
        Ok(())
    }

    /// Run [`Self::loop_queue_step`] after every queue change and every `loop_queue_poll` (a run
    /// settling announces nothing on the queue), until shutdown.
    pub(crate) async fn loop_queue_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let mut changes = self.store.subscribe_changes();
        let poll = self
            .config
            .loop_queue_poll
            .max(std::time::Duration::from_millis(1));
        while !*shutdown.borrow() {
            if let Err(err) = self.loop_queue_step().await {
                tracing::warn!(%err, "the loop queue runner failed a step");
            }
            tokio::select! {
                () = queue_changed(&mut changes) => {}
                () = tokio::time::sleep(poll) => {}
                _ = shutdown.changed() => {}
            }
        }
        *self.loop_queue_awake.lock().await = None;
    }

    /// One pass of the runner: settle the running entry whose run settled, cancel the run a stop
    /// is waiting on, begin the next entry, pause or drain at a boundary, and hold the Mac awake
    /// while the queue works. Steps never overlap.
    pub async fn loop_queue_step(&self) -> Result<(), StoreError> {
        let mut awake = self.loop_queue_awake.lock().await;
        let mut moved = Ok(());
        for _ in 0..MAX_MOVES {
            match self.loop_queue_move().await {
                Ok(true) => {}
                Ok(false) => break,
                Err(err) => {
                    moved = Err(err);
                    break;
                }
            }
        }
        let queue = self.store.loop_queue().await?;
        let working = queue.state == LoopQueueState::Running || queue.running().is_some();
        if !working {
            *awake = None;
        } else if awake.is_none() {
            match self.config.power.keep_awake("OpenThrottle loop queue") {
                Ok(hold) => *awake = Some(hold),
                Err(err) => tracing::debug!(%err, "could not keep the Mac awake for the loop"),
            }
        }
        moved
    }

    /// One move; `true` when it changed something and the queue should be read again.
    async fn loop_queue_move(&self) -> Result<bool, StoreError> {
        let queue = self.store.loop_queue().await?;
        if let Some(item) = queue.running() {
            return self.loop_queue_watch(&queue, item).await;
        }
        match queue.state {
            LoopQueueState::Running => match queue.next_queued() {
                Some(next) => {
                    self.loop_queue_begin(&queue, next).await?;
                    Ok(true)
                }
                None => {
                    self.store.loop_queue_drain().await?;
                    Ok(false)
                }
            },
            LoopQueueState::Pausing => {
                self.store.loop_queue_halt().await?;
                Ok(false)
            }
            LoopQueueState::Idle | LoopQueueState::Paused | LoopQueueState::Stopped => Ok(false),
        }
    }

    /// The running entry: cancel its run for a pending stop, or settle the entry once the run
    /// has settled.
    async fn loop_queue_watch(
        &self,
        queue: &LoopQueue,
        item: &LoopQueueItem,
    ) -> Result<bool, StoreError> {
        let plan_id = item.entry.plan_id;
        let run = match item.entry.run_id {
            Some(run_id) => self.store.get_run(run_id).await?,
            None => None,
        };
        let Some(run) = run else {
            self.store
                .loop_queue_finish_entry(
                    plan_id,
                    QueueEntryState::Failed,
                    Some("its run no longer exists"),
                )
                .await?;
            return Ok(true);
        };
        let stop_requested = queue.stop_requested_at.is_some();
        if !run.status.is_settled() {
            if stop_requested && run.cancel_requested_at.is_none() {
                tracing::info!(%plan_id, run_id = %run.id, "the loop was stopped: cancelling its run");
                self.store.request_run_cancel(run.id).await?;
            }
            return Ok(false);
        }
        if run.branch.is_some() || run.pr_number.is_some() || run.pr_url.is_some() {
            self.store
                .loop_queue_set_entry_pr(
                    plan_id,
                    run.branch.as_deref(),
                    run.pr_number,
                    run.pr_url.as_deref(),
                )
                .await?;
        }
        match verdict(&run, stop_requested) {
            Verdict::Done => {
                self.store
                    .loop_queue_finish_entry(plan_id, QueueEntryState::Done, None)
                    .await?;
            }
            Verdict::Stopped => {
                self.store
                    .loop_queue_finish_entry(plan_id, QueueEntryState::Failed, Some(STOPPED_REASON))
                    .await?;
            }
            Verdict::Failed(reason) => {
                let after = self
                    .store
                    .loop_queue_finish_entry(plan_id, QueueEntryState::Failed, Some(&reason))
                    .await?;
                if !stop_requested
                    && after.settings.on_failure == OnFailure::Stop
                    && can_stop(after.state)
                {
                    tracing::info!(%plan_id, %reason, "a loop entry failed: stopping the loop");
                    self.store.loop_queue_stop().await?;
                }
            }
            Verdict::Stale(reason) => {
                let after = self
                    .store
                    .loop_queue_finish_entry(plan_id, QueueEntryState::Failed, Some(&reason))
                    .await?;
                if can_stop(after.state) {
                    tracing::warn!(%plan_id, %reason, "a loop entry went stale: stopping the loop");
                    self.store.loop_queue_stop().await?;
                }
            }
        }
        Ok(true)
    }

    /// Start `next`'s run and mark its entry running, with the base it stacks on.
    async fn loop_queue_begin(
        &self,
        queue: &LoopQueue,
        next: &LoopQueueItem,
    ) -> Result<(), StoreError> {
        let plan_id = next.entry.plan_id;
        let index = queue
            .entries
            .iter()
            .position(|item| item.entry.plan_id == plan_id)
            .unwrap_or(queue.entries.len());
        let earlier: Vec<StackSlot> = queue.entries[..index]
            .iter()
            .map(|item| StackSlot {
                plan_id: item.entry.plan_id,
                state: item.entry.state,
                repository_id: item.repository_id,
            })
            .collect();
        // Every earlier entry has finished by now, so this is the plan, not a prediction.
        let stacked =
            stack_base(queue.settings.stack, next.repository_id, &earlier).and_then(|base| {
                queue
                    .entries
                    .iter()
                    .find(|item| item.entry.plan_id == base)
                    .and_then(|item| item.entry.branch.clone())
                    .map(|branch| (base, branch))
            });
        let (base_plan_id, stack_on) = stacked.map_or((None, None), |(id, b)| (Some(id), Some(b)));
        let recorded_base = match &stack_on {
            Some(branch) => Some(branch.clone()),
            None => self
                .store
                .resolve_run_target(plan_id)
                .await
                .ok()
                .and_then(|target| target.repository.default_branch),
        };
        let settings = &queue.settings;
        let options = StartOptions {
            model: settings.model.clone(),
            branch: None,
            driver: settings.driver.clone(),
            effort: settings.effort.clone(),
            base_branch: stack_on,
            draft: true,
        };
        let run = match self.runs.start(plan_id, options).await {
            Ok(run) => run,
            Err(err) => {
                let reason = format!("its run could not start: {err}");
                tracing::warn!(%plan_id, %reason, "passing over a loop entry");
                let after = self
                    .store
                    .loop_queue_finish_entry(plan_id, QueueEntryState::Skipped, Some(&reason))
                    .await?;
                if after.settings.on_failure == OnFailure::Stop && can_stop(after.state) {
                    self.store.loop_queue_stop().await?;
                }
                return Ok(());
            }
        };
        let start = QueueEntryStart {
            run_id: run.id,
            branch: run.branch.clone(),
            base_branch: recorded_base,
            base_plan_id,
        };
        if let Err(err) = self.store.loop_queue_begin_entry(plan_id, start).await {
            // The queue moved under us (a pause or stop between the read and now): the run must
            // not go on without its entry.
            tracing::info!(%plan_id, %err, "the loop queue changed before its run began");
            self.store
                .settle_run(
                    run.id,
                    RunStatus::Cancelled,
                    None,
                    None,
                    None,
                    Some("the loop queue changed before the run began"),
                )
                .await?;
        } else {
            tracing::info!(%plan_id, run_id = %run.id, ?base_plan_id, "began a loop entry");
        }
        Ok(())
    }
}
