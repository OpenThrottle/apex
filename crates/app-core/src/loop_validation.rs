//! A repository's loop validation as the repository page shows it (decision 12 of the
//! per-repository loop commands plan): for each of the three lists a loop runs (setup, per task,
//! final) the commands in effect and where they come from, Approve and Withdraw for a list that
//! comes from the committed `.openthrottle/ot-loop.json`, and an editor for the repository's setting
//! in otd (add, remove, reorder, timeout), where a command can also be picked from the repository's
//! saved project actions. Below them, the file's `verify` block (plan 01a26879): the commands a
//! loop run's agent may run to see the UI, with its `about` text, Approve and Withdraw. It comes
//! from the file only, so it has no editor.
//!
//! The daemon resolves a list in this order, and so does [`resolve`]: the setting when it has
//! commands for the list, else the file's, else nothing. File commands are never edited here.
//! Approving sends the hash the user was shown; the daemon stores it only if the file still hashes
//! to it, so a file that changed since needs a new look. Everything it writes is
//! `Change::WorktreeSettingsChanged(Repository)`, which re-reads the lists, as it does the
//! worktree commands card.

use ot_client::domain::{
    LoopCommandList, LoopCommands, LoopCommandsSetting, LoopFileList, LoopListKind, LoopVerifyFile,
    ProjectAction, RepositoryId,
};

use crate::Tone;
use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::toasts::Toast;

/// The limit a command has when neither the setting nor the file gives one (the loop runner's
/// own defaults).
const DEFAULT_TIMEOUT_MINUTES: u32 = 30;
const DEFAULT_FINAL_TIMEOUT_MINUTES: u32 = 60;

/// What the user does in the Loop validation section. `list` is `setup`, `validation` or `final`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoopValidationInput {
    /// Approve the file's list whose commands hash to `hash` (the text the user was shown).
    Approve {
        list: String,
        hash: String,
    },
    /// Withdraw the approval of the file's list.
    Withdraw {
        list: String,
    },
    /// Approve the file's `verify` block whose commands and `about` hash to `hash`.
    ApproveVerify {
        hash: String,
    },
    /// Withdraw the approval of the file's `verify` block.
    WithdrawVerify,
    /// The text of the "add a command" box.
    SetDraft {
        list: String,
        text: String,
    },
    /// Add the drafted command to the setting's list.
    AddCommand {
        list: String,
    },
    /// Add the command of one of the repository's saved actions to the setting's list.
    AddAction {
        list: String,
        action_id: String,
    },
    Remove {
        list: String,
        index: u32,
    },
    MoveUp {
        list: String,
        index: u32,
    },
    MoveDown {
        list: String,
        index: u32,
    },
    /// The list's time limit in whole minutes as typed; empty clears it.
    SetTimeout {
        list: String,
        text: String,
    },
}

/// What can happen to the section.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// `loopCommands.get` answered.
    Loaded { commands: LoopCommands },
    LoadFailed {
        repository_id: RepositoryId,
        failure: ClientFailure,
    },
    /// A write finished; on success `outcome` is what `loopCommands.get` would now say.
    Written {
        repository_id: RepositoryId,
        write: Write,
        outcome: Result<LoopCommands, ClientFailure>,
    },
}

/// Which write finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    /// The setting was replaced.
    Setting,
    Approve(LoopListKind),
    Withdraw(LoopListKind),
    ApproveVerify,
    WithdrawVerify,
}

/// Where a list's commands in effect come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Setting,
    File,
    Nothing,
}

impl Source {
    const fn key(self) -> &'static str {
        match self {
            Self::Setting => "setting",
            Self::File => "file",
            Self::Nothing => "none",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Setting => "From this repository's setting",
            Self::File => "From .openthrottle/ot-loop.json",
            Self::Nothing => "Nothing set",
        }
    }
}

/// The list's source as the daemon resolves it (the plan's own commands are not a thing of a
/// repository page).
#[must_use]
pub fn resolve(commands: &LoopCommands, kind: LoopListKind) -> Source {
    if commands
        .setting
        .list(kind)
        .is_some_and(|list| !list.commands.is_empty())
    {
        Source::Setting
    } else if file_list(commands, kind).is_some() {
        Source::File
    } else {
        Source::Nothing
    }
}

fn file_list(commands: &LoopCommands, kind: LoopListKind) -> Option<&LoopFileList> {
    commands
        .file
        .iter()
        .find(|list| list.kind == kind && !list.commands.is_empty())
}

