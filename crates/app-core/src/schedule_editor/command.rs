//! The command half of the schedule editor (plan 735b50a9): what a schedule does (send a prompt or
//! run a command), and for a command its shell line, timeout unit, what becomes of an interrupted
//! run and what the agents its script starts may do. "When already running" is here too, though a
//! prompt has it as well.
//!
//! The two actions keep their own workspace, timeout and overlap: a command starts on an existing
//! checkout with an hour, a prompt in a new worktree with 15 minutes, and switching back and forth
//! must lose neither ([`ActionSide`]).

use ot_client::ScheduleField;
use ot_client::domain::{
    ChatAccess, Destination, IfInterrupted, MAX_AUTO_RESUMES, Overlap, ScheduleAction,
    ScheduleDraft, ScheduleSpec,
};

use super::{
    DEFAULT_TIMEOUT, ScheduleAccessChoiceView, ScheduleEditorScreen, ScheduleKind, WorkspaceDraft,
};
use crate::composer::access_text;
use crate::effect::Effect;

/// The most runs a schedule may have going at once, as `ot-schedule` enforces.
const MAX_PARALLEL_RUNS: u32 = 10;
/// The longest a command may run, as `ot-schedule` enforces (C8).
const MAX_COMMAND_MINUTES: u32 = 24 * 60;
const DEFAULT_LIMIT: &str = "2";

/// Why a paired device cannot change a command schedule, and where to (C17).
pub(crate) const EDITED_ON_THE_COMPUTER: &str = "This schedule runs a command, so it can only be changed on the computer it runs on: edit it in OpenThrottle there";
const MADE_ON_THE_COMPUTER: &str =
    "A schedule that runs a command is made on the computer it runs on, not here.";

const PERMISSIONS_NOTE: &str = "It runs in your login shell with your full permissions: it can read, change and delete anything you can.";
const EVENT_NOTE: &str =
    "What started the run arrives as a JSON file whose path is in OT_EVENT_FILE:";
const PARALLEL_CHECKOUT_REASON: &str =
    "It needs a new worktree for each run: in one checkout they would change the same files";
const PARALLEL_CHAT_REASON: &str =
    "A schedule that continues one thread cannot: a thread takes one turn at a time";
const WEBHOOK_ACCESS_REASON: &str = "Full access is only for a new worktree when a webhook starts the command: its sender is outside this computer";
const AGENT_ACCESS_NOTE: &str = "The most an agent the script starts may do. It prevents accidents; the script itself is not limited.";

/// What a schedule does when it fires.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ScheduleActionKind {
    /// Send a prompt to an agent.
    #[default]
    Prompt,
    /// Run one shell line.
    Command,
}

/// What a fire does while an earlier run is still going, without the limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScheduleOverlapKind {
    Skip,
    Queue,
    /// Up to a limit at once, each in a new worktree.
    Parallel,
}

/// The unit a command's timeout is typed in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ScheduleTimeoutUnit {
    #[default]
    Minutes,
    Hours,
}

/// What the user does on the action, the command's fields and "When already running"
/// (`Intent::ScheduleCommand`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleCommandInput {
    ActionSelected(ScheduleActionKind),
    CommandChanged(String),
    TimeoutUnitSelected(ScheduleTimeoutUnit),
    OverlapSelected(ScheduleOverlapKind),
    /// How many at once, as typed.
    OverlapLimitChanged(String),
    IfInterruptedSelected(IfInterrupted),
    AgentAccessSelected(ChatAccess),
}

/// One action of the control at the top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleActionChoiceView {
    pub action: ScheduleActionKind,
    pub label: String,
    pub selected: bool,
}

/// One "When already running" choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleOverlapChoiceView {
    pub overlap: ScheduleOverlapKind,
    pub label: String,
    pub description: String,
    pub selected: bool,
    pub can_select: bool,
    pub disabled_reason: Option<String>,
}

/// One "If interrupted" choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleInterruptedChoiceView {
    pub if_interrupted: IfInterrupted,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

