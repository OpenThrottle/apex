//! The chain runner (OT plan 01a25266, generalising plan 5d8063eb's single loop queue): drives
//! every chain top to bottom, one entry at a time per chain, each entry a loop whose attempt is an
//! ordinary plan run started through the same path as `run.start` (ADR-04's run and job, ADR-25's
//! run target per loop). Chains run side by side; their attempts compete for loop slots like any
//! other.
//!
//! [`Service::chain_step`] holds the whole policy, and is safe to call any number of times. For
//! each chain with work in hand ([`ot_store::Store::chains_in_hand`]):
//!
//! - **Begin.** The chain is `RUNNING` and no entry of it runs: its first queued entry's attempt
//!   starts with the chain's driver, model and effort, a draft pull request, and, when it stacks
//!   ([`stack_base`], which only looks inside this chain), the earlier entry's branch as the base
//!   of both its worktree and its pull request. Unstacked, the attempt takes the repository's
//!   default branch as a single loop does.
//! - **Settle.** The running entry's attempt settled: its branch and pull request are recorded,
//!   and it is `DONE` (completed) or `FAILED`, its loop with it. A failure stops the chain under
//!   `STOP` and is passed over under `SKIP`, where the next entry stacks on the last completed
//!   one, never this one. A `STALE` attempt stops the chain whatever the setting; the plan shows
//!   Needs you from its run.
//! - **Stop.** A stop found an entry running: its attempt is cancelled the way Cancel run does
//!   (`request_run_cancel`), and the entry settles `FAILED` when the attempt does.
//! - **Boundaries.** With nothing running, `PAUSING` becomes `PAUSED`, and `RUNNING` with nothing
//!   queued becomes `IDLE`.
//!
//! A loop no chain drives is watched too: its loop settles with its attempt, and a stopped loop's
//! open attempt is cancelled. One failing chain never holds up the others.
//!
//! The Mac is held awake, by one daemon-wide hold, while any loop is active or any chain runs
//! (decision 6). Every write goes through the store, which records a `chain.changed` or
//! `loop.changed` event, so clients follow along live. The loop around the step wakes on those
//! events and polls for attempts settling. At startup, [`Service::recover_chains`] marks each
//! entry a restart interrupted, settles its attempt `FAILED` and leaves its chain `PAUSED`
//! (decision 13), so the job worker never resumes it.

use std::path::PathBuf;

use ot_api::domain::{
    ChainEntryState, ChainId, ChainState, CheckoutKind, LoopId, LoopState, OnFailure, PlanId,
    PlanRun, RunId, RunStatus, StackSlot, stack_base,
};
use ot_api::{ChainDetail, ChainItem, Change};
use ot_loop::{PullRequestState, RunConfig, StartOptions};
use ot_store::{ChainEntryStart, INTERRUPTED_REASON, StoreError};
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;

use crate::Service;

/// The reason an entry the user's stop cancelled records.
pub const STOPPED_REASON: &str = "stopped: the loop was stopped while it ran";