const fn slot(kind: LoopListKind) -> usize {
    match kind {
        LoopListKind::Setup => 0,
        LoopListKind::Validation => 1,
        LoopListKind::Final => 2,
    }
}

const fn label(kind: LoopListKind) -> &'static str {
    match kind {
        LoopListKind::Setup => "Setup",
        LoopListKind::Validation => "Per task",
        LoopListKind::Final => "Final",
    }
}

const fn describe(kind: LoopListKind) -> &'static str {
    match kind {
        LoopListKind::Setup => "Runs once before the first task of a run.",
        LoopListKind::Validation => "Runs after each task's agent turn.",
        LoopListKind::Final => "Runs once on the squashed head.",
    }
}

const fn setting_slot(
    setting: &mut LoopCommandsSetting,
    kind: LoopListKind,
) -> &mut Option<LoopCommandList> {
    match kind {
        LoopListKind::Setup => &mut setting.setup,
        LoopListKind::Validation => &mut setting.validation,
        LoopListKind::Final => &mut setting.final_validation,
    }
}

/// One repository's section: what the daemon last said, and what the user is typing.
#[derive(Debug)]
pub struct LoopValidation {
    repository_id: RepositoryId,
    commands: Option<LoopCommands>,
    /// `loopCommands.get` was asked for on this connection.
    asked: bool,
    load_error: Option<String>,
    /// A write is on its way.
    working: bool,
    /// The text of each list's "add a command" box.
    drafts: [String; 3],
    /// Bumped when a draft is cleared, so the UI's uncontrolled box starts empty again.
    generations: [u32; 3],
    /// The list whose drafted command is being added.
    adding: Option<LoopListKind>,
    timeout_errors: [Option<String>; 3],
    /// Bumped when the timeout box should show the stored value again.
    timeout_generations: [u32; 3],
}

impl LoopValidation {
    #[must_use]
    pub const fn new(repository_id: RepositoryId) -> Self {
        Self {
            repository_id,
            commands: None,
            asked: false,
            load_error: None,
            working: false,
            drafts: [String::new(), String::new(), String::new()],
            generations: [0; 3],
            adding: None,
            timeout_errors: [None, None, None],
            timeout_generations: [0; 3],
        }
    }

    #[must_use]
    pub const fn repository_id(&self) -> RepositoryId {
        self.repository_id
    }

    /// Ask for the lists unless they were asked for on this connection.
    pub(crate) fn want(&mut self, online: bool) -> Vec<Effect> {
        if online && !self.asked {
            self.asked = true;
            vec![Effect::LoadLoopCommands {
                repository_id: self.repository_id,
            }]
        } else {
            Vec::new()
        }
    }

    /// Read the lists, and so the file, again.
    pub(crate) fn refresh(&mut self, online: bool) -> Vec<Effect> {
        self.asked = false;
        self.want(online)
    }

    /// The daemon says the repository's settings or approvals changed.
    pub(crate) fn changed(&mut self, repository_id: RepositoryId, online: bool) -> Vec<Effect> {
        if repository_id != self.repository_id {
            return Vec::new();
        }
        if self.commands.is_some() {
            self.refresh(online)
        } else {
            Vec::new()
        }
    }

    /// A new connection: read again.
    pub(crate) fn reconnect(&mut self) {
        self.asked = false;
        self.working = false;
    }

    pub(crate) fn update(&mut self, event: Event, online: bool) -> Vec<Effect> {
        match event {
            Event::Loaded { commands } if commands.repository_id == self.repository_id => {
                self.load_error = None;
                self.commands = Some(commands);
                Vec::new()
            }
            Event::LoadFailed {
                repository_id,
                failure,
            } if repository_id == self.repository_id => {
                self.load_error = failure.display();
                // Ask again the next time the section is wanted.
                self.asked = false;
                Vec::new()
            }
            Event::Written {
                repository_id,
                write,
                outcome,
            } if repository_id == self.repository_id => self.written(write, outcome, online),
            _ => Vec::new(),
        }
    }

