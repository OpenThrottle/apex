//! A plan's run configuration: the `run` section of its `run_config` JSON.
//!
//! ```json
//! { "run": { "setupCommands": ["npm ci"], "validationCommands": ["cargo test"],
//!            "finalValidationCommands": ["cargo xtask ci"], "permissionMode": "bypass",
//!            "remote": "origin", "effort": "high", "model": "opus",
//!            "reviewEachTask": true } }
//! ```
//!
//! Every key is optional and unknown keys are ignored, so a v1 plan's config still reads.
//! `setupCommands` run once before the first task, `validationCommands` after each task's agent
//! turn (per task only) and `finalValidationCommands` on the squashed head. A plan cannot set a
//! timeout: each list carries its own, which other sources may set. `reviewEachTask` holds the run
//! after each task that committed something until the user approves it.

use std::time::Duration;

use ot_agents::PermissionMode;
use ot_store::domain::ChatAccess;

use crate::race::{RaceConfig, RaceSection};
use serde::Deserialize;
use serde_json::Value;

/// The longest one setup or per-task validation command may run.
pub(crate) const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// The longest one final validation command may run.
pub(crate) const DEFAULT_FINAL_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// Shell commands run in the worktree, in order, and how long each one may run. The first that
/// exits non-zero (or outlives `timeout`, which is exit 124) fails the list. An empty list is
/// skipped. A source other than the plan replaces `commands` or `timeout` on its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandList {
    pub commands: Vec<String>,
    /// The limit for each command of the list, not for the list.
    pub timeout: Duration,
}

impl CommandList {
    /// An empty list with `timeout` per command.
    #[must_use]
    pub const fn new(timeout: Duration) -> Self {
        Self {
            commands: Vec::new(),
            timeout,
        }
    }
}

/// How a run of a plan is configured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunConfig {
    /// Run once before the first task a run works; a red command fails the run.
    pub setup: CommandList,
    /// Run after each task's agent turn, never on the final head.
    pub validation: CommandList,
    /// Run once on the squashed head; a red command blocks the plan and opens a draft PR.
    pub final_validation: CommandList,
    /// What the agent may do unasked. Defaults to bypass: a run works in its own worktree.
    pub permission: PermissionMode,
    /// The remote the forge pushes the branch to, when the plan names one. It beats the
    /// `sourceControl.remote` setting; `None` leaves the choice to the setting.
    pub remote: Option<String>,
    /// Reasoning effort, in the driver's own vocabulary.
    pub effort: Option<String>,
    /// A model pinned for every task of the plan; it beats the run's own and per-task routing.
    pub model: Option<String>,
    /// Wait for the user's approval after each task that committed something (plan 01a263bd).
    pub review_each_task: bool,
    /// The repository file's `validation.skipBeforeFinal`, set by the runner from the resolved
    /// lists (never by a plan): the last task skips its per-task validation when a final list
    /// follows.
    pub skip_validation_before_final: bool,
    /// Race the plan's tasks on several drivers and keep the best result (OT plan 01a24a2c).
    pub race: Option<RaceConfig>,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            setup: CommandList::new(DEFAULT_COMMAND_TIMEOUT),
            validation: CommandList::new(DEFAULT_COMMAND_TIMEOUT),
            final_validation: CommandList::new(DEFAULT_FINAL_TIMEOUT),
            permission: PermissionMode::Bypass,
            remote: None,
            effort: None,
            model: None,
            review_each_task: false,
            skip_validation_before_final: false,
            race: None,
        }
    }
}

/// A `run_config` the runner cannot use.
#[derive(Debug, thiserror::Error)]
#[error("the plan's run config is invalid: {0}")]
pub struct RunConfigError(String);

