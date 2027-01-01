//! The chain runner (OT plan 01a25266, generalising plan 5d8063eb's single loop queue; plan
//! 01a25910 makes a chain a tree): drives every chain, starting each entry as soon as it is ready,
//! each entry a loop whose attempt is an ordinary plan run started through the same path as
//! `run.start` (ADR-04's run and job, ADR-25's run target per loop). Entries side by side and
//! chains side by side all run at once; each attempt takes its own loop slot, so they compete for
//! slots like any other run, and one beyond the slots waits as a queued job (decision 9).
//!
//! [`Service::chain_step`] holds the whole policy, and is safe to call any number of times. For
//! each chain with work in hand ([`ot_store::Store::chains_in_hand`]):
//!
//! - **Settle.** A running entry's attempt settled: its branch and pull request are recorded,
//!   and it is `DONE` (completed) or `FAILED`, its loop with it. A failure holds the entries
//!   beneath it ([`ot_api::domain::held_entries`]); under `SKIP` other branches carry on (decision 5), under
//!   `STOP` the whole chain stops. A `STALE` attempt stops the chain whatever the setting; the
//!   plan shows Needs you from its run.
//! - **Begin.** The chain is `RUNNING`: every ready entry ([`ot_api::domain::ready_entries`]: no parent, or a done
//!   one) starts, longest first: an entry's critical path is its own estimate (unresolved tasks
//!   times the repository's median time per task) plus the longest path of estimates through the
//!   queued entries beneath it, and it goes into the run's job priority, behind the origin's
//!   rank, so the longest path is claimed first within an origin, across chains too (OT plan
//!   01a2678b). A chain with `keepOrder` ranks by origin alone, in tree order; so does one whose
//!   estimates could not be read (logged). Each begin logs its estimate and path. An entry
//!   starts with the chain's driver, model and effort, a draft pull request, and, when it
//!   stacks ([`stack_base`], its parent only, never a sibling), the parent's branch as the base
//!   of both its worktree and its pull request. Unstacked, the attempt takes the repository's
//!   default branch as a single loop does.
//! - **Stop.** A stop found entries running: each one's attempt is cancelled the way Cancel run
//!   does (`request_run_cancel`), and each entry settles when its attempt does: `FAILED` with
//!   [`STOPPED_REASON`] for the user's stop, `SKIPPED` with a reason naming the failed entry when
//!   the runner stopped the chain because that entry failed (it cut the others off). Stopping one
//!   running entry's loop cancels that entry's attempt alone, and it settles `FAILED`; the chain's
//!   `on_failure` then decides what comes next, as after any failure.
//! - **Boundaries.** With nothing running, `PAUSING` becomes `PAUSED` (pause waits for every
//!   running entry); `RUNNING` with nothing queued becomes `IDLE`, and `RUNNING` with queued
//!   entries a failure holds and nothing it may start becomes `PAUSED`. Retrying the failed entry
//!   and starting the chain releases its subtree. Neither happens while work an entry's loop
//!   delegated is unsettled ([`ChainDetail::progress`]): the chain stays `RUNNING` until it settles
//!   (decision 6).
//!
//! Delegated work (decisions 3-5) is a node beneath its delegator in [`ChainDetail::delegated`],
//! run by its own loop or chain, not by this chain: it never holds the entries stacked on its
//! delegator, and when it fails it holds nothing, only marking the chain as needing the user
//! ([`ChainDetail::needs_you`]).
//!
//! A loop no chain drives is watched too: its loop settles with its attempt, and a stopped loop's
//! open attempt is cancelled. One failing chain never holds up the others.
//!
//! The Mac is held awake, by one daemon-wide hold, while any loop is active or any chain runs
//! (decision 6). Every write goes through the store, which records a `chain.changed` or
//! `loop.changed` event, so clients follow along live. The loop around the step wakes on those
//! events and polls for attempts settling. At startup, [`Service::recover_chains`] marks every
//! entry a restart interrupted, settles its attempt `FAILED` and leaves its chain `PAUSED`
//! (decision 13), so the job worker never resumes it.

use std::collections::HashMap;
use std::path::PathBuf;

