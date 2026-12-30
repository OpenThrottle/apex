//! One repository's actions as an editor: the list in order with each action's shortcut, a form
//! to add or change one (name, command, shortcut), delete, and reorder.
//!
//! The list itself lives in [`super::Actions`]; this model holds only what the user is doing to
//! it. A form checks what it can before asking the daemon (a blank name, a chord that needs a
//! second modifier or is reserved, a name or chord another action holds) with the domain's own
//! messages, and shows what the daemon still refuses next to the field it concerns.
//!
//! Suggestions are the scripts of the repository's `package.json` (`actions.suggest`), read again
//! each time the panel opens. A script already saved, by command or by name ignoring case, is not
//! shown; adding one is a plain create with no shortcut.
//!
//! Every function here takes the repository's whole list and edits the user's own actions; the
//! shared ones (plan 01a2bf50) are there because a shortcut may not be one of theirs.

use ot_client::Conflict;
use ot_client::domain::{
    ActionShortcut, ActionSuggestion, ActionSuggestionSource, MAX_ACTIONS_PER_REPOSITORY,
    ProjectAction, ProjectActionId, RepositoryId, clean_action_command, clean_action_name,
    clean_preview_url,
};

use super::rows::first_line;
use super::shared::option_lines;
use super::shortcut::shortcut_hint;
use super::{ActionOptions, ActionWrite, WriteKind};
use crate::client::{ClientFailure, FailureKind};
use crate::common::{OFFLINE_REASON, conflict_message};
use crate::effect::Effect;
use crate::toasts::Toast;

/// What the user does in the actions editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionsInput {
    /// Open the form for a new action.
    New,
    /// Open the form for an action.
    Edit {
        action_id: String,
    },
    SetName {
        text: String,
    },
    SetCommand {
        text: String,
    },
    /// The chord as typed or recorded (`cmd+alt+r`); empty is none.
    SetShortcut {
        text: String,
    },
    /// Run it in the thread's worktree when the thread settles.
    SetRunOnSettle {
        on: bool,
    },
    /// Stop its terminals when the thread they were run from settles.
    SetStopOnSettle {
        on: bool,
    },
    /// Where what it starts is served; empty is none.
    SetPreviewUrl {
        text: String,
    },
    /// Open the preview by itself once it answers.
    SetOpenPreview {
        on: bool,
    },
    Save,
    /// Close the form without saving.
    Cancel,
    Delete {
        action_id: String,
    },
    MoveUp {
        action_id: String,
    },
    MoveDown {
        action_id: String,
    },
    /// Put the actions in this order (a drag); ids left out follow in their old order.
    Reorder {
        action_ids: Vec<String>,
    },
    /// Open the suggestions panel and read the repository's `package.json` again.
    Suggest,
    CloseSuggestions,
    /// Save the suggestion of this name as an action, with no shortcut.
    AddSuggestion {
        name: String,
    },
}

/// What the daemon refused, and where it belongs.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Refusal {
    Name(String),
    Shortcut(String),
    General(String),
}

#[derive(Clone, Debug, Default)]
struct Form {
    editing: Option<ProjectActionId>,
    name: String,
    command: String,
    shortcut: String,
    run_on_settle: bool,
    stop_on_settle: bool,
    preview_url: String,
    open_preview: bool,
    /// Fields the user has typed in; the others show no error until a save is tried.
    touched: [bool; 4],
    attempted: bool,
    refusal: Option<Refusal>,
}

/// A form's fields, checked.
#[derive(Debug)]
struct Checked {
    name: Result<String, String>,
    command: Result<String, String>,
    shortcut: Result<Option<ActionShortcut>, String>,
    preview_url: Result<Option<String>, String>,
}

impl Checked {
    fn valid(&self) -> bool {
        self.name.is_ok()
            && self.command.is_ok()
            && self.shortcut.is_ok()
            && self.preview_url.is_ok()
    }
}