#[derive(Debug, Default, Deserialize)]
struct File {
    #[serde(default)]
    run: Option<Section>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Section {
    #[serde(default)]
    setup_commands: Vec<String>,
    #[serde(default)]
    validation_commands: Vec<String>,
    #[serde(default)]
    final_validation_commands: Vec<String>,
    #[serde(default)]
    permission_mode: Option<String>,
    #[serde(default)]
    remote: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    review_each_task: Option<bool>,
    #[serde(default)]
    race: Option<RaceSection>,
}

/// The driver a plan's `run_config` names in `run.driver`, trimmed; `None` when it names none.
/// Read on its own, leniently, because a run is started before the rest of the config is checked:
/// a config the runner refuses fails the run, not its start.
#[must_use]
pub fn configured_driver(run_config: Option<&Value>) -> Option<String> {
    run_text(run_config, "driver")
}

/// The model a plan's `run_config` pins in `run.model`, read like [`configured_driver`].
#[must_use]
pub fn configured_model(run_config: Option<&Value>) -> Option<String> {
    run_text(run_config, "model")
}

fn run_text(run_config: Option<&Value>, key: &str) -> Option<String> {
    run_config
        .and_then(|config| config.get("run"))
        .and_then(|run| run.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn clean(commands: Vec<String>) -> Vec<String> {
    commands
        .into_iter()
        .map(|command| command.trim().to_owned())
        .filter(|command| !command.is_empty())
        .collect()
}

impl RunConfig {
    /// What its agents may do unasked, as a chat access mode: default is supervised, accept
    /// edits is auto-accept edits, bypass is full access.
    #[must_use]
    pub const fn access(&self) -> ChatAccess {
        match self.permission {
            PermissionMode::Default => ChatAccess::Supervised,
            PermissionMode::AcceptEdits => ChatAccess::AutoAcceptEdits,
            PermissionMode::Bypass => ChatAccess::FullAccess,
        }
    }

    /// Lower its permission to `cap`, a delegated loop's [`ot_store::domain::Loop::access_cap`]
    /// (OT plan 01a25266): a child's agents never do more than its parent's. `None` leaves it.
    pub fn cap_access(&mut self, cap: Option<ChatAccess>) {
        if let Some(cap) = cap {
            self.permission = self.access().capped_at(cap).into();
        }
    }

    /// Read a plan's `run_config`; none at all is the default configuration.
    pub fn from_plan(run_config: Option<&Value>) -> Result<Self, RunConfigError> {
        let mut config = Self::default();
        let Some(value) = run_config.filter(|value| !value.is_null()) else {
            return Ok(config);
        };
        let file: File =
            serde_json::from_value(value.clone()).map_err(|err| RunConfigError(err.to_string()))?;
        let Some(section) = file.run else {
            return Ok(config);
        };
        config.review_each_task = section.review_each_task.unwrap_or_default();
        config.setup.commands = clean(section.setup_commands);
        config.validation.commands = clean(section.validation_commands);
        config.final_validation.commands = clean(section.final_validation_commands);
        if let Some(mode) = section.permission_mode {
            config.permission = match mode.as_str() {
                "default" => PermissionMode::Default,
                "acceptEdits" => PermissionMode::AcceptEdits,
                "bypass" | "bypassPermissions" => PermissionMode::Bypass,
                other => {
                    return Err(RunConfigError(format!(
                        "permissionMode {other:?} is not default, acceptEdits or bypass"
                    )));
                }
            };
        }
        if let Some(remote) = section.remote {
            let remote = remote.trim();
            if remote.is_empty() || remote.starts_with('-') {
                return Err(RunConfigError(format!("{remote:?} is not a remote name")));
            }
            config.remote = Some(remote.to_owned());
        }
        config.effort = section.effort.filter(|effort| !effort.trim().is_empty());
        config.model = section
            .model
            .map(|model| model.trim().to_owned())
            .filter(|model| !model.is_empty());
        config.race = section
            .race
            .map(RaceConfig::from_section)
            .transpose()
            .map_err(RunConfigError)?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_cap_only_ever_lowers_the_permission() -> Result<(), RunConfigError> {
        let mut config = RunConfig::default();
        assert_eq!(config.access(), ChatAccess::FullAccess);
        config.cap_access(None);
        assert_eq!(config.permission, PermissionMode::Bypass);
        config.cap_access(Some(ChatAccess::AutoAcceptEdits));
        assert_eq!(config.permission, PermissionMode::AcceptEdits);
        let mut asks = RunConfig::from_plan(Some(&json!({"run": {"permissionMode": "default"}})))?;
        asks.cap_access(Some(ChatAccess::FullAccess));
        assert_eq!(
            asks.permission,
            PermissionMode::Default,
            "a cap never raises it"
        );
        Ok(())
    }

    #[test]
    fn a_race_block_is_read_and_a_bad_one_fails_the_config() -> Result<(), RunConfigError> {
        let config = RunConfig::from_plan(Some(&json!({"run": {"race": {
            "candidates": [{"driver": "claude"}, {"driver": "codex", "model": "x"}],
            "maxCostUsd": 4
        }}})))?;
        assert_eq!(config.race.map(|r| r.candidates.len()), Some(2));
        assert!(RunConfig::from_plan(Some(&json!({"run": {"race": {"candidates": []}}}))).is_err());
        assert!(RunConfig::from_plan(None)?.race.is_none());
        Ok(())
    }

    #[test]
    fn no_config_is_the_default() -> Result<(), RunConfigError> {
        assert_eq!(RunConfig::from_plan(None)?, RunConfig::default());
        assert_eq!(
            RunConfig::from_plan(Some(&json!({"other": 1})))?,
            RunConfig::default()
        );
        Ok(())
    }

    #[test]
    fn the_run_section_is_read() -> Result<(), RunConfigError> {
        let config = RunConfig::from_plan(Some(&json!({
            "version": 2,
            "run": {
                "setupCommands": [" npm ci "],
                "validationCommands": ["cargo test", "  "],
                "finalValidationCommands": ["cargo xtask ci", ""],
                "permissionMode": "acceptEdits",
                "remote": "upstream",
                "effort": "high",
                "model": " opus ",
                "somethingNew": true
            }
        })))?;
        assert_eq!(config.setup.commands, ["npm ci"]);
        assert_eq!(config.validation.commands, ["cargo test"]);
        assert_eq!(config.final_validation.commands, ["cargo xtask ci"]);
        assert_eq!(config.permission, PermissionMode::AcceptEdits);
        assert_eq!(config.remote.as_deref(), Some("upstream"));
        assert_eq!(config.effort.as_deref(), Some("high"));
        assert_eq!(config.model.as_deref(), Some("opus"));
        Ok(())
    }

    #[test]
    fn the_three_lists_are_separate_and_plans_cannot_set_timeouts() -> Result<(), RunConfigError> {
        let only_validation =
            RunConfig::from_plan(Some(&json!({"run": {"validationCommands": ["a"]}})))?;
        assert_eq!(only_validation.validation.commands, ["a"]);
        assert!(only_validation.setup.commands.is_empty());
        assert!(
            only_validation.final_validation.commands.is_empty(),
            "validationCommands no longer covers the final head"
        );
        let config = RunConfig::from_plan(Some(&json!({"run": {
            "setupCommands": ["s"],
            "finalValidationCommands": ["f"],
            "timeout": 1,
            "setupTimeout": 1,
            "validationTimeout": 1,
            "finalValidationTimeout": 1
        }})))?;
        assert_eq!(config.setup.timeout, Duration::from_secs(30 * 60));
        assert_eq!(config.validation.timeout, Duration::from_secs(30 * 60));
        assert_eq!(
            config.final_validation.timeout,
            Duration::from_secs(60 * 60)
        );
        assert_eq!(
            (
                config.setup.commands.len(),
                config.final_validation.commands.len()
            ),
            (1, 1)
        );
        Ok(())
    }

    #[test]
    fn a_list_is_replaced_on_its_own() -> Result<(), RunConfigError> {
        let mut config = RunConfig::from_plan(Some(&json!({"run": {
            "setupCommands": ["s"], "validationCommands": ["v"]
        }})))?;
        config.final_validation.commands = vec!["from a file".to_owned()];
        config.final_validation.timeout = Duration::from_secs(5);
        assert_eq!(config.setup.commands, ["s"]);
        assert_eq!(config.validation.commands, ["v"]);
        Ok(())
    }

    #[test]
    fn the_configured_driver_is_read_leniently() {
        assert_eq!(
            configured_driver(Some(&json!({"run": {"driver": " codex "}}))).as_deref(),
            Some("codex")
        );
        assert_eq!(
            configured_driver(Some(
                &json!({"run": {"driver": "antigravity", "permissionMode": "yolo"}})
            ))
            .as_deref(),
            Some("antigravity"),
            "the rest of the config is the runner's to refuse"
        );
        for none in [
            json!(null),
            json!({}),
            json!({"run": {}}),
            json!({"run": {"driver": "  "}}),
            json!({"run": {"driver": 7}}),
            json!({"run": "codex"}),
        ] {
            assert_eq!(configured_driver(Some(&none)), None, "{none}");
        }
        assert_eq!(configured_driver(None), None);
        assert_eq!(
            configured_model(Some(
                &json!({"run": {"driver": "codex", "model": " opus "}})
            ))
            .as_deref(),
            Some("opus")
        );
        assert_eq!(configured_model(Some(&json!({"run": {"model": ""}}))), None);
    }

    #[test]
    fn a_bad_config_is_refused() {
        for bad in [
            json!({"run": {"permissionMode": "yolo"}}),
            json!({"run": {"remote": "--upload-pack=x"}}),
            json!({"run": {"validationCommands": "cargo test"}}),
            json!({"run": {"setupCommands": "npm ci"}}),
            json!({"run": {"finalValidationCommands": "cargo test"}}),
        ] {
            assert!(RunConfig::from_plan(Some(&bad)).is_err(), "{bad}");
        }
    }
}
