//! Command runs that run again (plan 735b50a9, C2, C7, C14): the ones a restart cut off, and the
//! ones a person resumes or starts over.
//!
//! Resuming is running the line again from the top, in the folder it started in, with the same
//! event file; `ot step` gives a finished step's output back. Whoever asks for it, the run is put
//! in line (`automation_queue`) and starts when its automation has room, so nothing here starts a
//! process.
//!
//! **After a restart** ([`Service::recover_commands`], in the scheduler's first tick) every
//! command run left `RUNNING` or `WAITING` was cut off: this `otd` has none of them. What is left of
//! its process group is stopped first, so two copies never run together. Then it does as its
//! automation says ([`IfInterrupted`]).
//!
//! A leftover group is told by its leader's pid *and* start time. With the leader gone, its
//! children still hold the group's id, which the system gives to no new process meanwhile; only
//! a restart of the machine since makes such a group somebody else's.

use std::path::Path;

use ot_agents::process::{group_alive, stop_orphan_group};
use ot_api::domain::{
    ApprovalState, Automation, AutomationRun, AutomationRunId, AutomationRunStatus, IfInterrupted,
    MAX_AUTO_RESUMES, UnixMillis,
};
use ot_store::{CommandEnd, ResumedBy, StoreError};
use tokio::task::JoinSet;

use crate::Service;

/// How far apart two readings of one process's start time may be: they are whole seconds, and on
/// Linux are worked out from the time since the machine started.
const START_SLACK_MS: i64 = 2_000;
/// How much earlier than the machine's start a process recorded before it may seem, as setting the
/// clock moves the one and not the other.
const BOOT_SLACK_MS: i64 = 60_000;

/// Whether something of the group the process `pid` led, which started at `started_at`, still runs.
fn is_leftover(pid: u32, started_at: UnixMillis) -> bool {
    match ot_host::process_started_at(pid) {
        Some(at) => (at.0 - started_at.0).abs() <= START_SLACK_MS,
        None => {
            group_alive(pid)
                && ot_host::booted_at().is_none_or(|boot| boot.0 <= started_at.0 + BOOT_SLACK_MS)
        }
    }
}

/// Stop what an earlier `otd` left running of a command run.
pub(crate) async fn stop_leftover(run: &AutomationRun) -> Result<(), String> {
    let process = run
        .command
        .as_ref()
        .and_then(|command| Some((command.pid?, command.process_started_at?)));
    let Some((pid, _)) = process.filter(|(pid, at)| is_leftover(*pid, *at)) else {
        return Ok(());
    };
    tracing::info!(run = %run.id, pid, "stopping a command an earlier otd left running");
    if stop_orphan_group(pid).await {
        Ok(())
    } else {
        Err(format!("its processes (group {pid}) could not be stopped"))
    }
}

impl Service {
    /// Settle or resume every command run an earlier `otd` left running, once per start.
    pub(crate) async fn recover_commands(&self, now: UnixMillis) -> Result<(), StoreError> {
        let recovered = |set: bool| {
            let mut state = self
                .scheduler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.commands_recovered |= set;
            state.commands_recovered
        };
        if recovered(false) || self.commands.is_closed() {
            return Ok(());
        }
        // Nobody starts a run, or resumes one of these, meanwhile.
        let _starting = self.start_lock().await;
        let mut stopping = JoinSet::new();
        for run in self.store.open_automation_runs().await? {
            // One still `QUEUED` had not started: `start_waiting_runs` puts it back in line.
            if run.command.is_some()
                && run.status != AutomationRunStatus::Queued
                && !self.commands.is_live(run.id)
            {
                stopping.spawn(async move { (stop_leftover(&run).await, run) });
            }
        }
        for (stopped, run) in stopping.join_all().await {
            self.recover_command(&run, stopped, now).await?;
        }
        recovered(true);
        Ok(())
    }

    /// What becomes of one run a restart cut off, whose processes are gone if `stopped`.
    async fn recover_command(
        &self,
        run: &AutomationRun,
        stopped: Result<(), String>,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let settle = async |status, outcome: Option<String>| {
            tracing::info!(run = %run.id, %status, ?outcome, "a restart ended a command run");
            let end = CommandEnd {
                status,
                exit_code: None,
                outcome,
            };
            self.store.settle_command_run(run.id, &end, now).await
        };
        if run.outcome.is_some() {
            // It was being stopped for its timeout or a changed step, which is written already.
            settle(AutomationRunStatus::Failed, None).await?;
            return Ok(());
        }
        let automation = self.store.get_automation(run.automation_id).await?;
        let by_itself = automation
            .as_ref()
            .is_some_and(|s| s.draft.if_interrupted == IfInterrupted::Resume);
        let counted = !self.store.command_only_waited(run.id).await?;
        let resumes = run.command.as_ref().map_or(0, |c| c.resume_count);
        let refused = match &automation {
            Some(automation) => stopped.and_then(|()| self.can_run_again(automation, run)),
            None => Err("its automation is gone".to_owned()),
        };
        let outcome = match refused {
            _ if !by_itself && run.status == AutomationRunStatus::Waiting => {
                "interrupted: otd stopped while it waited for an answer".to_owned()
            }
            _ if !by_itself => "interrupted: otd stopped while it ran".to_owned(),
            Err(why) => format!("interrupted, and could not resume: {why}"),
            Ok(()) if counted && resumes >= MAX_AUTO_RESUMES => format!(
                "interrupted again after {MAX_AUTO_RESUMES} automatic resumes, so it was not resumed"
            ),
            Ok(()) => {
                tracing::info!(run = %run.id, counted, "resuming a command run a restart cut off");
                self.store
                    .resume_command_run(run.id, ResumedBy::Restart { counted }, now)
                    .await?;
                return Ok(());
            }
        };
        settle(AutomationRunStatus::Interrupted, Some(outcome)).await?;
        Ok(())
    }