fn check(form: &Form, actions: &[ProjectAction]) -> Checked {
    let editing = form
        .editing
        .and_then(|id| actions.iter().find(|a| a.id == id));
    let others = || actions.iter().filter(|a| Some(a.id) != form.editing);
    let name = clean_action_name(&form.name)
        .map(str::to_owned)
        .map_err(|e| e.to_string())
        .and_then(|name| {
            // A shared action of that name is no obstacle: the user's own replaces it.
            if others().any(|a| a.shared.is_none() && a.name.to_lowercase() == name.to_lowercase())
            {
                Err(conflict_message(&Conflict::ActionNameTaken { name }))
            } else {
                Ok(name)
            }
        });
    let command = clean_action_command(&form.command)
        .map(str::to_owned)
        .map_err(|e| e.to_string());
    let replaced =
        |a: &ProjectAction| a.shared.is_some() && a.name.eq_ignore_ascii_case(form.name.trim());
    let shortcut = parse_shortcut(&form.shortcut, editing.and_then(|a| a.shortcut.as_ref()))
        .and_then(|shortcut| {
            let taken = shortcut
                .as_ref()
                .and_then(|s| others().find(|a| a.shortcut.as_ref() == Some(s) && !replaced(a)));
            match taken {
                Some(other) => Err(conflict_message(&Conflict::ActionShortcutTaken {
                    shortcut: form.shortcut.trim().to_owned(),
                    action: other.name.clone(),
                })),
                None => Ok(shortcut),
            }
        });
    let preview_url = if form.preview_url.trim().is_empty() {
        Ok(None)
    } else {
        clean_preview_url(&form.preview_url)
            .map(|url| Some(url.to_owned()))
            .map_err(|e| e.to_string())
    };
    Checked {
        name,
        command,
        shortcut,
        preview_url,
    }
}

/// A typed chord: none when empty; the action's own chord is kept even if the reserved list has
/// grown since it was saved.
pub(super) fn parse_shortcut(
    text: &str,
    current: Option<&ActionShortcut>,
) -> Result<Option<ActionShortcut>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    if let Some(kept) = ActionShortcut::from_stored(text)
        .ok()
        .filter(|typed| current == Some(typed))
    {
        return Ok(Some(kept));
    }
    text.parse::<ActionShortcut>()
        .map(Some)
        .map_err(|e| e.to_string())
}

fn cap_reason() -> String {
    format!("A repository may have at most {MAX_ACTIONS_PER_REPOSITORY} actions; delete one first")
}

/// The editor for one repository's actions.
#[derive(Debug)]
pub struct ActionsSettings {
    repository_id: RepositoryId,
    form: Option<Form>,
    /// A write is on its way.
    working: bool,
    /// The write on its way adds a suggestion, not the form's action.
    adding_suggestion: bool,
    suggestions_open: bool,
    /// `actions.suggest` was asked and has not answered.
    suggestions_loading: bool,
}

/// Whether `suggestion` is already one of `actions`: the same command, or a name taken ignoring
/// case (the rule [`check`] applies to the form).
fn already_saved(suggestion: &ActionSuggestion, actions: &[ProjectAction]) -> bool {
    let name = suggestion.name.to_lowercase();
    actions
        .iter()
        .any(|a| a.command == suggestion.command || a.name.to_lowercase() == name)
}

const fn source_label(source: ActionSuggestionSource) -> &'static str {
    match source {
        ActionSuggestionSource::PackageJson => "package.json",
    }
}

/// The user's own actions, which are all this editor changes.
fn own(actions: &[ProjectAction]) -> impl Iterator<Item = &ProjectAction> {
    actions.iter().filter(|a| a.shared.is_none())
}

/// How many of `actions` are the user's own: only those count against the cap.
fn own_count(actions: &[ProjectAction]) -> usize {
    own(actions).count()
}

impl ActionsInput {
    /// Whether it changes the repository's actions on the daemon.
    pub(crate) const fn writes(&self) -> bool {
        matches!(
            self,
            Self::Save
                | Self::Delete { .. }
                | Self::MoveUp { .. }
                | Self::MoveDown { .. }
                | Self::Reorder { .. }
                | Self::AddSuggestion { .. }
        )
    }
}

