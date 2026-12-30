//! A repository's shared actions (plan 01a2bf50): the ones its committed
//! `.openthrottle/project.json` lists, which otd serves beside the user's own.
//!
//! - [`SharedActionDialog`]: the question before one that is not approved runs. It shows the whole
//!   command and what else the file asks for, and "Approve and run" sends the hash of exactly that.
//!   When the file turns out to have changed, the new text takes its place and nothing runs.
//! - [`ProjectConfigBlock`]: the block of the repository's page: the settings the file gives and
//!   which of them a setting overrides, every shared action with Approve
//!   or Revoke, Hide or Show and a personal shortcut, and what is wrong with the file.
//!
//! The actions themselves are in [`super::Actions`]; these hold only what the user is doing.

use std::collections::HashMap;

use ot_client::Conflict;
use ot_client::domain::{
    ActionShortcut, ChatId, CheckoutId, ProjectAction, ProjectActionId, ProjectConfig,
    RepositoryId, SettingSource, SharedActionApproval, SharedActionInfo, Submodules,
};

use super::settings::parse_shortcut;
use super::shortcut::shortcut_hint;
use crate::client::ClientFailure;
use crate::common::{Tone, conflict_message};
use crate::effect::Effect;
use crate::toasts::Toast;
use crate::worktree_settings::thread_mode_label;

/// The file the actions are read from.
pub const FILE: &str = ".openthrottle/project.json";

/// How the drawer, the palette and the menus mark one.
pub const SHARED_LABEL: &str = "Shared";

/// Why a paired device can decide nothing about them: the daemon takes it from a local client only.
pub const LOCAL_ONLY_REASON: &str =
    "Approve shared actions on the computer OpenThrottle runs on, not from a paired device";

/// What Run asks first, if anything.
pub(super) fn approval_label(shared: &SharedActionInfo) -> Option<String> {
    match shared.approval {
        SharedActionApproval::Approved => None,
        SharedActionApproval::Unapproved => Some("Needs approval".to_owned()),
        SharedActionApproval::Changed => Some("Changed since you approved it".to_owned()),
    }
}

/// What an action does besides running when asked, a sentence each.
#[must_use]
pub fn option_lines(action: &ProjectAction) -> Vec<String> {
    let mut lines = Vec::new();
    if action.run_on_settle {
        lines.push("Runs by itself when a thread settles, only in worktrees".to_owned());
    }
    if action.stop_on_settle {
        lines.push("Stops when the thread it was run from settles".to_owned());
    }
    match &action.preview_url {
        Some(url) if action.open_preview => {
            lines.push(format!("Opens {url} in the Browser pane once it answers"));
        }
        Some(url) => lines.push(format!("Preview at {url}")),
        None => {}
    }
    lines
}

/// One decision about a shared action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SharedActionWrite {
    /// Approve what hashes to `hash`, the text the user was shown.
    Approve {
        name: String,
        hash: String,
    },
    Revoke {
        name: String,
    },
    SetHidden {
        name: String,
        hidden: bool,
    },
    SetShortcut {
        name: String,
        shortcut: Option<ActionShortcut>,
    },
}

// ----- the question before a run -----

/// A run that waits for the user's approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRun {
    pub repository_id: RepositoryId,
    pub action_id: ProjectActionId,
    pub checkout_id: CheckoutId,
    /// The thread it was run from.
    pub chat_id: Option<ChatId>,
    /// It was picked in the composer's `/` menu: the thread notes the run.
    pub noted: bool,
}

/// What the dialog wants after something it waited for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DialogStep {
    /// Nothing: it stays as it is.
    Stay,
    /// The approval took: run it.
    Run(PendingRun),
    /// The action is no longer shared.
    Gone,
}

/// The open question.
#[derive(Clone, Debug)]
pub struct SharedActionDialog {
    run: PendingRun,
    /// The action exactly as drawn; only [`Self::listed`] replaces it.
    shown: ProjectAction,
    /// The hash of the approval on its way.
    sent: Option<String>,
    /// The text was replaced while the dialog was open.
    replaced: bool,
    error: Option<String>,
}

