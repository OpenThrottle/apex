//! The steps of a command run (`ot step`, plan 735b50a9): what a script saves so that running it
//! again skips what it already did.
//!
//! `ot step` runs the command itself, in the script's own process group; `otd` only answers
//! whether to run it and keeps the result. A name is held while its command runs, in memory
//! ([`CommandRuns::hold_step`]), and noted in the store for the `otd` after a crash, which has to
//! know whether a run that waits on a question was also working ([`crate::command_resume`]).

use std::time::Duration;

use ot_agents::process::STOP_GRACE;
use ot_api::domain::{AutomationRunId, CommandStepFailure};
use ot_api::{Base64Bytes, CommandStepCall, CommandStepEnd, CommandStepStart};
use ot_store::StoreError;

use crate::Service;
use crate::command_runs::{DRAIN_LIMIT, Stop};

/// The longest name of a step or a question.
const NAME_MAX: usize = 200;

/// Why `name` cannot name a `what`: a step or a question.
pub(crate) fn bad_name(what: &str, name: &str) -> Option<String> {
    if name.trim().is_empty() {
        Some(format!("a {what} needs a name"))
    } else if name.chars().count() > NAME_MAX {
        Some(format!("a {what}'s name has at most {NAME_MAX} characters"))
    } else if name.chars().any(char::is_control) {
        Some(format!("a {what}'s name cannot hold control characters"))
    } else {
        None
    }
}

impl Service {
    /// Say whether to run a step, and hold its name when so.
    pub(crate) async fn start_step(
        &self,
        step: &CommandStepCall,
    ) -> Result<CommandStepStart, StoreError> {
        if let Some(why) = bad_name("step", &step.name) {
            return Err(StoreError::Invalid(why));
        }
        if let Some(finished) = self.finished_step(step).await? {
            return Ok(finished);
        }
        self.commands
            .hold_step(step.run_id, &step.name, step.pid)
            .map_err(StoreError::Invalid)?;
        // It may have finished between the look and the hold.
        let started = match self.finished_step(step).await {
            Ok(None) => self
                .store
                .open_command_step(step.run_id, &step.name, self.now())
                .await
                .map(|()| CommandStepStart::Run),
            Ok(Some(finished)) => Ok(finished),
            Err(err) => Err(err),
        };
        if !matches!(started, Ok(CommandStepStart::Run)) {
            self.commands
                .release_step(step.run_id, &step.name, step.pid);
        }
        started
    }

    /// The step's saved output, if it has finished. With another command it stops the run (C15).
    async fn finished_step(
        &self,
        step: &CommandStepCall,
    ) -> Result<Option<CommandStepStart>, StoreError> {
        let (run_id, name) = (step.run_id, step.name.as_str());
        let Some(saved) = self.store.get_command_step(run_id, name).await? else {
            return Ok(None);
        };
        self.commands.running(run_id).map_err(StoreError::Invalid)?;
        if saved.command == step.command {
            return Ok(Some(CommandStepStart::Finished {
                output: Base64Bytes(saved.output),
                truncated: saved.output_truncated,
            }));
        }
        self.store.mark_step_changed(run_id, name).await?;
        self.commands.stop(run_id, Stop::StepChanged);
        self.stop_command_chats(run_id).await;
        self.stopped(run_id).await;
        Err(StoreError::Invalid(format!(
            "step {name:?} already finished with a different command, so the run was stopped"
        )))
    }

    /// Wait until a stopped run's processes are gone, so that an answer never lets its script take
    /// another line first.
    pub(crate) async fn stopped(&self, run_id: AutomationRunId) {
        let _ = tokio::time::timeout(STOP_GRACE + DRAIN_LIMIT, async {
            while self.commands.is_live(run_id) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    }

    /// Save a step that finished, or record that it failed, and let go of its name.
    pub(crate) async fn end_step(
        &self,
        step: CommandStepCall,
        end: CommandStepEnd,
    ) -> Result<(), StoreError> {
        let CommandStepCall {
            run_id,
            name,
            command,
            pid,
        } = step;
        if !self.commands.holds_step(run_id, &name, pid) {
            return Err(StoreError::Invalid(format!(
                "step {name:?} is not running in that run"
            )));
        }
        let now = self.now();
        let recorded = match end {
            CommandStepEnd::Finished { output, truncated } => self
                .store
                .save_command_step(run_id, &name, &command, &output.0, truncated, now)
                .await
                .map(drop),
            CommandStepEnd::Failed { exit_code } => {
                self.store
                    .record_step_failure(&CommandStepFailure {
                        run_id,
                        name: name.clone(),
                        command,
                        exit_code,
                        failed_at: now,
                    })
                    .await
            }
        };
        // Only now, so whoever takes the name next sees what was saved.
        self.commands.release_step(run_id, &name, pid);
        recorded
    }
}