    fn written(
        &mut self,
        write: Write,
        outcome: Result<LoopCommands, ClientFailure>,
        online: bool,
    ) -> Vec<Effect> {
        self.working = false;
        let adding = self.adding.take();
        match outcome {
            Ok(commands) => {
                self.load_error = None;
                self.commands = Some(commands);
                if let Some(kind) = adding {
                    self.drafts[slot(kind)].clear();
                    self.generations[slot(kind)] += 1;
                }
                for kind in LoopListKind::ALL {
                    self.timeout_errors[slot(kind)] = None;
                    self.timeout_generations[slot(kind)] += 1;
                }
                let key = format!("loop-commands-{}", self.repository_id);
                match write {
                    Write::Setting => Vec::new(),
                    Write::Approve(kind) => vec![Effect::Toast(
                        Toast::success(format!(
                            "Approved the {} commands",
                            label(kind).to_lowercase()
                        ))
                        .with_key(key),
                    )],
                    Write::Withdraw(kind) => vec![Effect::Toast(
                        Toast::info(format!(
                            "Withdrew the approval of the {} commands",
                            label(kind).to_lowercase()
                        ))
                        .with_key(key),
                    )],
                    Write::ApproveVerify => vec![Effect::Toast(
                        Toast::success("Approved the UI verification commands").with_key(key),
                    )],
                    Write::WithdrawVerify => vec![Effect::Toast(
                        Toast::info("Withdrew the approval of the UI verification commands")
                            .with_key(key),
                    )],
                }
            }
            Err(failure) => {
                let title = match write {
                    Write::Setting => "Could not save the loop commands",
                    Write::Approve(_) | Write::ApproveVerify => "Could not approve the commands",
                    Write::Withdraw(_) | Write::WithdrawVerify => "Could not withdraw the approval",
                };
                let mut effects = Toast::action_failed(title, &failure);
                // The file may have changed since it was read: read it again.
                effects.extend(self.refresh(online));
                effects
            }
        }
    }

    /// Why nothing can be changed now, if so.
    fn block(&self, online: bool) -> Option<String> {
        if !online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.commands.is_none() {
            Some("The commands have not loaded yet".to_owned())
        } else if self.working {
            Some("Saving…".to_owned())
        } else {
            None
        }
    }

    pub(crate) fn input(
        &mut self,
        input: LoopValidationInput,
        actions: &[ProjectAction],
        online: bool,
    ) -> Vec<Effect> {
        match input {
            LoopValidationInput::ApproveVerify { hash } => {
                return self.approve_verify(hash, online);
            }
            LoopValidationInput::WithdrawVerify => return self.withdraw_verify(online),
            _ => {}
        }
        let Some(kind) = (match &input {
            LoopValidationInput::ApproveVerify { .. } | LoopValidationInput::WithdrawVerify => None,
            LoopValidationInput::Approve { list, .. }
            | LoopValidationInput::Withdraw { list }
            | LoopValidationInput::SetDraft { list, .. }
            | LoopValidationInput::AddCommand { list }
            | LoopValidationInput::AddAction { list, .. }
            | LoopValidationInput::Remove { list, .. }
            | LoopValidationInput::MoveUp { list, .. }
            | LoopValidationInput::MoveDown { list, .. }
            | LoopValidationInput::SetTimeout { list, .. } => list.parse::<LoopListKind>().ok(),
        }) else {
            return Vec::new();
        };
        if let LoopValidationInput::SetDraft { text, .. } = input {
            self.drafts[slot(kind)] = text;
            return Vec::new();
        }
        if self.block(online).is_some() {
            return Vec::new();
        }
        let repository_id = self.repository_id;
        match input {
            LoopValidationInput::Approve { hash, .. } => {
                let shown = self
                    .commands
                    .as_ref()
                    .and_then(|c| file_list(c, kind))
                    .is_some_and(|list| !list.approved);
                if !shown {
                    return Vec::new();
                }
                self.working = true;
                vec![Effect::ApproveLoopCommands {
                    repository_id,
                    list: kind,
                    hash,
                }]
            }
            LoopValidationInput::Withdraw { .. } => {
                let approved = self
                    .commands
                    .as_ref()
                    .and_then(|c| file_list(c, kind))
                    .is_some_and(|list| list.approved);
                if !approved {
                    return Vec::new();
                }
                self.working = true;
                vec![Effect::WithdrawLoopCommands {
                    repository_id,
                    list: kind,
                }]
            }
            LoopValidationInput::AddCommand { .. } => {
                let text = self.drafts[slot(kind)].trim().to_owned();
                if text.is_empty() {
                    return Vec::new();
                }
                let effects = self.edit(kind, |list| list.commands.push(text));
                if !effects.is_empty() {
                    self.adding = Some(kind);
                }
                effects
            }
            LoopValidationInput::AddAction { action_id, .. } => {
                let Some(command) = actions
                    .iter()
                    .find(|a| a.id.to_string() == action_id)
                    .map(|a| a.command.trim().to_owned())
                    .filter(|c| !c.is_empty())
                else {
                    return Vec::new();
                };
                self.edit(kind, |list| list.commands.push(command))
            }
            LoopValidationInput::Remove { index, .. } => self.edit(kind, |list| {
                let index = index as usize;
                if index < list.commands.len() {
                    list.commands.remove(index);
                }
            }),
            LoopValidationInput::MoveUp { index, .. } => self.edit(kind, |list| {
                let index = index as usize;
                if index > 0 && index < list.commands.len() {
                    list.commands.swap(index - 1, index);
                }
            }),
            LoopValidationInput::MoveDown { index, .. } => self.edit(kind, |list| {
                let index = index as usize;
                if index + 1 < list.commands.len() {
                    list.commands.swap(index, index + 1);
                }
            }),
            LoopValidationInput::SetTimeout { text, .. } => {
                let text = text.trim();
                let minutes = if text.is_empty() {
                    None
                } else {
                    match text.parse::<u32>() {
                        Ok(minutes) if minutes >= 1 => Some(minutes),
                        _ => {
                            self.timeout_errors[slot(kind)] =
                                Some("Enter a whole number of minutes, 1 or more".to_owned());
                            return Vec::new();
                        }
                    }
                };
                self.timeout_errors[slot(kind)] = None;
                let current = self
                    .commands
                    .as_ref()
                    .and_then(|c| c.setting.list(kind))
                    .and_then(|list| list.timeout_minutes);
                if current == minutes {
                    return Vec::new();
                }
                self.edit(kind, |list| list.timeout_minutes = minutes)
            }
            LoopValidationInput::SetDraft { .. }
            | LoopValidationInput::ApproveVerify { .. }
            | LoopValidationInput::WithdrawVerify => Vec::new(),
        }
    }