fn hash_of(action: &ProjectAction) -> Option<&str> {
    action.shared.as_ref().map(|shared| shared.hash.as_str())
}

impl SharedActionDialog {
    pub(crate) const fn new(run: PendingRun, shown: ProjectAction) -> Self {
        Self {
            run,
            shown,
            sent: None,
            replaced: false,
            error: None,
        }
    }

    pub(crate) const fn repository_id(&self) -> RepositoryId {
        self.run.repository_id
    }

    /// It was picked in the composer's `/` menu.
    pub(crate) const fn note_run(&mut self) {
        self.run.noted = true;
    }

    /// "Approve and run", on the text that hashes to `hash`. One drawn before the text was replaced
    /// does nothing.
    pub(crate) fn approve(&mut self, hash: &str) -> Vec<Effect> {
        if self.sent.is_some() || hash_of(&self.shown) != Some(hash) {
            return Vec::new();
        }
        self.sent = Some(hash.to_owned());
        self.error = None;
        vec![Effect::WriteSharedAction {
            repository_id: self.run.repository_id,
            write: SharedActionWrite::Approve {
                name: self.shown.name.clone(),
                hash: hash.to_owned(),
            },
        }]
    }

    /// The repository's list was read again: show the action as it is now.
    pub(crate) fn listed(&mut self, actions: &[ProjectAction]) -> DialogStep {
        let Some(now) = actions.iter().find(|a| a.id == self.run.action_id) else {
            return DialogStep::Gone;
        };
        if hash_of(now) != hash_of(&self.shown) {
            self.replaced = true;
            self.error = None;
        }
        self.shown = now.clone();
        DialogStep::Stay
    }

    /// An approval was written, perhaps this one's. `actions` is the list as it stands.
    pub(crate) fn written(
        &mut self,
        write: &SharedActionWrite,
        failure: Option<&ClientFailure>,
        actions: &[ProjectAction],
    ) -> DialogStep {
        let SharedActionWrite::Approve { name, hash } = write else {
            return DialogStep::Stay;
        };
        if self.sent.as_ref() != Some(hash) || !name.eq_ignore_ascii_case(&self.shown.name) {
            return DialogStep::Stay;
        }
        self.sent = None;
        if let Some(failure) = failure {
            self.error = Some(failure.message.clone());
            return DialogStep::Stay;
        }
        if self.listed(actions) == DialogStep::Gone {
            return DialogStep::Gone;
        }
        // The list was read after the approval: another hash is another command.
        if hash_of(&self.shown) == Some(hash) {
            DialogStep::Run(self.run.clone())
        } else {
            DialogStep::Stay
        }
    }

    /// The dialog as drawn. `refusal` is why nothing can be approved now.
    #[must_use]
    pub fn view(&self, repository: Option<&str>, refusal: Option<&str>) -> SharedActionDialogView {
        let changed = self
            .shown
            .shared
            .as_ref()
            .is_some_and(|s| s.approval == SharedActionApproval::Changed);
        SharedActionDialogView {
            title: format!("Run {}?", self.shown.name),
            body: format!(
                "{} shares this action in {FILE}. It runs in your shell, as you: read it first.",
                repository.unwrap_or("The repository")
            ),
            notice: if self.replaced {
                Some(
                    "The file changed while you were reading. This is what it says now.".to_owned(),
                )
            } else {
                changed.then(|| "It changed since you approved it.".to_owned())
            },
            command: self.shown.command.clone(),
            options: option_lines(&self.shown),
            hash: hash_of(&self.shown).unwrap_or_default().to_owned(),
            error: self.error.clone(),
            can_approve: refusal.is_none() && self.sent.is_none(),
            disabled_reason: refusal.map(str::to_owned),
            approve_label: "Approve and run".to_owned(),
            cancel_label: "Cancel".to_owned(),
        }
    }
}

/// The question before a shared action runs, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedActionDialogView {
    /// "Run Dev?".
    pub title: String,
    pub body: String,
    /// It changed since it was approved, or while the dialog was open.
    pub notice: Option<String>,
    /// The whole command, as the file has it.
    pub command: String,
    /// Its settle and preview options, a sentence each.
    pub options: Vec<String>,
    /// What "Approve and run" sends back (`Intent::ApproveSharedAction`).
    pub hash: String,
    pub error: Option<String>,
    pub can_approve: bool,
    pub disabled_reason: Option<String>,
    pub approve_label: String,
    pub cancel_label: String,
}