/// The most moves one step makes in one chain; each finishes or begins an entry, so this only
/// bounds a bug.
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
    /// Cancelled by the user's stop: the chain (or loop) is already stopped.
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
                    Change::ChainChanged(_) | Change::LoopChanged(_)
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
    /// the entry it was running marked failed and interrupted, with its loop, and is left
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
        let Some(plan_id) = interrupted else {
            return Ok(());
        };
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
    /// settle what settled, cancel what a stop is waiting on, begin each chain's next entry,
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
                    Err(err) => tracing::debug!(%err, "could not keep the Mac awake for the loops"),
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
        if let Some(item) = chain.running() {
            return self.chain_watch(&chain, item).await;
        }
        match chain.chain.state {
            ChainState::Running => match chain.next_queued() {
                Some(next) => {
                    self.chain_begin(&chain, next).await?;
                    Ok(true)
                }
                None => {
                    self.store.drain_chain(id).await?;
                    Ok(false)
                }
            },
            ChainState::Pausing => {
                self.store.halt_chain(id).await?;
                Ok(false)
            }
            ChainState::Idle | ChainState::Paused | ChainState::Stopped => Ok(false),
        }
    }

    /// The running entry: cancel its attempt for a pending stop, or settle the entry once the
    /// attempt has settled.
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
        let stop_requested = chain.chain.stop_requested_at.is_some();
        if !run.status.is_settled() {
            if stop_requested && run.cancel_requested_at.is_none() {
                tracing::info!(chain_id = %id, %plan_id, run_id = %run.id, "the chain was stopped: cancelling its run");
                self.store.request_run_cancel(run.id).await?;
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
            Verdict::Stopped => {
                self.store
                    .finish_chain_entry(id, plan_id, ChainEntryState::Failed, Some(STOPPED_REASON))
                    .await?;
            }
            Verdict::Failed(reason) => {
                let after = self
                    .store
                    .finish_chain_entry(id, plan_id, ChainEntryState::Failed, Some(&reason))
                    .await?;
                if !stop_requested
                    && after.chain.settings.on_failure == OnFailure::Stop
                    && can_stop(after.chain.state)
                {
                    tracing::info!(chain_id = %id, %plan_id, %reason, "a chain entry failed: stopping the chain");
                    self.store.stop_chain(id).await?;
                }
            }
            Verdict::Stale(reason) => {
                let after = self
                    .store
                    .finish_chain_entry(id, plan_id, ChainEntryState::Failed, Some(&reason))
                    .await?;
                if can_stop(after.chain.state) {
                    tracing::warn!(chain_id = %id, %plan_id, %reason, "a chain entry went stale: stopping the chain");
                    self.store.stop_chain(id).await?;
                }
            }
        }
        Ok(true)
    }

    /// Start `next`'s attempt and mark its entry running, with the base it stacks on (within
    /// this chain only).
    async fn chain_begin(&self, chain: &ChainDetail, next: &ChainItem) -> Result<(), StoreError> {
        let id = chain.chain.id;
        let plan_id = next.entry.plan_id;
        let index = chain
            .entries
            .iter()
            .position(|item| item.entry.plan_id == plan_id)
            .unwrap_or(chain.entries.len());
        let earlier: Vec<StackSlot> = chain.entries[..index]
            .iter()
            .map(|item| StackSlot {
                plan_id: item.entry.plan_id,
                state: item.entry.state,
                repository_id: item.repository_id,
            })
            .collect();
        let settings = &chain.chain.settings;
        // Every earlier entry has finished by now, so this is the plan, not a prediction.
        let stacked = stack_base(settings.stack, next.repository_id, &earlier).and_then(|base| {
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
            // The loop `begin_chain_entry` makes, named now so the attempt knows it from the
            // start; a delegated chain's loops are capped at its parent's access.
            loop_id: Some(loop_id),
            access_cap: chain.chain.access_cap,
        };
        let run = match self.runs.start(plan_id, options).await {
            Ok(run) => run,
            Err(err) => {
                let reason = format!("its run could not start: {err}");
                tracing::warn!(chain_id = %id, %plan_id, %reason, "passing over a chain entry");
                let after = self
                    .store
                    .finish_chain_entry(id, plan_id, ChainEntryState::Skipped, Some(&reason))
                    .await?;
                if after.chain.settings.on_failure == OnFailure::Stop && can_stop(after.chain.state)
                {
                    self.store.stop_chain(id).await?;
                }
                return Ok(());
            }
        };
        let start = ChainEntryStart {
            loop_id,
            run_id: run.id,
            branch: run.branch.clone(),
            base_branch: recorded_base,
            base_plan_id,
        };
        if let Err(err) = self.store.begin_chain_entry(id, plan_id, start).await {
            // The chain moved under us (a pause or stop between the read and now), or something
            // outside it took the plan: the attempt must not go on without its entry.
            tracing::info!(chain_id = %id, %plan_id, %err, "the chain changed before its run began");
            self.store
                .settle_run(
                    run.id,
                    RunStatus::Cancelled,
                    None,
                    None,
                    None,
                    Some("the chain changed before the run began"),
                )
                .await?;
        } else {
            tracing::info!(chain_id = %id, %plan_id, run_id = %run.id, ?base_plan_id, "began a chain entry");
        }
        Ok(())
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
            if stopped && run.cancel_requested_at.is_none() {
                tracing::info!(%loop_id, %run_id, "the loop was stopped: cancelling its attempt");
                self.store.request_run_cancel(run_id).await?;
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
