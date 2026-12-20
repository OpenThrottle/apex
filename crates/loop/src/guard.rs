//! The unattended-run guard in a loop run (plan 01a28f12, D3 and D4): each turn gets its driver's
//! form of `ot-guard`'s rules, and the plan output says what the form covers and what it refused.
//!
//! - **Asking the app** (`GuardMechanism::AskApp`: OpenCode, Antigravity, Copilot): the turn runs
//!   supervised with `permission_prompts`, and the runner is the only answerer. Each request is
//!   judged by `ot_guard::judge` in-process: a match is refused with the refusal's message, and
//!   everything else is allowed at once, outside the worktree too. No card is raised, nothing is
//!   written to the database, and nobody is waited on. A question is declined with
//!   [`NO_ONE_WATCHING`].
//! - **A hook** (Claude, Codex, Cursor, Grok) or **an extension** (Pi): the runner writes the hook
//!   file into the worktree (kept out of commits with the runner's other files), the driver adds
//!   its flags ([`ot_agents::AgentDriver::apply_guard`]), and the agent gets the run's
//!   [`ot_guard::Context`] in [`ot_guard::CONTEXT_ENV`] for `ot hook pre-tool-use` to judge with.
//!   The refusal comes back as the tool's error, which [`RefusalWatch`] finds in the stream.
//! - **Anything else** enforces nothing here, and the start notice says so for every rule. The run
//!   still goes ahead (D4).
//!
//! A form not yet seen refusing a call in a live run is reported as not enforced (the start
//! notice never implies coverage), even where it is applied.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ot_agents::{AgentDriver, AgentEvent, DriverGuard, GuardMechanism, PermissionDecision};
use ot_guard::{Context, Verdict};
use serde_json::Value;

/// What a question an agent asks in a guarded run is answered: nobody is there to answer it.
pub(crate) const NO_ONE_WATCHING: &str =
    "No one is watching this run; decide yourself and say what you assumed in your summary.";

/// The start-of-run line for a plan whose run config turned the guard off.
pub(crate) const OFF_NOTICE: &str =
    "[guard] off for this plan (run.guard is \"off\"): no tool call is refused";

/// How one turn applies the guard.
#[derive(Clone, Debug)]
pub(crate) struct TurnGuard {
    /// The driver's form, when it has one.
    pub(crate) form: Option<DriverGuard>,
    /// What every call of the turn is judged against.
    pub(crate) context: Context,
    /// The shell command a hook or extension runs (`'<ot>' hook pre-tool-use`); `None` when the
    /// runner has no `ot` to point it at.
    pub(crate) hook_command: Option<String>,
}

impl TurnGuard {
    /// The guard for a turn of `driver` in `worktree`, with `screenshot_dir` writable too and
    /// `checkouts` the repository's other checkouts. `ot_bin` is the `ot` the hooks run.
    pub(crate) fn new(
        driver: &dyn AgentDriver,
        worktree: &Path,
        screenshot_dir: Option<PathBuf>,
        checkouts: Vec<PathBuf>,
        ot_bin: Option<&Path>,
    ) -> Self {
        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
        let mut context = Context::new(worktree, home);
        context.screenshot_dir = screenshot_dir;
        context.checkouts = checkouts;
        Self {
            form: ot_agents::driver_guard(driver.id()),
            context,
            hook_command: ot_bin.map(crate::hooks::guard_command),
        }
    }

    /// Whether the runner answers the turn's permission requests: the driver's form asks the
    /// app and the driver can be asked.
    pub(crate) fn asks(&self, driver: &dyn AgentDriver) -> bool {
        matches!(
            self.form.as_ref().map(|form| &form.mechanism),
            Some(GuardMechanism::AskApp { .. })
        ) && driver.capabilities().permission_prompts
    }

    /// Whether the form runs in the agent's own process (a hook or the extension), so its
    /// refusals are read back from the stream.
    pub(crate) fn in_agent(&self) -> bool {
        matches!(
            self.form.as_ref().map(|form| &form.mechanism),
            Some(GuardMechanism::Hook { .. } | GuardMechanism::Extension { .. })
        ) && self.hook_command.is_some()
    }

    /// The run's [`ot_guard::CONTEXT_ENV`] value, for a form that runs in the agent.
    pub(crate) fn context_env(&self) -> Option<String> {
        self.in_agent()
            .then(|| serde_json::to_string(&self.context).ok())
            .flatten()
    }