    fn verify_file(&self) -> Option<&LoopVerifyFile> {
        self.commands.as_ref().and_then(|c| c.verify.as_ref())
    }

    fn approve_verify(&mut self, hash: String, online: bool) -> Vec<Effect> {
        if self.block(online).is_some() || !self.verify_file().is_some_and(|v| !v.approved) {
            return Vec::new();
        }
        self.working = true;
        vec![Effect::ApproveLoopVerify {
            repository_id: self.repository_id,
            hash,
        }]
    }

    fn withdraw_verify(&mut self, online: bool) -> Vec<Effect> {
        if self.block(online).is_some() || !self.verify_file().is_some_and(|v| v.approved) {
            return Vec::new();
        }
        self.working = true;
        vec![Effect::WithdrawLoopVerify {
            repository_id: self.repository_id,
        }]
    }

    /// Replace the setting with `apply` done to its `kind` list.
    fn edit(
        &mut self,
        kind: LoopListKind,
        apply: impl FnOnce(&mut LoopCommandList),
    ) -> Vec<Effect> {
        let Some(commands) = &self.commands else {
            return Vec::new();
        };
        let mut setting = commands.setting.clone();
        apply(setting_slot(&mut setting, kind).get_or_insert_with(LoopCommandList::default));
        self.working = true;
        vec![Effect::SetLoopCommands {
            repository_id: self.repository_id,
            setting,
        }]
    }

    /// The section as drawn. `actions` are the repository's saved actions, for "Add from actions".
    #[must_use]
    pub fn view(&self, actions: &[ProjectAction], online: bool) -> LoopValidationView {
        let reason = self.block(online);
        let commands = self.commands.as_ref();
        let lists = commands.map_or_else(Vec::new, |commands| {
            LoopListKind::ALL
                .iter()
                .map(|kind| self.list_view(commands, *kind, actions, reason.as_deref()))
                .collect()
        });
        LoopValidationView {
            repository_id: self.repository_id.to_string(),
            loaded: commands.is_some(),
            loading: commands.is_none() && self.load_error.is_none(),
            error: self.load_error.clone(),
            file_error: commands.and_then(|c| c.file_error.clone()),
            working: self.working,
            lists,
            verify: commands
                .and_then(|c| c.verify.as_ref())
                .map(|verify| verify_view(verify, reason.as_deref())),
            labels: LoopValidationLabelsView {
                title: "Loop validation".to_owned(),
                note: "Commands a loop runs here: setup, after each task, and on the final head"
                    .to_owned(),
                loading: "Loading loop commands…".to_owned(),
            },
        }
    }