use ot_api::domain::{
    ChainEntryState, ChainId, ChainNode, ChainState, CheckoutKind, LoopId, LoopState, OnFailure,
    PlanId, PlanRun, RepositoryId, RunId, RunStatus, TreeProgress, critical_path, plan_estimate,
    ranked_ready_entries, stack_base,
};
use ot_api::{ChainDetail, ChainItem, Change};
use ot_loop::{PullRequestState, RunConfig, StartOptions};
use ot_store::{ChainEntryBegin, DEFAULT_TASK_MS, INTERRUPTED_REASON, StoreError};
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;

use crate::Service;

/// The reason an entry the user's stop cancelled records.
pub const STOPPED_REASON: &str = "stopped: the loop was stopped while it ran";

/// The reason an entry records when the runner's stop cut it off: the chain stopped because the
/// entry `title` (a plan) `what` ("failed", "was stopped", "went stale"). The entry ends `SKIPPED`, its loop
/// `STOPPED`, both with this reason.
fn cut_off_reason(title: &str, what: &str) -> String {
    format!("skipped: the chain stopped after {title} {what}")
}

/// The most moves one step makes in one chain; each finishes an entry or begins the ready ones,
/// so this only bounds a bug.
const MAX_MOVES: usize = 64;

/// Whether a chain in `state` accepts the runner's stop (not from `IDLE`, nor a stop already
/// made).
fn can_stop(state: ChainState) -> bool {
    state != ChainState::Stopped && state.next(ot_api::domain::ChainCommand::Stop).is_some()
}

