//! The scheduler (plan 9be2c046, D7 to D11): the loop that fires schedules on time, and the
//! `tick` step that does all the work due at one instant.
//!
//! [`Service::scheduler_tick`] is the whole policy: it times out runs that ran too long, resumes
//! or holds usage-limited ones, fires each due schedule (on time, or as one catch-up, or recorded
//! `SKIPPED`), cleans up the per-run worktrees of runs that settled, and brings the Mac's wake and
//! hold in line (`power`). It takes the instant as an argument so tests drive it
//! with an injected [`Clock`] and never wait. The loop around it only decides how long to sleep.

use std::collections::HashSet;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use ot_api::domain::{
    DEFAULT_KEEP_WORKTREES, Destination, MisfirePolicy, Schedule, ScheduleId, ScheduleRun,
    ScheduleRunId, ScheduleRunStatus, ScheduleRunTrigger, UnixMillis, Workspace,
};
use ot_chat::scheduled_worktrees::KeepPolicy;
use ot_git::Git;
use ot_store::{LimitResolution, StoreError};
use tokio::sync::watch;

use crate::Service;

/// The longest the loop sleeps, so a wall-clock jump (the Mac slept) is noticed within a minute.
const MAX_SLEEP: Duration = Duration::from_secs(60);
/// The shortest it sleeps, so a schedule that cannot be advanced never spins the loop.
const MIN_SLEEP: Duration = Duration::from_millis(100);
/// A fire up to this late counts as on time (D7).
const ON_TIME_MS: i64 = 60_000;
/// A missed fire up to this late may run once as a catch-up (D8).
const CATCH_UP_MS: i64 = 60 * 60_000;
/// The timeout when a run's schedule is gone.
const DEFAULT_TIMEOUT_MINUTES: u32 = 15;

/// Where the scheduler gets the time from. The real one is [`SystemClock`]; tests inject a
/// [`ManualClock`] through `Config::clock`.
pub trait Clock: Send + Sync + std::fmt::Debug {
    fn now(&self) -> UnixMillis;
}

/// The system's wall clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> UnixMillis {
        UnixMillis::now()
    }
}

/// A clock that moves only when told to.
#[derive(Debug)]
pub struct ManualClock(AtomicI64);

impl ManualClock {
    #[must_use]
    pub const fn new(at: UnixMillis) -> Self {
        Self(AtomicI64::new(at.0))
    }

    pub fn set(&self, at: UnixMillis) {
        self.0.store(at.0, Ordering::SeqCst);
    }

    pub fn advance(&self, by: Duration) {
        let ms = i64::try_from(by.as_millis()).unwrap_or(i64::MAX);
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> UnixMillis {
        UnixMillis(self.0.load(Ordering::SeqCst))
    }
}

/// What one scheduler tick did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TickReport {
    /// Runs started, on time (`schedule`) or as a catch-up (`catchUp`).
    pub fired: Vec<ScheduleRun>,
    /// Fires recorded `SKIPPED`: missed, overlapping, or refused.
    pub skipped: Vec<ScheduleRun>,
    /// Runs whose turn was cancelled for running past its schedule's timeout.
    pub timed_out: Vec<ScheduleRunId>,
    /// Schedules whose per-run worktrees were cleaned up.
    pub cleaned: Vec<ScheduleId>,
    /// Continuations scheduled for usage-limited runs (`QUEUED`, with a delayed job).
    pub resumed: Vec<ScheduleRun>,
    /// Usage-limited runs the policy held, with their reason recorded.
    pub held: Vec<ScheduleRun>,
}

/// What the scheduler remembers between ticks.
#[derive(Debug, Default)]
pub(crate) struct SchedulerState {
    /// The runs that were open at the end of the last tick; one that is no longer open has
    /// settled since, so its schedule's worktrees are cleaned up.
    open: HashSet<ScheduleRunId>,
    /// Whether the first tick has run: it cleans up every schedule, for runs that settled while
    /// `otd` was off.
    started: bool,
}

/// The least context, in tokens, worth compacting between runs: below it the next run's cold start
/// costs less than the summary.
pub(crate) const COMPACT_FLOOR_TOKENS: u64 = 20_000;

/// Whether compacting right after a run pays: the next fire lands after the prompt cache is gone
/// and the session holds more than the floor.
#[must_use]
pub(crate) fn compaction_pays(
    now: UnixMillis,
    next_fire: UnixMillis,
    cache_lifetime: Duration,
    context_tokens: Option<u64>,
) -> bool {
    let gap = u128::try_from(next_fire.0.saturating_sub(now.0)).unwrap_or(0);
    gap > cache_lifetime.as_millis() && context_tokens.is_some_and(|t| t > COMPACT_FLOOR_TOKENS)
}