    fn list_view(
        &self,
        commands: &LoopCommands,
        kind: LoopListKind,
        actions: &[ProjectAction],
        reason: Option<&str>,
    ) -> LoopListView {
        let source = resolve(commands, kind);
        let setting = commands.setting.list(kind);
        let file = file_list(commands, kind);
        let in_effect: Vec<String> = match source {
            Source::Setting => setting.map(|l| l.commands.clone()).unwrap_or_default(),
            Source::File => file.map(|l| l.commands.clone()).unwrap_or_default(),
            Source::Nothing => Vec::new(),
        };
        let setting_timeout = setting.and_then(|l| l.timeout_minutes);
        let file_timeout = file.and_then(|l| l.timeout_minutes);
        let default_timeout = if kind == LoopListKind::Final {
            DEFAULT_FINAL_TIMEOUT_MINUTES
        } else {
            DEFAULT_TIMEOUT_MINUTES
        };
        let (minutes, timeout_from) = match (setting_timeout, file_timeout) {
            (Some(m), _) => (m, ""),
            (None, Some(m)) => (m, " (from the file)"),
            (None, None) => (default_timeout, " (default)"),
        };
        let unit = if minutes == 1 { "minute" } else { "minutes" };
        let file_view = (source == Source::File)
            .then_some(file)
            .flatten()
            .map(|list| {
                approval_view(
                    list.approved,
                    &list.hash,
                    "This list will not run until you approve it, and a loop refuses to start while it is unapproved.",
                    reason,
                )
            });
        let shadowed = (source == Source::Setting)
            .then_some(file)
            .flatten()
            .map(|_| {
                "The file also has commands for this list. The setting is used instead.".to_owned()
            });
        let rows: Vec<LoopSettingRowView> = setting
            .map(|l| l.commands.as_slice())
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(|(at, command)| LoopSettingRowView {
                index: u32::try_from(at).unwrap_or(u32::MAX),
                command: command.clone(),
                can_remove: reason.is_none(),
                can_move_up: reason.is_none() && at > 0,
                can_move_down: reason.is_none() && at + 1 < setting.map_or(0, |l| l.commands.len()),
            })
            .collect();
        let draft = &self.drafts[slot(kind)];
        LoopListView {
            kind: kind.as_str().to_owned(),
            label: label(kind).to_owned(),
            description: describe(kind).to_owned(),
            source: source.key().to_owned(),
            source_label: source.label().to_owned(),
            commands: in_effect,
            empty: matches!(source, Source::Nothing)
                .then(|| "Nothing runs for this list.".to_owned()),
            timeout_label: format!("Each command may run up to {minutes} {unit}{timeout_from}"),
            file: file_view,
            shadowed_note: shadowed,
            setting: LoopSettingView {
                title: "This repository's setting".to_owned(),
                empty: rows.is_empty().then(|| {
                    "No commands in the setting. Add one to use it instead of the file.".to_owned()
                }),
                rows,
                add_key: format!("{}-{}", kind.as_str(), self.generations[slot(kind)]),
                add_placeholder: "Add a command".to_owned(),
                add_label: "Add".to_owned(),
                can_add: reason.is_none() && !draft.trim().is_empty(),
                actions_label: "Add from actions".to_owned(),
                actions: actions
                    .iter()
                    .map(|a| LoopActionOptionView {
                        action_id: a.id.to_string(),
                        name: a.name.clone(),
                        command: a.command.clone(),
                    })
                    .collect(),
                can_add_action: reason.is_none(),
                timeout_label: "Time limit per command (minutes)".to_owned(),
                timeout_placeholder: "Default".to_owned(),
                timeout: setting_timeout.map(|m| m.to_string()).unwrap_or_default(),
                timeout_key: format!("{}-{}", kind.as_str(), self.timeout_generations[slot(kind)]),
                timeout_error: self.timeout_errors[slot(kind)].clone(),
                can_set_timeout: reason.is_none(),
                disabled_reason: reason.map(str::to_owned),
            },
        }
    }
}

fn approval_view(approved: bool, hash: &str, notice: &str, reason: Option<&str>) -> LoopFileView {
    LoopFileView {
        hash: hash.to_owned(),
        approved,
        status_label: if approved {
            "Approved"
        } else {
            "Needs approval"
        }
        .to_owned(),
        tone: if approved {
            Tone::Success
        } else {
            Tone::Warning
        },
        notice: (!approved).then(|| notice.to_owned()),
        can_approve: reason.is_none() && !approved,
        can_withdraw: reason.is_none() && approved,
        approve_label: "Approve".to_owned(),
        withdraw_label: "Withdraw".to_owned(),
    }
}