/// One unit of a command's timeout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleTimeoutUnitChoiceView {
    pub unit: ScheduleTimeoutUnit,
    pub label: String,
    pub selected: bool,
}

/// The fields only a command has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleCommandView {
    /// The shell line, as typed.
    pub command: String,
    pub command_error: Option<String>,
    /// That it runs with the user's full permissions.
    pub permissions_note: String,
    /// That the event arrives in `OT_EVENT_FILE`, then a command that reads it.
    pub event_note: String,
    pub event_example: String,
    pub timeout_units: Vec<ScheduleTimeoutUnitChoiceView>,
    pub if_interrupted_choices: Vec<ScheduleInterruptedChoiceView>,
    /// "Agents it starts may use".
    pub agent_access_choices: Vec<ScheduleAccessChoiceView>,
    pub agent_access_note: String,
    pub agent_access_error: Option<String>,
}

/// What each action has of its own, put aside while the other one is on show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ActionSide {
    pub workspace: WorkspaceDraft,
    pub timeout: String,
    pub unit: ScheduleTimeoutUnit,
    /// `None` until picked or loaded: then it follows the trigger ([`Overlap::default_for`]).
    pub overlap: Option<ScheduleOverlapKind>,
    pub limit: String,
}

impl ActionSide {
    /// What a new schedule with `action` starts from.
    pub(super) fn new(action: ScheduleActionKind) -> Self {
        let (timeout, unit) = match action {
            ScheduleActionKind::Prompt => (DEFAULT_TIMEOUT, ScheduleTimeoutUnit::Minutes),
            ScheduleActionKind::Command => ("1", ScheduleTimeoutUnit::Hours),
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
    pub action: ScheduleActionKind,
    pub command: String,
    pub if_interrupted: IfInterrupted,
    pub agent_access: ChatAccess,
    pub other: ActionSide,
}

impl Default for CommandDraft {
    fn default() -> Self {
        Self {
            action: ScheduleActionKind::Prompt,
            command: String::new(),
            if_interrupted: IfInterrupted::default(),
            agent_access: ChatAccess::Supervised,
            other: ActionSide::new(ScheduleActionKind::Command),
        }
    }
}

const fn overlap_kind(overlap: Overlap) -> ScheduleOverlapKind {
    match overlap {
        Overlap::Skip => ScheduleOverlapKind::Skip,
        Overlap::Queue => ScheduleOverlapKind::Queue,
        Overlap::Parallel { .. } => ScheduleOverlapKind::Parallel,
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

impl ScheduleEditorScreen {
    pub(super) fn is_command(&self) -> bool {
        self.command.action == ScheduleActionKind::Command
    }

    /// This app is a paired device: it cannot make or change a schedule that runs a command (C17).
    pub(crate) fn set_remote(&mut self, remote: bool) {
        self.remote = remote;
    }

    /// Why nothing here can be changed: a saved command schedule, on a paired device.
    pub(super) fn read_only_reason(&self) -> Option<&'static str> {
        let saved = self
            .original
            .as_ref()
            .is_some_and(|item| item.schedule.draft.command().is_some());
        (self.remote && saved).then_some(EDITED_ON_THE_COMPUTER)
    }

    /// Something the user did, dropped while the schedule is read-only.
    pub(crate) fn user_update(&mut self, event: super::Event) -> Vec<Effect> {
        if self.read_only_reason().is_some() {
            return Vec::new();
        }
        self.update(event)
    }

    /// Show `action`, putting aside what the other one has of its own.
    pub(super) fn select_action(&mut self, action: ScheduleActionKind) {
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

    /// The action, and what goes with it, of a saved schedule. Its workspace is loaded after this.
    pub(super) fn load_command(&mut self, draft: &ScheduleDraft) {
        match draft.command() {
            Some(command) => {
                self.select_action(ScheduleActionKind::Command);
                command.clone_into(&mut self.command.command);
            }
            None => self.select_action(ScheduleActionKind::Prompt),
        }
        self.command.if_interrupted = draft.if_interrupted;
        self.command.agent_access = draft.agent_access;
        let minutes = draft.timeout_minutes;
        (self.timeout, self.timeout_unit) = if self.is_command() && minutes.is_multiple_of(60) {
            ((minutes / 60).to_string(), ScheduleTimeoutUnit::Hours)
        } else {
            (minutes.to_string(), ScheduleTimeoutUnit::Minutes)
        };
        self.overlap = Some(overlap_kind(draft.overlap));
        if let Some(limit) = draft.overlap.limit() {
            self.overlap_limit = limit.to_string();
        }
    }

    pub(super) fn command_input(&mut self, input: ScheduleCommandInput) {
        match input {
            ScheduleCommandInput::ActionSelected(action) => {
                if action == ScheduleActionKind::Command && self.remote {
                    return;
                }
                self.select_action(action);
                self.field_errors.clear();
                self.error = None;
            }
            ScheduleCommandInput::CommandChanged(command) => {
                self.command.command = command;
                self.clear(&[ScheduleField::Command]);
            }
            ScheduleCommandInput::TimeoutUnitSelected(unit) => {
                self.select_timeout_unit(unit);
                self.clear(&[ScheduleField::Timeout]);
            }
            ScheduleCommandInput::OverlapSelected(overlap) => {
                if overlap != ScheduleOverlapKind::Parallel || self.parallel_block().is_none() {
                    self.overlap = Some(overlap);
                }
                self.clear(&[ScheduleField::Overlap]);
            }
            ScheduleCommandInput::OverlapLimitChanged(limit) => {
                self.overlap_limit = limit;
                self.clear(&[ScheduleField::Overlap]);
            }
            ScheduleCommandInput::IfInterruptedSelected(setting) => {
                self.command.if_interrupted = setting;
            }
            ScheduleCommandInput::AgentAccessSelected(access) => {
                if access != ChatAccess::FullAccess || self.agent_full_access_block().is_none() {
                    self.command.agent_access = access;
                }
                self.clear(&[ScheduleField::Access]);
            }
        }
    }

    /// Change the unit, keeping the length of time when the new unit can say it in whole numbers.
    fn select_timeout_unit(&mut self, unit: ScheduleTimeoutUnit) {
        if self.timeout_unit == unit {
            return;
        }
        self.timeout_unit = unit;
        if let Ok(value) = self.timeout.trim().parse::<u32>() {
            match unit {
                ScheduleTimeoutUnit::Minutes => {
                    self.timeout = value.saturating_mul(60).to_string();
                }
                ScheduleTimeoutUnit::Hours if value.is_multiple_of(60) => {
                    self.timeout = (value / 60).to_string();
                }
                ScheduleTimeoutUnit::Hours => {}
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

    /// Why the script's agents cannot have full access (C10).
    fn agent_full_access_block(&self) -> Option<&'static str> {
        (self.kind == ScheduleKind::Webhook && self.workspace != WorkspaceDraft::NewWorktree)
            .then_some(WEBHOOK_ACCESS_REASON)
    }

    /// Drop what the workspace or trigger no longer allows. Waiting in line is the nearest to
    /// running at once: no run is lost.
    pub(super) fn normalize_command(&mut self) {
        if self.overlap == Some(ScheduleOverlapKind::Parallel) && self.parallel_block().is_some() {
            self.overlap = Some(ScheduleOverlapKind::Queue);
        }
        if self.is_command()
            && self.command.agent_access == ChatAccess::FullAccess
            && self.agent_full_access_block().is_some()
        {
            self.command.agent_access = ChatAccess::AutoAcceptEdits;
        }
    }

    /// The overlap picked, or what this trigger starts with.
    fn overlap_shown(&self) -> ScheduleOverlapKind {
        self.overlap.unwrap_or_else(|| {
            overlap_kind(if self.kind == ScheduleKind::Webhook {
                Overlap::default_for(&ScheduleSpec::Webhook)
            } else {
                Overlap::Skip
            })
        })
    }

    pub(super) fn overlap_value(&self) -> Result<Overlap, String> {
        Ok(match self.overlap_shown() {
            ScheduleOverlapKind::Skip => Overlap::Skip,
            ScheduleOverlapKind::Queue => Overlap::Queue,
            ScheduleOverlapKind::Parallel => match self.overlap_limit.trim().parse::<u32>() {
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

    pub(super) fn action_value(&self) -> Result<ScheduleAction, String> {
        if !self.is_command() {
            if self.prompt.trim().is_empty() {
                return Err("Write the prompt it runs".to_owned());
            }
            return Ok(ScheduleAction::Prompt);
        }
        let command = self.command.command.trim();
        if command.is_empty() {
            return Err("Write the command it runs".to_owned());
        }
        match self.command_line_error() {
            Some(error) => Err(error),
            None => Ok(ScheduleAction::Command {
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
            ScheduleTimeoutUnit::Minutes => value,
            ScheduleTimeoutUnit::Hours => value.saturating_mul(60),
        });
        match minutes {
            Ok(minutes) if (1..=MAX_COMMAND_MINUTES).contains(&minutes) => Ok(minutes),
            _ => Err("Enter a timeout of up to 24 hours".to_owned()),
        }
    }

    // ----- the view -----

    /// The action control: only the prompt where a command cannot be made.
    pub(super) fn action_choices(&self) -> Vec<ScheduleActionChoiceView> {
        [
            (ScheduleActionKind::Prompt, "Send a prompt"),
            (ScheduleActionKind::Command, "Run a command"),
        ]
        .into_iter()
        .filter(|(action, _)| !self.remote || *action == self.command.action)
        .map(|(action, label)| ScheduleActionChoiceView {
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

    pub(super) fn overlap_choices(&self) -> Vec<ScheduleOverlapChoiceView> {
        let shown = self.overlap_shown();
        [
            (
                ScheduleOverlapKind::Skip,
                "Skip",
                "Leave the new run out, and say so in the history",
            ),
            (
                ScheduleOverlapKind::Queue,
                "Queue",
                "Start the new run when the one before it ends",
            ),
            (
                ScheduleOverlapKind::Parallel,
                "Run several at once",
                "Start each in its own new worktree, up to the limit; the rest wait",
            ),
        ]
        .into_iter()
        .map(|(overlap, label, description)| {
            let block = (overlap == ScheduleOverlapKind::Parallel)
                .then(|| self.parallel_block())
                .flatten();
            ScheduleOverlapChoiceView {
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
        (self.overlap_shown() == ScheduleOverlapKind::Parallel).then(|| self.overlap_limit.clone())
    }

    pub(super) fn command_view(&self) -> Option<ScheduleCommandView> {
        if !self.is_command() {
            return None;
        }
        let full_block = self.agent_full_access_block();
        Some(ScheduleCommandView {
            command: self.command.command.clone(),
            command_error: self
                .field_errors
                .get(&ScheduleField::Command)
                .cloned()
                .or_else(|| self.command_line_error()),
            permissions_note: PERMISSIONS_NOTE.to_owned(),
            event_note: EVENT_NOTE.to_owned(),
            event_example: if self.kind == ScheduleKind::Webhook {
                "jq -r .payload.issue.html_url \"$OT_EVENT_FILE\""
            } else {
                "jq -r .dueAt \"$OT_EVENT_FILE\""
            }
            .to_owned(),
            timeout_units: [
                (ScheduleTimeoutUnit::Minutes, "Minutes"),
                (ScheduleTimeoutUnit::Hours, "Hours"),
            ]
            .into_iter()
            .map(|(unit, label)| ScheduleTimeoutUnitChoiceView {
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
            .map(|(setting, description)| ScheduleInterruptedChoiceView {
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
                    let block = full_block.filter(|_| access == ChatAccess::FullAccess);
                    ScheduleAccessChoiceView {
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
            agent_access_error: self.field_errors.get(&ScheduleField::Access).cloned(),
        })
    }
}