impl Service {
    /// Do everything due at `now`: time out overlong runs, fire or skip each due schedule, and
    /// clean up after runs that settled. A schedule that cannot be handled is logged and left for
    /// the next tick; the store error that stops the whole tick is returned.
    pub async fn scheduler_tick(&self, now: UnixMillis) -> Result<TickReport, StoreError> {
        let mut report = TickReport::default();
        self.time_out_runs(now, &mut report).await?;
        self.resolve_limited_runs(now, &mut report).await?;
        for schedule in self.store.due_schedules(now).await? {
            self.handle_due(&schedule, now, &mut report).await;
        }
        self.clean_up_settled(now, &mut report).await?;
        if let Err(err) = self.compact_settled_runs(now).await {
            tracing::warn!(%err, "could not check settled runs for compaction");
        }
        // Last, so it sees the runs this tick started and the schedules it advanced.
        if let Err(err) = self.sync_power(now).await {
            tracing::warn!(%err, "could not update the wake for scheduled runs");
        }
        Ok(report)
    }

    /// Compact between runs (plan 01a2a1b8, C1): once, for each run that settled, start the chat's
    /// compaction turn when its schedule continues one chat, asks for it, the next fire is further
    /// off than the driver's prompt cache lasts and the session holds more than
    /// [`COMPACT_FLOOR_TOKENS`]. A driver with no known lifetime is skipped silently. A run that
    /// fires while the compaction runs queues behind it like any message.
    async fn compact_settled_runs(&self, now: UnixMillis) -> Result<(), StoreError> {
        for run in self.store.runs_awaiting_compact_check().await? {
            // Decided once, whatever the answer: a failed start is not retried every tick.
            self.store.mark_run_compact_checked(run.id).await?;
            if run.status != ScheduleRunStatus::Completed {
                continue;
            }
            let Some(schedule) = self.store.get_schedule(run.schedule_id).await? else {
                continue;
            };
            let (Some(chat_id), Some(turn_id)) = (run.chat_id, run.turn_id) else {
                continue;
            };
            if schedule.draft.destination != Destination::Chat
                || !schedule.draft.compact_between_runs
            {
                continue;
            }
            let Some(lifetime) = self
                .drivers
                .get(&schedule.draft.driver)
                .and_then(|driver| driver.prompt_cache_lifetime())
            else {
                continue;
            };
            let Some(next) = schedule.next_fire_at else {
                continue;
            };
            if !compaction_pays(
                now,
                next,
                lifetime,
                self.store.turn_context_tokens(turn_id).await?,
            ) {
                continue;
            }
            // Something already waits in the chat (a later run, a person's message): compacting
            // now would only delay it.
            if self.store.active_chat_turn(chat_id).await?.is_some() {
                continue;
            }
            match self.start_compaction(chat_id).await {
                Ok(_) => {
                    tracing::info!(run = %run.id, chat = %chat_id, "compacting a scheduled chat between runs")
                }
                Err(err) => tracing::warn!(%err, run = %run.id, "could not compact between runs"),
            }
        }
        Ok(())
    }

    /// A usage-limited run resumes by itself after the reset, or is held with the reason on the
    /// run (`ot_schedule::decide`). Runs here once per limited run, within a tick of settling, and
    /// again after a restart for one `otd` never got to.
    async fn resolve_limited_runs(
        &self,
        now: UnixMillis,
        report: &mut TickReport,
    ) -> Result<(), StoreError> {
        for run in self.store.undecided_limited_runs().await? {
            match self.store.resolve_limited_run(run.id, now).await {
                Ok(Some(LimitResolution::Resumed(resumed))) => {
                    tracing::info!(run = %run.id, resume = %resumed.id, "a usage-limited run will resume");
                    report.resumed.push(*resumed);
                }
                Ok(Some(LimitResolution::Held(held))) => {
                    tracing::info!(run = %run.id, reason = ?held.held_reason, "a usage-limited run was held");
                    report.held.push(*held);
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(%err, run = %run.id, "could not resolve a usage-limited run")
                }
            }
        }
        Ok(())
    }