impl ActionsSettings {
    #[must_use]
    pub const fn new(repository_id: RepositoryId) -> Self {
        Self {
            repository_id,
            form: None,
            working: false,
            adding_suggestion: false,
            suggestions_open: false,
            suggestions_loading: false,
        }
    }

    #[must_use]
    pub const fn repository_id(&self) -> RepositoryId {
        self.repository_id
    }

    fn parse_id(id: &str) -> Option<ProjectActionId> {
        id.parse().ok()
    }

    /// Apply an input against the repository's current `actions` and its last answered
    /// `suggestions`.
    pub fn update(
        &mut self,
        input: ActionsInput,
        actions: &[ProjectAction],
        suggestions: Option<&[ActionSuggestion]>,
        online: bool,
    ) -> Vec<Effect> {
        match input {
            ActionsInput::New => {
                if own_count(actions) < MAX_ACTIONS_PER_REPOSITORY {
                    self.form = Some(Form::default());
                }
                Vec::new()
            }
            ActionsInput::Edit { action_id } => {
                if let Some(action) =
                    Self::parse_id(&action_id).and_then(|id| own(actions).find(|a| a.id == id))
                {
                    self.form = Some(Form {
                        editing: Some(action.id),
                        name: action.name.clone(),
                        command: action.command.clone(),
                        shortcut: action
                            .shortcut
                            .as_ref()
                            .map(ToString::to_string)
                            .unwrap_or_default(),
                        run_on_settle: action.run_on_settle,
                        stop_on_settle: action.stop_on_settle,
                        preview_url: action.preview_url.clone().unwrap_or_default(),
                        open_preview: action.open_preview,
                        ..Form::default()
                    });
                }
                Vec::new()
            }
            ActionsInput::SetName { text } => self.edit(0, |f| f.name = text),
            ActionsInput::SetCommand { text } => self.edit(1, |f| f.command = text),
            ActionsInput::SetShortcut { text } => self.edit(2, |f| f.shortcut = text),
            ActionsInput::SetPreviewUrl { text } => self.edit(3, |f| f.preview_url = text),
            ActionsInput::SetRunOnSettle { on } => self.toggle(|f| f.run_on_settle = on),
            ActionsInput::SetStopOnSettle { on } => self.toggle(|f| f.stop_on_settle = on),
            ActionsInput::SetOpenPreview { on } => self.toggle(|f| f.open_preview = on),
            ActionsInput::Cancel => {
                self.form = None;
                Vec::new()
            }
            ActionsInput::Save => self.save(actions, online),
            ActionsInput::Delete { action_id } => {
                let Some(id) =
                    Self::parse_id(&action_id).filter(|id| own(actions).any(|a| a.id == *id))
                else {
                    return Vec::new();
                };
                self.write(ActionWrite::Delete(id), online)
            }
            ActionsInput::MoveUp { action_id } => self.shift(&action_id, -1, actions, online),
            ActionsInput::MoveDown { action_id } => self.shift(&action_id, 1, actions, online),
            ActionsInput::Reorder { action_ids } => {
                let ids: Vec<ProjectActionId> = action_ids
                    .iter()
                    .filter_map(|id| Self::parse_id(id))
                    .collect();
                self.write(ActionWrite::Reorder(ids), online)
            }
            ActionsInput::Suggest => {
                self.suggestions_open = true;
                if !online {
                    return Vec::new();
                }
                self.suggestions_loading = true;
                vec![Effect::LoadActionSuggestions {
                    repository_id: self.repository_id,
                }]
            }
            ActionsInput::CloseSuggestions => {
                self.suggestions_open = false;
                Vec::new()
            }
            ActionsInput::AddSuggestion { name } => {
                if own_count(actions) >= MAX_ACTIONS_PER_REPOSITORY {
                    return Vec::new();
                }
                let Some(suggestion) = suggestions
                    .unwrap_or_default()
                    .iter()
                    .find(|s| s.name == name && !already_saved(s, actions))
                else {
                    return Vec::new();
                };
                let write = ActionWrite::Create {
                    name: suggestion.name.clone(),
                    command: suggestion.command.clone(),
                    shortcut: None,
                    options: ActionOptions::default(),
                };
                let effects = self.write(write, online);
                if !effects.is_empty() {
                    self.adding_suggestion = true;
                }
                effects
            }
        }
    }

