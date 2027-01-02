//! The scheduler (plan 9be2c046, D7 to D11): the loop that fires automations on time, and the
//! `tick` step that does all the work due at one instant.
//!
//! [`Service::scheduler_tick`] is the whole policy: it deals with the commands a restart cut off
//! (`command_resume`, once), times out runs that ran too long, resumes
//! or holds usage-limited ones, starts the runs whose turn has come (`automation_queue`), fires each due automation (on time, or as one catch-up, or recorded
//! `SKIPPED`), cleans up the per-run worktrees of runs that settled, and brings the Mac's wake and
//! hold in line (`power`). It takes the instant as an argument so tests drive it
//! with an injected [`Clock`] and never wait. The loop around it only decides how long to sleep.

use std::collections::HashSet;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use ot_api::domain::{
    Automation, AutomationId, AutomationRun, AutomationRunId, AutomationRunStatus,
    AutomationRunTrigger, DEFAULT_KEEP_WORKTREES, Destination, MisfirePolicy, UnixMillis,
    Workspace,
};
use ot_chat::automation_worktrees::KeepPolicy;
use ot_git::Git;
use ot_store::{Change, ChatStreamItem, EntityChanged, LimitResolution, StoreError};
use tokio::sync::{broadcast, watch};

use crate::Service;
use crate::automation_queue::Admission;
use crate::command_runs::{Fired, Stop};

/// The longest the loop sleeps, so a wall-clock jump (the Mac slept) is noticed within a minute.
const MAX_SLEEP: Duration = Duration::from_secs(60);
/// The shortest it sleeps, so an automation that cannot be advanced never spins the loop.
const MIN_SLEEP: Duration = Duration::from_millis(100);
/// A fire up to this late counts as on time (D7).
const ON_TIME_MS: i64 = 60_000;
/// A missed fire up to this late may run once as a catch-up (D8).
const CATCH_UP_MS: i64 = 60 * 60_000;
/// The timeout when a run's automation is gone.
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
    /// Runs started, on time (`automation`), as a catch-up (`catchUp`) or once their turn came.
    pub fired: Vec<AutomationRun>,
    /// Fires recorded to wait their turn (`automation_queue`).
    pub queued: Vec<AutomationRun>,
    /// Fires recorded `SKIPPED`: missed, overlapping, or refused.
    pub skipped: Vec<AutomationRun>,
    /// Runs whose turn was cancelled, or command stopped, for running past its automation's timeout.
    pub timed_out: Vec<AutomationRunId>,
    /// Automations whose per-run worktrees were cleaned up.
    pub cleaned: Vec<AutomationId>,
    /// Continuations scheduled for usage-limited runs (`QUEUED`, with a delayed job).
    pub resumed: Vec<AutomationRun>,
    /// Usage-limited runs the policy held, with their reason recorded.
    pub held: Vec<AutomationRun>,
}

/// What the scheduler remembers between ticks.
#[derive(Debug, Default)]
pub(crate) struct SchedulerState {
    /// The runs that were open at the end of the last tick; one that is no longer open has
    /// settled since, so its automation's worktrees are cleaned up.
    open: HashSet<AutomationRunId>,
    /// Whether the first tick has run: it cleans up every automation, for runs that settled while
    /// `otd` was off.
    started: bool,
    /// Whether the commands an earlier `otd` left open were dealt with (`command_resume`).
    pub(crate) commands_recovered: bool,
    /// Usage-limited runs' continuations that got a place under the overall limit and have not
    /// started yet (`automation_queue`).
    pub(crate) admitted_resumes: HashSet<AutomationRunId>,
    /// When what is past its time was last looked for (`command_cleanup`).
    pub(crate) expired_swept: Option<UnixMillis>,
}

/// The least conversation, in tokens, worth compacting between runs: below it the next run's cold
/// start costs less than the summary. The agent's fixed prompt (its instructions and tool
/// definitions, 28,000 tokens for a bare Claude Code) does not count: a compaction leaves it as it is.
pub(crate) const COMPACT_FLOOR_TOKENS: u64 = 20_000;

/// Whether compacting right after a run pays: the next fire lands after the prompt cache is gone
/// and the conversation is over the floor. `context_tokens` is the last call's whole prompt, as the
/// agent reported it; unknown, nothing is compacted. `conversation_bytes` is what the session holds
/// of the conversation ([`ot_store::Store::session_conversation_bytes`]), counted as tokens the way
/// a handoff is and never as more than the whole prompt.
#[must_use]
pub(crate) fn compaction_pays(
    now: UnixMillis,
    next_fire: UnixMillis,
    cache_lifetime: Duration,
    context_tokens: Option<u64>,
    conversation_bytes: u64,
) -> bool {
    let gap = u128::try_from(next_fire.0.saturating_sub(now.0)).unwrap_or(0);
    let conversation = conversation_bytes / ot_chat::handoff::BYTES_PER_TOKEN as u64;
    gap > cache_lifetime.as_millis()
        && context_tokens.is_some_and(|context| context.min(conversation) > COMPACT_FLOOR_TOKENS)
}

