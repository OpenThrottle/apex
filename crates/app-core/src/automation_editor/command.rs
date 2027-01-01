//! The command half of the automation editor (plan 735b50a9): what an automation does (send a prompt or
//! run a command), and for a command its shell line, timeout unit, what becomes of an interrupted
//! run and what the agents its script starts may do. "When already running" is here too, though a
//! prompt has it as well.
//!
//! The two actions keep their own workspace, timeout and overlap: a command starts on an existing
//! checkout with an hour, a prompt in a new worktree with 15 minutes, and switching back and forth
//! must lose neither ([`ActionSide`]).

use ot_client::AutomationField;
use ot_client::domain::{
    AutomationAction, AutomationDraft, AutomationSpec, ChatAccess, Destination, IfInterrupted,
    MAX_AUTO_RESUMES, Overlap,
};

use super::{
    AutomationAccessChoiceView, AutomationEditorScreen, AutomationTriggerKind, DEFAULT_TIMEOUT,
    WorkspaceDraft,
};
use crate::composer::access_text;
use crate::effect::Effect;

/// The most runs an automation may have going at once, as `ot-automation` enforces.
const MAX_PARALLEL_RUNS: u32 = 10;
/// The longest a command may run, as `ot-automation` enforces (C8).
const MAX_COMMAND_MINUTES: u32 = 24 * 60;
const DEFAULT_LIMIT: &str = "2";

/// Why a paired device cannot change a command automation, and where to (C17).
const COMMAND_ON_THE_COMPUTER: &str = "This automation runs a command, so it can only be changed on the computer it runs on: edit it in OpenThrottle there";
/// The same for one that new issues or pull requests start (plan a499dbeb, A11).
const ITEMS_ON_THE_COMPUTER: &str = "New issues or pull requests start this automation, so it can only be changed on the computer it runs on: edit it in OpenThrottle there";
const MADE_ON_THE_COMPUTER: &str = "An automation that runs a command, or that new issues or pull requests start, is made on the computer it runs on, not here.";

const PERMISSIONS_NOTE: &str = "It runs in your login shell with your full permissions: it can read, change and delete anything you can.";
const EVENT_NOTE: &str =
    "What started the run arrives as a JSON file whose path is in OT_EVENT_FILE:";
const PARALLEL_CHECKOUT_REASON: &str =
    "It needs a new worktree for each run: in one checkout they would change the same files";
const PARALLEL_CHAT_REASON: &str =
    "An automation that continues one thread cannot: a thread takes one turn at a time";
const WEBHOOK_ACCESS_REASON: &str = "Full access is only for a new worktree when a webhook, an issue or a pull request starts the command: its sender is outside this computer";
const AGENT_ACCESS_NOTE: &str = "The most an agent the script starts may do. It prevents accidents; the script itself is not limited.";

/// What an automation does when it fires.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AutomationActionKind {
    /// Send a prompt to an agent.
    #[default]
    Prompt,
    /// Run one shell line.
    Command,
}

/// What a fire does while an earlier run is still going, without the limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AutomationOverlapKind {
    Skip,
    Queue,
    /// Up to a limit at once, each in a new worktree.
    Parallel,
}

/// The unit a command's timeout is typed in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AutomationTimeoutUnit {
    #[default]
    Minutes,
    Hours,
}

/// What the user does on the action, the command's fields and "When already running"
/// (`Intent::AutomationCommand`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutomationCommandInput {
    ActionSelected(AutomationActionKind),
    CommandChanged(String),
    TimeoutUnitSelected(AutomationTimeoutUnit),
    OverlapSelected(AutomationOverlapKind),
    /// How many at once, as typed.
    OverlapLimitChanged(String),
    IfInterruptedSelected(IfInterrupted),
    AgentAccessSelected(ChatAccess),
}

/// One action of the control at the top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationActionChoiceView {
    pub action: AutomationActionKind,
    pub label: String,
    pub selected: bool,
}

/// One "When already running" choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationOverlapChoiceView {
    pub overlap: AutomationOverlapKind,
    pub label: String,
    pub description: String,
    pub selected: bool,
    pub can_select: bool,
    pub disabled_reason: Option<String>,
}

/// One "If interrupted" choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationInterruptedChoiceView {
    pub if_interrupted: IfInterrupted,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