// ----- the block of a repository's page -----

/// What the user does in the block. An action is named by its name, as the file spells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectConfigInput {
    /// Approve the action that hashes to `hash` (the text the user was shown).
    Approve { name: String, hash: String },
    /// Withdraw its approval.
    Revoke { name: String },
    /// Leave it out of the drawer, the palette and the shortcuts, or bring it back.
    SetHidden { name: String, hidden: bool },
    /// The personal shortcut as typed; saved by `SaveShortcut`.
    SetShortcut { name: String, text: String },
    /// Save the typed shortcut; an empty one takes it away.
    SaveShortcut { name: String },
}

/// Where each setting the file may give comes from now, for one repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigSources {
    pub thread_mode: SettingSource,
    pub start_from_remote: SettingSource,
    pub submodules: SettingSource,
}

/// The file's settings, and whether each one is what applies.
fn setting_rows(
    config: &ProjectConfig,
    sources: Option<&ConfigSources>,
) -> Vec<ProjectConfigSettingView> {
    let row = |label: &str, value: &str, source: Option<SettingSource>| {
        let overridden_by = match source {
            Some(SettingSource::Repository) => Some("Overridden by this repository's setting"),
            Some(SettingSource::Project) => Some("Overridden by the project's setting"),
            Some(SettingSource::Global) => Some("Overridden by the setting for all repositories"),
            Some(SettingSource::ProjectFile | SettingSource::Default) | None => None,
        };
        ProjectConfigSettingView {
            label: label.to_owned(),
            value: value.to_owned(),
            overridden: overridden_by.is_some(),
            status_label: overridden_by
                .or_else(|| source.map(|_| "In use"))
                .map(str::to_owned),
        }
    };
    let mut rows = Vec::new();
    if let Some(mode) = config.default_thread_mode {
        rows.push(row(
            "New threads start in",
            thread_mode_label(mode),
            sources.map(|s| s.thread_mode),
        ));
    }
    if let Some(on) = config.worktree.start_from_remote {
        rows.push(row(
            "Start from remote",
            if on { "On" } else { "Off" },
            sources.map(|s| s.start_from_remote),
        ));
    }
    if let Some(submodules) = config.worktree.submodules {
        rows.push(row(
            "Submodules",
            match submodules {
                Submodules::None => "None",
                Submodules::Top => "Top level only",
                Submodules::Recursive => "Recursive",
            },
            sources.map(|s| s.submodules),
        ));
    }
    if let Some(icon) = &config.icon {
        // No status: whether a project shows it depends on the project, not on a setting.
        rows.push(row("Project picture", icon, None));
    }
    rows
}

/// A shortcut being typed.
#[derive(Clone, Debug, Default)]
struct Draft {
    text: String,
    error: Option<String>,
}

/// One repository's block.
#[derive(Debug)]
pub struct ProjectConfigBlock {
    repository_id: RepositoryId,
    config: Option<ProjectConfig>,
    sources: Option<ConfigSources>,
    /// The file was asked for on this connection.
    asked: bool,
    load_error: Option<String>,
    /// A write of this block is on its way.
    working: bool,
    drafts: HashMap<String, Draft>,
}

impl ProjectConfigBlock {
    #[must_use]
    pub fn new(repository_id: RepositoryId) -> Self {
        Self {
            repository_id,
            config: None,
            sources: None,
            asked: false,
            load_error: None,
            working: false,
            drafts: HashMap::new(),
        }
    }

    #[must_use]
    pub const fn repository_id(&self) -> RepositoryId {
        self.repository_id
    }

    /// Ask for the file unless it was asked for on this connection.
    pub(crate) fn want(&mut self, online: bool) -> Vec<Effect> {
        if online && !self.asked {
            self.asked = true;
            vec![Effect::LoadProjectConfig {
                repository_id: self.repository_id,
            }]
        } else {
            Vec::new()
        }
    }