impl Service {
    /// Do everything due at `now`: time out overlong runs, fire or skip each due automation, and
    /// clean up after runs that settled. An automation that cannot be handled is logged and left for
    /// the next tick; the store error that stops the whole tick is returned.
    pub async fn scheduler_tick(&self, now: UnixMillis) -> Result<TickReport, StoreError> {
        // First, so it is in force from startup and nothing below can keep it from its turn.
        self.sync_keep_awake();
        let mut report = TickReport::default();
        // Before anything else looks at the open runs.
        if let Err(err) = self.recover_commands(now).await {
            tracing::warn!(%err, "could not deal with the commands an earlier otd left");
        }
        // Before the timeouts, which leave out a run that waits on a question.
        if let Err(err) = self.sync_waiting_runs(now).await {
            tracing::warn!(%err, "could not check the questions runs wait on");
        }
        self.time_out_runs(now, &mut report).await?;
        self.resolve_limited_runs(now, &mut report).await?;
        // Before what is due now, which fired later.
        if let Err(err) = self.start_waiting_runs(now, &mut report).await {
            tracing::warn!(%err, "could not start the runs that wait their turn");
        }
        for automation in self.store.due_automations(now).await? {
            self.handle_due(&automation, now, &mut report).await;
        }
        self.clean_up_settled(now, &mut report).await?;
        self.sweep_expired(now).await;
        if let Err(err) = self.compact_settled_runs(now).await {
            tracing::warn!(%err, "could not check settled runs for compaction");
        }
        // Last, so it sees the runs this tick started and the automations it advanced.
        if let Err(err) = self.sync_power(now).await {
            tracing::warn!(%err, "could not update the wake for automation runs");
        }
        Ok(report)
    }