/// One unit of a command's timeout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationTimeoutUnitChoiceView {
    pub unit: AutomationTimeoutUnit,
    pub label: String,
    pub selected: bool,
}

/// The fields only a command has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationCommandView {
    /// The shell line, as typed.
    pub command: String,
    pub command_error: Option<String>,
    /// That it runs with the user's full permissions.
    pub permissions_note: String,
    /// That the event arrives in `OT_EVENT_FILE`, then a command that reads it.
    pub event_note: String,
    pub event_example: String,
    pub timeout_units: Vec<AutomationTimeoutUnitChoiceView>,
    pub if_interrupted_choices: Vec<AutomationInterruptedChoiceView>,
    /// "Agents it starts may use".
    pub agent_access_choices: Vec<AutomationAccessChoiceView>,
    pub agent_access_note: String,
    pub agent_access_error: Option<String>,
}

/// What each action has of its own, put aside while the other one is on show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ActionSide {
    pub workspace: WorkspaceDraft,
    pub timeout: String,
    pub unit: AutomationTimeoutUnit,
    /// `None` until picked or loaded: then it follows the trigger ([`Overlap::default_for`]).
    pub overlap: Option<AutomationOverlapKind>,
    pub limit: String,
}

impl ActionSide {
    /// What a new automation with `action` starts from.
    pub(super) fn new(action: AutomationActionKind) -> Self {
        let (timeout, unit) = match action {
            AutomationActionKind::Prompt => (DEFAULT_TIMEOUT, AutomationTimeoutUnit::Minutes),
            AutomationActionKind::Command => ("1", AutomationTimeoutUnit::Hours),
        };
        Self {
            workspace: WorkspaceDraft::Unset,
            timeout: timeout.to_owned(),
            unit,
            overlap: None,
            limit: DEFAULT_LIMIT.to_owned(),
        }
    }
}

/// The settings only a command has, and the side of the action not on show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CommandDraft {
    pub action: AutomationActionKind,
    pub command: String,
    pub if_interrupted: IfInterrupted,
    pub agent_access: ChatAccess,
    pub other: ActionSide,
}

impl Default for CommandDraft {
    fn default() -> Self {
        Self {
            action: AutomationActionKind::Prompt,
            command: String::new(),
            if_interrupted: IfInterrupted::default(),
            agent_access: ChatAccess::Supervised,
            other: ActionSide::new(AutomationActionKind::Command),
        }
    }
}

const fn overlap_kind(overlap: Overlap) -> AutomationOverlapKind {
    match overlap {
        Overlap::Skip => AutomationOverlapKind::Skip,
        Overlap::Queue => AutomationOverlapKind::Queue,
        Overlap::Parallel { .. } => AutomationOverlapKind::Parallel,
    }
}

/// Why only the computer it runs on may change an automation, if that is so.
pub(crate) fn computer_only(draft: &AutomationDraft) -> Option<&'static str> {
    if draft.command().is_some() {
        Some(COMMAND_ON_THE_COMPUTER)
    } else if draft.spec.watches_items() {
        Some(ITEMS_ON_THE_COMPUTER)
    } else {
        None
    }
}

/// "When already running" in words, for the detail.
pub(crate) fn overlap_label(overlap: Overlap) -> String {
    match overlap {
        Overlap::Skip => "Skip the new run".to_owned(),
        Overlap::Queue => "Queue the new run".to_owned(),
        Overlap::Parallel { limit } => format!("Run up to {limit} at once"),
    }
}

/// "If interrupted" in words, for the detail.
pub(crate) const fn if_interrupted_label(setting: IfInterrupted) -> &'static str {
    match setting {
        IfInterrupted::Fail => "Stop and tell you",
        IfInterrupted::Resume => "Resume by itself",
    }
}

impl AutomationEditorScreen {
    pub(super) fn is_command(&self) -> bool {
        self.command.action == AutomationActionKind::Command
    }

    /// This app is a paired device: it cannot make or change an automation that runs a command (C17),
    /// or that new issues or pull requests start.
    pub(crate) fn set_remote(&mut self, remote: bool) {
        self.remote = remote;
    }