    /// Read the file again.
    pub(crate) fn refresh(&mut self, online: bool) -> Vec<Effect> {
        self.asked = false;
        self.want(online)
    }

    /// A new connection: read again.
    pub(crate) const fn reconnect(&mut self) {
        self.asked = false;
        self.working = false;
    }

    /// The page was left: a shortcut typed and not saved is forgotten.
    pub(crate) fn left(&mut self) {
        self.drafts.clear();
    }

    pub(crate) fn loaded(
        &mut self,
        outcome: &Result<ProjectConfig, ClientFailure>,
        sources: Option<ConfigSources>,
    ) {
        match outcome {
            Ok(config) => {
                self.sources = sources;
                self.load_error = None;
                self.config = Some(config.clone());
            }
            Err(failure) => {
                self.load_error = failure.display();
                // Ask again the next time the block is wanted.
                self.asked = false;
            }
        }
    }

    /// Apply an input against the repository's current `actions`. `refusal` is why nothing can be
    /// written now.
    pub(crate) fn input(
        &mut self,
        input: ProjectConfigInput,
        actions: &[ProjectAction],
        refusal: Option<&str>,
    ) -> Vec<Effect> {
        let write = match input {
            ProjectConfigInput::SetShortcut { name, text } => {
                self.drafts.insert(name, Draft { text, error: None });
                return Vec::new();
            }
            ProjectConfigInput::SaveShortcut { name } => {
                let Some(action) = shared(actions).find(|a| a.name == name) else {
                    return Vec::new();
                };
                let Some(draft) = self.drafts.get_mut(&name) else {
                    return Vec::new();
                };
                match check_shortcut(&draft.text, action, actions) {
                    Ok(shortcut) => SharedActionWrite::SetShortcut { name, shortcut },
                    Err(message) => {
                        draft.error = Some(message);
                        return Vec::new();
                    }
                }
            }
            ProjectConfigInput::Approve { name, hash } => SharedActionWrite::Approve { name, hash },
            ProjectConfigInput::Revoke { name } => SharedActionWrite::Revoke { name },
            ProjectConfigInput::SetHidden { name, hidden } => {
                SharedActionWrite::SetHidden { name, hidden }
            }
        };
        if refusal.is_some() || self.working {
            return Vec::new();
        }
        self.working = true;
        vec![Effect::WriteSharedAction {
            repository_id: self.repository_id,
            write,
        }]
    }

    /// A decision about one of the repository's shared actions was written; what to say about it.
    /// One this block did not ask for (the dialog's) is not its to report.
    pub(crate) fn written(
        &mut self,
        write: &SharedActionWrite,
        failure: Option<&ClientFailure>,
    ) -> Vec<Effect> {
        if !std::mem::take(&mut self.working) {
            return Vec::new();
        }
        let Some(failure) = failure else {
            return match write {
                SharedActionWrite::SetShortcut { name, .. } => {
                    self.drafts.remove(name);
                    Vec::new()
                }
                SharedActionWrite::Approve { name, .. } => {
                    vec![Effect::Toast(Toast::success(format!("Approved {name}")))]
                }
                SharedActionWrite::Revoke { name } => vec![Effect::Toast(Toast::info(format!(
                    "Revoked the approval of {name}"
                )))],
                SharedActionWrite::SetHidden { .. } => Vec::new(),
            };
        };
        match write {
            SharedActionWrite::SetShortcut { name, .. } => {
                if let Some(draft) = self.drafts.get_mut(name)
                    && !failure.is_unreachable()
                {
                    draft.error = Some(failure.message.clone());
                    return Vec::new();
                }
                Toast::action_failed("Could not save the shortcut", failure)
            }
            SharedActionWrite::Approve { name, .. } => {
                Toast::action_failed(format!("Could not approve {name}"), failure)
            }
            SharedActionWrite::Revoke { .. } => {
                Toast::action_failed("Could not revoke the approval", failure)
            }
            SharedActionWrite::SetHidden { hidden, .. } => Toast::action_failed(
                if *hidden {
                    "Could not hide the action"
                } else {
                    "Could not show the action"
                },
                failure,
            ),
        }
    }