    /// `actions.suggest` answered, or failed: a failure is a toast, and the panel shows its empty
    /// state.
    pub fn suggestions_answered(&mut self, failure: Option<&ClientFailure>) -> Vec<Effect> {
        let was_loading = std::mem::take(&mut self.suggestions_loading);
        match failure {
            Some(failure) if was_loading && self.suggestions_open => {
                Toast::action_failed("Could not read package.json", failure)
            }
            _ => Vec::new(),
        }
    }

    fn edit(&mut self, field: usize, apply: impl FnOnce(&mut Form)) -> Vec<Effect> {
        if let Some(form) = &mut self.form {
            apply(form);
            form.touched[field] = true;
            form.refusal = None;
        }
        Vec::new()
    }

    fn toggle(&mut self, apply: impl FnOnce(&mut Form)) -> Vec<Effect> {
        if let Some(form) = &mut self.form {
            apply(form);
            form.refusal = None;
        }
        Vec::new()
    }

    fn save(&mut self, actions: &[ProjectAction], online: bool) -> Vec<Effect> {
        let Some(form) = self.form.as_mut() else {
            return Vec::new();
        };
        form.attempted = true;
        let checked = check(form, actions);
        let (Ok(name), Ok(command), Ok(shortcut), Ok(preview_url)) = (
            checked.name,
            checked.command,
            checked.shortcut,
            checked.preview_url,
        ) else {
            return Vec::new();
        };
        let options = ActionOptions {
            run_on_settle: form.run_on_settle,
            stop_on_settle: form.stop_on_settle,
            // It means nothing without a URL.
            open_preview: form.open_preview && preview_url.is_some(),
            preview_url,
        };
        let write = match form.editing {
            Some(id) => ActionWrite::update(id, name, command, shortcut, options),
            None => ActionWrite::Create {
                name,
                command,
                shortcut,
                options,
            },
        };
        self.write(write, online)
    }

    fn shift(
        &mut self,
        action_id: &str,
        by: isize,
        actions: &[ProjectAction],
        online: bool,
    ) -> Vec<Effect> {
        let mut ids: Vec<ProjectActionId> = own(actions).map(|a| a.id).collect();
        let Some(at) =
            Self::parse_id(action_id).and_then(|id| ids.iter().position(|own| *own == id))
        else {
            return Vec::new();
        };
        let Some(to) = at.checked_add_signed(by).filter(|to| *to < ids.len()) else {
            return Vec::new();
        };
        ids.swap(at, to);
        self.write(ActionWrite::Reorder(ids), online)
    }

    fn write(&mut self, write: ActionWrite, online: bool) -> Vec<Effect> {
        if !online || self.working {
            return Vec::new();
        }
        self.working = true;
        vec![Effect::WriteProjectAction {
            repository_id: self.repository_id,
            write,
        }]
    }

