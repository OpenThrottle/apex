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
//! after each task that committed something until the user approves it. `turnTimeoutMinutes`
//! may only lower the repository's limit on one agent turn (plan 01a28f12): a plan is
//! agent-writable, so it must never lift its own bound. `maxRunCostUsd` may likewise only lower
//! the repository's ceiling on what the run spends (or set one where it has none). `guard` is
//! `"on"` (the default) or `"off"`: the unattended-run guard (plan 01a28f12, D4), which refuses
//! a tool call that reads a known secret or does destructive work outside the worktree.
//! `mcpToolsets` widens the built-in `ot-mcp` the run's agents get (plan 01a28f12): a run is given
//! its core tools only (`--toolsets none`), and this list, in the `--toolsets` grammar, is applied
//! after that (`"issues,activity"` adds those two sets).

use std::time::Duration;

use ot_agents::PermissionMode;
use ot_store::domain::{
    ChatAccess, DEFAULT_TURN_TIMEOUT_MINUTES, MAX_TURN_TIMEOUT_MINUTES, McpToolsets,
};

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

/// Where a run's limit on one agent turn came from, which is where the user changes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnLimitSource {
    /// Nothing set it: [`DEFAULT_TURN_TIMEOUT_MINUTES`].
    Default,
    /// The repository's `.openthrottle/ot-loop.json`.
    File,
    /// The plan's `run.turnTimeoutMinutes`, lower than the repository's.
    Plan,
}

/// How long one agent turn of a run may run, wall clock, before the runner kills the agent and
/// blocks the task (plan 01a28f12). Every turn has its own clock: a task's turn, each fix turn,
/// each final-gate fix turn. A wait at the review gate is outside every turn, so it never counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnLimit {
    pub minutes: u32,
    pub source: TurnLimitSource,
}

impl Default for TurnLimit {
    fn default() -> Self {
        Self {
            minutes: DEFAULT_TURN_TIMEOUT_MINUTES,
            source: TurnLimitSource::Default,
        }
    }
}

impl TurnLimit {
    /// The repository's limit (`file`, else the default), lowered by the plan's when that is
    /// lower. A plan's higher limit is ignored.
    #[must_use]
    pub fn resolve(file: Option<u32>, plan: Option<u32>) -> Self {
        let base = file.map_or_else(Self::default, |minutes| Self {
            minutes,
            source: TurnLimitSource::File,
        });
        match plan {
            Some(minutes) if minutes < base.minutes => Self {
                minutes,
                source: TurnLimitSource::Plan,
            },
            _ => base,
        }
    }

    /// The limit, `minute` long per minute (a real minute but in tests).
    #[must_use]
    pub fn duration(self, minute: Duration) -> Duration {
        minute.saturating_mul(self.minutes)
    }

    /// Where the limit is set, and so where to change it.
    #[must_use]
    pub const fn setting(self) -> &'static str {
        match self.source {
            TurnLimitSource::Default => {
                "the default; set turnTimeoutMinutes in .openthrottle/ot-loop.json to change it"
            }
            TurnLimitSource::File => "turnTimeoutMinutes in .openthrottle/ot-loop.json",
            TurnLimitSource::Plan => "run.turnTimeoutMinutes in the plan's run config",
        }
    }

    /// The start-of-run line for the plan output.
    #[must_use]
    pub fn describe(self) -> String {
        format!(
            "[loop] each agent turn may run up to {} min ({})",
            self.minutes,
            self.setting()
        )
    }

    /// Why a task is blocked when one of its turns outlived the limit.
    #[must_use]
    pub fn reason(self) -> String {
        format!(
            "the agent turn hit the {}-minute limit and was stopped ({})",
            self.minutes,
            self.setting()
        )
    }
}

/// Where a run's cost ceiling came from, which is where the user changes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CostCeilingSource {
    /// The repository's `.openthrottle/ot-loop.json`.
    File,
    /// The plan's `run.maxRunCostUsd`, lower than the repository's (or the only one).
    Plan,
}