    /// The runner's answer to a permission request for `tool` with `input`, and the plan-output
    /// line when it refuses.
    pub(crate) fn answer(&self, tool: &str, input: &Value) -> (PermissionDecision, Option<String>) {
        match ot_guard::judge(tool, input, &self.context) {
            Verdict::Allow => (
                PermissionDecision::Allow {
                    input: input.clone(),
                },
                None,
            ),
            Verdict::Refuse(refusal) => (
                PermissionDecision::Deny {
                    message: Some(refusal.message()),
                },
                Some(refused_line(tool, refusal.rule, input)),
            ),
        }
    }

    /// The run's start line: which rules this driver's form enforces and which it cannot.
    /// A form that cannot be put in place on this run ([`Self::unapplied`]) enforces nothing,
    /// and the line says why.
    pub(crate) fn notice(&self, driver: &dyn AgentDriver, driver_id: &str) -> String {
        match (&self.form, self.unapplied(driver)) {
            (Some(form), None) => form.notice(driver_id),
            (Some(form), Some(why)) => {
                let mut unapplied = form.clone();
                unapplied.verified_live = false;
                format!(
                    "{} Not applied on this run: {why}.",
                    unapplied.notice(driver_id)
                )
            }
            (None, _) => format!(
                "[guard] {driver_id}: no form of the guard is declared for this driver, so no \
                 rule is enforced"
            ),
        }
    }

    /// Why this driver's form cannot be put in place on this run; `None` when it can (or when
    /// it has nothing to put in place).
    pub(crate) fn unapplied(&self, driver: &dyn AgentDriver) -> Option<&'static str> {
        match self.form.as_ref().map(|form| &form.mechanism)? {
            GuardMechanism::Hook { .. } | GuardMechanism::Extension { .. }
                if self.hook_command.is_none() =>
            {
                Some("its hook runs the `ot` command, which this runner was not given")
            }
            GuardMechanism::AskApp { .. } if !driver.capabilities().permission_prompts => {
                Some("this driver cannot ask the app")
            }
            GuardMechanism::Native { .. } => {
                Some("its sandbox and deny settings are not given to loop runs yet")
            }
            _ => None,
        }
    }
}

/// The plan-output line for a refused call.
pub(crate) fn refused_line(tool: &str, rule: ot_guard::Rule, input: &Value) -> String {
    format!(
        "[guard] refused {tool} ({rule}): {}",
        ot_guard::call_summary(input)
    )
}

/// Finds, in a turn's events, the calls a hook or extension refused: a tool error carrying the
/// guard's message, matched to the call it answers.
#[derive(Debug, Default)]
pub(crate) struct RefusalWatch {
    calls: HashMap<String, (String, Value)>,
}

impl RefusalWatch {
    /// The plan-output line `event` is a refusal for, if it is one.
    pub(crate) fn observe(&mut self, event: &AgentEvent) -> Option<String> {
        match event {
            AgentEvent::ToolCall { id, name, input } => {
                self.calls.insert(id.clone(), (name.clone(), input.clone()));
                None
            }
            AgentEvent::ToolResult {
                id,
                output,
                is_error: true,
            } => {
                let rule = ot_guard::refused_rule(output)?;
                let (tool, input) = self
                    .calls
                    .remove(id)
                    .unwrap_or_else(|| ("a tool".to_owned(), Value::Null));
                Some(refused_line(&tool, rule, &input))
            }
            AgentEvent::PermissionDenied { tool, message } => {
                let rule = ot_guard::refused_rule(message)?;
                Some(refused_line(tool, rule, &Value::Null))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_refusal_in_a_tool_error_names_the_call_it_answers() {
        let mut watch = RefusalWatch::default();
        let call = AgentEvent::ToolCall {
            id: "t1".to_owned(),
            name: "Bash".to_owned(),
            input: json!({ "command": "sudo ls" }),
        };
        assert_eq!(watch.observe(&call), None);
        let refused = AgentEvent::ToolResult {
            id: "t1".to_owned(),
            output: "hook error: OpenThrottle refused this: destructive.sudo: runs as root."
                .to_owned(),
            is_error: true,
        };
        assert_eq!(
            watch.observe(&refused).as_deref(),
            Some("[guard] refused Bash (destructive.sudo): sudo ls")
        );
        let failed = AgentEvent::ToolResult {
            id: "t2".to_owned(),
            output: "exit 1".to_owned(),
            is_error: true,
        };
        assert_eq!(watch.observe(&failed), None);
    }
}