fn verify_view(verify: &LoopVerifyFile, reason: Option<&str>) -> LoopVerifyView {
    LoopVerifyView {
        title: "UI verification".to_owned(),
        description: "Commands a loop run's agent may run, with any further arguments, to see \
                      what its task changed in the app."
            .to_owned(),
        source_label: "From .openthrottle/ot-loop.json".to_owned(),
        commands: verify.commands.clone(),
        about_label: "What the agent is told".to_owned(),
        about: (!verify.about.is_empty()).then(|| verify.about.clone()),
        approval: approval_view(
            verify.approved,
            &verify.hash,
            "A loop run's agent is not offered these commands until you approve them. A change \
             to the commands or to what the agent is told needs a new approval.",
            reason,
        ),
    }
}

/// The file's `verify` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopVerifyView {
    /// "UI verification".
    pub title: String,
    pub description: String,
    /// "From .openthrottle/ot-loop.json".
    pub source_label: String,
    /// In order, as written.
    pub commands: Vec<String>,
    /// "What the agent is told".
    pub about_label: String,
    /// The block's `about`, when it has one.
    pub about: Option<String>,
    /// Approve and Withdraw; Approve sends `approval.hash` back.
    pub approval: LoopFileView,
}

/// The fixed words of the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopValidationLabelsView {
    /// "Loop validation".
    pub title: String,
    pub note: String,
    pub loading: String,
}

/// The section, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopValidationView {
    pub repository_id: String,
    pub loaded: bool,
    pub loading: bool,
    /// Why the lists could not be read.
    pub error: Option<String>,
    /// Why `.openthrottle/ot-loop.json` cannot be used.
    pub file_error: Option<String>,
    pub working: bool,
    /// Setup, Per task and Final, in order; empty until loaded.
    pub lists: Vec<LoopListView>,
    /// The file's `verify` block, when it has one.
    pub verify: Option<LoopVerifyView>,
    pub labels: LoopValidationLabelsView,
}

/// One list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopListView {
    /// `setup`, `validation` or `final`: what every input names.
    pub kind: String,
    /// "Setup", "Per task" or "Final".
    pub label: String,
    pub description: String,
    /// `setting`, `file` or `none`.
    pub source: String,
    /// "From this repository's setting", "From .openthrottle/ot-loop.json" or "Nothing set".
    pub source_label: String,
    /// The commands in effect, in order and as written.
    pub commands: Vec<String>,
    /// "Nothing runs for this list." when nothing sets it.
    pub empty: Option<String>,
    /// "Each command may run up to 20 minutes".
    pub timeout_label: String,
    /// The approval controls, for a list that comes from the file.
    pub file: Option<LoopFileView>,
    /// Said when the setting wins over a file that also has commands for the list.
    pub shadowed_note: Option<String>,
    pub setting: LoopSettingView,
}

/// The approval of a list that comes from the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopFileView {
    /// What an approval is keyed on; send it back with Approve.
    pub hash: String,
    pub approved: bool,
    pub status_label: String,
    pub tone: Tone,
    /// Said while the list is not approved.
    pub notice: Option<String>,
    pub can_approve: bool,
    pub can_withdraw: bool,
    pub approve_label: String,
    pub withdraw_label: String,
}

/// The setting's editor for one list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopSettingView {
    pub title: String,
    pub empty: Option<String>,
    pub rows: Vec<LoopSettingRowView>,
    /// Changes when the "add a command" box should start empty again.
    pub add_key: String,
    pub add_placeholder: String,
    pub add_label: String,
    pub can_add: bool,
    pub actions_label: String,
    /// The repository's saved actions to pick a command from.
    pub actions: Vec<LoopActionOptionView>,
    pub can_add_action: bool,
    pub timeout_label: String,
    pub timeout_placeholder: String,
    /// The stored time limit in minutes; empty for none.
    pub timeout: String,
    /// Changes when the timeout box should show the stored value again.
    pub timeout_key: String,
    pub timeout_error: Option<String>,
    pub can_set_timeout: bool,
    pub disabled_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopSettingRowView {
    pub index: u32,
    pub command: String,
    pub can_remove: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopActionOptionView {
    pub action_id: String,
    pub name: String,
    pub command: String,
}