    /// D10: cancel the turn of a `RUNNING` run that has run past its schedule's timeout.
    async fn time_out_runs(
        &self,
        now: UnixMillis,
        report: &mut TickReport,
    ) -> Result<(), StoreError> {
        for run in self.store.open_schedule_runs().await? {
            let Some(started) = run.started_at else {
                continue;
            };
            if run.status != ScheduleRunStatus::Running || run.outcome.is_some() {
                continue;
            }
            let minutes = self
                .store
                .get_schedule(run.schedule_id)
                .await?
                .map_or(DEFAULT_TIMEOUT_MINUTES, |s| s.draft.timeout_minutes);
            if now.0.saturating_sub(started.0) <= i64::from(minutes) * 60_000 {
                continue;
            }
            match self.store.time_out_schedule_run(run.id, minutes).await {
                Ok(Some(_)) => {
                    tracing::warn!(run = %run.id, minutes, "cancelled a scheduled run that timed out");
                    report.timed_out.push(run.id);
                }
                Ok(None) => {}
                Err(err) => tracing::warn!(%err, run = %run.id, "could not time out a run"),
            }
        }
        Ok(())
    }

    /// D7 to D9 for one due schedule: fire it, run it late once, or record it skipped.
    async fn handle_due(&self, schedule: &Schedule, now: UnixMillis, report: &mut TickReport) {
        let Some(due) = schedule.next_fire_at else {
            return;
        };
        let late = now.0.saturating_sub(due.0);
        let trigger = if late <= ON_TIME_MS {
            Some(ScheduleRunTrigger::Schedule)
        } else if schedule.draft.misfire == MisfirePolicy::RunOnce && late <= CATCH_UP_MS {
            Some(ScheduleRunTrigger::CatchUp)
        } else {
            None
        };
        let skip = match trigger {
            None => Some("missed while the Mac slept or otd was off".to_owned()),
            Some(_) => match self.overlap(schedule).await {
                Ok(reason) => reason,
                Err(err) => Some(format!("could not check for an overlapping run: {err}")),
            },
        };
        let result = match (skip, trigger) {
            (None, Some(trigger)) => {
                match self
                    .store
                    .fire_schedule(schedule.id, trigger, due, now)
                    .await
                {
                    Ok(fired) => {
                        self.steer_fired_run(schedule, &fired).await;
                        report.fired.push(fired.run);
                        return;
                    }
                    // D4's cap, or a checkout that is gone: nothing to run, so say why.
                    Err(err) => {
                        tracing::warn!(%err, schedule = %schedule.id, "could not fire a schedule");
                        let reason = format!("could not start: {err}");
                        self.store
                            .record_skipped(schedule.id, due, &reason, now)
                            .await
                    }
                }
            }
            (skip, _) => {
                let reason = skip.unwrap_or_default();
                self.store
                    .record_skipped(schedule.id, due, &reason, now)
                    .await
            }
        };
        match result {
            Ok(run) => report.skipped.push(run),
            Err(err) => {
                tracing::warn!(%err, schedule = %schedule.id, "could not record a skipped run")
            }
        }
    }

    /// D9: why this fire must be skipped, if it must: its previous run is still open, or an
    /// existing checkout it works in is in use by another schedule's open run.
    pub(crate) async fn overlap(&self, schedule: &Schedule) -> Result<Option<String>, StoreError> {
        if self.store.open_schedule_run(schedule.id).await?.is_some() {
            return Ok(Some("the previous run was still running".to_owned()));
        }
        if let Workspace::Checkout { checkout_id, .. } = &schedule.draft.workspace {
            let others = self
                .store
                .open_runs_on_checkout(*checkout_id, Some(schedule.id))
                .await?;
            if !others.is_empty() {
                let name = match self.store.get_checkout(*checkout_id).await? {
                    Some(checkout) if !checkout.display_name.is_empty() => checkout.display_name,
                    Some(checkout) => checkout.path,
                    None => checkout_id.to_string(),
                };
                return Ok(Some(format!(
                    "the checkout {name} is in use by another schedule's run"
                )));
            }
        }
        Ok(None)
    }

