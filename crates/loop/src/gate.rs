//! The run's gate record (OT plan 01a26736): what each task's validation and the final gate
//! found, kept as data while the run goes so the pull request's Testing section and the app can
//! be built from it rather than from plan-output lines.

use std::sync::{Mutex, MutexGuard, PoisonError};

use ot_store::domain::{
    CommandOutcome, FinalGate, GateCommand, GateRecord, GateScope, TaskCheck, TaskCheckOutcome,
    TaskId,
};

/// The record an attempt fills in, shared by the runner's `&Ctx` methods.
#[derive(Debug, Default)]
pub(crate) struct GateLog(Mutex<GateRecord>);

impl GateLog {
    /// Start from what earlier attempts of the run recorded.
    pub(crate) fn new(earlier: Option<GateRecord>) -> Self {
        Self(Mutex::new(earlier.unwrap_or_default()))
    }

    fn lock(&self) -> MutexGuard<'_, GateRecord> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The record as it is now.
    pub(crate) fn snapshot(&self) -> GateRecord {
        self.lock().clone()
    }

    /// The commit the run ends on.
    pub(crate) fn set_head(&self, head: Option<&str>) {
        self.lock().head_sha = head.map(str::to_owned);
    }

    /// A task's validation ended as `outcome`, having run `commands`.
    pub(crate) fn task(
        &self,
        task_id: TaskId,
        title: &str,
        outcome: TaskCheckOutcome,
        commands: Vec<String>,
    ) {
        self.lock().record_task(TaskCheck {
            task_id,
            title: title.trim().to_owned(),
            outcome,
            commands,
        });
    }

    /// The final gate starts a run of `commands`: each is not run yet, and keeps the fix turns an
    /// earlier run of the gate gave it.
    pub(crate) fn final_begin(&self, commands: &[String]) {
        let mut record = self.lock();
        let gate = record.final_gate.get_or_insert_with(FinalGate::default);
        let earlier = std::mem::take(&mut gate.commands);
        gate.commands = commands
            .iter()
            .map(|command| GateCommand {
                command: command.clone(),
                outcome: CommandOutcome::NotRun,
                scope: None,
                fix_turns: earlier
                    .iter()
                    .find(|e| &e.command == command)
                    .map_or(0, |e| e.fix_turns),
            })
            .collect();
        gate.passed = false;
        gate.error = None;
    }

    /// The final gate's command at `index` ended; `output` is what it printed, read for its scope.
    pub(crate) fn final_command(&self, index: usize, passed: bool, output: &str) {
        let mut record = self.lock();
        if let Some(command) = record
            .final_gate
            .as_mut()
            .and_then(|gate| gate.commands.get_mut(index))
        {
            command.outcome = if passed {
                CommandOutcome::Passed
            } else {
                CommandOutcome::Failed
            };
            command.scope = scope_of(output);
        }
    }

    /// The agent is given a fix turn for the red final gate: it counts for the gate and for the
    /// command that failed.
    pub(crate) fn final_fix_turn(&self) {
        let mut record = self.lock();
        let gate = record.final_gate.get_or_insert_with(FinalGate::default);
        gate.fix_turns += 1;
        if let Some(failed) = gate
            .commands
            .iter_mut()
            .find(|c| c.outcome == CommandOutcome::Failed)
        {
            failed.fix_turns += 1;
        }
    }

    /// The final gate ended, green or red.
    pub(crate) fn final_end(&self, passed: bool) {
        self.lock()
            .final_gate
            .get_or_insert_with(FinalGate::default)
            .passed = passed;
    }

    /// The final gate could not run: its list could not be read.
    pub(crate) fn final_error(&self, reason: &str) {
        let mut record = self.lock();
        let gate = record.final_gate.get_or_insert_with(FinalGate::default);
        gate.passed = false;
        gate.error = Some(reason.to_owned());
    }
}

/// What a gate command checked, from what it printed: `cargo xtask ci` says whether it ran
/// scoped to the branch's changes or fell back to the whole gate. `None` when it said neither.
pub(crate) fn scope_of(output: &str) -> Option<GateScope> {
    output.lines().map(str::trim).find_map(|line| {
        if line.starts_with("── scoped to ") || line.starts_with("── scoped local gate passed")
        {
            Some(GateScope::Scoped)
        } else if line.ends_with(": the whole gate") || line.starts_with("── local gate passed")
        {
            Some(GateScope::Whole)
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scope_comes_from_the_gates_own_lines() {
        let scoped =
            "── scoped to 4 changed files and 2 affected crates since origin/main\n── fmt\n";
        assert_eq!(scope_of(scoped), Some(GateScope::Scoped));
        let fell_back =
            "── Cargo.lock changed, which the scope cannot reason about: the whole gate\n";
        assert_eq!(scope_of(fell_back), Some(GateScope::Whole));
        assert_eq!(
            scope_of("── fmt\n── local gate passed in 9m\n"),
            Some(GateScope::Whole)
        );
        assert_eq!(scope_of("test result: ok\n"), None);
    }

    #[test]
    fn fix_turns_follow_the_failed_command_across_reruns() {
        let log = GateLog::default();
        let commands = vec!["a".to_owned(), "b".to_owned()];
        log.final_begin(&commands);
        log.final_command(0, true, "");
        log.final_command(1, false, "");
        log.final_fix_turn();
        log.final_begin(&commands);
        log.final_command(0, true, "");
        log.final_command(1, true, "");
        log.final_end(true);
        let gate = log.snapshot().final_gate.unwrap_or_default();
        assert!(gate.passed);
        assert_eq!(gate.fix_turns, 1);
        assert_eq!(gate.commands[0].fix_turns, 0);
        assert_eq!(gate.commands[1].fix_turns, 1);
        assert_eq!(gate.commands[1].outcome, CommandOutcome::Passed);
    }
}