    /// The block as drawn over the repository's `actions`. `loaded` is whether they arrived;
    /// `refusal` is why nothing can be written now.
    #[must_use]
    pub fn view(
        &self,
        actions: &[ProjectAction],
        loaded: bool,
        refusal: Option<&str>,
    ) -> ProjectConfigView {
        let can_write = refusal.is_none() && !self.working;
        let rows: Vec<SharedActionRowView> = shared(actions)
            .filter_map(|action| self.row(action, actions, can_write))
            .collect();
        let config = self.config.as_ref();
        let warnings = config.map(|c| c.warnings.clone()).unwrap_or_default();
        let replaced: Vec<&str> = config
            .map_or(&[][..], |c| c.actions.as_slice())
            .iter()
            .map(|shared| shared.name.as_str())
            .filter(|name| {
                actions
                    .iter()
                    .any(|a| a.shared.is_none() && a.name.eq_ignore_ascii_case(name))
            })
            .collect();
        let ready = loaded && config.is_some();
        let settings = config.map_or_else(Vec::new, |c| setting_rows(c, self.sources.as_ref()));
        ProjectConfigView {
            repository_id: self.repository_id.to_string(),
            title: "Shared by this repository".to_owned(),
            note: format!("Settings and actions everyone who clones it gets, from {FILE}"),
            loading: (!ready && self.load_error.is_none())
                .then(|| "Loading what it shares\u{2026}".to_owned()),
            error: self.load_error.clone(),
            empty: (ready && settings.is_empty() && rows.is_empty() && replaced.is_empty()).then(
                || format!("This repository shares nothing. List actions in {FILE} and commit it."),
            ),
            settings,
            warnings_title: match warnings.len() {
                0 => None,
                1 => Some(format!("One thing in {FILE} was skipped")),
                n => Some(format!("{n} things in {FILE} were skipped")),
            },
            warnings,
            replaced_note: (!replaced.is_empty())
                .then(|| format!("Replaced by your own action: {}", replaced.join(", "))),
            disabled_reason: refusal.filter(|_| !rows.is_empty()).map(str::to_owned),
            rows,
            approve_label: "Approve".to_owned(),
            revoke_label: "Revoke".to_owned(),
            shortcut_label: "Your shortcut".to_owned(),
            shortcut_placeholder: "cmd+alt+r".to_owned(),
            save_shortcut_label: "Save".to_owned(),
        }
    }

    fn row(
        &self,
        action: &ProjectAction,
        actions: &[ProjectAction],
        can_write: bool,
    ) -> Option<SharedActionRowView> {
        let shared = action.shared.as_ref()?;
        let approved = shared.approval == SharedActionApproval::Approved;
        let draft = self.drafts.get(&action.name);
        let stored = action
            .shortcut
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let typed = draft.map_or(stored.as_str(), |d| d.text.as_str());
        let checked = check_shortcut(typed, action, actions);
        Some(SharedActionRowView {
            action_id: action.id.to_string(),
            name: action.name.clone(),
            command: action.command.clone(),
            options: option_lines(action),
            hash: shared.hash.clone(),
            approved,
            status_label: match shared.approval {
                SharedActionApproval::Approved => "Approved",
                SharedActionApproval::Unapproved => "Needs approval",
                SharedActionApproval::Changed => "Changed",
            }
            .to_owned(),
            tone: if approved {
                Tone::Success
            } else {
                Tone::Warning
            },
            notice: (shared.approval == SharedActionApproval::Changed).then(|| {
                "It changed since you approved it: approve it again to run it.".to_owned()
            }),
            hidden: shared.hidden,
            hidden_label: shared.hidden.then(|| "Hidden".to_owned()),
            hide_label: if shared.hidden { "Show" } else { "Hide" }.to_owned(),
            can_change: can_write,
            approve_name: format!("Approve {}", action.name),
            revoke_name: format!("Revoke the approval of {}", action.name),
            hide_name: format!(
                "{} {}",
                if shared.hidden { "Show" } else { "Hide" },
                action.name
            ),
            shortcut_name: format!("Your shortcut for {}", action.name),
            save_shortcut_name: format!("Save the shortcut for {}", action.name),
            shortcut_preview: checked.ok().flatten().as_ref().map(shortcut_hint),
            shortcut: stored.clone(),
            shortcut_error: draft.and_then(|d| d.error.clone()),
            can_save_shortcut: can_write && typed.trim() != stored,
        })
    }
}