    /// A write finished.
    pub fn written(&mut self, kind: WriteKind, failure: Option<&ClientFailure>) -> Vec<Effect> {
        self.working = false;
        if std::mem::take(&mut self.adding_suggestion) {
            // The form, if one is open, was not what wrote: leave it as it is.
            return failure.map_or_else(Vec::new, |failure| {
                Toast::action_failed("Could not add the action", failure)
            });
        }
        let Some(failure) = failure else {
            if matches!(kind, WriteKind::Create | WriteKind::Update) {
                self.form = None;
            }
            return Vec::new();
        };
        let refusal = match failure.conflict.as_deref() {
            Some(Conflict::ActionNameTaken { .. }) => Refusal::Name(failure.message.clone()),
            Some(Conflict::ActionShortcutTaken { .. }) => {
                Refusal::Shortcut(failure.message.clone())
            }
            _ => Refusal::General(failure.message.clone()),
        };
        let in_form = matches!(kind, WriteKind::Create | WriteKind::Update);
        match (&mut self.form, in_form) {
            (Some(form), true) if failure.kind != FailureKind::Unreachable => {
                form.refusal = Some(refusal);
                Vec::new()
            }
            _ => Toast::action_failed(
                match kind {
                    WriteKind::Create => "Could not add the action",
                    WriteKind::Update => "Could not save the action",
                    WriteKind::Delete => "Could not delete the action",
                    WriteKind::Reorder => "Could not reorder the actions",
                },
                failure,
            ),
        }
    }

    /// The editor as drawn. `loaded` is whether the repository's list has arrived.
    #[must_use]
    pub fn view(
        &self,
        actions: &[ProjectAction],
        suggestions: Option<&[ActionSuggestion]>,
        loaded: bool,
        online: bool,
    ) -> ActionsSettingsView {
        view(
            Some(self),
            self.repository_id,
            actions,
            suggestions,
            loaded,
            online,
        )
    }
}

/// An action in the editor's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionSettingsRowView {
    pub action_id: String,
    pub name: String,
    /// The command's first line.
    pub command: String,
    /// The chord as stored (`cmd+alt+r`), to edit.
    pub shortcut: Option<String>,
    /// "⌥⌘R", to show.
    pub shortcut_hint: Option<String>,
    /// What it does besides running when asked, a sentence each.
    pub options: Vec<String>,
    pub can_edit: bool,
    pub can_delete: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
    /// The row button's tooltip: "Edit Run tests".
    pub edit_help: String,
    /// The accessible names of the three icon buttons: "Move Run tests up".
    pub move_up_label: String,
    pub move_down_label: String,
    pub delete_label: String,
}

/// Every fixed word of the Actions card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionsLabelsView {
    /// The card's title: "Actions".
    pub title: String,
    pub note: String,
    /// While the list has not arrived: "Loading actions…".
    pub loading: String,
    /// With no action and no form open.
    pub empty: String,
    /// The button that opens the form: "Add action".
    pub add: String,
    /// The icon buttons' tooltips.
    pub move_up_help: String,
    pub move_down_help: String,
    pub delete_help: String,
    pub name: String,
    pub name_placeholder: String,
    pub command: String,
    pub command_placeholder: String,
    pub command_hint: String,
    pub shortcut: String,
    pub shortcut_placeholder: String,
    pub shortcut_hint: String,
    pub run_on_settle: String,
    pub run_on_settle_hint: String,
    pub stop_on_settle: String,
    pub stop_on_settle_hint: String,
    pub preview_url: String,
    pub preview_url_placeholder: String,
    pub preview_url_hint: String,
    pub open_preview: String,
    pub save: String,
    pub cancel: String,
}

impl ActionsLabelsView {
    pub(crate) fn new() -> Self {
        Self {
            title: "Actions".to_owned(),
            note: "A command you run in this repository's checkout with one click".to_owned(),
            loading: "Loading actions\u{2026}".to_owned(),
            empty: "No actions yet: add a command to run in this repository's checkout, such as the dev server or the test suite.".to_owned(),
            add: "Add action".to_owned(),
            move_up_help: "Move up".to_owned(),
            move_down_help: "Move down".to_owned(),
            delete_help: "Delete".to_owned(),
            name: "Name".to_owned(),
            name_placeholder: "Run tests".to_owned(),
            command: "Command".to_owned(),
            command_placeholder: "cargo nextest run".to_owned(),
            command_hint: "Runs in a shell, in the repository's checkout.".to_owned(),
            shortcut: "Shortcut".to_owned(),
            shortcut_placeholder: "cmd+alt+r".to_owned(),
            shortcut_hint: "Optional: \u{2318} plus \u{2325}, \u{21e7} or \u{2303} and a key, such as cmd+alt+r.".to_owned(),
            run_on_settle: "Run when a thread settles".to_owned(),
            run_on_settle_hint: "Runs only in worktrees, never in the main checkout.".to_owned(),
            stop_on_settle: "Stop when its thread settles".to_owned(),
            stop_on_settle_hint: "Stops the terminals that were run from the thread.".to_owned(),
            preview_url: "Preview URL".to_owned(),
            preview_url_placeholder: "http://localhost:3000".to_owned(),
            preview_url_hint: "Optional: where what it starts is served.".to_owned(),
            open_preview: "Open the preview when it is ready".to_owned(),
            save: "Save".to_owned(),
            cancel: "Cancel".to_owned(),
        }
    }
}