    /// Compact between runs (plan 01a2a1b8, C1): once, for each run that settled, start the chat's
    /// compaction turn when its automation continues one chat, asks for it, the next fire is further
    /// off than the driver's prompt cache lasts and its conversation is over
    /// [`COMPACT_FLOOR_TOKENS`]. A driver with no known lifetime is skipped silently. A run that
    /// fires while the compaction runs queues behind it like any message.
    async fn compact_settled_runs(&self, now: UnixMillis) -> Result<(), StoreError> {
        for run in self.store.runs_awaiting_compact_check().await? {
            // Decided once, whatever the answer: a failed start is not retried every tick.
            self.store.mark_run_compact_checked(run.id).await?;
            if run.status != AutomationRunStatus::Completed {
                continue;
            }
            let Some(automation) = self.store.get_automation(run.automation_id).await? else {
                continue;
            };
            let (Some(chat_id), Some(turn_id)) = (run.chat_id, run.turn_id) else {
                continue;
            };
            if automation.draft.destination != Destination::Chat
                || !automation.draft.compact_between_runs
            {
                continue;
            }
            let Some(lifetime) = self
                .drivers
                .get(&automation.draft.driver)
                .and_then(|driver| driver.prompt_cache_lifetime())
            else {
                continue;
            };
            let Some(next) = automation.next_fire_at else {
                continue;
            };
            if !compaction_pays(
                now,
                next,
                lifetime,
                self.store.turn_context_tokens(turn_id).await?,
                self.store.session_conversation_bytes(chat_id).await?,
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
                    tracing::info!(run = %run.id, chat = %chat_id, "compacting an automation's chat between runs")
                }
                Err(err) => tracing::warn!(%err, run = %run.id, "could not compact between runs"),
            }
        }
        Ok(())
    }

    /// A usage-limited run resumes by itself after the reset, or is held with the reason on the
    /// run (`ot_automation::decide`). Runs here once per limited run, within a tick of settling, and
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

    /// D10: cancel the turn, or stop the command, of a `RUNNING` run that has run past its
    /// automation's timeout.
    async fn time_out_runs(
        &self,
        now: UnixMillis,
        report: &mut TickReport,
    ) -> Result<(), StoreError> {
        for run in self.store.open_automation_runs().await? {
            // Time spent waiting on a question does not count, and a `WAITING` run is not timed.
            let Some(running) = run.running_ms(now) else {
                continue;
            };
            if run.status != AutomationRunStatus::Running || run.outcome.is_some() {
                // A command whose timeout was written and whose otd then went away.
                if run.command.is_some() && run.outcome.is_some() {
                    self.stop_command(run.id, Stop::TimedOut).await?;
                }
                continue;
            }
            let minutes = self
                .store
                .get_automation(run.automation_id)
                .await?
                .map_or(DEFAULT_TIMEOUT_MINUTES, |s| s.draft.timeout_minutes);
            if running <= i64::from(minutes) * 60_000 {
                continue;
            }
            match self.store.time_out_automation_run(run.id, minutes).await {
                Ok(Some(_)) => {
                    tracing::warn!(run = %run.id, minutes, "cancelled an automation run that timed out");
                    if run.command.is_some() {
                        self.stop_command(run.id, Stop::TimedOut).await?;
                    }
                    report.timed_out.push(run.id);
                }
                Ok(None) => {}
                Err(err) => tracing::warn!(%err, run = %run.id, "could not time out a run"),
            }
        }
        Ok(())
    }

    /// D7 to D9 for one due automation: fire it, run it late once, put it in line, or record it
    /// skipped.
    async fn handle_due(&self, automation: &Automation, now: UnixMillis, report: &mut TickReport) {
        let Some(due) = automation.next_fire_at else {
            return;
        };
        let late = now.0.saturating_sub(due.0);
        let trigger = if late <= ON_TIME_MS {
            Some(AutomationRunTrigger::Schedule)
        } else if automation.draft.misfire == MisfirePolicy::RunOnce && late <= CATCH_UP_MS {
            Some(AutomationRunTrigger::CatchUp)
        } else {
            None
        };
        let _starting = self.start_lock().await;
        let reason = match trigger {
            None => "missed while the Mac slept or otd was off".to_owned(),
            Some(trigger) => match self.fire_or_skip(automation, trigger, due, now).await {
                Ok(Fired::Prompt(fired)) => return report.fired.push(fired.run),
                Ok(Fired::Command(run)) => return report.fired.push(*run),
                Ok(Fired::Waiting(run)) => return report.queued.push(*run),
                Err(reason) => reason,
            },
        };
        match self
            .store
            .record_skipped(automation.id, due, &reason, now)
            .await
        {
            Ok(run) => report.skipped.push(run),
            Err(err) => {
                tracing::warn!(%err, automation = %automation.id, "could not record a skipped run")
            }
        }
    }

    /// Start one due fire or put it in line, or say why it is skipped.
    async fn fire_or_skip(
        &self,
        automation: &Automation,
        trigger: AutomationRunTrigger,
        due: UnixMillis,
        now: UnixMillis,
    ) -> Result<Fired, String> {
        match self.automation_agent_refusal(automation).await {
            Ok(None) => {}
            Ok(Some(why)) => return Err(why),
            Err(err) => {
                return Err(format!("could not read which agents are turned on: {err}"));
            }
        }
        let admission = self
            .admission(automation)
            .await
            .map_err(|err| format!("could not check for an overlapping run: {err}"))?;
        let fired = match admission {
            Admission::Start => self.fire(automation, trigger, due, now, false).await,
            Admission::Wait(why) => {
                self.fire_later(automation, trigger, due, now, false, &why)
                    .await
            }
            Admission::Skip(why) => return Err(why),
        };
        // D4's cap, or a checkout that is gone: nothing to run, so say why.
        fired.map_err(|err| {
            tracing::warn!(%err, automation = %automation.id, "could not fire an automation");
            format!("could not start: {err}")
        })
    }

    /// D5: after a run settles, keep the newest per-run worktrees of its automation (its
    /// `keep_worktrees`, and none older than its `keep_days`) and remove the older safe ones. A
    /// failure is logged and never stops the scheduler.
    async fn clean_up_settled(
        &self,
        now: UnixMillis,
        report: &mut TickReport,
    ) -> Result<(), StoreError> {
        let open_runs = self.store.open_automation_runs().await?;
        let open: HashSet<AutomationRunId> = open_runs.iter().map(|run| run.id).collect();
        let (first, previous) = {
            let mut state = self
                .scheduler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let first = !state.started;
            state.started = true;
            (first, std::mem::replace(&mut state.open, open.clone()))
        };
        let mut automations: Vec<AutomationId> = Vec::new();
        if first {
            for automation in self.store.list_automations().await? {
                if matches!(automation.draft.workspace, Workspace::NewWorktree { .. }) {
                    automations.push(automation.id);
                }
            }
        }
        for id in previous.difference(&open) {
            match self.store.get_automation_run(*id).await {
                Ok(Some(run)) if !automations.contains(&run.automation_id) => {
                    automations.push(run.automation_id);
                }
                Ok(_) => {}
                Err(err) => tracing::warn!(%err, run = %id, "could not look up a settled run"),
            }
        }
        let git = Git::new("git");
        for id in automations {
            // A deleted automation still has worktrees; they keep the default count.
            let (keep, keep_days) = match self.store.get_automation(id).await {
                Ok(Some(automation)) => {
                    (automation.draft.keep_worktrees, automation.draft.keep_days)
                }
                Ok(None) => (DEFAULT_KEEP_WORKTREES, None),
                Err(err) => {
                    tracing::warn!(%err, automation = %id, "could not read an automation's worktree limits");
                    continue;
                }
            };
            let policy = KeepPolicy {
                keep: usize::try_from(keep).unwrap_or(usize::MAX),
                keep_days,
                now,
            };
            match ot_chat::automation_worktrees::cleanup_automation(&self.store, &git, id, policy)
                .await
            {
                Ok(removed) => {
                    if !removed.is_empty() {
                        tracing::info!(automation = %id, removed = removed.len(), "cleaned up automation worktrees");
                    }
                    report.cleaned.push(id);
                }
                Err(err) => tracing::warn!(%err, automation = %id, "worktree cleanup failed"),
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

    /// The scheduler loop: tick, sleep until the next fire (at most a minute), until an automation
    /// changes or until a run does while others wait their turn, repeat until `shutdown`.
    pub(crate) async fn scheduler_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let changed = self.automation_changed();
        let mut runs = self.store.subscribe_changes();
        let mut chats = self.store.subscribe_chat_list();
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
                () = self.run_changed_with_others_waiting(&mut runs) => {}
                () = self.chat_gave_up_its_place(&mut chats) => {}
                _ = shutdown.changed() => {}
            }
        }
    }

    /// Return once an automation run has changed while any run waits its turn: it may have settled.
    async fn run_changed_with_others_waiting(
        &self,
        changes: &mut broadcast::Receiver<EntityChanged>,
    ) {
        loop {
            match changes.recv().await {
                Ok(EntityChanged {
                    change: Change::AutomationRunChanged(_),
                    ..
                })
                | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Ok(_) => continue,
                // Never: the store this service holds is the sender.
                Err(broadcast::error::RecvError::Closed) => return std::future::pending().await,
            }
            if self
                .store
                .waiting_automation_runs()
                .await
                .is_ok_and(|waiting| !waiting.is_empty())
            {
                return;
            }
        }
    }

    /// Return once a chat waits for the user while automation runs wait for the overall limit: the
    /// run in it may have given up its place, and the run itself does not change.
    async fn chat_gave_up_its_place(&self, chats: &mut broadcast::Receiver<ChatStreamItem>) {
        loop {
            match chats.recv().await {
                Ok(ChatStreamItem::ListChanged(item)) if item.attention.is_waiting() => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Closed) => return std::future::pending().await,
            }
            if self
                .automation_limit()
                .await
                .is_ok_and(|limit| limit.is_some())
                && self
                    .store
                    .waiting_automation_runs()
                    .await
                    .is_ok_and(|waiting| !waiting.is_empty())
            {
                return;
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

    const NOW: UnixMillis = UnixMillis(1_000_000);
    /// The bytes counted as one token over the floor.
    const LARGE: u64 = (COMPACT_FLOOR_TOKENS + 1) * ot_chat::handoff::BYTES_PER_TOKEN as u64;

    fn after(secs: i64) -> UnixMillis {
        UnixMillis(NOW.0 + secs * 1000)
    }

    #[test]
    fn a_large_conversation_pays_only_past_the_cache_lifetime() {
        assert!(compaction_pays(
            NOW,
            after(3600),
            CACHE,
            Some(90_000),
            LARGE
        ));
        // Within the lifetime: the next run still reads the cache.
        assert!(!compaction_pays(
            NOW,
            after(120),
            CACHE,
            Some(90_000),
            LARGE
        ));
    }

    /// Seen live: one one-word turn of Claude Code reported 27,975 tokens, all but a few of them its
    /// own prompt.
    #[test]
    fn a_short_conversation_under_a_large_fixed_prompt_does_not_pay() {
        for bytes in [0, 40, LARGE - 3] {
            assert!(
                !compaction_pays(NOW, after(3600), CACHE, Some(27_975), bytes),
                "{bytes}"
            );
        }
    }

    #[test]
    fn a_small_or_unknown_context_does_not_pay_whatever_is_stored() {
        for context in [None, Some(5_000), Some(COMPACT_FLOOR_TOKENS)] {
            assert!(
                !compaction_pays(NOW, after(3600), CACHE, context, 10 * LARGE),
                "{context:?}"
            );
        }
    }
}