/// The most a run's agent turns may cost before the run starts no other turn (plan 01a28f12).
/// Checked before each turn starts, on what the driver reported: a turn already running is not
/// cut, and a turn whose cost is unknown adds nothing (it is never counted as $0 spent, nor
/// guessed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CostCeiling {
    /// Millionths of a dollar.
    pub micros: u64,
    pub source: CostCeilingSource,
}

impl CostCeiling {
    /// The repository's ceiling (`file`), lowered by the plan's when that is lower; a plan sets
    /// one where the repository has none, which only lowers "no ceiling". Both in millionths of
    /// a dollar.
    #[must_use]
    pub fn resolve(file: Option<u64>, plan: Option<u64>) -> Option<Self> {
        let file = file.map(|micros| Self {
            micros,
            source: CostCeilingSource::File,
        });
        let plan = plan.map(|micros| Self {
            micros,
            source: CostCeilingSource::Plan,
        });
        match (file, plan) {
            (Some(file), Some(plan)) if plan.micros < file.micros => Some(plan),
            (Some(file), _) => Some(file),
            (None, plan) => plan,
        }
    }

    /// The ceiling in dollars.
    #[must_use]
    pub fn usd(self) -> f64 {
        #[allow(clippy::cast_precision_loss)]
        let usd = self.micros as f64 / 1_000_000.0;
        usd
    }

    /// Whether `spent_usd` has reached the ceiling.
    #[must_use]
    pub fn reached(self, spent_usd: f64) -> bool {
        spent_usd >= self.usd()
    }