/// The add or edit form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionFormView {
    /// The action being edited; none for a new one.
    pub action_id: Option<String>,
    /// "New action" or "Edit action".
    pub title: String,
    pub name: String,
    pub command: String,
    /// The chord as typed.
    pub shortcut: String,
    /// The typed chord as a menu shows it, when it is valid.
    pub shortcut_preview: Option<String>,
    pub name_error: Option<String>,
    pub command_error: Option<String>,
    pub shortcut_error: Option<String>,
    pub run_on_settle: bool,
    pub stop_on_settle: bool,
    /// As typed.
    pub preview_url: String,
    pub preview_url_error: Option<String>,
    /// Off without a preview URL.
    pub open_preview: bool,
    pub can_open_preview: bool,
    pub open_preview_disabled_reason: Option<String>,
    /// A refusal that belongs to no field.
    pub error: Option<String>,
    pub can_save: bool,
    pub save_disabled_reason: Option<String>,
}

/// A script that could be saved as an action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionSuggestionRowView {
    /// What `ActionsInput::AddSuggestion` names.
    pub name: String,
    /// `pnpm run test`.
    pub command: String,
    /// Where it was read: "package.json".
    pub source: String,
    /// The add button's accessible name: "Add test as an action".
    pub add_label: String,
}

/// The "Suggest from package.json" trigger and the panel it opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionSuggestionsView {
    /// The trigger: "Suggest from package.json".
    pub trigger_label: String,
    pub can_suggest: bool,
    pub suggest_disabled_reason: Option<String>,
    /// The panel is open.
    pub open: bool,
    /// The file is being read.
    pub loading: bool,
    /// "Reading package.json…".
    pub loading_label: String,
    /// The scripts not already saved, in the file's order.
    pub rows: Vec<ActionSuggestionRowView>,
    /// With no row once the file is read: "No scripts found in package.json" or "Every script is
    /// already an action".
    pub empty: Option<String>,
    pub can_add: bool,
    pub add_disabled_reason: Option<String>,
    /// The add buttons' text: "Add".
    pub add_label: String,
    /// The panel's close button: "Done".
    pub close_label: String,
}

/// One repository's actions editor, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionsSettingsView {
    pub repository_id: String,
    pub rows: Vec<ActionSettingsRowView>,
    /// "12 of 50".
    pub count_label: String,
    pub at_cap: bool,
    pub can_add: bool,
    pub add_disabled_reason: Option<String>,
    pub form: Option<ActionFormView>,
    pub suggestions: ActionSuggestionsView,
    /// A write is on its way.
    pub working: bool,
    /// The list has not arrived yet.
    pub loading: bool,
    /// The daemon cannot be reached: nothing can be changed.
    pub stale: bool,
    pub labels: ActionsLabelsView,
}