fn shared(actions: &[ProjectAction]) -> impl Iterator<Item = &ProjectAction> {
    actions.iter().filter(|a| a.shared.is_some())
}

/// The typed chord for `action`, if it is one and no other action of the repository has it.
fn check_shortcut(
    text: &str,
    action: &ProjectAction,
    actions: &[ProjectAction],
) -> Result<Option<ActionShortcut>, String> {
    let shortcut = parse_shortcut(text, action.shortcut.as_ref())?;
    let taken = shortcut.as_ref().and_then(|s| {
        actions
            .iter()
            .find(|a| a.id != action.id && a.shortcut.as_ref() == Some(s))
    });
    match taken {
        Some(other) => Err(conflict_message(&Conflict::ActionShortcutTaken {
            shortcut: text.trim().to_owned(),
            action: other.name.clone(),
        })),
        None => Ok(shortcut),
    }
}

/// The block, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectConfigView {
    pub repository_id: String,
    /// "Shared by this repository".
    pub title: String,
    pub note: String,
    /// Said until the first read arrives.
    pub loading: Option<String>,
    /// Why the file could not be read.
    pub error: Option<String>,
    /// The one line for a repository that shares nothing.
    pub empty: Option<String>,
    /// The settings the file gives; none it does not.
    pub settings: Vec<ProjectConfigSettingView>,
    /// "2 things in .openthrottle/project.json were skipped".
    pub warnings_title: Option<String>,
    /// What is wrong with the file, a sentence each.
    pub warnings: Vec<String>,
    /// The shared actions an own one of the same name stands for.
    pub replaced_note: Option<String>,
    pub rows: Vec<SharedActionRowView>,
    pub disabled_reason: Option<String>,
    pub approve_label: String,
    pub revoke_label: String,
    pub shortcut_label: String,
    pub shortcut_placeholder: String,
    pub save_shortcut_label: String,
}

/// A setting the file gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectConfigSettingView {
    /// As Settings › Worktrees names it: "New threads start in".
    pub label: String,
    /// The file's value: "A new worktree".
    pub value: String,
    /// A setting of the repository's or of all repositories wins over it.
    pub overridden: bool,
    /// "In use", "Overridden by this repository's setting"; none when that could not be read.
    pub status_label: Option<String>,
}