/// What a settled attempt means for its entry or loop.
enum Verdict {
    Done,
    /// Failed or cancelled: the chain's `on_failure` decides what comes next.
    Failed(String),
    /// Cancelled by a stop of its loop or its whole chain.
    Stopped,
    /// Contact was lost: the chain stops whatever `on_failure` says.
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

/// Wait for the next `chain.changed` or `loop.changed` (or a lag, which may have hidden one). A
/// closed channel never answers; the loop's poll carries on.
async fn chains_changed(changes: &mut broadcast::Receiver<ot_api::EntityChanged>) {
    loop {
        match changes.recv().await {
            Ok(changed)
                if matches!(
                    changed.change,
                    // A review holds a loop at the gate or lets it go on, which says whether the Mac
                    // may sleep.
                    Change::ChainChanged(_) | Change::LoopChanged(_) | Change::TaskReviewChanged(_)
                ) =>
            {
                return;
            }
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(_)) => return,
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}

/// Keep the first error of many, logging the rest.
fn keep_first(first: &mut Option<StoreError>, err: StoreError, what: &str) {
    if first.is_some() {
        tracing::warn!(%err, "{what}");
    } else {
        *first = Some(err);
    }
}

impl Service {
    /// Once at startup, before the job worker claims anything: every chain that was mid-run has
    /// each entry it was running marked failed and interrupted, with its loop, and is left
    /// `PAUSED` (`Store::mark_chain_interrupted`, decision 13). Each such entry's attempt is
    /// settled `FAILED` too, so the worker's orphan release does not resume it behind the user's
    /// back. A chain that fails to recover does not keep the others from it; the first error is
    /// returned once all were tried.
    pub async fn recover_chains(&self) -> Result<(), StoreError> {
        let mut first = None;
        for id in self.store.chains_in_hand().await? {
            if let Err(err) = self.recover_chain(id).await {
                keep_first(&mut first, err, "could not recover a chain after the start");
            }
        }
        first.map_or(Ok(()), Err)
    }

    async fn recover_chain(&self, id: ChainId) -> Result<(), StoreError> {
        let (interrupted, chain) = self.store.mark_chain_interrupted(id).await?;
        for plan_id in interrupted {
            let run_id = chain
                .entries
                .iter()
                .find(|item| item.entry.plan_id == plan_id)
                .and_then(|item| item.entry.run_id);
            tracing::warn!(chain_id = %id, %plan_id, ?run_id, "otd restarted mid-chain: the chain is paused");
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
        }
        Ok(())
    }

    /// Run [`Self::chain_step`] after every chain or loop change and every `loop_poll` (an
    /// attempt settling announces nothing on its chain), until shutdown.
    pub(crate) async fn chain_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let mut changes = self.store.subscribe_changes();
        let poll = self
            .config
            .loop_poll
            .max(std::time::Duration::from_millis(1));
        while !*shutdown.borrow() {
            if let Err(err) = self.chain_step().await {
                tracing::warn!(%err, "the chain runner failed a step");
            }
            tokio::select! {
                () = chains_changed(&mut changes) => {}
                () = tokio::time::sleep(poll) => {}
                _ = shutdown.changed() => {}
            }
        }
        *self.loops_awake.lock().await = None;
    }

    /// One pass of the runner over every chain with work in hand and every loop no chain drives:
    /// settle what settled, cancel what a stop is waiting on, begin each chain's ready entries,
    /// pause or drain at a boundary, and hold the Mac awake while any loop or chain works. Steps
    /// never overlap. A chain whose move fails is left for the next step; the others still move,
    /// and the first error is returned.
    pub async fn chain_step(&self) -> Result<(), StoreError> {
        let mut awake = self.loops_awake.lock().await;
        let mut first = None;
        match self.store.chains_in_hand().await {
            Ok(ids) => {
                for id in ids {
                    if let Err(err) = self.chain_moves(id).await {
                        keep_first(&mut first, err, "the chain runner failed a chain's step");
                    }
                }
            }
            Err(err) => keep_first(&mut first, err, "could not list the chains"),
        }
        if let Err(err) = self.watch_standalone_loops().await {
            keep_first(
                &mut first,
                err,
                "the chain runner failed to watch the loops",
            );
        }
        match self.store.loops_working().await {
            Ok(false) => *awake = None,
            Ok(true) if awake.is_none() => {
                match self.config.power.keep_awake("OpenThrottle loops") {
                    Ok(hold) => *awake = Some(hold),
                    Err(err) => {
                        tracing::debug!(%err, "could not keep this computer awake for the loops")
                    }
                }
            }
            Ok(true) => {}
            Err(err) => keep_first(&mut first, err, "could not tell whether loops are working"),
        }
        first.map_or(Ok(()), Err)
    }

    /// Move chain `id` until it has nothing more to do this step.
    async fn chain_moves(&self, id: ChainId) -> Result<(), StoreError> {
        for _ in 0..MAX_MOVES {
            if !self.chain_move(id).await? {
                break;
            }
        }
        Ok(())
    }

    /// One move of chain `id`; `true` when it changed something and the chain should be read
    /// again. A chain deleted under the runner has nothing to do.
    async fn chain_move(&self, id: ChainId) -> Result<bool, StoreError> {
        let chain = match self.store.chain(id).await {
            Ok(chain) => chain,
            Err(StoreError::NotFound(_)) => return Ok(false),
            Err(err) => return Err(err),
        };
        let running: Vec<&ChainItem> = chain
            .entries
            .iter()
            .filter(|item| item.entry.state == ChainEntryState::Running)
            .collect();
        for item in &running {
            // A settled entry may stop the chain or release its children: read it again.
            if self.chain_watch(&chain, item).await? {
                return Ok(true);
            }
        }
        match chain.chain.state {
            ChainState::Running => {
                let nodes: Vec<ChainNode> = chain
                    .entries
                    .iter()
                    .map(|item| ChainNode::of(&item.entry, item.repository_id))
                    .collect();
                // Longest critical path first (plan 01a2678b); a failed estimate read falls back
                // to tree order and the origin's rank alone.
                let estimates = match self.plan_estimates(&nodes).await {
                    Ok(estimates) => Some(estimates),
                    Err(err) => {
                        tracing::warn!(chain_id = %id, %err, "could not estimate the chain's plans: ranking by origin alone");
                        None
                    }
                };
                let paths: Vec<(PlanId, u64)> = estimates
                    .as_ref()
                    .map(|estimates| {
                        nodes
                            .iter()
                            .map(|n| {
                                let of = |p: PlanId| estimates.get(&p).copied().unwrap_or(0);
                                (n.plan_id, critical_path(&nodes, of, n.plan_id))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let keep_order = chain.chain.settings.keep_order;
                let ready = if keep_order || estimates.is_none() {
                    ranked_ready_entries(&nodes, &[])
                } else {
                    ranked_ready_entries(&nodes, &paths)
                };
                let mut began = false;
                for &plan_id in &ready {
                    let ranking = if keep_order || estimates.is_none() {
                        None
                    } else {
                        let of = |p: PlanId| estimates.as_ref().and_then(|e| e.get(&p)).copied();
                        let path = paths.iter().find(|(p, _)| *p == plan_id).map(|(_, ms)| *ms);
                        Some((of(plan_id).unwrap_or(0), path.unwrap_or(0)))
                    };
                    began |= self.chain_begin(&chain, &nodes, plan_id, ranking).await?;
                }
                if began {
                    return Ok(true);
                }
                if running.is_empty() && ready.is_empty() {
                    if chain.progress() == TreeProgress::Running {
                        // Delegated work is still unsettled: the chain runs until it settles
                        // (decision 6), and a loop change wakes the runner when it does.
                        return Ok(false);
                    }
                    let queued = chain
                        .entries
                        .iter()
                        .any(|item| item.entry.state == ChainEntryState::Queued);
                    if queued {
                        // Nothing runs and nothing may start: a failure holds what is left.
                        tracing::info!(chain_id = %id, "a failure holds every queued entry: pausing the chain");
                        self.store.halt_chain(id).await?;
                    } else {
                        self.store.drain_chain(id).await?;
                    }
                }
                Ok(false)
            }
            ChainState::Pausing => {
                if running.is_empty() {
                    self.store.halt_chain(id).await?;
                }
                Ok(false)
            }
            ChainState::Idle | ChainState::Paused | ChainState::Stopped => Ok(false),
        }
    }

    /// A running entry: cancel its attempt for a pending stop, or settle the entry once the
    /// attempt has settled. `true` when the entry settled.
    async fn chain_watch(&self, chain: &ChainDetail, item: &ChainItem) -> Result<bool, StoreError> {
        let id = chain.chain.id;
        let plan_id = item.entry.plan_id;
        let run = match item.entry.run_id {
            Some(run_id) => self.store.get_run(run_id).await?,
            None => None,
        };
        let Some(run) = run else {
            self.store
                .finish_chain_entry(
                    id,
                    plan_id,
                    ChainEntryState::Failed,
                    Some("its run no longer exists"),
                )
                .await?;
            return Ok(true);
        };
        let chain_stopped = chain.chain.stop_requested_at.is_some();
        // Asked after the run was read: a run its loop's stop cancelled finds the loop stopped.
        let stop_requested = self.entry_stopped(chain, item).await?;
        if !run.status.is_settled() {
            if stop_requested {
                self.cancel_stopped_run(&run).await?;
            }
            return Ok(false);
        }
        if run.branch.is_some() || run.pr_number.is_some() || run.pr_url.is_some() {
            self.store
                .set_chain_entry_pr(
                    id,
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
                    .finish_chain_entry(id, plan_id, ChainEntryState::Done, None)
                    .await?;
            }
            Verdict::Stopped if chain_stopped => {
                // `SKIPPED` when the runner stopped the chain after another entry failed;
                // `FAILED` with `STOPPED_REASON` when the user stopped it.
                self.store
                    .finish_stopped_chain_entry(id, plan_id, STOPPED_REASON)
                    .await?;
            }
            outcome @ (Verdict::Stopped | Verdict::Failed(_)) => {
                let (reason, what) = match outcome {
                    Verdict::Failed(reason) => (reason, "failed"),
                    _ => (STOPPED_REASON.to_owned(), "was stopped"),
                };
                let after = self
                    .store
                    .finish_chain_entry(id, plan_id, ChainEntryState::Failed, Some(&reason))
                    .await?;
                // A stop of the whole chain is already under way; one loop's stop is a failure
                // like any other.
                if !chain_stopped
                    && after.chain.settings.on_failure == OnFailure::Stop
                    && can_stop(after.chain.state)
                {
                    tracing::info!(chain_id = %id, %plan_id, %reason, "a chain entry failed: stopping the chain");
                    self.store
                        .stop_chain_after(id, &cut_off_reason(&item.title, what))
                        .await?;
                }
            }
            Verdict::Stale(reason) => {
                let after = self
                    .store
                    .finish_chain_entry(id, plan_id, ChainEntryState::Failed, Some(&reason))
                    .await?;
                if can_stop(after.chain.state) {
                    tracing::warn!(chain_id = %id, %plan_id, %reason, "a chain entry went stale: stopping the chain");
                    self.store
                        .stop_chain_after(id, &cut_off_reason(&item.title, "went stale"))
                        .await?;
                }
            }
        }
        Ok(true)
    }

    /// Whether a stop is waiting on running entry `item`: of its whole chain, or of its own loop.
    async fn entry_stopped(
        &self,
        chain: &ChainDetail,
        item: &ChainItem,
    ) -> Result<bool, StoreError> {
        if chain.chain.stop_requested_at.is_some() {
            return Ok(true);
        }
        let Some(loop_id) = item.entry.loop_id else {
            return Ok(false);
        };
        Ok(self
            .store
            .get_loop(loop_id)
            .await?
            .is_some_and(|looped| looped.state == LoopState::Stopped))
    }

    /// Cancel `run`, whose loop or chain was stopped, if it is still open.
    ///
    /// A queued run is asked again even when a cancel was already stamped: another pass (the
    /// periodic watch) may be between stamping it and settling the run, and `loop.stop` must not
    /// return before the run is settled. The call is idempotent, and heals a run whose stamp was
    /// left without the settle.
    async fn cancel_stopped_run(&self, run: &PlanRun) -> Result<(), StoreError> {
        if run.status == RunStatus::Queued
            || (!run.status.is_settled() && run.cancel_requested_at.is_none())
        {
            tracing::info!(run_id = %run.id, plan_id = %run.plan_id, "its loop or chain was stopped: cancelling the run");
            self.store.request_run_cancel(run.id).await?;
        }
        Ok(())
    }

    /// Cancel the run of every running entry a stop is waiting on, in every chain, without
    /// waiting for the runner's next step (`loop.stop` returns with a queued run settled). It
    /// settles no entry: that stays the step's.
    pub(crate) async fn cancel_stopped_entries(&self) -> Result<(), StoreError> {
        let mut first = None;
        for id in self.store.chains_in_hand().await? {
            match self.cancel_chain_stopped_entries(id).await {
                // Deleted meanwhile: nothing to cancel.
                Ok(()) | Err(StoreError::NotFound(_)) => {}
                Err(err) => keep_first(&mut first, err, "could not cancel a chain's stopped runs"),
            }
        }
        first.map_or(Ok(()), Err)
    }

    async fn cancel_chain_stopped_entries(&self, id: ChainId) -> Result<(), StoreError> {
        let chain = self.store.chain(id).await?;
        for item in &chain.entries {
            if item.entry.state == ChainEntryState::Running
                && let Some(run_id) = item.entry.run_id
                && self.entry_stopped(&chain, item).await?
                && let Some(run) = self.store.get_run(run_id).await?
            {
                self.cancel_stopped_run(&run).await?;
            }
        }
        Ok(())
    }

    /// Start `plan_id`'s attempt and mark its entry running, with the base it stacks on: its
    /// parent's branch, within this chain only. `true` when the entry moved (began, or was passed
    /// over because its run could not start); `false` when the chain changed under the runner and
    /// the entry stays queued.
    async fn chain_begin(
        &self,
        chain: &ChainDetail,
        nodes: &[ChainNode],
        plan_id: PlanId,
        ranking: Option<(u64, u64)>,
    ) -> Result<bool, StoreError> {
        let id = chain.chain.id;
        let settings = &chain.chain.settings;
        // The entry is ready, so its parent is done: this is the plan, not a prediction.
        let stacked = stack_base(settings.stack, nodes, plan_id).and_then(|base| {
            chain
                .entries
                .iter()
                .find(|item| item.entry.plan_id == base)
                .and_then(|item| {
                    let branch = item.entry.branch.clone()?;
                    Some((base, branch, item.entry.pr_number))
                })
        });
        let base_plan_id = stacked.as_ref().map(|(base, _, _)| *base);
        // A base whose pull request already merged (or whose branch is gone) is not stacked on:
        // the entry starts from the default branch, keeping `base_plan_id` for the lineage.
        let (stack_on, base_pr) = match stacked {
            Some((base, branch, pr)) => {
                match self.stacked_base_landed(plan_id, &branch, pr).await {
                    Some(why) => {
                        tracing::info!(chain_id = %id, %plan_id, base_plan_id = %base, %branch, %why, "not stacking on a landed base: starting from the default branch");
                        (None, None)
                    }
                    None => (Some(branch), pr),
                }
            }
            None => (None, None),
        };
        let recorded_base = match &stack_on {
            Some(branch) => Some(branch.clone()),
            None => self
                .store
                .resolve_run_target(plan_id)
                .await
                .ok()
                .and_then(|target| target.repository.default_branch),
        };
        let loop_id = LoopId::new_v7();
        let options = StartOptions {
            model: settings.model.clone(),
            branch: None,
            driver: settings.driver.clone(),
            effort: settings.effort.clone(),
            base_branch: stack_on,
            base_pr,
            draft: true,
            // A user's chain takes a free slot before an agent's.
            origin: chain.chain.origin,
            // The loop `begin_chain_entry_with` makes, named now so the attempt carries it from
            // the start; a delegated chain's loops are capped at its parent's access.
            loop_id: Some(loop_id),
            access_cap: chain.chain.access_cap,
            critical_path_ms: ranking.map(|(_, path)| path),
        };
        let prepared = match self.prepare_entry(plan_id, options).await {
            Ok(prepared) => prepared,
            Err(why) => {
                let reason = format!("its run could not start: {why}");
                tracing::warn!(chain_id = %id, %plan_id, %reason, "passing over a chain entry");
                let after = self
                    .store
                    .finish_chain_entry(id, plan_id, ChainEntryState::Skipped, Some(&reason))
                    .await?;
                if after.chain.settings.on_failure == OnFailure::Stop && can_stop(after.chain.state)
                {
                    let title = chain
                        .entries
                        .iter()
                        .find(|item| item.entry.plan_id == plan_id)
                        .map_or_else(|| plan_id.to_string(), |item| item.title.clone());
                    self.store
                        .stop_chain_after(id, &cut_off_reason(&title, "could not start"))
                        .await?;
                }
                return Ok(true);
            }
        };
        let begin = ChainEntryBegin {
            loop_id,
            base_branch: recorded_base,
            base_plan_id,
        };
        // The run is written with its `loop_id`, in the transaction that makes its loop and
        // starts the entry: the job runner cannot claim a run before its loop exists.
        let runs = &self.runs;
        let started = self
            .store
            .begin_chain_entry_with(id, plan_id, begin, async |conn| {
                runs.create_in(conn, prepared).await
            })
            .await;
        let run = match started {
            Ok((_, run)) => run,
            Err(err) => {
                // The chain moved under us (a pause or stop between the read and now), or
                // something outside it took the plan: nothing was written.
                tracing::info!(chain_id = %id, %plan_id, %err, "the chain changed before its run began");
                return Ok(false);
            }
        };
        runs.wake();
        tracing::info!(
            chain_id = %id, %plan_id, run_id = %run.id, ?base_plan_id,
            estimate_ms = ?ranking.map(|(own, _)| own),
            critical_path_ms = ?ranking.map(|(_, path)| path),
            keep_order = chain.chain.settings.keep_order,
            "began a chain entry"
        );
        Ok(true)
    }

    /// Each plan's estimated wall time in ms: its unresolved tasks times its repository's median
    /// time per completed task, else [`DEFAULT_TASK_MS`] (OT plan 01a2678b, decision 1).
    async fn plan_estimates(
        &self,
        nodes: &[ChainNode],
    ) -> Result<HashMap<PlanId, u64>, StoreError> {
        let ids: Vec<PlanId> = nodes.iter().map(|n| n.plan_id).collect();
        let counts = self.store.unresolved_task_counts(&ids).await?;
        let mut medians: HashMap<RepositoryId, u64> = HashMap::new();
        let mut out = HashMap::new();
        for node in nodes {
            let per_task = match node.repository_id {
                Some(repo) => match medians.get(&repo) {
                    Some(ms) => *ms,
                    None => {
                        let ms = self
                            .store
                            .median_task_ms(repo)
                            .await?
                            .unwrap_or(DEFAULT_TASK_MS);
                        medians.insert(repo, ms);
                        ms
                    }
                },
                None => DEFAULT_TASK_MS,
            };
            let unresolved = u64::from(counts.get(&node.plan_id).copied().unwrap_or(0));
            out.insert(node.plan_id, plan_estimate(unresolved, per_task));
        }
        Ok(out)
    }

    /// The critical path of a loop outside any chain: a one-node tree, its own estimate. `None`
    /// when the estimate cannot be read (the start must not wait on it).
    pub(crate) async fn standalone_path(&self, plan_id: PlanId) -> Option<u64> {
        let repository_id = self
            .store
            .resolve_run_target(plan_id)
            .await
            .ok()
            .map(|target| target.repository.id);
        let node = ChainNode {
            plan_id,
            parent_plan_id: None,
            position: 0,
            state: ChainEntryState::Queued,
            repository_id,
        };
        match self.plan_estimates(&[node]).await {
            Ok(estimates) => estimates.get(&plan_id).copied(),
            Err(err) => {
                tracing::warn!(%plan_id, %err, "could not estimate a loop's plan: ranking by origin alone");
                None
            }
        }
    }

    /// Why an entry should not stack on `branch`, the stacked-on loop's branch, if it should
    /// not: the branch is gone from `plan_id`'s repository, or its pull request `pr` has merged
    /// (asked of the forge). `None` when it stands, or nothing could be asked; the runner checks
    /// again before it opens the pull request.
    async fn stacked_base_landed(
        &self,
        plan_id: PlanId,
        branch: &str,
        pr: Option<i64>,
    ) -> Option<String> {
        let target = self.store.resolve_run_target(plan_id).await.ok()?;
        let primary = self
            .store
            .list_checkouts(Some(target.repository.id))
            .await
            .ok()?
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)?;
        let primary = PathBuf::from(primary.path);
        let cancel = CancellationToken::new();
        let git = ot_git::Git::new("git");
        if !ot_git::resolves(&git, &primary, &format!("refs/heads/{branch}"), &cancel).await {
            return Some(format!("its branch {branch} no longer exists"));
        }
        let number = pr?;
        let remote = self
            .store
            .get_plan(plan_id)
            .await
            .ok()
            .flatten()
            .and_then(|plan| RunConfig::from_plan(plan.run_config.as_ref()).ok())
            .and_then(|config| config.remote);
        let forge = match self
            .forges
            .resolve(&target.repository, remote.as_deref())
            .await
        {
            Ok(forge) => forge,
            Err(err) => {
                tracing::debug!(%plan_id, %err, "no forge to ask whether a stacked base merged");
                return None;
            }
        };
        match forge.forge.pull_request(&primary, number, &cancel).await {
            Ok(found) if found.state == PullRequestState::Merged => {
                Some(format!("its pull request #{number} has merged"))
            }
            Ok(_) => None,
            Err(err) => {
                tracing::debug!(%plan_id, number, %err, "could not ask whether a stacked base merged");
                None
            }
        }
    }

    /// Every loop no chain drives: a running one settles with its attempt, and a stopped one's
    /// open attempt is cancelled. One loop's failure does not keep the others from moving.
    pub(crate) async fn watch_standalone_loops(&self) -> Result<(), StoreError> {
        let mut first = None;
        for (loop_id, state, run_id) in self.store.standalone_attempts().await? {
            if let Err(err) = self.watch_standalone_loop(loop_id, state, run_id).await {
                keep_first(&mut first, err, "the chain runner failed to watch a loop");
            }
        }
        first.map_or(Ok(()), Err)
    }

    async fn watch_standalone_loop(
        &self,
        loop_id: LoopId,
        state: LoopState,
        run_id: RunId,
    ) -> Result<(), StoreError> {
        let Some(run) = self.store.get_run(run_id).await? else {
            if state == LoopState::Running {
                self.store
                    .settle_loop(
                        loop_id,
                        LoopState::Failed,
                        Some("its attempt no longer exists"),
                    )
                    .await?;
            }
            return Ok(());
        };
        let stopped = state == LoopState::Stopped;
        if !run.status.is_settled() {
            if stopped {
                self.cancel_stopped_run(&run).await?;
            }
            return Ok(());
        }
        if stopped {
            return Ok(());
        }
        // A cancelled attempt of a loop no chain drives was the user's stop (Cancel run).
        let (to, reason) = match verdict(&run, true) {
            Verdict::Done => (LoopState::Done, None),
            Verdict::Stopped => (LoopState::Stopped, Some(STOPPED_REASON.to_owned())),
            Verdict::Failed(reason) | Verdict::Stale(reason) => (LoopState::Failed, Some(reason)),
        };
        tracing::info!(%loop_id, %run_id, %to, "a loop's attempt settled");
        self.store
            .settle_loop(loop_id, to, reason.as_deref())
            .await?;
        Ok(())
    }
}