impl ActionsSettingsView {
    /// Turn off everything that changes the actions, for `reason`: this device may only read them.
    pub(crate) fn refuse_changes(&mut self, reason: &str) {
        for row in &mut self.rows {
            row.can_edit = false;
            row.can_delete = false;
            row.can_move_up = false;
            row.can_move_down = false;
        }
        self.can_add = false;
        self.add_disabled_reason = Some(reason.to_owned());
        self.suggestions.can_add = false;
        self.suggestions.add_disabled_reason = Some(reason.to_owned());
        if let Some(form) = &mut self.form {
            form.can_save = false;
            form.save_disabled_reason = Some(reason.to_owned());
        }
    }
}

/// The editor of `repository_id` over `actions`, with `state` when the user has it open. Without
/// state it is the plain list (a repository whose editor was never touched).
#[must_use]
pub fn view(
    state: Option<&ActionsSettings>,
    repository_id: RepositoryId,
    actions: &[ProjectAction],
    suggestions: Option<&[ActionSuggestion]>,
    loaded: bool,
    online: bool,
) -> ActionsSettingsView {
    let working = state.is_some_and(|s| s.working);
    let can_change = online && !working;
    let count = own_count(actions);
    let at_cap = count >= MAX_ACTIONS_PER_REPOSITORY;
    let last = count.saturating_sub(1);
    let rows = own(actions)
        .enumerate()
        .map(|(at, action)| ActionSettingsRowView {
            action_id: action.id.to_string(),
            name: action.name.clone(),
            command: first_line(&action.command),
            shortcut: action.shortcut.as_ref().map(ToString::to_string),
            shortcut_hint: action.shortcut.as_ref().map(shortcut_hint),
            options: option_lines(action),
            can_edit: true,
            can_delete: can_change,
            can_move_up: can_change && at > 0,
            can_move_down: can_change && at < last,
            edit_help: format!("Edit {}", action.name),
            move_up_label: format!("Move {} up", action.name),
            move_down_label: format!("Move {} down", action.name),
            delete_label: format!("Delete {}", action.name),
        })
        .collect();
    let (can_add, add_disabled_reason) = if at_cap {
        (false, Some(cap_reason()))
    } else if !online {
        (false, Some(OFFLINE_REASON.to_owned()))
    } else {
        (true, None)
    };
    ActionsSettingsView {
        repository_id: repository_id.to_string(),
        rows,
        count_label: format!("{count} of {MAX_ACTIONS_PER_REPOSITORY}"),
        at_cap,
        can_add,
        add_disabled_reason,
        form: state
            .and_then(|s| s.form.as_ref())
            .map(|form| form_view(form, actions, online, working)),
        suggestions: suggestions_view(state, actions, suggestions, online, working),
        working,
        loading: !loaded,
        stale: !online,
        labels: ActionsLabelsView::new(),
    }
}

fn suggestions_view(
    state: Option<&ActionsSettings>,
    actions: &[ProjectAction],
    suggestions: Option<&[ActionSuggestion]>,
    online: bool,
    working: bool,
) -> ActionSuggestionsView {
    let open = state.is_some_and(|s| s.suggestions_open);
    let loading = open && state.is_some_and(|s| s.suggestions_loading);
    let all = if open { suggestions } else { None };
    let rows: Vec<ActionSuggestionRowView> = all
        .unwrap_or_default()
        .iter()
        .filter(|s| !already_saved(s, actions))
        .map(|s| ActionSuggestionRowView {
            name: s.name.clone(),
            command: s.command.clone(),
            source: source_label(s.source).to_owned(),
            add_label: format!("Add {} as an action", s.name),
        })
        .collect();
    let empty = match all {
        Some(_) if loading || !rows.is_empty() => None,
        Some([]) => Some("No scripts found in package.json".to_owned()),
        Some(_) => Some("Every script is already an action".to_owned()),
        None => None,
    };
    let add_disabled_reason = if own_count(actions) >= MAX_ACTIONS_PER_REPOSITORY {
        Some(cap_reason())
    } else if !online {
        Some(OFFLINE_REASON.to_owned())
    } else if working {
        Some("Saving".to_owned())
    } else {
        None
    };
    ActionSuggestionsView {
        trigger_label: "Suggest from package.json".to_owned(),
        can_suggest: online,
        suggest_disabled_reason: (!online).then(|| OFFLINE_REASON.to_owned()),
        open,
        loading,
        loading_label: "Reading package.json\u{2026}".to_owned(),
        rows,
        empty,
        can_add: add_disabled_reason.is_none(),
        add_disabled_reason,
        add_label: "Add".to_owned(),
        close_label: "Done".to_owned(),
    }
}