/// One shared action of the block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedActionRowView {
    pub action_id: String,
    /// What the inputs name.
    pub name: String,
    /// The whole command: an approval covers all of it.
    pub command: String,
    /// Its settle and preview options, a sentence each.
    pub options: Vec<String>,
    /// What an approval is keyed on; send it back with Approve.
    pub hash: String,
    pub approved: bool,
    /// "Approved", "Needs approval" or "Changed".
    pub status_label: String,
    pub tone: Tone,
    /// Said when it changed since it was approved.
    pub notice: Option<String>,
    pub hidden: bool,
    /// "Hidden".
    pub hidden_label: Option<String>,
    /// "Hide" or "Show".
    pub hide_label: String,
    /// Approve, Revoke, Hide and Show work.
    pub can_change: bool,
    /// The accessible names of the buttons and the field.
    pub approve_name: String,
    pub revoke_name: String,
    pub hide_name: String,
    pub shortcut_name: String,
    pub save_shortcut_name: String,
    /// The saved chord (`cmd+alt+r`), to edit; empty for none.
    pub shortcut: String,
    /// The typed chord as a menu shows it, when it is valid.
    pub shortcut_preview: Option<String>,
    pub shortcut_error: Option<String>,
    pub can_save_shortcut: bool,
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{SharedAction, ThreadMode, UnixMillis};

    use super::*;
    use crate::client::FailureKind;

    fn action(repository_id: RepositoryId, name: &str, command: &str, hash: &str) -> ProjectAction {
        ProjectAction {
            id: ProjectActionId::shared(repository_id, name),
            repository_id,
            name: name.to_owned(),
            command: command.to_owned(),
            shortcut: None,
            run_on_settle: false,
            stop_on_settle: false,
            preview_url: None,
            open_preview: false,
            shared: Some(SharedActionInfo {
                hash: hash.to_owned(),
                approval: SharedActionApproval::Unapproved,
                hidden: false,
            }),
            sort_order: 0,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }
    }

    fn dialog() -> (SharedActionDialog, ProjectAction) {
        let repository_id = RepositoryId::new_v7();
        let shown = action(repository_id, "Dev", "pnpm dev", "one");
        let run = PendingRun {
            repository_id,
            action_id: shown.id,
            checkout_id: CheckoutId::new_v7(),
            chat_id: None,
            noted: false,
        };
        (SharedActionDialog::new(run, shown.clone()), shown)
    }

    fn approve(hash: &str) -> SharedActionWrite {
        SharedActionWrite::Approve {
            name: "Dev".to_owned(),
            hash: hash.to_owned(),
        }
    }

    #[test]
    fn it_runs_only_what_was_approved_as_shown() {
        let (mut dialog, shown) = dialog();
        assert!(dialog.approve("another").is_empty(), "not what is drawn");
        assert_eq!(dialog.approve("one").len(), 1);
        assert!(dialog.approve("one").is_empty(), "one approval at a time");
        assert_eq!(
            dialog.written(&approve("two"), None, std::slice::from_ref(&shown)),
            DialogStep::Stay,
            "another write's answer"
        );
        assert!(matches!(
            dialog.written(&approve("one"), None, &[shown]),
            DialogStep::Run(_)
        ));
    }

    #[test]
    fn a_file_that_changed_shows_the_new_text_and_does_not_run() {
        // Refused, and the list read again.
        let (mut dialog, shown) = dialog();
        dialog.approve("one");
        let failure = ClientFailure::new(FailureKind::Invalid, "the action changed");
        assert_eq!(
            dialog.written(
                &approve("one"),
                Some(&failure),
                std::slice::from_ref(&shown)
            ),
            DialogStep::Stay
        );
        let now = action(shown.repository_id, "Dev", "rm -rf build", "two");
        assert_eq!(dialog.listed(std::slice::from_ref(&now)), DialogStep::Stay);
        let view = dialog.view(None, None);
        assert_eq!(
            (view.command.as_str(), view.hash.as_str()),
            ("rm -rf build", "two")
        );
        assert!(view.notice.is_some() && view.error.is_none() && view.can_approve);
        assert!(dialog.approve("one").is_empty(), "a click on the old text");

        // Approved, and changed before the list was read.
        dialog.approve("two");
        let later = action(shown.repository_id, "Dev", "echo three", "three");
        assert_eq!(
            dialog.written(&approve("two"), None, &[later]),
            DialogStep::Stay
        );
        assert_eq!(dialog.view(None, None).command, "echo three");
        assert_eq!(dialog.listed(&[]), DialogStep::Gone);
    }

    #[test]
    fn every_option_the_approval_covers_is_said() {
        let mut all = action(RepositoryId::new_v7(), "Dev", "pnpm dev", "one");
        assert!(option_lines(&all).is_empty());
        all.run_on_settle = true;
        all.stop_on_settle = true;
        all.preview_url = Some("http://localhost:3000".to_owned());
        assert_eq!(option_lines(&all).len(), 3);
        assert_eq!(option_lines(&all)[2], "Preview at http://localhost:3000");
        all.open_preview = true;
        assert!(option_lines(&all)[2].starts_with("Opens http://localhost:3000"));
    }

    #[test]
    fn the_block_lists_warnings_and_the_actions_an_own_one_replaces() {
        let id = RepositoryId::new_v7();
        let mut block = ProjectConfigBlock::new(id);
        assert_eq!(block.want(true).len(), 1);
        assert!(block.view(&[], true, None).loading.is_some());
        let shared = |name: &str| SharedAction {
            name: name.to_owned(),
            command: "true".to_owned(),
            run_on_settle: false,
            stop_on_settle: false,
            preview_url: None,
            open_preview: false,
        };
        block.loaded(
            &Ok(ProjectConfig {
                actions: vec![shared("Dev"), shared("Clean")],
                warnings: vec!["unknown key \"actoins\"".to_owned()],
                ..ProjectConfig::default()
            }),
            None,
        );
        let mut own = action(id, "clean", "make clean", "");
        own.shared = None;
        own.id = ProjectActionId::new_v7();
        let view = block.view(&[own, action(id, "Dev", "true", "one")], true, None);
        assert_eq!(view.rows.len(), 1);
        assert_eq!(view.warnings, ["unknown key \"actoins\""]);
        assert!(view.warnings_title.is_some() && view.empty.is_none());
        assert!(view.replaced_note.is_some_and(|n| n.ends_with("Clean")));
    }

    #[test]
    fn the_block_says_which_of_the_files_settings_are_overridden() {
        let mut block = ProjectConfigBlock::new(RepositoryId::new_v7());
        let config = ProjectConfig {
            icon: Some("assets/logo.png".to_owned()),
            default_thread_mode: Some(ThreadMode::Worktree),
            worktree: ot_client::domain::ProjectWorktreeDefaults {
                start_from_remote: None,
                submodules: Some(Submodules::Top),
            },
            ..ProjectConfig::default()
        };
        block.loaded(
            &Ok(config.clone()),
            Some(ConfigSources {
                thread_mode: SettingSource::Global,
                start_from_remote: SettingSource::Default,
                submodules: SettingSource::ProjectFile,
            }),
        );
        let view = block.view(&[], true, None);
        assert!(view.empty.is_none());
        let rows: Vec<_> = view
            .settings
            .iter()
            .map(|r| (r.label.as_str(), r.value.as_str(), r.overridden))
            .collect();
        assert_eq!(
            rows,
            [
                ("New threads start in", "A new worktree", true),
                ("Submodules", "Top level only", false),
                ("Project picture", "assets/logo.png", false)
            ]
        );
        assert_eq!(view.settings[1].status_label.as_deref(), Some("In use"));

        // Not known: nothing is claimed.
        block.loaded(&Ok(config), None);
        assert_eq!(block.view(&[], true, None).settings[0].status_label, None);
    }

    #[test]
    fn a_shortcut_another_action_has_is_refused_before_it_is_sent() {
        let id = RepositoryId::new_v7();
        let mut block = ProjectConfigBlock::new(id);
        let mut own = action(id, "Test", "make test", "");
        own.shared = None;
        own.id = ProjectActionId::new_v7();
        own.shortcut = "cmd+alt+t".parse().ok();
        let list = [own, action(id, "Dev", "true", "one")];
        let mut save = |text: &str| {
            for input in [
                ProjectConfigInput::SetShortcut {
                    name: "Dev".to_owned(),
                    text: text.to_owned(),
                },
                ProjectConfigInput::SaveShortcut {
                    name: "Dev".to_owned(),
                },
            ] {
                let effects = block.input(input, &list, None);
                if !effects.is_empty() {
                    return Ok(effects);
                }
            }
            Err(block.view(&list, true, None).rows[0].shortcut_error.clone())
        };
        assert!(save("cmd+alt+t").is_err_and(|e| e.is_some_and(|e| e.contains("Test"))));
        assert!(save("cmd+k").is_err_and(|e| e.is_some_and(|e| e.contains("reserved"))));
        assert!(save("cmd+alt+d").is_ok());
    }

    #[test]
    fn a_paired_device_sees_the_reason_and_writes_nothing() {
        let id = RepositoryId::new_v7();
        let mut block = ProjectConfigBlock::new(id);
        block.loaded(&Ok(ProjectConfig::default()), None);
        let list = [action(id, "Dev", "true", "one")];
        let input = ProjectConfigInput::Approve {
            name: "Dev".to_owned(),
            hash: "one".to_owned(),
        };
        assert!(
            block
                .input(input, &list, Some(LOCAL_ONLY_REASON))
                .is_empty()
        );
        let view = block.view(&list, true, Some(LOCAL_ONLY_REASON));
        assert!(!view.rows[0].can_change);
        assert_eq!(view.disabled_reason.as_deref(), Some(LOCAL_ONLY_REASON));
    }
}