    /// Whether a run can go back to its folder and its event; if not, why, for the user.
    fn can_run_again(&self, automation: &Automation, run: &AutomationRun) -> Result<(), String> {
        if automation.deleted_at.is_some() {
            return Err("its automation was deleted".to_owned());
        }
        if automation.approval_state == ApprovalState::Pending {
            return Err("its automation waits for approval".to_owned());
        }
        // A run that never got a folder makes one, as a new run does.
        if let Some(folder) = &run.checkout_path
            && !Path::new(folder).is_dir()
        {
            return Err(format!("the folder {folder} no longer exists"));
        }
        self.keep_event(automation, run)
    }

    /// The run and its automation, when a person may run it again.
    async fn ended_badly(
        &self,
        run_id: AutomationRunId,
    ) -> Result<(AutomationRun, Automation), StoreError> {
        let run = self
            .store
            .get_automation_run(run_id)
            .await?
            .ok_or(StoreError::NotFound("automation run"))?;
        if run.command.is_none() {
            return Err(StoreError::Invalid(
                "only a command's run can be run again".to_owned(),
            ));
        }
        if !matches!(
            run.status,
            AutomationRunStatus::Failed
                | AutomationRunStatus::Interrupted
                | AutomationRunStatus::Cancelled
        ) {
            return Err(StoreError::Invalid(format!(
                "only a run that failed, was cancelled or was interrupted can be run again; this one is {}",
                run.status
            )));
        }
        let automation = self
            .store
            .get_automation(run.automation_id)
            .await?
            .ok_or(StoreError::NotFound("automation"))?;
        self.can_run_again(&automation, &run)
            .map_err(StoreError::Invalid)?;
        self.check_room(automation.id).await?;
        Ok((run, automation))
    }

    /// Resume a run that ended badly, for a person: from the top, skipping its finished steps.
    pub(crate) async fn resume_command(
        &self,
        run_id: AutomationRunId,
    ) -> Result<AutomationRun, StoreError> {
        let starting = self.start_lock().await;
        let (run, _) = self.ended_badly(run_id).await?;
        if let Some(step) = run.command.as_ref().and_then(|c| c.changed_step.as_ref()) {
            return Err(StoreError::Invalid(format!(
                "step or question {step:?} changed after it was done, so the run can only be started over"
            )));
        }
        if run
            .command
            .is_some_and(|command| command.cleaned_at.is_some())
        {
            return Err(StoreError::Invalid(
                "the run's finished steps were deleted after 30 days, so it can only be started over"
                    .to_owned(),
            ));
        }
        self.store
            .resume_command_run(run_id, ResumedBy::Person, self.now())
            .await?
            .ok_or_else(|| StoreError::Invalid("the run was just resumed".to_owned()))?;
        drop(starting);
        self.start_again(run_id).await
    }

    /// Start a run that ended badly over, for a person: a new run with its event and none of its
    /// steps.
    pub(crate) async fn start_command_over(
        &self,
        run_id: AutomationRunId,
    ) -> Result<AutomationRun, StoreError> {
        let starting = self.start_lock().await;
        let (old, _) = self.ended_badly(run_id).await?;
        let new_id = AutomationRunId::new_v7();
        self.copy_event(old.id, new_id)
            .map_err(|err| StoreError::Invalid(format!("could not copy its event file: {err}")))?;
        let made = self
            .store
            .start_command_over(&old, new_id, self.now())
            .await;
        if let Err(err) = made {
            let _ = std::fs::remove_file(self.command_event(new_id));
            return Err(err);
        }
        drop(starting);
        self.start_again(new_id).await
    }

    /// Start a run just put in line if it has room, and return it as it is then.
    async fn start_again(&self, run_id: AutomationRunId) -> Result<AutomationRun, StoreError> {
        let mut report = crate::scheduler::TickReport::default();
        self.start_waiting_runs(self.now(), &mut report).await?;
        // The scheduler keeps the Mac awake while it runs.
        self.automation_changed().notify_one();
        self.store
            .get_automation_run(run_id)
            .await?
            .ok_or(StoreError::NotFound("automation run"))
    }
}