    /// Why nothing here can be changed: a saved automation only its computer may change, on a paired
    /// device.
    pub(super) fn read_only_reason(&self) -> Option<&'static str> {
        let saved = self.original.as_ref().filter(|_| self.remote)?;
        computer_only(&saved.automation.draft)
    }

    /// Something the user did, dropped while the automation is read-only.
    pub(crate) fn user_update(&mut self, event: super::Event) -> Vec<Effect> {
        if self.read_only_reason().is_some() {
            return Vec::new();
        }
        self.update(event)
    }

    /// Show `action`, putting aside what the other one has of its own.
    pub(super) fn select_action(&mut self, action: AutomationActionKind) {
        if self.command.action == action {
            return;
        }
        self.command.action = action;
        let other = &mut self.command.other;
        std::mem::swap(&mut self.workspace, &mut other.workspace);
        std::mem::swap(&mut self.timeout, &mut other.timeout);
        std::mem::swap(&mut self.timeout_unit, &mut other.unit);
        std::mem::swap(&mut self.overlap, &mut other.overlap);
        std::mem::swap(&mut self.overlap_limit, &mut other.limit);
    }

    /// The action, and what goes with it, of a saved automation. Its workspace is loaded after this.
    pub(super) fn load_command(&mut self, draft: &AutomationDraft) {
        match draft.command() {
            Some(command) => {
                self.select_action(AutomationActionKind::Command);
                command.clone_into(&mut self.command.command);
            }
            None => self.select_action(AutomationActionKind::Prompt),
        }
        self.command.if_interrupted = draft.if_interrupted;
        self.command.agent_access = draft.agent_access;
        let minutes = draft.timeout_minutes;
        (self.timeout, self.timeout_unit) = if self.is_command() && minutes.is_multiple_of(60) {
            ((minutes / 60).to_string(), AutomationTimeoutUnit::Hours)
        } else {
            (minutes.to_string(), AutomationTimeoutUnit::Minutes)
        };
        self.overlap = Some(overlap_kind(draft.overlap));
        if let Some(limit) = draft.overlap.limit() {
            self.overlap_limit = limit.to_string();
        }
    }

    pub(super) fn command_input(&mut self, input: AutomationCommandInput) {
        match input {
            AutomationCommandInput::ActionSelected(action) => {
                if action == AutomationActionKind::Command && self.remote {
                    return;
                }
                self.select_action(action);
                self.field_errors.clear();
                self.error = None;
            }
            AutomationCommandInput::CommandChanged(command) => {
                self.command.command = command;
                self.clear(&[AutomationField::Command]);
            }
            AutomationCommandInput::TimeoutUnitSelected(unit) => {
                self.select_timeout_unit(unit);
                self.clear(&[AutomationField::Timeout]);
            }
            AutomationCommandInput::OverlapSelected(overlap) => {
                if overlap != AutomationOverlapKind::Parallel || self.parallel_block().is_none() {
                    self.overlap = Some(overlap);
                }
                self.clear(&[AutomationField::Overlap]);
            }
            AutomationCommandInput::OverlapLimitChanged(limit) => {
                self.overlap_limit = limit;
                self.clear(&[AutomationField::Overlap]);
            }
            AutomationCommandInput::IfInterruptedSelected(setting) => {
                self.command.if_interrupted = setting;
            }
            AutomationCommandInput::AgentAccessSelected(access) => {
                if self.agent_access_block(access).is_none() {
                    self.command.agent_access = access;
                }
                self.clear(&[AutomationField::Access]);
            }
        }
    }

    /// Change the unit, keeping the length of time when the new unit can say it in whole numbers.
    fn select_timeout_unit(&mut self, unit: AutomationTimeoutUnit) {
        if self.timeout_unit == unit {
            return;
        }
        self.timeout_unit = unit;
        if let Ok(value) = self.timeout.trim().parse::<u32>() {
            match unit {
                AutomationTimeoutUnit::Minutes => {
                    self.timeout = value.saturating_mul(60).to_string();
                }
                AutomationTimeoutUnit::Hours if value.is_multiple_of(60) => {
                    self.timeout = (value / 60).to_string();
                }
                AutomationTimeoutUnit::Hours => {}
            }
        }
    }

    /// Why several runs at once cannot be picked.
    fn parallel_block(&self) -> Option<&'static str> {
        if !self.is_command() && self.destination == Destination::Chat {
            Some(PARALLEL_CHAT_REASON)
        } else if self.workspace != WorkspaceDraft::NewWorktree {
            Some(PARALLEL_CHECKOUT_REASON)
        } else {
            None
        }
    }

    /// Why the script's agents cannot have `access` (C10; A10 of plan a499dbeb).
    fn agent_access_block(&self, access: ChatAccess) -> Option<&'static str> {
        if !self.kind.is_outside() || self.workspace == WorkspaceDraft::NewWorktree {
            return None;
        }
        match access {
            ChatAccess::FullAccess => Some(WEBHOOK_ACCESS_REASON),
            ChatAccess::Auto if self.watches_items() => Some(super::ITEM_AUTO_REASON),
            _ => None,
        }
    }

    /// Drop what the workspace or trigger no longer allows. Waiting in line is the nearest to
    /// running at once: no run is lost.
    pub(super) fn normalize_command(&mut self) {
        if self.overlap == Some(AutomationOverlapKind::Parallel) && self.parallel_block().is_some()
        {
            self.overlap = Some(AutomationOverlapKind::Queue);
        }
        if self.is_command() && self.agent_access_block(self.command.agent_access).is_some() {
            self.command.agent_access = ChatAccess::AutoAcceptEdits;
        }
    }

    /// The overlap picked, or what this trigger starts with.
    fn overlap_shown(&self) -> AutomationOverlapKind {
        self.overlap.unwrap_or_else(|| {
            overlap_kind(if self.kind.is_outside() {
                Overlap::default_for(&AutomationSpec::Webhook)
            } else {
                Overlap::Skip
            })
        })
    }

    pub(super) fn overlap_value(&self) -> Result<Overlap, String> {
        Ok(match self.overlap_shown() {
            AutomationOverlapKind::Skip => Overlap::Skip,
            AutomationOverlapKind::Queue => Overlap::Queue,
            AutomationOverlapKind::Parallel => match self.overlap_limit.trim().parse::<u32>() {
                Ok(limit) if (1..=MAX_PARALLEL_RUNS).contains(&limit) => {
                    Overlap::Parallel { limit }
                }
                _ => {
                    return Err(format!(
                        "Enter how many may run at once, 1 to {MAX_PARALLEL_RUNS}"
                    ));
                }
            },
        })
    }

    fn command_line_error(&self) -> Option<String> {
        self.command
            .command
            .trim()
            .chars()
            .any(|c| c.is_control() && c != '\t')
            .then(|| {
                "Write the command as one line, or put the lines in a script it runs".to_owned()
            })
    }

    pub(super) fn action_value(&self) -> Result<AutomationAction, String> {
        if !self.is_command() {
            if self.prompt.trim().is_empty() {
                return Err("Write the prompt it runs".to_owned());
            }
            return Ok(AutomationAction::Prompt);
        }
        let command = self.command.command.trim();
        if command.is_empty() {
            return Err("Write the command it runs".to_owned());
        }
        match self.command_line_error() {
            Some(error) => Err(error),
            None => Ok(AutomationAction::Command {
                command: command.to_owned(),
            }),
        }
    }

    pub(super) fn timeout_value(&self) -> Result<u32, String> {
        let typed = self.timeout.trim().parse::<u32>();
        if !self.is_command() {
            return typed.map_err(|_| "Enter the timeout in minutes".to_owned());
        }
        let minutes = typed.map(|value| match self.timeout_unit {
            AutomationTimeoutUnit::Minutes => value,
            AutomationTimeoutUnit::Hours => value.saturating_mul(60),
        });
        match minutes {
            Ok(minutes) if (1..=MAX_COMMAND_MINUTES).contains(&minutes) => Ok(minutes),
            _ => Err("Enter a timeout of up to 24 hours".to_owned()),
        }
    }

    // ----- the view -----

    /// The action control: only the prompt where a command cannot be made.
    pub(super) fn action_choices(&self) -> Vec<AutomationActionChoiceView> {
        [
            (AutomationActionKind::Prompt, "Send a prompt"),
            (AutomationActionKind::Command, "Run a command"),
        ]
        .into_iter()
        .filter(|(action, _)| !self.remote || *action == self.command.action)
        .map(|(action, label)| AutomationActionChoiceView {
            action,
            label: label.to_owned(),
            selected: action == self.command.action,
        })
        .collect()
    }

    /// Said in place of the control on a paired device.
    pub(super) fn action_note(&self) -> Option<String> {
        (self.remote && !self.is_command()).then(|| MADE_ON_THE_COMPUTER.to_owned())
    }

    pub(super) fn overlap_choices(&self) -> Vec<AutomationOverlapChoiceView> {
        let shown = self.overlap_shown();
        [
            (
                AutomationOverlapKind::Skip,
                "Skip",
                if self.watches_items() {
                    "Leave the new run out for good: what would have started it does not come back"
                } else {
                    "Leave the new run out, and say so in the history"
                },
            ),
            (
                AutomationOverlapKind::Queue,
                "Queue",
                "Start the new run when the one before it ends",
            ),
            (
                AutomationOverlapKind::Parallel,
                "Run several at once",
                "Start each in its own new worktree, up to the limit; the rest wait",
            ),
        ]
        .into_iter()
        .map(|(overlap, label, description)| {
            let block = (overlap == AutomationOverlapKind::Parallel)
                .then(|| self.parallel_block())
                .flatten();
            AutomationOverlapChoiceView {
                overlap,
                label: label.to_owned(),
                description: description.to_owned(),
                selected: overlap == shown,
                can_select: block.is_none(),
                disabled_reason: block.map(str::to_owned),
            }
        })
        .collect()
    }

    /// How many at once, as typed; `None` unless that is the choice.
    pub(super) fn overlap_limit_view(&self) -> Option<String> {
        (self.overlap_shown() == AutomationOverlapKind::Parallel)
            .then(|| self.overlap_limit.clone())
    }

    pub(super) fn command_view(&self) -> Option<AutomationCommandView> {
        if !self.is_command() {
            return None;
        }
        Some(AutomationCommandView {
            command: self.command.command.clone(),
            command_error: self
                .field_errors
                .get(&AutomationField::Command)
                .cloned()
                .or_else(|| self.command_line_error()),
            permissions_note: PERMISSIONS_NOTE.to_owned(),
            event_note: EVENT_NOTE.to_owned(),
            event_example: match self.kind {
                AutomationTriggerKind::Webhook => {
                    "jq -r .payload.issue.html_url \"$OT_EVENT_FILE\""
                }
                AutomationTriggerKind::IssueOpened | AutomationTriggerKind::PullRequestOpened => {
                    "jq -r .item.url \"$OT_EVENT_FILE\""
                }
                _ => "jq -r .dueAt \"$OT_EVENT_FILE\"",
            }
            .to_owned(),
            timeout_units: [
                (AutomationTimeoutUnit::Minutes, "Minutes"),
                (AutomationTimeoutUnit::Hours, "Hours"),
            ]
            .into_iter()
            .map(|(unit, label)| AutomationTimeoutUnitChoiceView {
                unit,
                label: label.to_owned(),
                selected: unit == self.timeout_unit,
            })
            .collect(),
            if_interrupted_choices: [
                (
                    IfInterrupted::Fail,
                    "When this computer or OpenThrottle restarts during a run, you choose Resume or Start over"
                        .to_owned(),
                ),
                (
                    IfInterrupted::Resume,
                    format!(
                        "Run it again from the top after a restart, up to {MAX_AUTO_RESUMES} times. Finished `ot step` steps are not repeated; everything else is"
                    ),
                ),
            ]
            .into_iter()
            .map(|(setting, description)| AutomationInterruptedChoiceView {
                if_interrupted: setting,
                label: if_interrupted_label(setting).to_owned(),
                description,
                selected: setting == self.command.if_interrupted,
            })
            .collect(),
            agent_access_choices: ChatAccess::ALL
                .into_iter()
                .map(|access| {
                    let (label, description) = access_text(access);
                    let block = self.agent_access_block(access);
                    AutomationAccessChoiceView {
                        access,
                        label: label.to_owned(),
                        description: description.to_owned(),
                        selected: access == self.command.agent_access,
                        can_select: block.is_none(),
                        disabled_reason: block.map(str::to_owned),
                    }
                })
                .collect(),
            agent_access_note: AGENT_ACCESS_NOTE.to_owned(),
            agent_access_error: self.field_errors.get(&AutomationField::Access).cloned(),
        })
    }
}