    /// Where the ceiling is set, and so where to change it.
    #[must_use]
    pub const fn setting(self) -> &'static str {
        match self.source {
            CostCeilingSource::File => "maxRunCostUsd in .openthrottle/ot-loop.json",
            CostCeilingSource::Plan => "run.maxRunCostUsd in the plan's run config",
        }
    }

    /// The start-of-run line for the plan output.
    #[must_use]
    pub fn describe(self) -> String {
        format!(
            "[loop] the run starts no agent turn once it has cost ${:.2} ({})",
            self.usd(),
            self.setting()
        )
    }

    /// Why the task about to run is blocked: `spent_usd` is the known sum, and `unknown` the
    /// turns that reported no cost, which make it a floor.
    #[must_use]
    pub fn reason(self, spent_usd: f64, unknown: u32) -> String {
        let spent = match unknown {
            0 => format!("${spent_usd:.2} spent"),
            1 => format!("at least ${spent_usd:.2} spent; 1 turn reported no cost"),
            n => format!("at least ${spent_usd:.2} spent; {n} turns reported no cost"),
        };
        format!(
            "run cost ceiling ${:.2} reached ({spent}), so no further agent turn was started ({})",
            self.usd(),
            self.setting()
        )
    }

    /// The one line a run writes when its driver reports no cost: the ceiling cannot hold it.
    #[must_use]
    pub fn cannot_apply(self, driver: &str) -> String {
        format!(
            "[loop] the cost ceiling of ${:.2} cannot apply: {driver} does not report cost ({})",
            self.usd(),
            self.setting()
        )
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
    /// The plan's own `run.turnTimeoutMinutes`, which can only lower [`Self::turn_limit`].
    pub plan_turn_timeout_minutes: Option<u32>,
    /// How long one agent turn may run, set by the runner from the resolved commands (never by a
    /// plan directly).
    pub turn_limit: TurnLimit,
    /// The plan's own `run.maxRunCostUsd`, in millionths of a dollar, which can only lower
    /// [`Self::cost_ceiling`].
    pub plan_max_run_cost_micros: Option<u64>,
    /// What the run may spend before it starts no other turn; `None`, no ceiling. Set by the
    /// runner from the resolved commands, like [`Self::turn_limit`].
    pub cost_ceiling: Option<CostCeiling>,
    /// Whether the unattended-run guard is on (plan 01a28f12): the plan's `run.guard`, `"on"`
    /// unless it says `"off"`.
    pub guard: bool,
    /// The built-in `ot-mcp`'s toolsets for the run's agents (plan 01a28f12): the core only,
    /// unless the plan's `run.mcpToolsets` adds sets.
    pub mcp_toolsets: McpToolsets,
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
            plan_turn_timeout_minutes: None,
            turn_limit: TurnLimit::default(),
            plan_max_run_cost_micros: None,
            cost_ceiling: None,
            guard: true,
            mcp_toolsets: McpToolsets::none(),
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
    #[serde(default)]
    turn_timeout_minutes: Option<u32>,
    #[serde(default)]
    max_run_cost_usd: Option<f64>,
    #[serde(default)]
    guard: Option<String>,
    #[serde(default)]
    mcp_toolsets: Option<String>,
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
            PermissionMode::Auto => ChatAccess::Auto,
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
        if let Some(minutes) = section.turn_timeout_minutes {
            if !(1..=MAX_TURN_TIMEOUT_MINUTES).contains(&minutes) {
                return Err(RunConfigError(format!(
                    "turnTimeoutMinutes must be from 1 to {MAX_TURN_TIMEOUT_MINUTES}, not {minutes}"
                )));
            }
            config.plan_turn_timeout_minutes = Some(minutes);
            config.turn_limit = TurnLimit::resolve(None, Some(minutes));
        }
        if let Some(usd) = section.max_run_cost_usd {
            if !(usd.is_finite() && usd > 0.0) {
                return Err(RunConfigError(format!(
                    "maxRunCostUsd must be a positive number of dollars, not {usd}"
                )));
            }
            // A config value: millionths of a dollar lose nothing that matters.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let micros = ((usd * 1_000_000.0).round() as u64).max(1);
            config.plan_max_run_cost_micros = Some(micros);
            config.cost_ceiling = CostCeiling::resolve(None, Some(micros));
        }
        if let Some(guard) = section.guard {
            config.guard = match guard.trim() {
                "on" => true,
                "off" => false,
                other => {
                    return Err(RunConfigError(format!(
                        "guard must be \"on\" or \"off\", not {other:?}"
                    )));
                }
            };
        }
        if let Some(toolsets) = section.mcp_toolsets {
            config.mcp_toolsets = McpToolsets::none()
                .apply(&toolsets)
                .map_err(|err| RunConfigError(format!("mcpToolsets: {err}")))?;
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_run_gets_the_core_tools_unless_the_plan_adds_sets() -> Result<(), RunConfigError> {
        use ot_store::domain::McpToolset;
        assert_eq!(RunConfig::default().mcp_toolsets, McpToolsets::none());
        assert_eq!(
            RunConfig::from_plan(None)?.mcp_toolsets,
            McpToolsets::none()
        );
        let config =
            RunConfig::from_plan(Some(&json!({"run": {"mcpToolsets": "issues, Activity"}})))?;
        assert_eq!(
            config.mcp_toolsets,
            McpToolsets::none()
                .with(McpToolset::Issues)
                .with(McpToolset::Activity)
        );
        let all = RunConfig::from_plan(Some(&json!({"run": {"mcpToolsets": "all"}})))?;
        assert_eq!(all.mcp_toolsets, McpToolsets::all());
        let err = RunConfig::from_plan(Some(&json!({"run": {"mcpToolsets": "blog"}})))
            .err()
            .map(|err| err.to_string())
            .unwrap_or_default();
        assert!(
            err.contains("mcpToolsets: unknown toolset \"blog\""),
            "{err}"
        );
        assert!(RunConfig::from_plan(Some(&json!({"run": {"mcpToolsets": 3}}))).is_err());
        Ok(())
    }

    #[test]
    fn the_guard_is_on_unless_the_plan_turns_it_off() -> Result<(), RunConfigError> {
        assert!(RunConfig::from_plan(None)?.guard);
        assert!(RunConfig::from_plan(Some(&json!({"run": {"guard": "on"}})))?.guard);
        assert!(!RunConfig::from_plan(Some(&json!({"run": {"guard": "off"}})))?.guard);
        assert!(RunConfig::from_plan(Some(&json!({"run": {"guard": "maybe"}}))).is_err());
        Ok(())
    }

    #[test]
    fn a_plan_only_ever_lowers_the_turn_limit() -> Result<(), RunConfigError> {
        assert_eq!(TurnLimit::resolve(None, None), TurnLimit::default());
        assert_eq!(TurnLimit::default().minutes, 300);
        let file = TurnLimit::resolve(Some(90), None);
        assert_eq!((file.minutes, file.source), (90, TurnLimitSource::File));
        let lowered = TurnLimit::resolve(Some(90), Some(30));
        assert_eq!(
            (lowered.minutes, lowered.source),
            (30, TurnLimitSource::Plan)
        );
        assert_eq!(TurnLimit::resolve(Some(90), Some(600)), file);
        assert_eq!(TurnLimit::resolve(None, Some(600)), TurnLimit::default());

        let config = RunConfig::from_plan(Some(&json!({ "run": { "turnTimeoutMinutes": 20 } })))?;
        assert_eq!(config.plan_turn_timeout_minutes, Some(20));
        for bad in [json!(0), json!(1441), json!(-1), json!("20")] {
            let value = json!({ "run": { "turnTimeoutMinutes": bad } });
            assert!(RunConfig::from_plan(Some(&value)).is_err(), "{bad}");
        }
        assert_eq!(
            lowered.reason(),
            "the agent turn hit the 30-minute limit and was stopped \
             (run.turnTimeoutMinutes in the plan's run config)"
        );
        Ok(())
    }

    #[test]
    fn a_plan_only_ever_lowers_the_cost_ceiling() -> Result<(), RunConfigError> {
        assert_eq!(CostCeiling::resolve(None, None), None);
        let file = CostCeiling::resolve(Some(10_000_000), None);
        assert_eq!(
            file,
            Some(CostCeiling {
                micros: 10_000_000,
                source: CostCeilingSource::File
            })
        );
        assert_eq!(
            CostCeiling::resolve(Some(10_000_000), Some(20_000_000)),
            file
        );
        let lowered = CostCeiling::resolve(Some(10_000_000), Some(2_500_000));
        assert_eq!(lowered.map(|c| c.source), Some(CostCeilingSource::Plan));
        // Where the repository sets none, a plan's own only lowers "no ceiling".
        assert_eq!(
            CostCeiling::resolve(None, Some(2_500_000)).map(|c| c.micros),
            Some(2_500_000)
        );

        let config = RunConfig::from_plan(Some(&json!({ "run": { "maxRunCostUsd": 2.5 } })))?;
        assert_eq!(config.plan_max_run_cost_micros, Some(2_500_000));
        for bad in [json!(0), json!(-1), json!("2")] {
            let value = json!({ "run": { "maxRunCostUsd": bad } });
            assert!(RunConfig::from_plan(Some(&value)).is_err(), "{bad}");
        }
        let ceiling = lowered.ok_or_else(|| RunConfigError("no ceiling".to_owned()))?;
        assert!(ceiling.reached(2.5) && !ceiling.reached(2.49));
        assert_eq!(
            ceiling.reason(3.1, 0),
            "run cost ceiling $2.50 reached ($3.10 spent), so no further agent turn was started \
             (run.maxRunCostUsd in the plan's run config)"
        );
        assert!(
            ceiling
                .reason(3.1, 2)
                .contains("(at least $3.10 spent; 2 turns reported no cost)")
        );
        Ok(())
    }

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