fn form_view(
    form: &Form,
    actions: &[ProjectAction],
    online: bool,
    working: bool,
) -> ActionFormView {
    let checked = check(form, actions);
    let shown = |at: usize| form.touched[at] || form.attempted;
    fn error_of<T>(result: &Result<T, String>, shown: bool) -> Option<String> {
        match result {
            Err(message) if shown => Some(message.clone()),
            _ => None,
        }
    }
    let refusal = |pick: fn(&Refusal) -> Option<&String>| form.refusal.as_ref().and_then(pick);
    let name_error = error_of(&checked.name, shown(0)).or_else(|| {
        refusal(|r| match r {
            Refusal::Name(m) => Some(m),
            _ => None,
        })
        .cloned()
    });
    let shortcut_error = error_of(&checked.shortcut, shown(2)).or_else(|| {
        refusal(|r| match r {
            Refusal::Shortcut(m) => Some(m),
            _ => None,
        })
        .cloned()
    });
    let save_disabled_reason = if !online {
        Some(OFFLINE_REASON.to_owned())
    } else if working {
        Some("Saving".to_owned())
    } else if !checked.valid() {
        Some("Fix the highlighted fields first".to_owned())
    } else {
        None
    };
    let has_preview = matches!(checked.preview_url, Ok(Some(_)));
    ActionFormView {
        action_id: form.editing.map(|id| id.to_string()),
        title: if form.editing.is_some() {
            "Edit action"
        } else {
            "New action"
        }
        .to_owned(),
        name: form.name.clone(),
        command: form.command.clone(),
        shortcut: form.shortcut.clone(),
        shortcut_preview: checked
            .shortcut
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map(shortcut_hint),
        name_error,
        command_error: error_of(&checked.command, shown(1)),
        shortcut_error,
        run_on_settle: form.run_on_settle,
        stop_on_settle: form.stop_on_settle,
        preview_url: form.preview_url.clone(),
        preview_url_error: error_of(&checked.preview_url, shown(3)),
        open_preview: form.open_preview && has_preview,
        can_open_preview: has_preview,
        open_preview_disabled_reason: (!has_preview).then(|| "Give a preview URL first".to_owned()),
        error: refusal(|r| match r {
            Refusal::General(m) => Some(m),
            _ => None,
        })
        .cloned(),
        can_save: save_disabled_reason.is_none(),
        save_disabled_reason,
    }
}

#[cfg(test)]
mod label_tests {
    use ot_client::domain::{ProjectActionId, UnixMillis};

    use super::*;

    #[test]
    fn the_card_and_its_rows_carry_every_word() {
        let repository = RepositoryId::new_v7();
        let action = ProjectAction {
            id: ProjectActionId::new_v7(),
            repository_id: repository,
            name: "Run tests".to_owned(),
            command: "cargo nextest run".to_owned(),
            shortcut: None,
            run_on_settle: false,
            stop_on_settle: false,
            preview_url: None,
            open_preview: false,
            shared: None,
            sort_order: 1,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
        };
        let view = view(
            None,
            repository,
            std::slice::from_ref(&action),
            None,
            true,
            true,
        );
        assert_eq!(view.labels.title, "Actions");
        assert_eq!(view.labels.add, "Add action");
        assert_eq!(view.labels.loading, "Loading actions\u{2026}");
        let row = &view.rows[0];
        assert_eq!(row.edit_help, "Edit Run tests");
        assert_eq!(row.move_up_label, "Move Run tests up");
        assert_eq!(row.move_down_label, "Move Run tests down");
        assert_eq!(row.delete_label, "Delete Run tests");
    }
}