    /// D5: after a run settles, keep the newest per-run worktrees of its schedule (its
    /// `keep_worktrees`, and none older than its `keep_days`) and remove the older safe ones. A
    /// failure is logged and never stops the scheduler.
    async fn clean_up_settled(
        &self,
        now: UnixMillis,
        report: &mut TickReport,
    ) -> Result<(), StoreError> {
        let open_runs = self.store.open_schedule_runs().await?;
        let open: HashSet<ScheduleRunId> = open_runs.iter().map(|run| run.id).collect();
        let (first, previous) = {
            let mut state = self
                .scheduler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let first = !state.started;
            state.started = true;
            (first, std::mem::replace(&mut state.open, open.clone()))
        };
        let mut schedules: Vec<ScheduleId> = Vec::new();
        if first {
            for schedule in self.store.list_schedules().await? {
                if matches!(schedule.draft.workspace, Workspace::NewWorktree { .. }) {
                    schedules.push(schedule.id);
                }
            }
        }
        for id in previous.difference(&open) {
            match self.store.get_schedule_run(*id).await {
                Ok(Some(run)) if !schedules.contains(&run.schedule_id) => {
                    schedules.push(run.schedule_id);
                }
                Ok(_) => {}
                Err(err) => tracing::warn!(%err, run = %id, "could not look up a settled run"),
            }
        }
        let git = Git::new("git");
        for id in schedules {
            // A deleted schedule still has worktrees; they keep the default count.
            let (keep, keep_days) = match self.store.get_schedule(id).await {
                Ok(Some(schedule)) => (schedule.draft.keep_worktrees, schedule.draft.keep_days),
                Ok(None) => (DEFAULT_KEEP_WORKTREES, None),
                Err(err) => {
                    tracing::warn!(%err, schedule = %id, "could not read a schedule's worktree limits");
                    continue;
                }
            };
            let policy = KeepPolicy {
                keep: usize::try_from(keep).unwrap_or(usize::MAX),
                keep_days,
                now,
            };
            match ot_chat::scheduled_worktrees::cleanup_schedule(&self.store, &git, id, policy)
                .await
            {
                Ok(removed) => {
                    if !removed.is_empty() {
                        tracing::info!(schedule = %id, removed = removed.len(), "cleaned up scheduled worktrees");
                    }
                    report.cleaned.push(id);
                }
                Err(err) => tracing::warn!(%err, schedule = %id, "worktree cleanup failed"),
            }
        }
        Ok(())
    }

    /// How long the loop sleeps from `now`: until the earliest enabled fire, within 100 ms and
    /// 60 s.
    async fn sleep_for(&self, now: UnixMillis) -> Duration {
        let until = match self.store.earliest_next_fire().await {
            Ok(Some(at)) => {
                Duration::from_millis(u64::try_from(at.0.saturating_sub(now.0)).unwrap_or(0))
            }
            Ok(None) => MAX_SLEEP,
            Err(err) => {
                tracing::warn!(%err, "could not read the next fire time");
                MAX_SLEEP
            }
        };
        until.clamp(MIN_SLEEP, MAX_SLEEP)
    }

    /// The scheduler loop: tick, sleep until the next fire (at most a minute) or until a schedule
    /// changes, repeat until `shutdown`.
    pub(crate) async fn scheduler_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let changed = self.schedule_changed();
        tracing::info!("scheduler started");
        while !*shutdown.borrow() {
            let now = self.now();
            if let Err(err) = self.scheduler_tick(now).await {
                tracing::warn!(%err, "the scheduler tick failed");
            }
            let sleep = self.sleep_for(self.now()).await;
            tokio::select! {
                () = tokio::time::sleep(sleep) => {}
                () = changed.notified() => {}
                _ = shutdown.changed() => {}
            }
        }
    }

    /// Run the scheduler on its own task until `shutdown` is `true`. [`Service::spawn_worker`]
    /// starts it with the other background tasks; tests start it alone.
    pub fn spawn_scheduler(&self, shutdown: watch::Receiver<bool>) -> tokio::task::JoinHandle<()> {
        let service = self.clone();
        tokio::spawn(async move { service.scheduler_loop(shutdown).await })
    }
}

#[cfg(test)]
mod compact_tests {
    use super::*;

    const CACHE: Duration = Duration::from_secs(300);

    #[test]
    fn compaction_pays_only_past_the_cache_and_over_the_floor() {
        let now = UnixMillis(1_000_000);
        let after = |secs: i64| UnixMillis(now.0 + secs * 1000);
        let big = Some(COMPACT_FLOOR_TOKENS + 1);
        assert!(compaction_pays(now, after(3600), CACHE, big));
        // Within the lifetime: the next run still reads the cache.
        assert!(!compaction_pays(now, after(120), CACHE, big));
        // Under the floor, at it, or unknown: not worth a summary.
        assert!(!compaction_pays(now, after(3600), CACHE, Some(5_000)));
        assert!(!compaction_pays(
            now,
            after(3600),
            CACHE,
            Some(COMPACT_FLOOR_TOKENS)
        ));
        assert!(!compaction_pays(now, after(3600), CACHE, None));
    }
}
