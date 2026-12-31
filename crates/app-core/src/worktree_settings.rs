//! The Worktrees section of Settings (OT plan 4ae66d2c): where run worktrees go, how their branches are
//! named and when they are cleaned up, for all repositories or one.
//!
//! **Where it lives.** Settings is one long page of sections (connection, search, devices, phone
//! access), so this is a section of it rather than a sub-route: [`WorktreesSettings`] is owned by
//! the settings screen, its events travel as `settings::Event::Worktrees`, and its
//! [`WorktreeSettingsView`] is the `worktrees` field of the `SettingsView`. A UI draws it below the
//! other sections and keeps no state of its own.
//!
//! **Scopes and inheritance.** The scope bar picks `All repositories` (the global row), one
//! project or one repository. A project's or repository's stored field either overrides (a value) or inherits (none), and
//! every saved field is a [`Patch`]: a value sets, `Clear` inherits again. Each field's view says
//! where its effective value comes from ([`WorktreeSourceKind`]) and whether it can be reset.
//!
//! **Saving.** Text fields save when committed (return or blur), never per keystroke; toggles and
//! selects save at once. Nothing is applied optimistically: a field shows the last value the
//! daemon confirmed, so a refused value (`INVALID`) leaves the last good value on screen with the
//! daemon's reason as that field's error, and [`WorktreeTextView::rejected_value`] holds what was
//! typed for a view that wants to keep it in the box.
//!
//! **Offline** (ADR-16). The cached values are shown read-only: every control is disabled with
//! [`OFFLINE_REASON`]. Opening or closing an Advanced group is not a change, so it keeps working.
//!
//! **Copy.** Every label and description is in the view struct, so both UIs show the same text.

use std::collections::{BTreeMap, BTreeSet};

use ot_client::domain::{
    BRANCH_INSTRUCTIONS_MAX, BranchNaming, InactiveDays, Patch, RepositoryId, SettingSource,
    SettingsScope, Submodules, ThreadMode, ThreadModeDefaults, WorktreeCommandKind,
    WorktreeCommands, WorktreeLayers, WorktreeOverrides, WorktreeSettingField,
    WorktreeSettingSources, WorktreeSettingsPatch, normalize_branch_prefix,
};
use ot_client::{
    CleanupAction, CleanupPolicy, Cursor, Page, SettingsOverrides, WorktreeCleanupEntry,
    WorktreeCleanupEvent, WorktreeSettingsState,
};

use crate::automation_worktrees::format_bytes;
use crate::automations::relative_time;
use crate::branch_examples::{WorktreeBranchExampleView, branch_examples, prefix_description};
use crate::catalog::Catalog;
use crate::client::{ClientFailure, FailureKind};
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::settings_scope::{
    Overriding, RESET_TO_DEFAULTS, SCOPE_LABEL, ScopeBar, ScopedPage, inherited_label, is_gone,
    is_known, own_label, reset_label,
};
use crate::toasts::Toast;

/// The day count "Delete inactive worktrees" turns on with when it was never set.
const DEFAULT_INACTIVE_DAYS: u32 = 30;

/// One setting, for "Reset" and for errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum WorktreeField {
    Location,
    StartFromRemote,
    Submodules,
    SparsePatternsPath,
    FastClone,
    PrepareWhileTyping,
    BranchNaming,
    BranchPrefix,
    BranchInstructions,
    DeleteWithDeleted,
    DeleteMerged,
    InactiveDays,
    DeleteMergedBranches,
    DryRun,
    /// The global repositories location: not a worktree setting, shown beside the worktree one.
    RepositoriesLocation,
    /// Where new threads start (`chat.defaultThreadMode`): not a worktree setting, saved on its
    /// own.
    ThreadMode,
    /// The browser profile folder (Settings › Browser): its row is built by
    /// `browser_settings`, which owns it.
    BrowserLocation,
}

impl WorktreeField {
    /// The worktree setting the row shows; none for the two folders and the default thread mode,
    /// which are not one.
    pub(crate) const fn setting(self) -> Option<WorktreeSettingField> {
        Some(match self {
            Self::Location => WorktreeSettingField::Location,
            Self::StartFromRemote => WorktreeSettingField::StartFromRemote,
            Self::Submodules => WorktreeSettingField::Submodules,
            Self::SparsePatternsPath => WorktreeSettingField::SparsePatternsPath,
            Self::FastClone => WorktreeSettingField::FastClone,
            Self::PrepareWhileTyping => WorktreeSettingField::PrepareWhileTyping,
            Self::BranchNaming => WorktreeSettingField::BranchNaming,
            Self::BranchPrefix => WorktreeSettingField::BranchPrefix,
            Self::BranchInstructions => WorktreeSettingField::BranchInstructions,
            Self::DeleteWithDeleted => WorktreeSettingField::DeleteWithDeleted,
            Self::DeleteMerged => WorktreeSettingField::DeleteMerged,
            Self::InactiveDays => WorktreeSettingField::InactiveDays,
            Self::DeleteMergedBranches => WorktreeSettingField::DeleteMergedBranches,
            Self::DryRun => WorktreeSettingField::DryRun,
            Self::RepositoriesLocation | Self::ThreadMode | Self::BrowserLocation => return None,
        })
    }

    /// The Advanced group the field sits in, if any.
    const fn group(self) -> Option<WorktreeGroup> {
        match self {
            Self::Submodules
            | Self::SparsePatternsPath
            | Self::FastClone
            | Self::PrepareWhileTyping => Some(WorktreeGroup::Creation),
            Self::DeleteMergedBranches | Self::DryRun => Some(WorktreeGroup::Cleanup),
            _ => None,
        }
    }
}

/// An Advanced group that can be opened and closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum WorktreeGroup {
    /// Submodules, Sparse checkout, Fast worktree clone and Prepare worktrees while you type.
    Creation,
    /// Also delete merged branches, and Dry run.
    Cleanup,
}

/// What the user can do in the section. A UI sends these through `Intent::Worktrees`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeInput {
    /// The scope picker: a repository id, or `None` for All repositories.
    ScopeChanged {
        repository_id: Option<String>,
    },
    /// The location box was committed (return or blur). Empty means the default.
    LocationCommitted {
        text: String,
    },
    /// The repositories-location box was committed. Empty means the default. Global only.
    RepositoriesLocationCommitted {
        text: String,
    },
    /// An option id from [`WorktreeChoiceView::options`] (`checkout` or `worktree`).
    ThreadModeChosen {
        value: String,
    },
    StartFromRemoteToggled {
        on: bool,
    },
    /// An option id from [`WorktreeChoiceView::options`] (`none`, `top` or `recursive`).
    SubmodulesChosen {
        value: String,
    },
    /// The sparse checkout pattern file was committed. Empty means a full checkout.
    SparsePatternsPathCommitted {
        text: String,
    },
    FastCloneToggled {
        on: bool,
    },
    PrepareWhileTypingToggled {
        on: bool,
    },
    /// An option id from [`WorktreeChoiceView::options`] (`generated`,
    /// `semantic`, `custom` or `staticPrefix`).
    BranchNamingChosen {
        value: String,
    },
    /// The prefix box was committed. Empty means no prefix.
    BranchPrefixCommitted {
        text: String,
    },
    /// The custom naming instructions were committed. Empty means none here: they inherit.
    BranchInstructionsCommitted {
        text: String,
    },
    DeleteWithDeletedToggled {
        on: bool,
    },
    DeleteMergedToggled {
        on: bool,
    },
    /// On turns it on with the last day count (or 30).
    InactiveToggled {
        on: bool,
    },
    /// The day count was committed.
    InactiveDaysCommitted {
        days: u32,
    },
    DeleteMergedBranchesToggled {
        on: bool,
    },
    DryRunToggled {
        on: bool,
    },
    /// Open or close an Advanced group.
    ToggleAdvanced {
        group: WorktreeGroup,
    },
    /// "Reset" on one field: it inherits (or takes the default) again.
    ResetField {
        field: WorktreeField,
    },
    /// Every field of the shown scope inherits again.
    ResetScope,
    /// "Preview cleanup": what cleanup would remove now, removing nothing.
    PreviewCleanup,
    DismissPreview,
    /// "Clean up now": run one cleanup pass for the shown scope.
    CleanUpNow,
    /// "Show more" under the recent cleanup list.
    LoadMoreCleanupLog,
    /// "Approve" on a worktree command of the shown repository (OT plan a2a61f62): `kind` is
    /// [`WorktreeCommandRowView::kind`]. The text approved is the text shown, so a file that
    /// changed since is refused and read again.
    ApproveCommand {
        kind: String,
    },
    /// "Revoke" the approval of a command of the shown repository.
    RevokeCommand {
        kind: String,
    },
}

/// What can happen to the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The screen was opened or refreshed: read the shown scope.
    Opened,
    Input(WorktreeInput),
    /// A scope's settings arrived.
    Loaded {
        state: WorktreeSettingsState,
    },
    /// Where new threads start, by setting and by each repository's `project.json`.
    ThreadModesLoaded(ThreadModeDefaults),
    LoadFailed {
        scope: SettingsScope,
        failure: ClientFailure,
    },
    /// A save or reset was accepted; `state` is how the scope stands now.
    Saved {
        token: u64,
        state: WorktreeSettingsState,
    },
    /// A save or reset was refused or failed. `field` is the one being saved, if it was one.
    Failed {
        token: u64,
        scope: SettingsScope,
        field: Option<WorktreeField>,
        failure: ClientFailure,
    },
    /// `entity.subscribeChanges` said this scope's settings changed.
    Changed(SettingsScope),
    PreviewLoaded {
        token: u64,
        scope: SettingsScope,
        entries: Vec<WorktreeCleanupEntry>,
    },
    PreviewFailed {
        token: u64,
        failure: ClientFailure,
    },
    /// "Clean up now" ran: what it did, one entry per worktree a policy picked.
    CleanupRan {
        token: u64,
        scope: SettingsScope,
        entries: Vec<WorktreeCleanupEntry>,
    },
    CleanupFailed {
        token: u64,
        failure: ClientFailure,
    },
    /// A page of the cleanup log arrived; `append` adds it to the rows shown (a "Show more"),
    /// otherwise it replaces them.
    CleanupLogLoaded {
        token: u64,
        scope: SettingsScope,
        page: Page<WorktreeCleanupEvent>,
        append: bool,
    },
    CleanupLogFailed {
        token: u64,
        failure: ClientFailure,
    },
    /// `worktree.commands` answered for the shown repository.
    CommandsLoaded {
        commands: WorktreeCommands,
    },
    CommandsFailed {
        repository_id: RepositoryId,
        failure: ClientFailure,
    },
    /// An approval (`approve`) or revoke answered with the commands as they stand now.
    CommandWritten {
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
        approve: bool,
        outcome: Result<WorktreeCommands, ClientFailure>,
    },
}

/// One worktree command of a repository, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeCommandRowView {
    /// `create`, `remove`, `worktreeSetup` or `worktreeTeardown`: what `ApproveCommand` and
    /// `RevokeCommand` take.
    pub kind: String,
    /// "Create command", "Setup commands" and so on.
    pub label: String,
    /// What it does: "Runs instead of git worktree add."
    pub description: String,
    /// The exact text that runs, from `.openthrottle/worktree.json`; for a list, each command
    /// on its own line.
    pub command: String,
    /// "Times out after 5 minutes", for a list.
    pub timeout_label: Option<String>,
    pub approved: bool,
    /// "Approved", or "Needs approval".
    pub status_label: String,
    pub tone: Tone,
    pub can_approve: bool,
    pub can_revoke: bool,
    /// Why neither button works now.
    pub disabled_reason: Option<String>,
    /// An approval or revoke is on its way.
    pub busy: bool,
}

/// A repository's worktree commands, ready to draw. Only for a repository scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeCommandsView {
    pub heading: String,
    pub description: String,
    /// `create`, `setup`, `teardown`, then `remove`: only the ones the file has.
    pub rows: Vec<WorktreeCommandRowView>,
    /// What is wrong with the file or one of its values.
    pub warnings: Vec<String>,
    /// "This repository has no worktree commands", once read.
    pub empty_message: Option<String>,
    pub loaded: bool,
    pub error: Option<String>,
}

/// Where a field's effective value comes from, from the shown scope's point of view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeSourceKind {
    /// The built-in default.
    Default,
    /// The value of a layer above: a project's, or All repositories'.
    Inherited,
    /// The repository's committed `.openthrottle/project.json`, where no setting says otherwise.
    ProjectFile,
    /// Set in the shown scope itself.
    Own,
}

/// What every field shares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeFieldInfo {
    pub field: WorktreeField,
    pub label: String,
    pub description: String,
    pub source: WorktreeSourceKind,
    /// Empty for a default value (nothing to call out), else "From All repositories",
    /// "From .openthrottle/project.json", "Changed from the default" or "Set for this repository".
    pub source_label: String,
    /// Whether "Reset" is offered: the shown scope stores a value for the field.
    pub can_reset: bool,
    /// "Reset".
    pub reset_label: String,
    /// Whether the control works now.
    pub enabled: bool,
    /// Why the daemon refused the last value, when it did.
    pub error: Option<String>,
}

/// A switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeToggleView {
    pub info: WorktreeFieldInfo,
    pub on: bool,
}

/// A text box that saves when committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeTextView {
    pub info: WorktreeFieldInfo,
    /// What the box holds: the location stored in this scope (empty when it inherits), or the
    /// effective branch prefix.
    pub value: String,
    /// Shown when `value` is empty: where an empty location leads (the default, or the inherited
    /// value).
    pub placeholder: String,
    /// What was typed and refused, to leave in the box beside `info.error`; `value` stays the last
    /// good one.
    pub rejected_value: Option<String>,
}

/// One option of a select.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeChoiceOptionView {
    pub id: String,
    pub label: String,
}

/// A select.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeChoiceView {
    pub info: WorktreeFieldInfo,
    pub options: Vec<WorktreeChoiceOptionView>,
    /// The id of the chosen option.
    pub selected: String,
}

/// The inactive-days setting: a switch with a day count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeInactiveView {
    pub info: WorktreeFieldInfo,
    pub on: bool,
    /// The count to show: the one in force, else the last one used, else 30.
    pub days: u32,
    /// "Off", for the switch's off state.
    pub off_label: String,
    /// "days".
    pub unit_label: String,
    pub min_days: u32,
}

/// An Advanced group's disclosure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeAdvancedView {
    pub group: WorktreeGroup,
    /// "Advanced".
    pub title: String,
    pub expanded: bool,
}

/// One choice in the scope picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeScopeOptionView {
    /// Unique among all options, for list keys. In a Settings scope bar it is the scope itself:
    /// what `Intent::ChooseSettingsScope` takes.
    pub key: String,
    /// The repository id to send in `ScopeChanged`; `None` for All repositories and a project.
    pub repository_id: Option<String>,
    pub label: String,
    /// Beside the label: the project a repository follows.
    pub detail: Option<String>,
    pub selected: bool,
}

/// A group of choices in the scope picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeScopeGroupView {
    /// "Projects" and "Repositories" in a Settings scope bar; none for the first group.
    pub heading: Option<String>,
    pub options: Vec<WorktreeScopeOptionView>,
}

/// One worktree a preview found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreePreviewRowView {
    pub path: String,
    pub branch: Option<String>,
    /// "Plan or thread deleted", "Merged" or "Inactive".
    pub policy_label: String,
    /// "Would remove", "Removed", "Kept" or "Freed".
    pub action_label: String,
    pub tone: Tone,
    /// Why, in a sentence.
    pub reason: String,
}

/// The "Preview cleanup" action and its result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreePreviewView {
    /// "Preview cleanup".
    pub button_label: String,
    pub can_run: bool,
    pub running: bool,
    /// "Nothing to clean up." or "Would remove 2 worktrees, keep 1."; none before a preview.
    pub summary: Option<String>,
    pub rows: Vec<WorktreePreviewRowView>,
    pub error: Option<String>,
}

/// The "Clean up now" action and what it did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeCleanNowView {
    /// "Clean up now".
    pub button_label: String,
    pub can_run: bool,
    pub running: bool,
    /// "Removed 2 worktrees, kept 1.", "Dry run: would remove 2 worktrees." or "Nothing to clean
    /// up."; none before a run.
    pub summary: Option<String>,
    /// Each worktree it decided about; one kept and slimmed has a row for each.
    pub rows: Vec<WorktreePreviewRowView>,
    pub error: Option<String>,
}

/// One recorded cleanup decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeCleanupLogRowView {
    /// When it was decided: "5 min ago".
    pub when_label: String,
    pub path: String,
    pub branch: Option<String>,
    /// "Plan or thread deleted", "Merged" or "Inactive".
    pub policy_label: String,
    /// "Would remove", "Removed" or "Kept".
    pub action_label: String,
    pub tone: Tone,
    /// Why, in a sentence.
    pub reason: String,
}

/// "Recent cleanup": the recorded decisions of the shown scope, newest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeCleanupLogView {
    /// "Recent cleanup".
    pub heading: String,
    pub rows: Vec<WorktreeCleanupLogRowView>,
    /// "No cleanup decisions yet." Shown when there are no rows and nothing is loading.
    pub empty_label: String,
    pub loading: bool,
    pub can_load_more: bool,
    /// "Show more".
    pub load_more_label: String,
    pub error: Option<String>,
}

/// The Worktrees section, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeSettingsView {
    /// "Settings for", before the picker.
    pub scope_label: String,
    pub scope_groups: Vec<WorktreeScopeGroupView>,
    /// The picker's current choice: the repository's name, or "All repositories".
    pub scope_selected_label: String,
    /// The shown repository's id; none for All repositories.
    /// The project on show; at most one of the two ids is set.
    pub scope_project_id: Option<String>,
    pub scope_repository_id: Option<String>,
    /// Whether the picker works.
    pub scope_enabled: bool,
    /// After the picker: whose values show and who has their own, "The defaults · 1
    /// project and 2 repositories have their own".
    pub scope_status: String,
    /// "Reset to defaults".
    pub scope_reset_label: String,
    /// The shown project or repository has its own settings, so "Reset to defaults" (`ResetScope`) works.
    pub scope_can_reset: bool,
    /// What a reset falls back to, "Resetting goes back to project Apex"; empty at All
    /// repositories.
    pub scope_reset_note: String,
    /// Values for the shown scope have arrived (or were cached); until then the fields show the
    /// built-in defaults, disabled.
    pub loaded: bool,
    /// Offline or loading: the shown values may be out of date.
    pub stale: bool,
    /// Every control follows this: online and loaded.
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    /// Shown instead of the fields when nothing is known (offline, never loaded).
    pub empty_message: Option<String>,
    /// A save is in flight.
    pub busy: bool,
    /// What went wrong that belongs to no field.
    pub error: Option<String>,

    /// "Creation".
    pub creation_heading: String,
    /// "New threads start in".
    pub thread_mode: WorktreeChoiceView,
    pub location: WorktreeTextView,
    /// Where new clones and projects go. Global only, so none while a repository is shown.
    pub repositories_location: Option<WorktreeTextView>,
    pub start_from_remote: WorktreeToggleView,
    /// The Advanced group of the Creation section: Submodules, Sparse checkout, Fast worktree
    /// clone and Prepare worktrees while you type.
    pub creation_advanced: WorktreeAdvancedView,
    pub submodules: WorktreeChoiceView,
    /// The file with the sparse checkout patterns; empty is a full checkout.
    pub sparse_patterns_path: WorktreeTextView,
    pub fast_clone: WorktreeToggleView,
    pub prepare_while_typing: WorktreeToggleView,

    /// "Branches".
    pub branches_heading: String,
    pub branch_naming: WorktreeChoiceView,
    /// What the chosen naming gives a new branch.
    pub branch_examples: Vec<WorktreeBranchExampleView>,
    /// The user's naming instructions; only while the naming is Custom.
    pub branch_instructions: Option<WorktreeTextView>,
    /// The most characters the instructions take.
    pub branch_instructions_max: u32,
    pub branch_prefix: WorktreeTextView,

    /// "Cleanup".
    pub cleanup_heading: String,
    /// That cleanup only touches worktrees OpenThrottle created.
    pub cleanup_note: String,
    pub delete_with_deleted: WorktreeToggleView,
    pub delete_merged: WorktreeToggleView,
    pub inactive: WorktreeInactiveView,
    /// The Advanced group of the Cleanup section: Also delete merged branches, and Dry run.
    pub cleanup_advanced: WorktreeAdvancedView,
    pub delete_merged_branches: WorktreeToggleView,
    pub dry_run: WorktreeToggleView,
    pub preview: WorktreePreviewView,
    pub clean_now: WorktreeCleanNowView,
    pub cleanup_log: WorktreeCleanupLogView,

    /// The shown repository's worktree commands and their approvals; none for All repositories.
    pub commands: Option<WorktreeCommandsView>,

    /// "Reset all settings", for the shown scope.
    pub reset_scope_label: String,
    /// What it does: "Every field of this repository inherits again." Show it before resetting.
    pub reset_scope_description: String,
    /// The shown scope stores something.
    pub can_reset_scope: bool,
}

/// The state of "Preview cleanup".
#[derive(Debug, Default)]
struct Preview {
    token: u64,
    running: bool,
    entries: Option<Vec<WorktreeCleanupEntry>>,
    error: Option<String>,
}

/// The state of "Clean up now".
#[derive(Debug, Default)]
struct CleanNow {
    token: u64,
    running: bool,
    entries: Option<Vec<WorktreeCleanupEntry>>,
    error: Option<String>,
}

/// The state of "Recent cleanup".
#[derive(Debug, Default)]
struct CleanupLog {
    token: u64,
    loading: bool,
    events: Vec<WorktreeCleanupEvent>,
    next: Option<Cursor>,
    error: Option<String>,
}

/// The Worktrees section's model.
#[derive(Debug)]
pub struct WorktreesSettings {
    scope: SettingsScope,
    online: bool,
    /// Asked for at least once: change events refresh only an opened section.
    opened: bool,
    /// The last good state of each scope seen, for display and the offline cache.
    states: Vec<WorktreeSettingsState>,
    /// Where new threads start, in every scope; none until read.
    thread_modes: Option<ThreadModeDefaults>,
    loading: bool,
    catalog: Catalog,
    advanced: BTreeSet<WorktreeGroup>,
    next_token: u64,
    /// The newest save or reset answer applied, so an older answer arriving late is dropped.
    applied_token: u64,
    in_flight: u32,
    field_errors: BTreeMap<WorktreeField, String>,
    /// What was typed for each field, until its save answers.
    attempted: BTreeMap<WorktreeField, String>,
    rejected: BTreeMap<WorktreeField, String>,
    error: Option<String>,
    last_days: Option<u32>,
    preview: Preview,
    clean_now: CleanNow,
    cleanup_log: CleanupLog,
    clock: Clock,
    /// The shown repository's worktree commands, as last read.
    commands: Option<WorktreeCommands>,
    commands_error: Option<String>,
    /// The command being approved or revoked.
    command_busy: Option<WorktreeCommandKind>,
    /// Who has worktree settings of their own; none until the list arrives.
    overriding: Option<Overriding>,
}

impl Default for WorktreesSettings {
    fn default() -> Self {
        Self::new()
    }
}

impl WorktreesSettings {
    #[must_use]
    pub fn new() -> Self {
        Self {
            scope: SettingsScope::Global,
            online: false,
            opened: false,
            states: Vec::new(),
            thread_modes: None,
            loading: false,
            catalog: Catalog::default(),
            advanced: BTreeSet::new(),
            next_token: 0,
            applied_token: 0,
            in_flight: 0,
            field_errors: BTreeMap::new(),
            attempted: BTreeMap::new(),
            rejected: BTreeMap::new(),
            error: None,
            last_days: None,
            preview: Preview::default(),
            clean_now: CleanNow::default(),
            cleanup_log: CleanupLog::default(),
            clock: Clock::system(),
            commands: None,
            commands_error: None,
            command_busy: None,
            overriding: None,
        }
    }

    /// Which projects and repositories have settings of their own arrived (`settings.overrides`).
    pub(crate) fn set_overrides(&mut self, overrides: &SettingsOverrides) {
        self.overriding = Some(ScopedPage::Worktrees.overriding(overrides));
    }

    /// Where the log's "5 min ago" reads "now" from.
    pub(crate) fn set_clock(&mut self, clock: Clock) {
        self.clock = clock;
    }

    /// Restore what the offline cache kept.
    pub(crate) fn restore(&mut self, states: Vec<WorktreeSettingsState>) {
        for state in &states {
            self.remember_days(state);
        }
        self.states = states;
    }

    /// What the offline cache keeps.
    pub(crate) fn snapshot(&self) -> Vec<WorktreeSettingsState> {
        self.states.clone()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.in_flight = 0;
            self.preview.running = false;
            self.clean_now.running = false;
            self.cleanup_log.loading = false;
        }
    }

    /// The projects and repositories changed. A shown project or repository that no longer
    /// exists gives way to All repositories.
    pub(crate) fn set_catalog(&mut self, catalog: &Catalog) -> Vec<Effect> {
        self.catalog = catalog.clone();
        self.states.retain(|state| !is_gone(catalog, state.scope));
        if is_gone(catalog, self.scope) {
            return self.switch_scope(SettingsScope::Global);
        }
        Vec::new()
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => {
                self.opened = true;
                let mut effects = self.load_shown();
                effects.extend(self.load_cleanup_log(None));
                effects
            }
            Event::Input(input) => self.input(input),
            Event::Loaded { state } => {
                if state.scope == self.scope {
                    self.loading = false;
                    self.error = None;
                }
                self.put(state);
                vec![Effect::Persist]
            }
            Event::ThreadModesLoaded(modes) => {
                self.thread_modes = Some(modes);
                Vec::new()
            }
            Event::LoadFailed { scope, failure } => self.load_failed(scope, &failure),
            Event::Saved { token, state } => {
                self.in_flight = self.in_flight.saturating_sub(1);
                if state.scope == self.scope {
                    self.error = None;
                    self.preview = Preview {
                        token: self.preview.token,
                        ..Preview::default()
                    };
                }
                if token >= self.applied_token {
                    self.applied_token = token;
                    self.attempted.clear();
                    self.put(state);
                }
                vec![Effect::Persist]
            }
            Event::Failed {
                token: _,
                scope,
                field,
                failure,
            } => self.failed(scope, field, &failure),
            Event::Changed(scope) => self.changed(scope),
            Event::PreviewLoaded {
                token,
                scope,
                entries,
            } => {
                if token == self.preview.token && scope == self.scope {
                    self.preview.running = false;
                    self.preview.error = None;
                    self.preview.entries = Some(entries);
                }
                Vec::new()
            }
            Event::PreviewFailed { token, failure } => {
                if token == self.preview.token {
                    self.preview.running = false;
                    self.preview.error = failure.display();
                }
                Vec::new()
            }
            Event::CleanupRan {
                token,
                scope,
                entries,
            } => {
                if token != self.clean_now.token || scope != self.scope {
                    return Vec::new();
                }
                self.clean_now.running = false;
                self.clean_now.error = None;
                self.clean_now.entries = Some(entries);
                // What a preview showed is out of date now.
                self.preview = Preview {
                    token: self.preview.token,
                    ..Preview::default()
                };
                self.load_cleanup_log(None)
            }
            Event::CleanupFailed { token, failure } => {
                if token == self.clean_now.token {
                    self.clean_now.running = false;
                    self.clean_now.error = failure.display();
                }
                Vec::new()
            }
            Event::CleanupLogLoaded {
                token,
                scope,
                page,
                append,
            } => {
                if token == self.cleanup_log.token && scope == self.scope {
                    self.cleanup_log.loading = false;
                    self.cleanup_log.error = None;
                    self.cleanup_log.next = page.next;
                    if append {
                        self.cleanup_log.events.extend(page.items);
                    } else {
                        self.cleanup_log.events = page.items;
                    }
                }
                Vec::new()
            }
            Event::CleanupLogFailed { token, failure } => {
                if token == self.cleanup_log.token {
                    self.cleanup_log.loading = false;
                    self.cleanup_log.error = failure.display();
                }
                Vec::new()
            }
            Event::CommandsLoaded { commands } => {
                if self.scope == SettingsScope::Repository(commands.repository_id) {
                    self.commands_error = None;
                    self.commands = Some(commands);
                }
                Vec::new()
            }
            Event::CommandsFailed {
                repository_id,
                failure,
            } => {
                if self.scope == SettingsScope::Repository(repository_id) {
                    self.commands_error = failure.display();
                }
                Vec::new()
            }
            Event::CommandWritten {
                repository_id,
                kind,
                approve,
                outcome,
            } => self.command_written(repository_id, kind, approve, outcome),
        }
    }

    /// An approval or revoke answered.
    fn command_written(
        &mut self,
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
        approve: bool,
        outcome: Result<WorktreeCommands, ClientFailure>,
    ) -> Vec<Effect> {
        if self.command_busy == Some(kind) {
            self.command_busy = None;
        }
        let shown = self.scope == SettingsScope::Repository(repository_id);
        match outcome {
            Ok(commands) => {
                if shown {
                    self.commands_error = None;
                    self.commands = Some(commands);
                }
                let what = match kind {
                    WorktreeCommandKind::Create => "create command",
                    WorktreeCommandKind::Remove => "remove command",
                    WorktreeCommandKind::WorktreeSetup => "setup commands",
                    WorktreeCommandKind::WorktreeTeardown => "teardown commands",
                };
                vec![Effect::Toast(
                    if approve {
                        Toast::success(format!("Approved the {what}"))
                    } else {
                        Toast::info(format!("Revoked the {what}"))
                    }
                    .with_key(format!("worktree-command-{repository_id}-{what}")),
                )]
            }
            Err(failure) => {
                // The file may have changed since it was read: read it again.
                let mut effects = Toast::action_failed(
                    if approve {
                        "Could not approve the command"
                    } else {
                        "Could not revoke the command"
                    },
                    &failure,
                );
                if self.online && shown {
                    effects.push(Effect::LoadWorktreeCommands { repository_id });
                }
                effects
            }
        }
    }

    /// `kind` of the shown repository's commands, with what the buttons need.
    fn command_request(&mut self, kind: &str) -> Option<(RepositoryId, WorktreeCommandKind)> {
        let SettingsScope::Repository(repository_id) = self.scope else {
            return None;
        };
        let kind = kind.parse::<WorktreeCommandKind>().ok()?;
        (self.online && self.command_busy.is_none()).then_some((repository_id, kind))
    }

    // ----- state -----

    /// Where new clones and projects go (`~` unexpanded): the global state's effective
    /// repositories location, once it has been read.
    pub(crate) fn repositories_root(&self) -> Option<String> {
        self.states
            .iter()
            .find(|state| state.scope == SettingsScope::Global)
            .map(|state| state.repositories_location.effective.clone())
    }

    fn current(&self) -> Option<&WorktreeSettingsState> {
        self.states.iter().find(|state| state.scope == self.scope)
    }

    fn can_edit(&self) -> bool {
        self.online && self.current().is_some()
    }

    fn put(&mut self, state: WorktreeSettingsState) {
        self.remember_days(&state);
        match self.states.iter_mut().find(|s| s.scope == state.scope) {
            Some(slot) => *slot = state,
            None => self.states.push(state),
        }
    }

    fn remember_days(&mut self, state: &WorktreeSettingsState) {
        if let Some(days) = state.effective.inactive_days {
            self.last_days = Some(days);
        }
    }

    fn load_shown(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.loading = true;
        let mut effects = vec![Effect::LoadWorktreeSettings { scope: self.scope }];
        if let SettingsScope::Repository(repository_id) = self.scope {
            effects.push(Effect::LoadWorktreeCommands { repository_id });
        }
        effects
    }

    /// The scope on show.
    pub(crate) const fn scope(&self) -> SettingsScope {
        self.scope
    }

    /// The scope picker's choice: a project or repository the catalog has, or all of them.
    pub(crate) fn choose_scope(&mut self, scope: SettingsScope) -> Vec<Effect> {
        if !self.online || scope == self.scope || !is_known(&self.catalog, scope) {
            return Vec::new();
        }
        self.switch_scope(scope)
    }

    /// Show the scope chosen on another page; the open that follows reads it.
    pub(crate) fn show_scope(&mut self, scope: SettingsScope) {
        if self.scope == scope {
            return;
        }
        self.scope = scope;
        self.commands = None;
        self.commands_error = None;
        self.command_busy = None;
        self.field_errors.clear();
        self.attempted.clear();
        self.rejected.clear();
        self.error = None;
        self.preview = Preview {
            token: self.preview.token,
            ..Preview::default()
        };
        self.clean_now = CleanNow {
            token: self.clean_now.token,
            ..CleanNow::default()
        };
        self.cleanup_log = CleanupLog {
            token: self.cleanup_log.token,
            ..CleanupLog::default()
        };
        self.loading = false;
    }

    fn switch_scope(&mut self, scope: SettingsScope) -> Vec<Effect> {
        self.show_scope(scope);
        let mut effects = self.load_shown();
        effects.extend(self.load_cleanup_log(None));
        effects
    }

    /// Ask for the first page (`after` none) or the next one of the shown scope's log.
    fn load_cleanup_log(&mut self, after: Option<Cursor>) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.next_token += 1;
        self.cleanup_log.token = self.next_token;
        self.cleanup_log.loading = true;
        vec![Effect::LoadWorktreeCleanupLog {
            scope: self.scope,
            token: self.next_token,
            after,
        }]
    }

    fn load_failed(&mut self, scope: SettingsScope, failure: &ClientFailure) -> Vec<Effect> {
        if scope != self.scope {
            return Vec::new();
        }
        self.loading = false;
        if failure.kind == FailureKind::NotFound && scope != SettingsScope::Global {
            // The project or repository was deleted meanwhile.
            self.states.retain(|state| state.scope != scope);
            return self.switch_scope(SettingsScope::Global);
        }
        self.error = failure.display();
        Vec::new()
    }

    fn failed(
        &mut self,
        scope: SettingsScope,
        field: Option<WorktreeField>,
        failure: &ClientFailure,
    ) -> Vec<Effect> {
        self.in_flight = self.in_flight.saturating_sub(1);
        if scope != self.scope {
            return Vec::new();
        }
        let attempted = field.and_then(|field| self.attempted.remove(&field));
        match (field, failure.kind) {
            (Some(field), FailureKind::Invalid) => {
                self.field_errors.insert(field, failure.message.clone());
                if let Some(text) = attempted {
                    self.rejected.insert(field, text);
                }
                if let Some(group) = field.group() {
                    self.advanced.insert(group);
                }
                Vec::new()
            }
            _ if failure.is_unreachable() => Vec::new(),
            _ => {
                self.error = failure.display();
                // What is on screen may be out of date.
                self.load_shown()
            }
        }
    }

    fn changed(&mut self, scope: SettingsScope) -> Vec<Effect> {
        if !self.opened || !self.online {
            return Vec::new();
        }
        match (scope, self.scope) {
            (SettingsScope::Global, shown) => {
                // Every repository inherits from the global row: what was cached for the others
                // is out of date.
                self.states
                    .retain(|state| state.scope == SettingsScope::Global || state.scope == shown);
                self.load_shown()
            }
            (changed, shown) if changed == shown => self.load_shown(),
            (SettingsScope::Project(_), shown) => {
                // Any repository may follow that project.
                let repository = |scope| matches!(scope, SettingsScope::Repository(_));
                self.states.retain(|state| {
                    state.scope != scope && (state.scope == shown || !repository(state.scope))
                });
                if repository(shown) {
                    self.load_shown()
                } else {
                    Vec::new()
                }
            }
            (changed, _) => {
                self.states.retain(|state| state.scope != changed);
                Vec::new()
            }
        }
    }

    // ----- input -----

    fn input(&mut self, input: WorktreeInput) -> Vec<Effect> {
        match input {
            WorktreeInput::ToggleAdvanced { group } => {
                if !self.advanced.remove(&group) {
                    self.advanced.insert(group);
                }
                return Vec::new();
            }
            WorktreeInput::ApproveCommand { kind } => {
                let Some((repository_id, kind)) = self.command_request(&kind) else {
                    return Vec::new();
                };
                let Some(hash) = self.command_hash(kind) else {
                    return Vec::new();
                };
                self.command_busy = Some(kind);
                return vec![Effect::ApproveWorktreeCommand {
                    repository_id,
                    kind,
                    hash,
                }];
            }
            WorktreeInput::RevokeCommand { kind } => {
                let Some((repository_id, kind)) = self.command_request(&kind) else {
                    return Vec::new();
                };
                if self.command_hash(kind).is_none() {
                    return Vec::new();
                }
                self.command_busy = Some(kind);
                return vec![Effect::RevokeWorktreeCommand {
                    repository_id,
                    kind,
                }];
            }
            WorktreeInput::ScopeChanged { repository_id } => {
                return self.scope_changed(repository_id.as_deref());
            }
            WorktreeInput::DismissPreview => {
                self.preview.entries = None;
                self.preview.error = None;
                return Vec::new();
            }
            WorktreeInput::LoadMoreCleanupLog => {
                return match self.cleanup_log.next.clone() {
                    Some(after) if self.online && !self.cleanup_log.loading => {
                        self.load_cleanup_log(Some(after))
                    }
                    _ => Vec::new(),
                };
            }
            _ => {}
        }
        if !self.can_edit() {
            return Vec::new();
        }
        match input {
            WorktreeInput::LocationCommitted { text } => self.location_committed(&text),
            WorktreeInput::RepositoriesLocationCommitted { text } => {
                self.repositories_location_committed(&text)
            }
            WorktreeInput::ThreadModeChosen { value } => match ThreadMode::parse(&value) {
                Some(mode) => self.save_thread_mode(Some(mode)),
                None => Vec::new(),
            },
            WorktreeInput::StartFromRemoteToggled { on } => self.toggle(
                WorktreeField::StartFromRemote,
                on,
                |o| o.start_from_remote,
                |p, on| p.start_from_remote = Patch::Set(on),
            ),
            WorktreeInput::SubmodulesChosen { value } => match Submodules::parse(&value) {
                Some(value) => {
                    let stored = self.stored(|o| o.submodules);
                    if stored == Some(value) {
                        return Vec::new();
                    }
                    self.save(
                        Some(WorktreeField::Submodules),
                        WorktreeSettingsPatch {
                            submodules: Patch::Set(value),
                            ..WorktreeSettingsPatch::default()
                        },
                        None,
                    )
                }
                None => Vec::new(),
            },
            WorktreeInput::BranchNamingChosen { value } => match BranchNaming::parse(&value) {
                Some(value) => {
                    if self.stored(|o| o.branch_naming) == Some(value) {
                        return Vec::new();
                    }
                    self.save(
                        Some(WorktreeField::BranchNaming),
                        WorktreeSettingsPatch {
                            branch_naming: Patch::Set(value),
                            ..WorktreeSettingsPatch::default()
                        },
                        None,
                    )
                }
                None => Vec::new(),
            },
            WorktreeInput::SparsePatternsPathCommitted { text } => self.sparse_committed(&text),
            WorktreeInput::FastCloneToggled { on } => self.toggle(
                WorktreeField::FastClone,
                on,
                |o| o.fast_clone,
                |p, on| p.fast_clone = Patch::Set(on),
            ),
            WorktreeInput::PrepareWhileTypingToggled { on } => self.toggle(
                WorktreeField::PrepareWhileTyping,
                on,
                |o| o.prepare_while_typing,
                |p, on| p.prepare_while_typing = Patch::Set(on),
            ),
            WorktreeInput::BranchPrefixCommitted { text } => self.prefix_committed(&text),
            WorktreeInput::BranchInstructionsCommitted { text } => {
                self.instructions_committed(&text)
            }
            WorktreeInput::DeleteWithDeletedToggled { on } => self.toggle(
                WorktreeField::DeleteWithDeleted,
                on,
                |o| o.delete_with_deleted,
                |p, on| p.delete_with_deleted = Patch::Set(on),
            ),
            WorktreeInput::DeleteMergedToggled { on } => self.toggle(
                WorktreeField::DeleteMerged,
                on,
                |o| o.delete_merged,
                |p, on| p.delete_merged = Patch::Set(on),
            ),
            WorktreeInput::InactiveToggled { on } => self.inactive_toggled(on),
            WorktreeInput::InactiveDaysCommitted { days } => self.inactive_days_committed(days),
            WorktreeInput::DeleteMergedBranchesToggled { on } => self.toggle(
                WorktreeField::DeleteMergedBranches,
                on,
                |o| o.delete_merged_branches,
                |p, on| p.delete_merged_branches = Patch::Set(on),
            ),
            WorktreeInput::DryRunToggled { on } => self.toggle(
                WorktreeField::DryRun,
                on,
                |o| o.dry_run,
                |p, on| p.dry_run = Patch::Set(on),
            ),
            WorktreeInput::ResetField { field } => self.reset_field(field),
            WorktreeInput::ResetScope => self.reset_scope(),
            WorktreeInput::PreviewCleanup => self.preview_cleanup(),
            WorktreeInput::CleanUpNow => self.clean_up_now(),
            WorktreeInput::ToggleAdvanced { .. }
            | WorktreeInput::ScopeChanged { .. }
            | WorktreeInput::DismissPreview
            | WorktreeInput::LoadMoreCleanupLog
            | WorktreeInput::ApproveCommand { .. }
            | WorktreeInput::RevokeCommand { .. } => Vec::new(),
        }
    }

    /// The hash of the shown repository's command `kind`, as last read.
    fn command_hash(&self, kind: WorktreeCommandKind) -> Option<String> {
        let commands = self.commands.as_ref()?;
        match kind {
            WorktreeCommandKind::Create => commands.create.as_ref(),
            WorktreeCommandKind::Remove => commands.remove.as_ref(),
            WorktreeCommandKind::WorktreeSetup => commands.setup.as_ref(),
            WorktreeCommandKind::WorktreeTeardown => commands.teardown.as_ref(),
        }
        .map(|c| c.hash.clone())
    }

    fn commands_view(&self) -> Option<WorktreeCommandsView> {
        let SettingsScope::Repository(repository_id) = self.scope else {
            return None;
        };
        let commands = self
            .commands
            .as_ref()
            .filter(|c| c.repository_id == repository_id);
        let reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.command_busy.is_some() {
            Some("Saving…".to_owned())
        } else {
            None
        };
        let row = |command: &ot_client::domain::WorktreeCommand| {
            let (label, description) = match command.kind {
                WorktreeCommandKind::Create => (
                    "Create command",
                    "Runs instead of git worktree add when a worktree of this repository is made.",
                ),
                WorktreeCommandKind::Remove => (
                    "Remove command",
                    "Runs instead of git worktree remove when a worktree of this repository is removed.",
                ),
                WorktreeCommandKind::WorktreeSetup => (
                    "Setup commands",
                    "Run in a worktree of this repository to make it usable.",
                ),
                WorktreeCommandKind::WorktreeTeardown => (
                    "Teardown commands",
                    "Run in a worktree of this repository before it is removed.",
                ),
            };
            let busy = self.command_busy == Some(command.kind);
            WorktreeCommandRowView {
                kind: command.kind.as_str().to_owned(),
                label: label.to_owned(),
                description: description.to_owned(),
                command: command.command.clone(),
                timeout_label: command.timeout_minutes.map(|minutes| {
                    let unit = if minutes == 1 { "minute" } else { "minutes" };
                    format!("Times out after {minutes} {unit}")
                }),
                approved: command.approved,
                status_label: if command.approved {
                    "Approved"
                } else {
                    "Needs approval"
                }
                .to_owned(),
                tone: if command.approved {
                    Tone::Success
                } else {
                    Tone::Warning
                },
                can_approve: reason.is_none() && !command.approved,
                can_revoke: reason.is_none() && command.approved,
                disabled_reason: reason.clone(),
                busy,
            }
        };
        let rows: Vec<WorktreeCommandRowView> = commands
            .into_iter()
            .flat_map(|c| [&c.create, &c.setup, &c.teardown, &c.remove])
            .flatten()
            .map(row)
            .collect();
        Some(WorktreeCommandsView {
            heading: "Worktree commands".to_owned(),
            description: "This repository can set commands in .openthrottle/worktree.json. A command runs only after you approve its exact text, and changing the text needs a new approval.".to_owned(),
            empty_message: commands
                .is_some_and(|c| rows.is_empty() && c.warnings.is_empty())
                .then(|| "This repository has no worktree commands.".to_owned()),
            warnings: commands.map(|c| c.warnings.clone()).unwrap_or_default(),
            loaded: commands.is_some(),
            error: self.commands_error.clone(),
            rows,
        })
    }

    fn scope_changed(&mut self, repository_id: Option<&str>) -> Vec<Effect> {
        match repository_id.map(str::parse) {
            None => self.choose_scope(SettingsScope::Global),
            Some(Ok(id)) => self.choose_scope(SettingsScope::Repository(id)),
            Some(Err(_)) => Vec::new(),
        }
    }

    /// What the shown scope itself stores for "New threads start in".
    fn own_thread_mode(&self) -> Option<ThreadMode> {
        self.thread_modes.as_ref()?.own(self.scope)
    }

    fn save_thread_mode(&mut self, mode: Option<ThreadMode>) -> Vec<Effect> {
        if self.thread_modes.is_none() || self.own_thread_mode() == mode {
            return Vec::new();
        }
        self.next_token += 1;
        self.in_flight += 1;
        self.error = None;
        self.field_errors.remove(&WorktreeField::ThreadMode);
        vec![Effect::SaveDefaultThreadMode {
            scope: self.scope,
            mode,
            token: self.next_token,
        }]
    }

    /// The shown scope stores something the page shows.
    fn stores_something(&self) -> bool {
        self.own_thread_mode().is_some()
            || self
                .current()
                .is_some_and(|state| state.stored != WorktreeOverrides::default())
    }

    /// What the shown scope itself stores for a field.
    fn stored<T>(&self, pick: impl Fn(&WorktreeOverrides) -> Option<T>) -> Option<T> {
        self.current().and_then(|state| pick(&state.stored))
    }

    fn save(
        &mut self,
        field: Option<WorktreeField>,
        patch: WorktreeSettingsPatch,
        attempted: Option<String>,
    ) -> Vec<Effect> {
        self.next_token += 1;
        self.in_flight += 1;
        self.error = None;
        if let Some(field) = field {
            self.field_errors.remove(&field);
            self.rejected.remove(&field);
            if let Some(text) = attempted {
                self.attempted.insert(field, text);
            }
        }
        vec![Effect::SaveWorktreeSettings {
            scope: self.scope,
            patch,
            field,
            token: self.next_token,
        }]
    }

    fn toggle(
        &mut self,
        field: WorktreeField,
        on: bool,
        stored: impl Fn(&WorktreeOverrides) -> Option<bool>,
        set: impl FnOnce(&mut WorktreeSettingsPatch, bool),
    ) -> Vec<Effect> {
        if self.stored(stored) == Some(on) {
            return Vec::new();
        }
        let mut patch = WorktreeSettingsPatch::default();
        set(&mut patch, on);
        self.save(Some(field), patch, None)
    }

    fn location_committed(&mut self, text: &str) -> Vec<Effect> {
        let text = text.trim();
        let stored = self.stored(|o| o.location.clone()).unwrap_or_default();
        if text == stored {
            self.field_errors.remove(&WorktreeField::Location);
            self.rejected.remove(&WorktreeField::Location);
            return Vec::new();
        }
        let location = if text.is_empty() {
            Patch::Clear
        } else {
            Patch::Set(text.to_owned())
        };
        self.save(
            Some(WorktreeField::Location),
            WorktreeSettingsPatch {
                location,
                ..WorktreeSettingsPatch::default()
            },
            Some(text.to_owned()),
        )
    }

    fn repositories_location_committed(&mut self, text: &str) -> Vec<Effect> {
        let field = WorktreeField::RepositoriesLocation;
        if self.scope != SettingsScope::Global {
            return Vec::new();
        }
        let text = text.trim();
        let stored = self
            .current()
            .and_then(|state| state.repositories_location.stored.clone())
            .unwrap_or_default();
        if text == stored {
            self.field_errors.remove(&field);
            self.rejected.remove(&field);
            return Vec::new();
        }
        self.save_repositories_location((!text.is_empty()).then(|| text.to_owned()))
    }

    /// Store the global repositories location, or clear it back to the default.
    fn save_repositories_location(&mut self, value: Option<String>) -> Vec<Effect> {
        let field = WorktreeField::RepositoriesLocation;
        self.next_token += 1;
        self.in_flight += 1;
        self.error = None;
        self.field_errors.remove(&field);
        self.rejected.remove(&field);
        if let Some(text) = &value {
            self.attempted.insert(field, text.clone());
        }
        vec![Effect::SaveRepositoriesLocation {
            value,
            token: self.next_token,
        }]
    }

    fn sparse_committed(&mut self, text: &str) -> Vec<Effect> {
        let text = text.trim();
        let field = WorktreeField::SparsePatternsPath;
        let stored = self.stored(|o| o.sparse_patterns_path.clone());
        let unchanged = match (&stored, self.current()) {
            (Some(stored), _) => stored == text,
            (None, Some(state)) => state.effective.sparse_patterns_path == text,
            (None, None) => true,
        };
        if unchanged {
            self.field_errors.remove(&field);
            self.rejected.remove(&field);
            return Vec::new();
        }
        // At All repositories a full checkout is the default again; a project or repository must
        // say so to turn off one it inherits.
        let clears = text.is_empty() && self.scope == SettingsScope::Global;
        self.save(
            Some(field),
            WorktreeSettingsPatch {
                sparse_patterns_path: if clears {
                    Patch::Clear
                } else {
                    Patch::Set(text.to_owned())
                },
                ..WorktreeSettingsPatch::default()
            },
            Some(text.to_owned()),
        )
    }

    fn prefix_committed(&mut self, text: &str) -> Vec<Effect> {
        let text = text.trim();
        let wanted = normalize_branch_prefix(text);
        let stored = self.stored(|o| o.branch_prefix.clone());
        let state = self.current();
        let unchanged = match &stored {
            Some(stored) => *stored == wanted,
            // The built-in default is the loop runs' own: typing it anew (`ot`) asks for it on
            // threads too, so it is saved.
            None => state.is_some_and(|state| {
                state.effective.branch_prefix
                    == if state.sources.branch_prefix == SettingSource::Default {
                        text
                    } else {
                        wanted.as_str()
                    }
            }),
        };
        if unchanged {
            self.field_errors.remove(&WorktreeField::BranchPrefix);
            self.rejected.remove(&WorktreeField::BranchPrefix);
            return Vec::new();
        }
        self.save(
            Some(WorktreeField::BranchPrefix),
            WorktreeSettingsPatch {
                branch_prefix: Patch::Set(text.to_owned()),
                ..WorktreeSettingsPatch::default()
            },
            Some(text.to_owned()),
        )
    }

    fn instructions_committed(&mut self, text: &str) -> Vec<Effect> {
        let text = text.trim();
        let field = WorktreeField::BranchInstructions;
        let stored = self.stored(|o| o.branch_instructions.clone());
        let unchanged = match (&stored, self.current()) {
            (Some(stored), _) => stored == text,
            (None, Some(state)) => state.effective.branch_instructions == text,
            (None, None) => true,
        };
        if unchanged {
            self.field_errors.remove(&field);
            self.rejected.remove(&field);
            return Vec::new();
        }
        let branch_instructions = match (text.is_empty(), &stored) {
            (false, _) => Patch::Set(text.to_owned()),
            (true, Some(_)) => Patch::Clear,
            // Inherited ones cannot be blanked here, only replaced.
            (true, None) => return Vec::new(),
        };
        self.save(
            Some(field),
            WorktreeSettingsPatch {
                branch_instructions,
                ..WorktreeSettingsPatch::default()
            },
            Some(text.to_owned()),
        )
    }

    fn inactive_toggled(&mut self, on: bool) -> Vec<Effect> {
        let Some(effective) = self.current().map(|s| s.effective.inactive_days) else {
            return Vec::new();
        };
        let global = self.scope == SettingsScope::Global;
        let patch = match (on, effective) {
            (true, None) => Patch::Set(InactiveDays::Days(
                self.last_days.unwrap_or(DEFAULT_INACTIVE_DAYS),
            )),
            // At All repositories, off is just the default again; a repository must say "off" to
            // override what All repositories turned on.
            (false, Some(_)) if global => Patch::Clear,
            (false, Some(_)) => Patch::Set(InactiveDays::Off),
            _ => return Vec::new(),
        };
        self.save(
            Some(WorktreeField::InactiveDays),
            WorktreeSettingsPatch {
                inactive_days: patch,
                ..WorktreeSettingsPatch::default()
            },
            None,
        )
    }

    fn inactive_days_committed(&mut self, days: u32) -> Vec<Effect> {
        let Some(state) = self.current() else {
            return Vec::new();
        };
        let unchanged = match state.stored.inactive_days {
            Some(stored) => stored == InactiveDays::Days(days),
            None => state.effective.inactive_days == Some(days),
        };
        if unchanged {
            return Vec::new();
        }
        self.save(
            Some(WorktreeField::InactiveDays),
            WorktreeSettingsPatch {
                inactive_days: Patch::Set(InactiveDays::Days(days)),
                ..WorktreeSettingsPatch::default()
            },
            Some(days.to_string()),
        )
    }

    fn reset_field(&mut self, field: WorktreeField) -> Vec<Effect> {
        let Some(state) = self.current() else {
            return Vec::new();
        };
        if field == WorktreeField::RepositoriesLocation {
            if self.scope == SettingsScope::Global && state.repositories_location.stored.is_some() {
                return self.save_repositories_location(None);
            }
            return Vec::new();
        }
        if field == WorktreeField::ThreadMode {
            return self.save_thread_mode(None);
        }
        if !is_stored(&state.stored, field) {
            return Vec::new();
        }
        self.save(Some(field), clearing(field), None)
    }

    fn reset_scope(&mut self) -> Vec<Effect> {
        if self.current().is_none() || !self.stores_something() {
            return Vec::new();
        }
        self.next_token += 1;
        self.in_flight += 1;
        self.error = None;
        self.field_errors.clear();
        self.rejected.clear();
        vec![Effect::ResetWorktreeSettings {
            scope: self.scope,
            thread_mode: self.own_thread_mode().is_some(),
            token: self.next_token,
        }]
    }

    fn preview_cleanup(&mut self) -> Vec<Effect> {
        if self.preview.running {
            return Vec::new();
        }
        self.next_token += 1;
        self.preview = Preview {
            token: self.next_token,
            running: true,
            ..Preview::default()
        };
        vec![Effect::PreviewWorktreeCleanup {
            scope: self.scope,
            token: self.next_token,
        }]
    }

    fn clean_up_now(&mut self) -> Vec<Effect> {
        if self.clean_now.running {
            return Vec::new();
        }
        self.next_token += 1;
        self.clean_now = CleanNow {
            token: self.next_token,
            running: true,
            ..CleanNow::default()
        };
        vec![Effect::RunWorktreeCleanup {
            scope: self.scope,
            token: self.next_token,
        }]
    }

    // ----- view -----

    #[must_use]
    pub fn view(&self) -> WorktreeSettingsView {
        let loaded = self.current().is_some();
        let fallback;
        let state = if let Some(state) = self.current() {
            state
        } else {
            fallback = default_state(self.scope);
            &fallback
        };
        let can_change = self.online && loaded;
        let busy = self.in_flight > 0;
        let info = |field: WorktreeField, label: &str, description: &str| {
            self.info(state, field, label, description, can_change)
        };

        let effective = &state.effective;
        let stored = &state.stored;
        let inherited_location = (source_kind(state.sources.location, self.scope)
            == WorktreeSourceKind::Inherited)
            .then(|| effective.location.clone())
            .flatten();
        let location = WorktreeTextView {
            info: info(
                WorktreeField::Location,
                "Worktree location",
                "Folder where new worktrees are created, under <org>/<repo>. Existing worktrees stay where they are. Leave empty to use the default.",
            ),
            value: stored.location.clone().unwrap_or_default(),
            placeholder: inherited_location
                .or_else(|| state.defaults.location.clone())
                .unwrap_or_default(),
            rejected_value: self.rejected.get(&WorktreeField::Location).cloned(),
        };
        let repositories_location = (self.scope == SettingsScope::Global).then(|| {
            let repositories = &state.repositories_location;
            let own = repositories.stored.is_some();
            WorktreeTextView {
                info: WorktreeFieldInfo {
                    field: WorktreeField::RepositoriesLocation,
                    label: "Repositories location".to_owned(),
                    description: "Folder where new clones and projects are created. Existing repositories stay where they are. Leave empty to use the default.".to_owned(),
                    source: if own {
                        WorktreeSourceKind::Own
                    } else {
                        WorktreeSourceKind::Default
                    },
                    source_label: if own { "Changed from the default" } else { "" }.to_owned(),
                    can_reset: can_change && own,
                    reset_label: "Reset".to_owned(),
                    enabled: can_change,
                    error: self
                        .field_errors
                        .get(&WorktreeField::RepositoriesLocation)
                        .cloned(),
                },
                value: repositories.stored.clone().unwrap_or_default(),
                placeholder: repositories.default.clone(),
                rejected_value: self
                    .rejected
                    .get(&WorktreeField::RepositoriesLocation)
                    .cloned(),
            }
        });
        let submodules = WorktreeChoiceView {
            info: info(
                WorktreeField::Submodules,
                "Submodules",
                "How new worktrees populate git submodules.",
            ),
            options: vec![
                option(
                    Submodules::None.as_str(),
                    submodules_label(Submodules::None),
                ),
                option(Submodules::Top.as_str(), submodules_label(Submodules::Top)),
                option(
                    Submodules::Recursive.as_str(),
                    submodules_label(Submodules::Recursive),
                ),
            ],
            selected: effective.submodules.as_str().to_owned(),
        };
        let sparse_patterns_path = WorktreeTextView {
            info: info(
                WorktreeField::SparsePatternsPath,
                "Sparse checkout",
                "A file in the repository with git sparse-checkout patterns, such as .sparse-checkout. New worktrees hold only the files it matches, read from the commit they start from. Leave empty for a full checkout. Needs git 2.35.",
            ),
            value: effective.sparse_patterns_path.clone(),
            placeholder: "Full checkout".to_owned(),
            rejected_value: self
                .rejected
                .get(&WorktreeField::SparsePatternsPath)
                .cloned(),
        };
        let branch_naming = WorktreeChoiceView {
            info: info(
                WorktreeField::BranchNaming,
                "Worktree branch naming",
                "Choose how new worktree branches are named, for threads and loop runs. All but \
                 the static name come from the background text model, and fall back to the static \
                 name when it gives none.",
            ),
            options: BranchNaming::ALL
                .into_iter()
                .map(|mode| option(mode.as_str(), branch_naming_label(mode)))
                .collect(),
            selected: effective.branch_naming.as_str().to_owned(),
        };
        let branch_prefix = WorktreeTextView {
            info: info(
                WorktreeField::BranchPrefix,
                "Branch prefix",
                prefix_description(effective.branch_naming),
            ),
            value: effective.branch_prefix.clone(),
            placeholder: String::new(),
            rejected_value: self.rejected.get(&WorktreeField::BranchPrefix).cloned(),
        };
        let branch_instructions =
            (effective.branch_naming == BranchNaming::Custom).then(|| WorktreeTextView {
                info: info(
                    WorktreeField::BranchInstructions,
                    "Branch instructions",
                    "How branches should be named, in your own words. They shape the whole name. \
                     Until there are any, the static name is used.",
                ),
                value: effective.branch_instructions.clone(),
                placeholder: "e.g. my initials, the area, then a few words: ms/login/fix-redirect"
                    .to_owned(),
                rejected_value: self
                    .rejected
                    .get(&WorktreeField::BranchInstructions)
                    .cloned(),
            });
        let toggle = |field, label: &str, description: &str, on| WorktreeToggleView {
            info: info(field, label, description),
            on,
        };
        let inactive = WorktreeInactiveView {
            info: info(
                WorktreeField::InactiveDays,
                "Delete inactive worktrees",
                "Remove worktrees after this many days without activity. Branches and history are kept.",
            ),
            on: effective.inactive_days.is_some(),
            days: effective
                .inactive_days
                .or(self.last_days)
                .unwrap_or(DEFAULT_INACTIVE_DAYS),
            off_label: "Off".to_owned(),
            unit_label: "days".to_owned(),
            min_days: 1,
        };

        let stores_something = loaded && self.stores_something();
        let bar = ScopeBar::new(
            &self.catalog,
            self.scope,
            stores_something,
            self.overriding.as_ref(),
        );
        WorktreeSettingsView {
            scope_label: SCOPE_LABEL.to_owned(),
            scope_groups: bar.groups,
            scope_selected_label: bar.selected_label,
            scope_project_id: bar.project_id,
            scope_repository_id: bar.repository_id,
            scope_enabled: self.online,
            scope_status: bar.status,
            scope_reset_label: RESET_TO_DEFAULTS.to_owned(),
            scope_reset_note: bar.reset_note.clone(),
            scope_can_reset: self.scope != SettingsScope::Global && can_change && stores_something,
            loaded,
            stale: !self.online,
            can_change,
            disabled_reason: if !self.online {
                Some(OFFLINE_REASON.to_owned())
            } else if !loaded {
                Some("Waiting for the daemon".to_owned())
            } else {
                None
            },
            empty_message: (!loaded && !self.online).then(|| {
                "Worktree settings have not been loaded yet. Connect to the daemon to see them."
                    .to_owned()
            }),
            busy,
            error: self.error.clone(),

            creation_heading: "Creation".to_owned(),
            thread_mode: self.thread_mode_view(can_change),
            location,
            repositories_location,
            start_from_remote: toggle(
                WorktreeField::StartFromRemote,
                "Start from remote",
                "Fetch first, then branch from the base branch's remote copy. Falls back to your local branch if the remote is unreachable.",
                effective.start_from_remote,
            ),
            creation_advanced: self.advanced_view(WorktreeGroup::Creation),
            submodules,
            sparse_patterns_path,
            fast_clone: toggle(
                WorktreeField::FastClone,
                "Fast worktree clone (beta)",
                "Fill new worktrees with a copy-on-write clone of a cached checkout instead of writing every file. The cache takes the space of one more checkout, and the first worktree after turning this on is slower while it is built. macOS with git 2.42 or newer; other cases, such as Git LFS or a sparse checkout, are checked out normally.",
                effective.fast_clone,
            ),
            prepare_while_typing: toggle(
                WorktreeField::PrepareWhileTyping,
                "Prepare worktrees while you type (beta)",
                "Start making a new thread's worktree when you pause while typing its first message, so sending does not wait for the fetch and the checkout. The setup list and git hooks run only once you send. One you do not send is deleted after five minutes. Not used where an approved create command makes the worktree.",
                effective.prepare_while_typing,
            ),

            branches_heading: "Branches".to_owned(),
            branch_naming,
            branch_examples: branch_examples(effective, state.sources.branch_prefix),
            branch_instructions,
            branch_instructions_max: u32::try_from(BRANCH_INSTRUCTIONS_MAX).unwrap_or(u32::MAX),
            branch_prefix,

            cleanup_heading: "Cleanup".to_owned(),
            cleanup_note: "Cleanup only touches worktrees OpenThrottle created. Worktrees you made yourself are never removed. One it keeps for its local changes still loses ignored packages and caches, such as node_modules, that can be installed again.".to_owned(),
            delete_with_deleted: toggle(
                WorktreeField::DeleteWithDeleted,
                "Delete worktrees with deleted plans or threads",
                "Remove worktrees no plan or thread uses any more. Worktrees with local changes are kept.",
                effective.delete_with_deleted,
            ),
            delete_merged: toggle(
                WorktreeField::DeleteMerged,
                "Delete merged worktrees",
                "Remove worktrees whose pull request is merged and whose commits are on the default branch.",
                effective.delete_merged,
            ),
            inactive,
            cleanup_advanced: self.advanced_view(WorktreeGroup::Cleanup),
            delete_merged_branches: toggle(
                WorktreeField::DeleteMergedBranches,
                "Also delete merged branches",
                "Delete a removed worktree's branch when it is proven merged.",
                effective.delete_merged_branches,
            ),
            dry_run: toggle(
                WorktreeField::DryRun,
                "Dry run",
                "Report what cleanup would remove without removing anything.",
                effective.dry_run,
            ),
            preview: self.preview_view(can_change),
            clean_now: self.clean_now_view(can_change),
            cleanup_log: self.cleanup_log_view(),

            commands: self.commands_view(),
            reset_scope_label: "Reset all settings".to_owned(),
            reset_scope_description: if self.scope == SettingsScope::Global {
                "Every setting for all repositories goes back to its default. Projects and repositories keep their own overrides.".to_owned()
            } else {
                bar.reset_note
            },
            can_reset_scope: can_change && stores_something,
        }
    }

    /// "New threads start in".
    fn thread_mode_view(&self, can_change: bool) -> WorktreeChoiceView {
        let field = WorktreeField::ThreadMode;
        let (mode, layer) = self
            .thread_modes
            .clone()
            .unwrap_or_default()
            .resolve_at(self.scope);
        let can_change = can_change && self.thread_modes.is_some();
        WorktreeChoiceView {
            info: WorktreeFieldInfo {
                field,
                label: "New threads start in".to_owned(),
                description: "Chosen for you in a new thread, where you can still change it. \
                              Threads that agents, automations and loops start are not affected."
                    .to_owned(),
                source: source_kind(layer, self.scope),
                source_label: self.source_label(layer),
                can_reset: can_change && self.own_thread_mode().is_some(),
                reset_label: reset_label(self.scope).to_owned(),
                enabled: can_change,
                error: self.field_errors.get(&field).cloned(),
            },
            options: ThreadMode::ALL
                .into_iter()
                .map(|mode| option(mode.as_str(), thread_mode_label(mode)))
                .collect(),
            selected: mode.as_str().to_owned(),
        }
    }

    /// What a row says of where its value comes from.
    fn source_label(&self, layer: SettingSource) -> String {
        if source_kind(layer, self.scope) == WorktreeSourceKind::Own {
            own_label(self.scope).to_owned()
        } else {
            inherited_label(&self.catalog, self.scope, layer)
        }
    }

    fn info(
        &self,
        state: &WorktreeSettingsState,
        field: WorktreeField,
        label: &str,
        description: &str,
        can_change: bool,
    ) -> WorktreeFieldInfo {
        let layer = source_of(&state.sources, field);
        WorktreeFieldInfo {
            field,
            label: label.to_owned(),
            description: description.to_owned(),
            source: source_kind(layer, self.scope),
            source_label: self.source_label(layer),
            can_reset: can_change && is_stored(&state.stored, field),
            reset_label: reset_label(self.scope).to_owned(),
            enabled: can_change,
            error: self.field_errors.get(&field).cloned(),
        }
    }

    fn advanced_view(&self, group: WorktreeGroup) -> WorktreeAdvancedView {
        WorktreeAdvancedView {
            group,
            title: "Advanced".to_owned(),
            expanded: self.advanced.contains(&group),
        }
    }

    fn clean_now_view(&self, can_change: bool) -> WorktreeCleanNowView {
        WorktreeCleanNowView {
            button_label: "Clean up now".to_owned(),
            can_run: can_change && !self.clean_now.running,
            running: self.clean_now.running,
            summary: self.clean_now.entries.as_deref().map(clean_now_summary),
            rows: cleanup_rows(self.clean_now.entries.as_deref().unwrap_or_default()),
            error: self.clean_now.error.clone(),
        }
    }

    fn cleanup_log_view(&self) -> WorktreeCleanupLogView {
        let now = self.clock.now_ms();
        WorktreeCleanupLogView {
            heading: "Recent cleanup".to_owned(),
            rows: self
                .cleanup_log
                .events
                .iter()
                .map(|event| WorktreeCleanupLogRowView {
                    when_label: relative_time(now, event.at.0),
                    path: event.entry.path.clone(),
                    branch: event.entry.branch.clone(),
                    policy_label: policy_label(event.entry.policy).to_owned(),
                    action_label: action_label(&event.entry).to_owned(),
                    tone: action_tone(event.entry.action),
                    reason: event.entry.reason.clone(),
                })
                .collect(),
            empty_label: "No cleanup decisions yet.".to_owned(),
            loading: self.cleanup_log.loading,
            can_load_more: self.online
                && self.cleanup_log.next.is_some()
                && !self.cleanup_log.loading,
            load_more_label: "Show more".to_owned(),
            error: self.cleanup_log.error.clone(),
        }
    }

    fn preview_view(&self, can_change: bool) -> WorktreePreviewView {
        let rows = cleanup_rows(self.preview.entries.as_deref().unwrap_or_default());
        let summary = self.preview.entries.as_ref().map(|entries| {
            let freeing = entries
                .iter()
                .filter(|e| is_freeing(e) && !is_slimming(e))
                .count();
            let slimming = entries.iter().filter(|e| is_slimming(e)).count();
            let removing = entries
                .iter()
                .filter(|e| {
                    e.action == CleanupAction::WouldRemove || e.action == CleanupAction::Removed
                })
                .count();
            let kept = entries.len() - removing - freeing - slimming;
            let worktrees = worktrees_count;
            let freed = format!("Would free the build output of {}.", worktrees(freeing));
            let mut sentence = match (removing, kept) {
                (0, 0) if freeing > 0 => freed,
                _ if freeing > 0 => format!("{} {freed}", removing_sentence(removing, kept)),
                (removing, kept) => removing_sentence(removing, kept),
            };
            if slimming > 0 {
                sentence.push_str(&format!(" Would free {}.", slimmed_text(entries)));
            }
            sentence
        });
        WorktreePreviewView {
            button_label: "Preview cleanup".to_owned(),
            can_run: can_change && !self.preview.running,
            running: self.preview.running,
            summary,
            rows,
            error: self.preview.error.clone(),
        }
    }
}

/// The preview's sentence about removals and kept worktrees.
fn removing_sentence(removing: usize, kept: usize) -> String {
    match (removing, kept) {
        (0, 0) => "Nothing to clean up.".to_owned(),
        (0, kept) => format!(
            "Nothing would be removed. Keeping {}.",
            worktrees_count(kept)
        ),
        (removing, 0) => format!("Would remove {}.", worktrees_count(removing)),
        (removing, kept) => format!("Would remove {}, keep {kept}.", worktrees_count(removing)),
    }
}

/// "Plan or thread deleted", "Merged", "Inactive" or "Build output".
fn policy_label(policy: CleanupPolicy) -> &'static str {
    match policy {
        CleanupPolicy::Deleted => "Plan or thread deleted",
        CleanupPolicy::Merged => "Merged",
        CleanupPolicy::Inactive => "Inactive",
        CleanupPolicy::BuildOutput => "Build output",
    }
}

fn is_freeing(entry: &WorktreeCleanupEntry) -> bool {
    matches!(
        entry.action,
        CleanupAction::WouldFree | CleanupAction::Freed
    )
}

/// Whether the entry is about the packages and caches of a worktree kept for its local changes,
/// not a finished run's build output.
fn is_slimming(entry: &WorktreeCleanupEntry) -> bool {
    is_freeing(entry) && entry.policy != CleanupPolicy::BuildOutput
}

/// "1.2 GB of packages and caches in 2 kept worktrees".
fn slimmed_text(entries: &[WorktreeCleanupEntry]) -> String {
    let slimmed = entries.iter().filter(|e| is_slimming(e));
    let bytes = slimmed
        .clone()
        .flat_map(|e| &e.freed)
        .map(|f| f.bytes)
        .sum();
    let count = slimmed.count();
    format!(
        "{} of packages and caches in {count} kept worktree{}",
        format_bytes(bytes),
        if count == 1 { "" } else { "s" }
    )
}

/// One row per decision.
fn cleanup_rows(entries: &[WorktreeCleanupEntry]) -> Vec<WorktreePreviewRowView> {
    entries
        .iter()
        .map(|entry| WorktreePreviewRowView {
            path: entry.path.clone(),
            branch: entry.branch.clone(),
            policy_label: policy_label(entry.policy).to_owned(),
            action_label: action_label(entry).to_owned(),
            tone: action_tone(entry.action),
            reason: entry.reason.clone(),
        })
        .collect()
}

/// "Would remove", "Removed", "Kept" or what was freed.
fn action_label(entry: &WorktreeCleanupEntry) -> &'static str {
    match entry.action {
        CleanupAction::WouldFree if is_slimming(entry) => "Would free packages and caches",
        CleanupAction::Freed if is_slimming(entry) => "Packages and caches freed",
        CleanupAction::WouldRemove => "Would remove",
        CleanupAction::Removed => "Removed",
        CleanupAction::Refused => "Kept",
        CleanupAction::WouldFree => "Would free build output",
        CleanupAction::Freed => "Build output freed",
    }
}

fn action_tone(action: CleanupAction) -> Tone {
    match action {
        CleanupAction::WouldRemove | CleanupAction::WouldFree => Tone::Warning,
        CleanupAction::Removed | CleanupAction::Freed => Tone::Neutral,
        CleanupAction::Refused => Tone::Success,
    }
}

/// "1 worktree", "2 worktrees".
fn worktrees_count(n: usize) -> String {
    format!("{n} worktree{}", if n == 1 { "" } else { "s" })
}

/// What a cleanup pass did, in a sentence.
fn clean_now_summary(entries: &[WorktreeCleanupEntry]) -> String {
    let count = |action| entries.iter().filter(|e| e.action == action).count();
    let (removed, would, kept) = (
        count(CleanupAction::Removed),
        count(CleanupAction::WouldRemove),
        count(CleanupAction::Refused),
    );
    let mut parts = Vec::new();
    if removed > 0 {
        parts.push(format!("Removed {}", worktrees_count(removed)));
    }
    if would > 0 {
        let lead = if removed > 0 {
            "would remove"
        } else {
            "Dry run: would remove"
        };
        parts.push(format!("{lead} {}", worktrees_count(would)));
    }
    let built = |action| {
        entries
            .iter()
            .filter(|e| e.action == action && !is_slimming(e))
            .count()
    };
    let freed = built(CleanupAction::Freed);
    let would_free = built(CleanupAction::WouldFree);
    if freed > 0 {
        let lead = if parts.is_empty() { "Freed" } else { "freed" };
        parts.push(format!(
            "{lead} the build output of {}",
            worktrees_count(freed)
        ));
    }
    if would_free > 0 {
        parts.push(format!(
            "would free the build output of {}",
            worktrees_count(would_free)
        ));
    }
    if kept > 0 {
        let lead = if parts.is_empty() {
            "Removed nothing, kept"
        } else {
            "kept"
        };
        parts.push(format!("{lead} {kept}"));
    }
    if entries.iter().any(is_slimming) {
        // One pass over several repositories can do both: dry run is each one's own.
        let slimmed = |action| {
            let of: Vec<_> = entries
                .iter()
                .filter(|e| e.action == action && is_slimming(e))
                .cloned()
                .collect();
            (!of.is_empty()).then(|| slimmed_text(&of))
        };
        if let Some(text) = slimmed(CleanupAction::Freed) {
            parts.push(format!("freed {text}"));
        }
        if let Some(text) = slimmed(CleanupAction::WouldFree) {
            parts.push(format!("would free {text}"));
        }
    }
    if parts.is_empty() {
        "Nothing to clean up.".to_owned()
    } else {
        format!("{}.", parts.join(", "))
    }
}

/// A submodules mode as the picker names it.
pub(crate) const fn submodules_label(mode: Submodules) -> &'static str {
    match mode {
        Submodules::None => "None",
        Submodules::Top => "Top level only",
        Submodules::Recursive => "Recursive",
    }
}

/// A branch naming mode as the picker names it.
pub(crate) const fn branch_naming_label(mode: BranchNaming) -> &'static str {
    match mode {
        BranchNaming::Generated => "Generated from the first message",
        BranchNaming::Semantic => "Semantic (feat/, fix/, …)",
        BranchNaming::Custom => "Custom instructions",
        BranchNaming::StaticPrefix => "Static prefix",
    }
}

fn option(id: &str, label: &str) -> WorktreeChoiceOptionView {
    WorktreeChoiceOptionView {
        id: id.to_owned(),
        label: label.to_owned(),
    }
}

/// The built-in defaults standing in until a scope's values arrive.
fn default_state(scope: SettingsScope) -> WorktreeSettingsState {
    let defaults = ot_client::domain::WorktreeSettings::default();
    WorktreeSettingsState::new(
        scope,
        WorktreeOverrides::default(),
        ot_client::domain::resolve_worktree_settings(
            WorktreeLayers {
                repository: None,
                project: None,
                global: &WorktreeOverrides::default(),
                file: ot_client::domain::ProjectWorktreeDefaults::default(),
            },
            &defaults,
        ),
        defaults,
    )
}

/// Where a new thread starts, as a choice names it.
pub(crate) const fn thread_mode_label(mode: ThreadMode) -> &'static str {
    match mode {
        ThreadMode::Checkout => "The repository's checkout",
        ThreadMode::Worktree => "A new worktree",
    }
}

fn source_kind(source: SettingSource, scope: SettingsScope) -> WorktreeSourceKind {
    match (source, scope) {
        (SettingSource::Default, _) => WorktreeSourceKind::Default,
        (SettingSource::ProjectFile, _) => WorktreeSourceKind::ProjectFile,
        (SettingSource::Global, SettingsScope::Global)
        | (SettingSource::Project, SettingsScope::Project(_))
        | (SettingSource::Repository, _) => WorktreeSourceKind::Own,
        (SettingSource::Global | SettingSource::Project, _) => WorktreeSourceKind::Inherited,
    }
}

const fn source_of(sources: &WorktreeSettingSources, field: WorktreeField) -> SettingSource {
    match field {
        WorktreeField::Location => sources.location,
        WorktreeField::StartFromRemote => sources.start_from_remote,
        WorktreeField::Submodules => sources.submodules,
        WorktreeField::SparsePatternsPath => sources.sparse_patterns_path,
        WorktreeField::FastClone => sources.fast_clone,
        WorktreeField::PrepareWhileTyping => sources.prepare_while_typing,
        WorktreeField::BranchNaming => sources.branch_naming,
        WorktreeField::BranchPrefix => sources.branch_prefix,
        WorktreeField::BranchInstructions => sources.branch_instructions,
        WorktreeField::DeleteWithDeleted => sources.delete_with_deleted,
        WorktreeField::DeleteMerged => sources.delete_merged,
        WorktreeField::InactiveDays => sources.inactive_days,
        WorktreeField::DeleteMergedBranches => sources.delete_merged_branches,
        WorktreeField::DryRun => sources.dry_run,
        // Not a worktree setting: its view is built by hand, never through `info`.
        WorktreeField::RepositoriesLocation
        | WorktreeField::ThreadMode
        | WorktreeField::BrowserLocation => SettingSource::Default,
    }
}

fn is_stored(stored: &WorktreeOverrides, field: WorktreeField) -> bool {
    field
        .setting()
        .is_some_and(|field| field.stored(stored).is_some())
}

/// The patch that clears one field.
fn clearing(field: WorktreeField) -> WorktreeSettingsPatch {
    field
        .setting()
        .map(WorktreeSettingField::clearing)
        .unwrap_or_default()
}

/// The Issues screen's repository picker: All repositories, then each project's repositories (one that is in several
/// projects is listed under each), then the repositories in no project. Archived repositories
/// are hidden, except the one on show.
pub(crate) fn scope_picker(
    catalog: &Catalog,
    scope: SettingsScope,
) -> (Vec<WorktreeScopeGroupView>, String) {
    let shown = match scope {
        SettingsScope::Global | SettingsScope::Project(_) => None,
        SettingsScope::Repository(id) => Some(id),
    };
    let visible = |id: RepositoryId| {
        catalog
            .repository(id)
            .filter(|r| r.archived_at.is_none() || Some(r.id) == shown)
    };
    let option_of = |group: usize, id: RepositoryId, name: &str| WorktreeScopeOptionView {
        key: format!("{group}:{id}"),
        repository_id: Some(id.to_string()),
        label: name.to_owned(),
        detail: None,
        selected: Some(id) == shown,
    };
    let mut groups = vec![WorktreeScopeGroupView {
        heading: None,
        options: vec![WorktreeScopeOptionView {
            key: "all".to_owned(),
            repository_id: None,
            label: "All repositories".to_owned(),
            detail: None,
            selected: shown.is_none(),
        }],
    }];
    let mut in_a_project = BTreeSet::new();
    for summary in catalog.projects() {
        in_a_project.extend(summary.repository_ids.iter().copied());
        let index = groups.len();
        let options: Vec<_> = catalog
            .project_repositories(summary.project.id)
            .into_iter()
            .filter_map(|r| visible(r.id).map(|r| option_of(index, r.id, &r.name)))
            .collect();
        if !options.is_empty() {
            groups.push(WorktreeScopeGroupView {
                heading: Some(summary.project.name.clone()),
                options,
            });
        }
    }
    let index = groups.len();
    let others: Vec<_> = catalog
        .repositories()
        .iter()
        .filter(|r| !in_a_project.contains(&r.id))
        .filter_map(|r| visible(r.id).map(|r| option_of(index, r.id, &r.name)))
        .collect();
    if !others.is_empty() {
        groups.push(WorktreeScopeGroupView {
            heading: Some("Other repositories".to_owned()),
            options: others,
        });
    }
    let selected = shown
        .and_then(|id| catalog.repository(id))
        .map_or_else(|| "All repositories".to_owned(), |r| r.name.clone());
    (groups, selected)
}

#[cfg(test)]
mod tests {
    use ot_client::ProjectSummary;
    use ot_client::domain::{
        ProjectId, ProjectThreadMode, Repository, RepositoryThreadMode, UnixMillis,
    };
    use ot_client::{CleanupAction, CleanupPolicy};

    use super::*;
    use crate::memory::MemoryDaemon;

    const GLOBAL: SettingsScope = SettingsScope::Global;

    /// A model wired to an in-memory daemon: `run` performs the settings effects against it, as
    /// the driver would, and feeds the answers back.
    struct Rig {
        daemon: MemoryDaemon,
        model: WorktreesSettings,
        /// Effects the model asked for, in order, `Persist` left out.
        asked: Vec<Effect>,
        apex: RepositoryId,
        ot: RepositoryId,
        loose: RepositoryId,
        archived: RepositoryId,
    }

    fn repository(id: RepositoryId, name: &str, archived: bool) -> Repository {
        Repository {
            id,
            name: name.to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: archived.then_some(UnixMillis(2)),
        }
    }

    fn summary(name: &str, repositories: &[RepositoryId]) -> ProjectSummary {
        ProjectSummary {
            project: ot_client::domain::Project {
                id: ProjectId::new_v7(),
                name: name.to_owned(),
                description: None,
                abbreviation: None,
                color: ot_client::domain::project_color_for(name),
                avatar_version: None,
                title_style: None,
                commit_instructions: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
                pinned_at: None,
                archived_at: None,
            },
            repository_ids: repositories.to_vec(),
            plan_count: 0,
            activity: ot_client::PlanActivity::default(),
        }
    }

    impl Rig {
        /// Online and opened, with four repositories: `apex` in two projects, `ot` in one,
        /// `loose` in none and `old` archived (in one).
        fn new() -> Self {
            let daemon = MemoryDaemon::empty();
            let apex = daemon.add_repository("apex", None);
            let ot = daemon.add_repository("ot", None);
            let loose = daemon.add_repository("loose", None);
            let archived = daemon.add_repository("old", None);
            let mut catalog = Catalog::default();
            catalog.update(crate::catalog::Event::Loaded {
                projects: vec![
                    summary("Platform", &[apex, ot]),
                    summary("Apps", &[apex, archived]),
                ],
                repositories: vec![
                    repository(apex, "apex", false),
                    repository(ot, "ot", false),
                    repository(loose, "loose", false),
                    repository(archived, "old", true),
                ],
            });
            let mut model = WorktreesSettings::new();
            model.set_online(true);
            model.set_catalog(&catalog);
            let mut rig = Self {
                daemon,
                model,
                asked: Vec::new(),
                apex,
                ot,
                loose,
                archived,
            };
            rig.event(Event::Opened);
            rig
        }

        fn event(&mut self, event: Event) {
            let effects = self.model.update(event);
            self.run(effects);
        }

        fn input(&mut self, input: WorktreeInput) {
            self.event(Event::Input(input));
        }

        fn load_thread_modes(&mut self) {
            let modes = self.daemon.thread_mode_defaults_now();
            self.model.update(Event::ThreadModesLoaded(modes));
        }

        /// Perform effects like the driver does, until nothing more is asked.
        fn run(&mut self, effects: Vec<Effect>) {
            let mut queue = std::collections::VecDeque::from(effects);
            while let Some(effect) = queue.pop_front() {
                if effect == Effect::Persist || matches!(effect, Effect::Toast(_)) {
                    continue;
                }
                self.asked.push(effect.clone());
                let event = match effect {
                    Effect::LoadWorktreeSettings { scope } => {
                        match self.daemon.worktree_settings_now(scope) {
                            Ok(state) => Event::Loaded { state },
                            Err(failure) => Event::LoadFailed { scope, failure },
                        }
                    }
                    Effect::SaveWorktreeSettings {
                        scope,
                        patch,
                        field,
                        token,
                    } => match self.daemon.edit_worktree_settings(scope, patch) {
                        Ok(state) => Event::Saved { token, state },
                        Err(failure) => Event::Failed {
                            token,
                            scope,
                            field,
                            failure,
                        },
                    },
                    Effect::SaveRepositoriesLocation { value, token } => {
                        let key = ot_client::domain::SettingKey::RepositoriesLocation;
                        let saved = match value {
                            Some(text) => {
                                self.daemon
                                    .set_setting_now(GLOBAL, key, &serde_json::json!(text))
                            }
                            None => self.daemon.clear_setting_now(GLOBAL, key),
                        };
                        match saved.and_then(|_| self.daemon.worktree_settings_now(GLOBAL)) {
                            Ok(state) => Event::Saved { token, state },
                            Err(failure) => Event::Failed {
                                token,
                                scope: GLOBAL,
                                field: Some(WorktreeField::RepositoriesLocation),
                                failure,
                            },
                        }
                    }
                    Effect::SaveDefaultThreadMode { scope, mode, token } => {
                        let key = ot_client::domain::SettingKey::ChatDefaultThreadMode;
                        match mode {
                            Some(mode) => {
                                let value = serde_json::json!(mode.as_str());
                                self.daemon.set_setting_now(scope, key, &value)
                            }
                            None => self.daemon.clear_setting_now(scope, key),
                        }
                        .expect("the setting");
                        self.load_thread_modes();
                        Event::Saved {
                            token,
                            state: self.daemon.worktree_settings_now(scope).expect("a state"),
                        }
                    }
                    Effect::ResetWorktreeSettings {
                        scope,
                        thread_mode,
                        token,
                    } => {
                        if thread_mode {
                            let key = ot_client::domain::SettingKey::ChatDefaultThreadMode;
                            self.daemon.clear_setting_now(scope, key).expect("cleared");
                            self.load_thread_modes();
                        }
                        match self.daemon.clear_worktree_settings(scope) {
                            Ok(state) => Event::Saved { token, state },
                            Err(failure) => Event::Failed {
                                token,
                                scope,
                                field: None,
                                failure,
                            },
                        }
                    }
                    Effect::PreviewWorktreeCleanup { scope, token } => Event::PreviewLoaded {
                        token,
                        scope,
                        entries: Vec::new(),
                    },
                    Effect::RunWorktreeCleanup { scope, token } => {
                        match self.daemon.cleanup_now_now(scope) {
                            Ok(entries) => Event::CleanupRan {
                                token,
                                scope,
                                entries,
                            },
                            Err(failure) => Event::CleanupFailed { token, failure },
                        }
                    }
                    Effect::LoadWorktreeCleanupLog {
                        scope,
                        token,
                        after,
                    } => {
                        let append = after.is_some();
                        match self.daemon.cleanup_log_now(scope, after, Some(2)) {
                            Ok(page) => Event::CleanupLogLoaded {
                                token,
                                scope,
                                page,
                                append,
                            },
                            Err(failure) => Event::CleanupLogFailed { token, failure },
                        }
                    }
                    Effect::LoadWorktreeCommands { repository_id } => {
                        match self.daemon.worktree_commands_now(repository_id) {
                            Ok(commands) => Event::CommandsLoaded { commands },
                            Err(failure) => Event::CommandsFailed {
                                repository_id,
                                failure,
                            },
                        }
                    }
                    Effect::ApproveWorktreeCommand {
                        repository_id,
                        kind,
                        hash,
                    } => Event::CommandWritten {
                        repository_id,
                        kind,
                        approve: true,
                        outcome: self.daemon.worktree_approve_now(repository_id, kind, &hash),
                    },
                    Effect::RevokeWorktreeCommand {
                        repository_id,
                        kind,
                    } => Event::CommandWritten {
                        repository_id,
                        kind,
                        approve: false,
                        outcome: self.daemon.worktree_revoke_now(repository_id, kind),
                    },
                    other => panic!("unexpected effect {other:?}"),
                };
                queue.extend(self.model.update(event));
            }
        }

        /// The effects asked for since the last call.
        fn take_asked(&mut self) -> Vec<Effect> {
            std::mem::take(&mut self.asked)
        }

        /// The settings reads asked for since the last call, without the cleanup log's.
        fn settings_loads(&mut self) -> Vec<Effect> {
            self.take_asked()
                .into_iter()
                .filter(|effect| matches!(effect, Effect::LoadWorktreeSettings { .. }))
                .collect()
        }

        fn saves(&mut self) -> Vec<WorktreeSettingsPatch> {
            self.take_asked()
                .into_iter()
                .filter_map(|effect| match effect {
                    Effect::SaveWorktreeSettings { patch, .. } => Some(patch),
                    _ => None,
                })
                .collect()
        }

        fn view(&self) -> WorktreeSettingsView {
            self.model.view()
        }

        fn show(&mut self, repository: RepositoryId) {
            self.input(WorktreeInput::ScopeChanged {
                repository_id: Some(repository.to_string()),
            });
        }
    }

    fn patch(f: impl FnOnce(&mut WorktreeSettingsPatch)) -> WorktreeSettingsPatch {
        let mut patch = WorktreeSettingsPatch::default();
        f(&mut patch);
        patch
    }

    #[test]
    fn opening_reads_the_shown_scope_and_the_view_shows_the_defaults() {
        let mut rig = Rig::new();
        assert_eq!(
            rig.settings_loads(),
            [Effect::LoadWorktreeSettings { scope: GLOBAL }]
        );
        let view = rig.view();
        assert!(view.loaded && view.can_change && !view.stale && view.disabled_reason.is_none());
        assert_eq!(view.scope_selected_label, "All repositories");
        assert_eq!(view.location.value, "");
        assert_eq!(view.location.placeholder, "~/.openthrottle/worktrees");
        assert!(view.start_from_remote.on);
        assert_eq!(view.submodules.selected, "none");
        assert_eq!(view.branch_naming.selected, "generated");
        assert_eq!(view.branch_prefix.value, "ot/");
        assert!(!view.delete_with_deleted.on && !view.delete_merged.on && !view.dry_run.on);
        assert!(!view.inactive.on);
        assert_eq!(view.inactive.days, 30);
        assert_eq!(view.inactive.off_label, "Off");
        assert_eq!(view.location.info.source, WorktreeSourceKind::Default);
        assert_eq!(view.location.info.source_label, "");
        assert!(!view.location.info.can_reset && !view.can_reset_scope);
        assert!(!view.creation_advanced.expanded && !view.cleanup_advanced.expanded);
    }

    #[test]
    fn the_repositories_location_is_global_only_with_the_same_reset_behaviour() {
        let mut rig = Rig::new();
        let shown = rig.view().repositories_location;
        let Some(shown) = shown else {
            panic!("shown at all repositories");
        };
        assert_eq!(shown.info.label, "Repositories location");
        assert!(shown.info.description.contains("new clones and projects"));
        assert_eq!(shown.value, "");
        assert_eq!(shown.placeholder, "~/.openthrottle/repositories");
        assert!(!shown.info.can_reset);

        rig.input(WorktreeInput::RepositoriesLocationCommitted {
            text: " ~/code ".to_owned(),
        });
        let Some(shown) = rig.view().repositories_location else {
            panic!("still shown");
        };
        assert_eq!(shown.value, "~/code");
        assert!(shown.info.can_reset);
        assert_eq!(shown.info.source, WorktreeSourceKind::Own);

        // Said again, it saves nothing.
        rig.take_asked();
        rig.input(WorktreeInput::RepositoriesLocationCommitted {
            text: "~/code".to_owned(),
        });
        assert!(rig.take_asked().is_empty());

        // A bad value is refused with the daemon's reason; the good value stays.
        rig.input(WorktreeInput::RepositoriesLocationCommitted {
            text: "relative".to_owned(),
        });
        let Some(shown) = rig.view().repositories_location else {
            panic!("still shown");
        };
        assert_eq!(shown.value, "~/code");
        assert_eq!(shown.rejected_value.as_deref(), Some("relative"));
        assert!(shown.info.error.is_some());

        rig.input(WorktreeInput::ResetField {
            field: WorktreeField::RepositoriesLocation,
        });
        let Some(shown) = rig.view().repositories_location else {
            panic!("still shown");
        };
        assert_eq!(shown.value, "");
        assert!(!shown.info.can_reset);

        // Typing nothing clears too, and a repository scope has no such row.
        rig.input(WorktreeInput::RepositoriesLocationCommitted {
            text: "/srv/r".to_owned(),
        });
        rig.input(WorktreeInput::RepositoriesLocationCommitted {
            text: String::new(),
        });
        assert_eq!(
            rig.view().repositories_location.map(|v| v.value),
            Some(String::new())
        );
        rig.show(rig.apex);
        assert!(rig.view().repositories_location.is_none());
    }

    #[test]
    fn the_copy_is_in_the_view_and_has_no_em_dashes() {
        let rig = Rig::new();
        let view = rig.view();
        assert_eq!(
            (
                view.creation_heading.as_str(),
                view.branches_heading.as_str(),
                view.cleanup_heading.as_str(),
                view.scope_label.as_str()
            ),
            ("Creation", "Branches", "Cleanup", "Settings for")
        );
        assert_eq!(
            view.location.info.description,
            "Folder where new worktrees are created, under <org>/<repo>. Existing worktrees stay where they are. Leave empty to use the default."
        );
        assert_eq!(
            view.submodules
                .options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>(),
            ["None", "Top level only", "Recursive"]
        );
        assert_eq!(
            view.branch_naming
                .options
                .iter()
                .map(|o| (o.id.as_str(), o.label.as_str()))
                .collect::<Vec<_>>(),
            [
                ("generated", "Generated from the first message"),
                ("semantic", "Semantic (feat/, fix/, …)"),
                ("custom", "Custom instructions"),
                ("staticPrefix", "Static prefix"),
            ]
        );
        assert!(
            view.cleanup_note
                .contains("only touches worktrees OpenThrottle created")
        );
        assert_eq!(view.preview.button_label, "Preview cleanup");

        let text = format!("{view:?}");
        assert!(!text.contains('\u{2014}'), "no em dashes in the copy");
    }

    #[test]
    fn every_input_sends_the_patch_for_its_field() {
        let mut rig = Rig::new();
        rig.take_asked();
        let cases: Vec<(WorktreeInput, WorktreeSettingsPatch)> = vec![
            (
                WorktreeInput::LocationCommitted {
                    text: " ~/work ".to_owned(),
                },
                patch(|p| p.location = Patch::Set("~/work".to_owned())),
            ),
            (
                WorktreeInput::StartFromRemoteToggled { on: false },
                patch(|p| p.start_from_remote = Patch::Set(false)),
            ),
            (
                WorktreeInput::SubmodulesChosen {
                    value: "recursive".to_owned(),
                },
                patch(|p| p.submodules = Patch::Set(Submodules::Recursive)),
            ),
            (
                WorktreeInput::FastCloneToggled { on: true },
                patch(|p| p.fast_clone = Patch::Set(true)),
            ),
            (
                WorktreeInput::PrepareWhileTypingToggled { on: true },
                patch(|p| p.prepare_while_typing = Patch::Set(true)),
            ),
            (
                WorktreeInput::BranchNamingChosen {
                    value: "staticPrefix".to_owned(),
                },
                patch(|p| p.branch_naming = Patch::Set(BranchNaming::StaticPrefix)),
            ),
            (
                WorktreeInput::BranchNamingChosen {
                    value: "generated".to_owned(),
                },
                patch(|p| p.branch_naming = Patch::Set(BranchNaming::Generated)),
            ),
            (
                WorktreeInput::BranchInstructionsCommitted {
                    text: " my initials first ".to_owned(),
                },
                patch(|p| {
                    p.branch_instructions = Patch::Set("my initials first".to_owned());
                }),
            ),
            (
                WorktreeInput::BranchPrefixCommitted {
                    text: "wt".to_owned(),
                },
                patch(|p| p.branch_prefix = Patch::Set("wt".to_owned())),
            ),
            (
                WorktreeInput::DeleteWithDeletedToggled { on: true },
                patch(|p| p.delete_with_deleted = Patch::Set(true)),
            ),
            (
                WorktreeInput::DeleteMergedToggled { on: true },
                patch(|p| p.delete_merged = Patch::Set(true)),
            ),
            (
                WorktreeInput::InactiveToggled { on: true },
                patch(|p| p.inactive_days = Patch::Set(InactiveDays::Days(30))),
            ),
            (
                WorktreeInput::InactiveDaysCommitted { days: 14 },
                patch(|p| p.inactive_days = Patch::Set(InactiveDays::Days(14))),
            ),
            (
                WorktreeInput::DeleteMergedBranchesToggled { on: true },
                patch(|p| p.delete_merged_branches = Patch::Set(true)),
            ),
            (
                WorktreeInput::DryRunToggled { on: true },
                patch(|p| p.dry_run = Patch::Set(true)),
            ),
        ];
        for (input, expected) in cases {
            rig.input(input.clone());
            assert_eq!(rig.saves(), [expected], "{input:?}");
        }
        let view = rig.view();
        assert_eq!(view.location.value, "~/work");
        assert!(!view.start_from_remote.on);
        assert_eq!(view.submodules.selected, "recursive");
        assert_eq!(view.branch_prefix.value, "wt/", "the daemon adds the slash");
        assert!(view.delete_with_deleted.on && view.delete_merged.on);
        assert!(view.inactive.on && view.inactive.days == 14);
        assert!(view.delete_merged_branches.on && view.dry_run.on);
        assert!(view.can_reset_scope);
        assert!(!view.busy);
    }

    #[test]
    fn the_instructions_show_only_for_custom_and_the_examples_follow_the_mode() {
        let mut rig = Rig::new();
        let shown = |rig: &Rig| {
            let view = rig.view();
            let names: Vec<_> = view
                .branch_examples
                .iter()
                .map(|e| format!("{}: {}", e.label, e.name))
                .collect();
            (view.branch_instructions.is_some(), names)
        };
        let choose = |rig: &mut Rig, mode: BranchNaming| {
            rig.input(WorktreeInput::BranchNamingChosen {
                value: mode.as_str().to_owned(),
            });
        };
        assert_eq!(
            shown(&rig),
            (
                false,
                vec![
                    "Example thread: chat/fix-flaky-login-01a2bf4f".to_owned(),
                    "Example loop run: ot/fix-flaky-login-01a2bf4f".to_owned(),
                ]
            )
        );
        // Typing the loop's own default asks for it on threads too.
        rig.input(WorktreeInput::BranchPrefixCommitted {
            text: "ot".to_owned(),
        });
        assert_eq!(
            shown(&rig).1,
            ["Example: ot/fix-flaky-login-01a2bf4f"],
            "one prefix for both"
        );
        choose(&mut rig, BranchNaming::StaticPrefix);
        let fixed = [
            "Example thread: ot/01a2bf4f",
            "Example loop run: ot/fix-the-flaky-login-test-01a2bf4f",
        ];
        assert_eq!(shown(&rig).1, fixed);
        choose(&mut rig, BranchNaming::Semantic);
        assert_eq!(shown(&rig).1, ["Example: fix/flaky-login-01a2bf4f"]);
        choose(&mut rig, BranchNaming::Custom);
        let (field, names) = shown(&rig);
        assert!(field);
        assert_eq!(names, fixed, "no instructions yet");
        rig.input(WorktreeInput::BranchInstructionsCommitted {
            text: "initials first".to_owned(),
        });
        assert_eq!(shown(&rig).1, ["Example: ms/login/fix-redirect"]);
        rig.input(WorktreeInput::BranchInstructionsCommitted {
            text: "x".repeat(501),
        });
        let view = rig.view().branch_instructions.expect("shown");
        assert!(view.info.error.is_some());
        assert_eq!(view.value, "initials first");
        rig.input(WorktreeInput::BranchInstructionsCommitted {
            text: String::new(),
        });
        assert_eq!(shown(&rig).1, fixed, "blank clears them");
    }

    #[test]
    fn text_saves_on_commit_only_and_a_commit_that_changes_nothing_saves_nothing() {
        let mut rig = Rig::new();
        rig.take_asked();
        // The model has no per-keystroke event: nothing but a commit reaches the daemon.
        assert_eq!(rig.daemon.worktree_writes(), 0);
        rig.input(WorktreeInput::LocationCommitted {
            text: String::new(),
        });
        rig.input(WorktreeInput::BranchPrefixCommitted {
            text: "ot/".to_owned(),
        });
        assert!(
            rig.saves().is_empty(),
            "the shown default, left as it is, is no change"
        );
        assert_eq!(rig.daemon.worktree_writes(), 0);

        rig.input(WorktreeInput::LocationCommitted {
            text: "/srv/trees".to_owned(),
        });
        rig.input(WorktreeInput::LocationCommitted {
            text: "/srv/trees".to_owned(),
        });
        assert_eq!(rig.saves().len(), 1, "the same text twice saves once");
        assert_eq!(rig.daemon.worktree_writes(), 1);
    }

    #[test]
    fn a_blank_pattern_file_is_the_default_globally_and_a_full_checkout_for_a_repository() {
        let mut rig = Rig::new();
        let commit = |text: &str| WorktreeInput::SparsePatternsPathCommitted {
            text: text.to_owned(),
        };
        rig.take_asked();
        rig.input(commit(""));
        assert!(rig.saves().is_empty());
        rig.input(commit(".sparse"));
        rig.show(rig.apex);
        assert_eq!(rig.view().sparse_patterns_path.value, ".sparse");
        rig.take_asked();
        rig.input(commit(""));
        let off = patch(|p| p.sparse_patterns_path = Patch::Set(String::new()));
        assert_eq!(rig.saves(), [off]);
        let view = rig.view().sparse_patterns_path;
        assert_eq!(
            (view.value.as_str(), view.info.source),
            ("", WorktreeSourceKind::Own)
        );
        rig.input(commit("../out"));
        assert!(rig.view().sparse_patterns_path.info.error.is_some());

        rig.input(WorktreeInput::ScopeChanged {
            repository_id: None,
        });
        rig.take_asked();
        rig.input(commit(""));
        let clear = patch(|p| p.sparse_patterns_path = Patch::Clear);
        assert_eq!(rig.saves(), [clear]);
    }

    #[test]
    fn an_empty_location_clears_it_at_all_repositories_and_inherits_at_a_repository() {
        let mut rig = Rig::new();
        rig.input(WorktreeInput::LocationCommitted {
            text: "/srv/all".to_owned(),
        });
        rig.input(WorktreeInput::LocationCommitted {
            text: String::new(),
        });
        assert_eq!(rig.view().location.info.source, WorktreeSourceKind::Default);
        assert_eq!(
            rig.daemon
                .worktree_settings_now(GLOBAL)
                .map(|s| s.stored.location),
            Ok(None)
        );

        rig.input(WorktreeInput::LocationCommitted {
            text: "/srv/all".to_owned(),
        });
        rig.show(rig.apex);
        rig.input(WorktreeInput::LocationCommitted {
            text: "/srv/apex".to_owned(),
        });
        rig.take_asked();
        rig.input(WorktreeInput::LocationCommitted {
            text: String::new(),
        });
        assert_eq!(rig.saves(), [patch(|p| p.location = Patch::Clear)]);
        let view = rig.view();
        assert_eq!(view.location.value, "");
        assert_eq!(view.location.info.source, WorktreeSourceKind::Inherited);
        assert_eq!(
            view.location.placeholder, "/srv/all",
            "the empty box says what it inherits"
        );
    }

    #[test]
    fn the_inactive_switch_remembers_its_days_and_a_repository_can_say_off() {
        let mut rig = Rig::new();
        rig.input(WorktreeInput::InactiveDaysCommitted { days: 10 });
        assert!(rig.view().inactive.on);
        rig.input(WorktreeInput::InactiveToggled { on: false });
        assert_eq!(
            rig.daemon
                .worktree_settings_now(GLOBAL)
                .map(|s| s.stored.inactive_days),
            Ok(None),
            "off at all repositories is the default again"
        );
        let view = rig.view();
        assert!(!view.inactive.on);
        assert_eq!(
            view.inactive.days, 10,
            "the switch remembers the last count"
        );
        rig.take_asked();
        rig.input(WorktreeInput::InactiveToggled { on: true });
        assert_eq!(
            rig.saves(),
            [patch(
                |p| p.inactive_days = Patch::Set(InactiveDays::Days(10))
            )]
        );

        rig.show(rig.ot);
        assert!(rig.view().inactive.on, "inherited");
        rig.take_asked();
        rig.input(WorktreeInput::InactiveToggled { on: false });
        assert_eq!(
            rig.saves(),
            [patch(|p| p.inactive_days = Patch::Set(InactiveDays::Off))],
            "a repository overrides with an explicit off"
        );
        let view = rig.view();
        assert!(!view.inactive.on);
        assert_eq!(view.inactive.info.source, WorktreeSourceKind::Own);
        assert!(view.inactive.info.can_reset);

        rig.input(WorktreeInput::ResetField {
            field: WorktreeField::InactiveDays,
        });
        let view = rig.view();
        assert!(view.inactive.on && view.inactive.days == 10);
        assert_eq!(view.inactive.info.source, WorktreeSourceKind::Inherited);
    }

    #[test]
    fn the_issues_picker_groups_repositories_under_their_projects() {
        let rig = Rig::new();
        let (groups, _) = scope_picker(&rig.model.catalog, GLOBAL);
        let listing: Vec<(Option<&str>, Vec<&str>)> = groups
            .iter()
            .map(|group| {
                (
                    group.heading.as_deref(),
                    group.options.iter().map(|o| o.label.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            listing,
            [
                (None, vec!["All repositories"]),
                (Some("Apps"), vec!["apex"]),
                (Some("Platform"), vec!["apex", "ot"]),
                (Some("Other repositories"), vec!["loose"]),
            ],
            "apex is under both projects, the archived repository is hidden, and a repository in no \
             project goes under Other repositories"
        );
        let first = &groups[0].options[0];
        assert_eq!((first.repository_id.clone(), first.selected), (None, true));
        let keys: BTreeSet<&str> = groups
            .iter()
            .flat_map(|g| g.options.iter().map(|o| o.key.as_str()))
            .collect();
        assert_eq!(keys.len(), 5, "the two apex rows have different keys");
    }

    #[test]
    fn choosing_a_repository_in_two_projects_lists_it_once() {
        let mut rig = Rig::new();
        rig.take_asked();
        let apex = rig.apex;
        rig.show(apex);
        assert_eq!(
            rig.settings_loads(),
            [Effect::LoadWorktreeSettings {
                scope: SettingsScope::Repository(apex)
            }]
        );
        let view = rig.view();
        assert_eq!(view.scope_selected_label, "apex");
        assert_eq!(view.scope_repository_id, Some(apex.to_string()));
        let selected: Vec<_> = view
            .scope_groups
            .iter()
            .flat_map(|g| &g.options)
            .filter(|o| o.selected)
            .collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].detail.as_deref(), Some("Apps"), "it follows");

        // The same repository again is not a change; an unknown or malformed id is ignored.
        rig.show(apex);
        rig.input(WorktreeInput::ScopeChanged {
            repository_id: Some("nonsense".to_owned()),
        });
        rig.input(WorktreeInput::ScopeChanged {
            repository_id: Some(RepositoryId::new_v7().to_string()),
        });
        assert!(rig.take_asked().is_empty());

        rig.input(WorktreeInput::ScopeChanged {
            repository_id: None,
        });
        assert_eq!(rig.view().scope_selected_label, "All repositories");
    }

    #[test]
    fn where_new_threads_start_comes_from_the_file_until_a_setting_says_otherwise() {
        let mut rig = Rig::new();
        let apex = rig.apex;
        rig.daemon.set_project_config(
            apex,
            ot_client::domain::ProjectConfig {
                default_thread_mode: Some(ThreadMode::Worktree),
                worktree: ot_client::domain::ProjectWorktreeDefaults {
                    start_from_remote: None,
                    submodules: Some(Submodules::Top),
                },
                ..Default::default()
            },
        );
        rig.load_thread_modes();
        let row = |rig: &Rig| {
            let row = rig.view().thread_mode;
            (row.selected, row.info.source, row.info.can_reset)
        };
        let choose = |value: &str| WorktreeInput::ThreadModeChosen {
            value: value.to_owned(),
        };
        let reset = WorktreeInput::ResetField {
            field: WorktreeField::ThreadMode,
        };
        assert_eq!(
            row(&rig),
            ("checkout".to_owned(), WorktreeSourceKind::Default, false)
        );
        rig.show(apex);
        let from_file = (
            "worktree".to_owned(),
            WorktreeSourceKind::ProjectFile,
            false,
        );
        assert_eq!(row(&rig), from_file);
        let submodules = rig.view().submodules;
        assert_eq!(submodules.selected, "top");
        assert_eq!(
            submodules.info.source_label,
            "From .openthrottle/project.json"
        );

        rig.input(choose("checkout"));
        assert_eq!(
            row(&rig),
            ("checkout".to_owned(), WorktreeSourceKind::Own, true)
        );
        assert!(rig.view().scope_can_reset);
        rig.input(reset);
        assert_eq!(row(&rig), from_file);

        // The global setting wins over the file, and "Reset to defaults" clears a repository's.
        rig.input(choose("worktree"));
        rig.input(WorktreeInput::ScopeChanged {
            repository_id: None,
        });
        rig.input(choose("checkout"));
        rig.show(apex);
        assert_eq!(row(&rig).0, "worktree");
        rig.input(WorktreeInput::ResetScope);
        let inherited = ("checkout".to_owned(), WorktreeSourceKind::Inherited, false);
        assert_eq!(row(&rig), inherited);

        // A project's setting shows as its own there, and names it where it is inherited.
        let project = rig.model.catalog.project_followed_by(apex).expect("one").id;
        let scope = SettingsScope::Project(project);
        let mode = ThreadMode::Worktree;
        let mut modes = ThreadModeDefaults {
            global: Some(ThreadMode::Checkout),
            ..ThreadModeDefaults::default()
        };
        rig.model.show_scope(scope);
        rig.model.update(Event::Loaded {
            state: default_state(scope),
        });
        rig.model.update(Event::ThreadModesLoaded(modes.clone()));
        assert_eq!(row(&rig), inherited);
        modes.projects = vec![ProjectThreadMode {
            project_id: project,
            mode,
        }];
        modes.repositories = vec![RepositoryThreadMode {
            repository_id: apex,
            mode,
            from_project: true,
        }];
        rig.model.update(Event::ThreadModesLoaded(modes.clone()));
        let own = ("worktree".to_owned(), WorktreeSourceKind::Own, true);
        assert_eq!(row(&rig), own);
        rig.show(apex);
        rig.model.update(Event::ThreadModesLoaded(modes));
        let info = rig.view().thread_mode;
        assert_eq!(info.selected, "worktree");
        assert_eq!(info.info.source_label, "From project Apps");
    }

    #[test]
    fn a_repository_overrides_or_inherits_each_field_and_says_where_it_comes_from() {
        let mut rig = Rig::new();
        rig.input(WorktreeInput::DeleteMergedToggled { on: true });
        rig.input(WorktreeInput::DryRunToggled { on: true });
        rig.show(rig.ot);
        let view = rig.view();
        assert!(view.delete_merged.on && view.dry_run.on);
        for info in [&view.delete_merged.info, &view.dry_run.info] {
            assert_eq!(info.source, WorktreeSourceKind::Inherited);
            assert_eq!(info.source_label, "From All repositories");
            assert!(!info.can_reset, "nothing stored here to reset");
        }
        assert_eq!(view.start_from_remote.info.source_label, "Default");
        assert!(!view.can_reset_scope);

        // Override one field here; the others keep inheriting.
        rig.input(WorktreeInput::DeleteMergedToggled { on: false });
        let view = rig.view();
        assert!(!view.delete_merged.on);
        assert_eq!(
            view.delete_merged.info.source_label,
            "Set for this repository"
        );
        assert!(view.delete_merged.info.can_reset && view.can_reset_scope);
        assert_eq!(view.dry_run.info.source, WorktreeSourceKind::Inherited);
        // All repositories is untouched by it.
        rig.input(WorktreeInput::ScopeChanged {
            repository_id: None,
        });
        let view = rig.view();
        assert!(view.delete_merged.on);
        assert_eq!(
            view.delete_merged.info.source_label,
            "Changed from the default"
        );
        assert!(view.delete_merged.info.can_reset);
    }

    #[test]
    fn resetting_a_field_and_a_scope_inherit_again() {
        let mut rig = Rig::new();
        rig.input(WorktreeInput::StartFromRemoteToggled { on: false });
        rig.show(rig.loose);
        rig.input(WorktreeInput::StartFromRemoteToggled { on: true });
        rig.input(WorktreeInput::SubmodulesChosen {
            value: "top".to_owned(),
        });
        rig.input(WorktreeInput::DryRunToggled { on: true });
        rig.take_asked();
        let view = rig.view();
        assert!(view.scope_can_reset, "the scope bar resets a repository");
        assert!(view.scope_status.starts_with("Its own settings"));

        // A field with nothing stored has nothing to reset.
        rig.input(WorktreeInput::ResetField {
            field: WorktreeField::Location,
        });
        assert!(rig.take_asked().is_empty());

        rig.input(WorktreeInput::ResetField {
            field: WorktreeField::StartFromRemote,
        });
        assert_eq!(rig.saves(), [patch(|p| p.start_from_remote = Patch::Clear)]);
        let view = rig.view();
        assert!(
            !view.start_from_remote.on,
            "back to what All repositories says"
        );
        assert_eq!(
            view.start_from_remote.info.source,
            WorktreeSourceKind::Inherited
        );
        assert_eq!(view.submodules.selected, "top");

        rig.input(WorktreeInput::ResetScope);
        assert!(matches!(
            rig.take_asked().as_slice(),
            [Effect::ResetWorktreeSettings { .. }]
        ));
        let view = rig.view();
        assert_eq!(view.submodules.selected, "none");
        assert!(!view.dry_run.on && !view.can_reset_scope && !view.scope_can_reset);
        assert!(view.scope_status.starts_with("Same as All repositories"));
        assert!(
            rig.daemon
                .worktree_settings_now(GLOBAL)
                .is_ok_and(|s| !s.effective.start_from_remote),
            "resetting a repository leaves All repositories alone"
        );

        // Resetting All repositories goes back to the built-in defaults.
        rig.input(WorktreeInput::ScopeChanged {
            repository_id: None,
        });
        rig.input(WorktreeInput::ResetScope);
        let view = rig.view();
        assert!(view.start_from_remote.on);
        assert_eq!(
            view.start_from_remote.info.source,
            WorktreeSourceKind::Default
        );
        rig.take_asked();
        rig.input(WorktreeInput::ResetScope);
        assert!(
            rig.take_asked().is_empty(),
            "nothing stored, nothing to reset"
        );
    }

    #[test]
    fn a_refused_value_shows_its_error_and_keeps_the_last_good_one() {
        let mut rig = Rig::new();
        rig.input(WorktreeInput::LocationCommitted {
            text: "/good".to_owned(),
        });
        rig.input(WorktreeInput::LocationCommitted {
            text: "relative/path".to_owned(),
        });
        let view = rig.view();
        assert_eq!(view.location.value, "/good", "the last good value stays");
        assert_eq!(
            view.location.rejected_value.as_deref(),
            Some("relative/path")
        );
        let error = view.location.info.error.as_deref().unwrap_or_default();
        assert!(error.contains("absolute"), "{error}");
        assert!(
            view.error.is_none(),
            "it belongs to the field, not the section"
        );
        assert!(!view.busy);
        assert!(view.location.info.enabled, "the box stays usable");

        // A different field is unaffected.
        assert!(view.branch_prefix.info.error.is_none());
        rig.input(WorktreeInput::BranchPrefixCommitted {
            text: "bad prefix".to_owned(),
        });
        let view = rig.view();
        assert!(view.branch_prefix.info.error.is_some());
        assert_eq!(view.branch_prefix.value, "ot/");

        // A corrected value clears the error.
        rig.input(WorktreeInput::LocationCommitted {
            text: "~/better".to_owned(),
        });
        let view = rig.view();
        assert!(view.location.info.error.is_none() && view.location.rejected_value.is_none());
        assert_eq!(view.location.value, "~/better");
        assert!(view.branch_prefix.info.error.is_some());
    }

    #[test]
    fn zero_days_is_refused_inside_the_closed_advanced_group_which_then_opens() {
        let mut rig = Rig::new();
        rig.input(WorktreeInput::InactiveDaysCommitted { days: 0 });
        let view = rig.view();
        assert!(view.inactive.info.error.is_some());
        assert!(!view.inactive.on);

        // Errors in an Advanced field open its group so they are not hidden.
        let mut model = WorktreesSettings::new();
        model.set_online(true);
        model.update(Event::Loaded {
            state: rig
                .daemon
                .worktree_settings_now(GLOBAL)
                .unwrap_or_else(|_| {
                    panic!("global settings always exist");
                }),
        });
        model.update(Event::Failed {
            token: 1,
            scope: GLOBAL,
            field: Some(WorktreeField::DryRun),
            failure: ClientFailure::new(FailureKind::Invalid, "no"),
        });
        assert!(model.view().cleanup_advanced.expanded);
        assert!(model.view().dry_run.info.error.is_some());
    }

    #[test]
    fn advanced_groups_open_and_close_independently() {
        let mut rig = Rig::new();
        rig.input(WorktreeInput::ToggleAdvanced {
            group: WorktreeGroup::Cleanup,
        });
        let view = rig.view();
        assert!(view.cleanup_advanced.expanded && !view.creation_advanced.expanded);
        rig.input(WorktreeInput::ToggleAdvanced {
            group: WorktreeGroup::Creation,
        });
        rig.input(WorktreeInput::ToggleAdvanced {
            group: WorktreeGroup::Cleanup,
        });
        let view = rig.view();
        assert!(!view.cleanup_advanced.expanded && view.creation_advanced.expanded);
        assert_eq!(view.creation_advanced.title, "Advanced");
        assert!(rig.saves().is_empty(), "no saves");
    }

    #[test]
    fn a_change_event_for_the_shown_scope_refreshes_it() {
        let mut rig = Rig::new();
        rig.take_asked();
        // Another client changes All repositories.
        assert!(
            rig.daemon
                .edit_worktree_settings(GLOBAL, patch(|p| p.delete_merged = Patch::Set(true)))
                .is_ok()
        );
        assert!(!rig.view().delete_merged.on, "not known until told");
        rig.event(Event::Changed(GLOBAL));
        assert_eq!(
            rig.take_asked(),
            [Effect::LoadWorktreeSettings { scope: GLOBAL }]
        );
        assert!(rig.view().delete_merged.on);
    }

    #[test]
    fn a_global_change_refreshes_a_shown_repository_because_it_inherits() {
        let mut rig = Rig::new();
        rig.show(rig.apex);
        rig.take_asked();
        assert!(
            rig.daemon
                .edit_worktree_settings(GLOBAL, patch(|p| p.dry_run = Patch::Set(true)))
                .is_ok()
        );
        rig.event(Event::Changed(GLOBAL));
        assert_eq!(
            rig.take_asked(),
            [
                Effect::LoadWorktreeSettings {
                    scope: SettingsScope::Repository(rig.apex)
                },
                Effect::LoadWorktreeCommands {
                    repository_id: rig.apex
                }
            ]
        );
        let view = rig.view();
        assert!(view.dry_run.on);
        assert_eq!(view.dry_run.info.source, WorktreeSourceKind::Inherited);
    }

    #[test]
    fn a_change_to_another_repository_does_not_refresh_the_one_shown() {
        let mut rig = Rig::new();
        rig.show(rig.apex);
        rig.take_asked();
        rig.event(Event::Changed(SettingsScope::Repository(rig.ot)));
        assert!(rig.take_asked().is_empty());
        // And nothing is read for a section that was never opened or has no daemon.
        let mut idle = WorktreesSettings::new();
        idle.set_online(true);
        assert!(idle.update(Event::Changed(GLOBAL)).is_empty());
        let mut offline = WorktreesSettings::new();
        offline.update(Event::Opened);
        assert!(offline.update(Event::Changed(GLOBAL)).is_empty());
    }

    #[test]
    fn our_own_save_comes_back_as_a_change_event_and_settles_to_the_same_state() {
        let mut rig = Rig::new();
        rig.input(WorktreeInput::DryRunToggled { on: true });
        let before = rig.view();
        rig.take_asked();
        rig.event(Event::Changed(GLOBAL));
        assert_eq!(rig.view(), before);
    }

    #[test]
    fn a_repository_deleted_meanwhile_falls_back_to_all_repositories() {
        let mut rig = Rig::new();
        rig.show(rig.apex);
        let gone = SettingsScope::Repository(rig.apex);
        rig.take_asked();
        rig.event(Event::LoadFailed {
            scope: gone,
            failure: ClientFailure::new(FailureKind::NotFound, "no such repository"),
        });
        assert_eq!(rig.view().scope_selected_label, "All repositories");
        assert_eq!(rig.view().scope_repository_id, None);
        assert!(rig.view().loaded);

        // The catalog dropping the repository does the same.
        rig.show(rig.ot);
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![repository(rig.loose, "loose", false)],
        });
        let effects = rig.model.set_catalog(&catalog);
        rig.run(effects);
        assert_eq!(rig.view().scope_selected_label, "All repositories");
    }

    #[test]
    fn an_archived_repository_on_show_stays_in_the_picker_and_others_stay_hidden() {
        let mut rig = Rig::new();
        let archived = rig.archived;
        rig.show(archived);
        let view = rig.view();
        assert_eq!(view.scope_selected_label, "old");
        assert!(
            view.scope_groups
                .iter()
                .flat_map(|g| &g.options)
                .any(|o| o.label == "old" && o.selected)
        );
        rig.input(WorktreeInput::ScopeChanged {
            repository_id: None,
        });
        assert!(
            !rig.view()
                .scope_groups
                .iter()
                .flat_map(|g| &g.options)
                .any(|o| o.label == "old")
        );
    }

    #[test]
    fn offline_the_cached_values_are_read_only() {
        let mut rig = Rig::new();
        rig.input(WorktreeInput::DeleteMergedToggled { on: true });
        rig.input(WorktreeInput::LocationCommitted {
            text: "/srv/x".to_owned(),
        });
        rig.take_asked();

        rig.model.set_online(false);
        let view = rig.view();
        assert!(view.loaded && view.stale && !view.can_change && !view.scope_enabled);
        assert_eq!(view.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert!(view.delete_merged.on, "the cached value shows");
        assert_eq!(view.location.value, "/srv/x");
        let infos = [
            &view.location.info,
            &view.start_from_remote.info,
            &view.submodules.info,
            &view.sparse_patterns_path.info,
            &view.fast_clone.info,
            &view.prepare_while_typing.info,
            &view.branch_naming.info,
            &view.branch_prefix.info,
            &view.delete_with_deleted.info,
            &view.delete_merged.info,
            &view.inactive.info,
            &view.delete_merged_branches.info,
            &view.dry_run.info,
        ];
        assert!(infos.iter().all(|i| !i.enabled && !i.can_reset));
        assert!(!view.can_reset_scope && !view.preview.can_run);

        // Nothing is sent, whatever is tapped; the Advanced groups still open to be read.
        for input in [
            WorktreeInput::LocationCommitted {
                text: "/other".to_owned(),
            },
            WorktreeInput::DryRunToggled { on: true },
            WorktreeInput::InactiveToggled { on: true },
            WorktreeInput::ResetField {
                field: WorktreeField::DeleteMerged,
            },
            WorktreeInput::ResetScope,
            WorktreeInput::PreviewCleanup,
            WorktreeInput::ScopeChanged {
                repository_id: Some(rig.ot.to_string()),
            },
        ] {
            rig.input(input);
        }
        assert!(rig.take_asked().is_empty());
        rig.input(WorktreeInput::ToggleAdvanced {
            group: WorktreeGroup::Cleanup,
        });
        assert!(rig.view().cleanup_advanced.expanded);
        assert!(rig.daemon.worktree_settings_now(GLOBAL).is_ok_and(|s| {
            s.stored.location.as_deref() == Some("/srv/x") && s.stored.dry_run.is_none()
        }));

        // Back online, it reads again and the controls work.
        rig.model.set_online(true);
        rig.event(Event::Opened);
        assert!(rig.view().can_change);
    }

    #[test]
    fn the_cache_restores_the_values_before_the_daemon_answers() {
        let mut rig = Rig::new();
        rig.input(WorktreeInput::DeleteMergedToggled { on: true });
        rig.show(rig.ot);
        rig.input(WorktreeInput::DryRunToggled { on: true });
        let kept = rig.model.snapshot();
        assert_eq!(kept.len(), 2);

        let mut fresh = WorktreesSettings::new();
        let view = fresh.view();
        assert!(!view.loaded && !view.can_change);
        assert!(
            view.empty_message.is_some(),
            "offline and nothing cached says so"
        );
        assert_eq!(view.disabled_reason.as_deref(), Some(OFFLINE_REASON));

        fresh.restore(kept);
        let view = fresh.view();
        assert!(view.loaded && view.empty_message.is_none());
        assert!(view.delete_merged.on && !view.can_change);
    }

    #[test]
    fn the_failed_save_of_an_unreachable_daemon_changes_nothing_on_screen() {
        let mut rig = Rig::new();
        rig.take_asked();
        rig.event(Event::Input(WorktreeInput::DryRunToggled { on: true }));
        // The answer never came: the connection dropped.
        rig.model.set_online(false);
        rig.model.update(Event::Failed {
            token: 99,
            scope: GLOBAL,
            field: Some(WorktreeField::DryRun),
            failure: ClientFailure::unreachable("gone"),
        });
        let view = rig.view();
        assert!(view.error.is_none() && !view.busy);
        assert!(view.dry_run.info.error.is_none());
    }

    #[test]
    fn another_failure_shows_a_message_and_reloads() {
        let mut rig = Rig::new();
        rig.take_asked();
        let effects = rig.model.update(Event::Failed {
            token: 5,
            scope: GLOBAL,
            field: Some(WorktreeField::DryRun),
            failure: ClientFailure::new(FailureKind::Other, "database is locked"),
        });
        assert_eq!(effects, [Effect::LoadWorktreeSettings { scope: GLOBAL }]);
        assert_eq!(rig.view().error.as_deref(), Some("database is locked"));
    }

    #[test]
    fn a_save_in_flight_shows_busy_and_an_older_answer_does_not_overwrite_a_newer_one() {
        let mut rig = Rig::new();
        let effects = rig
            .model
            .update(Event::Input(WorktreeInput::DryRunToggled { on: true }));
        assert!(rig.view().busy, "the value on screen is still the old one");
        assert!(!rig.view().dry_run.on);
        let first = effects;
        let effects = rig
            .model
            .update(Event::Input(WorktreeInput::DeleteMergedToggled {
                on: true,
            }));
        let (
            Some(Effect::SaveWorktreeSettings {
                token: first_token, ..
            }),
            Some(Effect::SaveWorktreeSettings {
                token: second_token,
                ..
            }),
        ) = (first.first(), effects.first())
        else {
            panic!("two saves expected: {first:?} {effects:?}");
        };
        assert!(second_token > first_token);

        // Answers arrive out of order: the second one's state, then the first's older one.
        let older = rig
            .daemon
            .edit_worktree_settings(GLOBAL, patch(|p| p.dry_run = Patch::Set(true)));
        let newer = rig
            .daemon
            .edit_worktree_settings(GLOBAL, patch(|p| p.delete_merged = Patch::Set(true)));
        let (Ok(older), Ok(newer)) = (older, newer) else {
            panic!("the daemon accepts both");
        };
        rig.model.update(Event::Saved {
            token: *second_token,
            state: newer,
        });
        assert!(rig.view().busy, "one is still in flight");
        rig.model.update(Event::Saved {
            token: *first_token,
            state: older,
        });
        let view = rig.view();
        assert!(!view.busy);
        assert!(
            view.delete_merged.on && view.dry_run.on,
            "the newer state stays"
        );
    }

    fn entry(path: &str, action: CleanupAction, policy: CleanupPolicy) -> WorktreeCleanupEntry {
        WorktreeCleanupEntry {
            checkout_id: ot_client::domain::CheckoutId::new_v7(),
            path: path.to_owned(),
            branch: Some("ot/x".to_owned()),
            repository_id: RepositoryId::new_v7(),
            policy,
            action,
            reason: "because".to_owned(),
            thread_checkout_ids: Vec::new(),
            freed: Vec::new(),
        }
    }

    /// The entry beside a refusal, for a kept worktree that lost 62 MB.
    fn slimmed(path: &str, action: CleanupAction) -> WorktreeCleanupEntry {
        let entry = entry(path, action, CleanupPolicy::Merged);
        WorktreeCleanupEntry {
            freed: vec![ot_client::FreedFolder {
                checkout_id: entry.checkout_id,
                path: "node_modules".to_owned(),
                bytes: 62_000_000,
            }],
            ..entry
        }
    }

    #[test]
    fn a_kept_worktree_that_was_slimmed_is_shown_as_kept_with_what_was_freed() {
        let run = vec![
            entry("/w/a", CleanupAction::Refused, CleanupPolicy::Merged),
            slimmed("/w/a", CleanupAction::Freed),
        ];
        let mut model = WorktreesSettings::new();
        model.set_online(true);
        model.clean_now.entries = Some(run);
        model.preview.entries = Some(vec![
            entry("/w/a", CleanupAction::Refused, CleanupPolicy::Merged),
            slimmed("/w/a", CleanupAction::WouldFree),
        ]);
        let view = model.view();
        let size = format_bytes(62_000_000);
        assert_eq!(
            view.clean_now.summary,
            Some(format!(
                "Removed nothing, kept 1, freed {size} of packages and caches in 1 kept worktree."
            ))
        );
        let labels = |rows: &[WorktreePreviewRowView]| -> Vec<String> {
            rows.iter().map(|row| row.action_label.clone()).collect()
        };
        assert_eq!(
            labels(&view.clean_now.rows),
            ["Kept", "Packages and caches freed"]
        );
        assert_eq!(
            view.preview.summary,
            Some(format!(
                "Nothing would be removed. Keeping 1 worktree. Would free {size} of packages and \
                 caches in 1 kept worktree."
            ))
        );
        assert_eq!(
            labels(&view.preview.rows),
            ["Kept", "Would free packages and caches"]
        );
    }

    #[test]
    fn previewing_cleanup_lists_what_would_go_and_a_save_clears_the_stale_result() {
        let mut rig = Rig::new();
        rig.take_asked();
        // Answer by hand, and out of order: the rig answers a preview at once, with nothing.
        let effects = rig
            .model
            .update(Event::Input(WorktreeInput::PreviewCleanup));
        let Some(Effect::PreviewWorktreeCleanup { scope, token }) = effects.first().cloned() else {
            panic!("a preview was asked for");
        };
        assert!(rig.view().preview.running && !rig.view().preview.can_run);
        // A late answer of an older preview is ignored.
        rig.model.update(Event::PreviewLoaded {
            token: token + 100,
            scope,
            entries: Vec::new(),
        });
        assert!(rig.view().preview.running);
        rig.model.update(Event::PreviewLoaded {
            token,
            scope,
            entries: vec![
                entry("/w/a", CleanupAction::WouldRemove, CleanupPolicy::Merged),
                entry("/w/b", CleanupAction::WouldRemove, CleanupPolicy::Inactive),
                entry("/w/c", CleanupAction::Refused, CleanupPolicy::Deleted),
            ],
        });
        let preview = rig.view().preview;
        assert!(!preview.running && preview.can_run);
        assert_eq!(
            preview.summary.as_deref(),
            Some("Would remove 2 worktrees, keep 1.")
        );
        assert_eq!(preview.rows.len(), 3);
        assert_eq!(preview.rows[0].action_label, "Would remove");
        assert_eq!(preview.rows[0].policy_label, "Merged");
        assert_eq!(preview.rows[2].action_label, "Kept");
        assert_eq!(preview.rows[2].policy_label, "Plan or thread deleted");

        rig.input(WorktreeInput::DryRunToggled { on: true });
        let preview = rig.view().preview;
        assert!(preview.summary.is_none() && preview.rows.is_empty());

        rig.input(WorktreeInput::PreviewCleanup);
        rig.input(WorktreeInput::DismissPreview);
        assert!(rig.view().preview.summary.is_none());
    }

    #[test]
    fn a_preview_summary_reads_in_plain_sentences() {
        let summary = |entries: Vec<WorktreeCleanupEntry>| {
            let mut model = WorktreesSettings::new();
            model.set_online(true);
            model.preview.entries = Some(entries);
            model.view().preview.summary
        };
        assert_eq!(summary(Vec::new()).as_deref(), Some("Nothing to clean up."));
        assert_eq!(
            summary(vec![entry(
                "/a",
                CleanupAction::WouldRemove,
                CleanupPolicy::Merged
            )])
            .as_deref(),
            Some("Would remove 1 worktree.")
        );
        assert_eq!(
            summary(vec![entry(
                "/a",
                CleanupAction::Refused,
                CleanupPolicy::Merged
            )])
            .as_deref(),
            Some("Nothing would be removed. Keeping 1 worktree.")
        );
    }

    const NOW: i64 = 1_800_000_000_000;

    fn logged(id: i64, path: &str, action: CleanupAction) -> WorktreeCleanupEvent {
        WorktreeCleanupEvent {
            event_id: id,
            at: ot_client::domain::UnixMillis(NOW - id * 60_000),
            entry: entry(path, action, CleanupPolicy::Merged),
        }
    }

    #[test]
    fn opening_and_switching_scope_load_the_cleanup_log_newest_first() {
        let mut rig = Rig::new();
        // The rig opened with an empty log.
        let view = rig.view().cleanup_log;
        assert_eq!(view.heading, "Recent cleanup");
        assert!(view.rows.is_empty() && !view.loading && !view.can_load_more);
        assert_eq!(view.empty_label, "No cleanup decisions yet.");
        assert_eq!(view.load_more_label, "Show more");

        rig.daemon.set_cleanup_log(vec![
            logged(1, "/w/old", CleanupAction::Refused),
            logged(2, "/w/new", CleanupAction::Removed),
        ]);
        rig.model.set_clock(Clock::fixed(NOW));
        rig.take_asked();
        rig.event(Event::Opened);
        let asked = rig.take_asked();
        assert!(matches!(
            asked.as_slice(),
            [
                Effect::LoadWorktreeSettings { .. },
                Effect::LoadWorktreeCleanupLog {
                    scope: GLOBAL,
                    after: None,
                    ..
                }
            ]
        ));
        let rows = rig.view().cleanup_log.rows;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].path, "/w/new");
        assert_eq!(rows[0].action_label, "Removed");
        assert_eq!(rows[0].tone, Tone::Neutral);
        assert_eq!(rows[0].policy_label, "Merged");
        assert_eq!(rows[0].when_label, "2 min ago");
        assert_eq!(rows[1].action_label, "Kept");
        assert_eq!(rows[1].tone, Tone::Success);
        assert_eq!(rows[1].reason, "because");

        // Switching scope drops the rows and reads the new scope's.
        rig.show(rig.apex);
        assert!(
            rig.take_asked()
                .iter()
                .any(|e| matches!(e, Effect::LoadWorktreeCleanupLog { scope, .. } if *scope == SettingsScope::Repository(rig.apex)))
        );
    }

    #[test]
    fn show_more_appends_the_next_page_until_there_is_none() {
        let mut rig = Rig::new();
        rig.daemon.set_cleanup_log(vec![
            logged(1, "/w/a", CleanupAction::Removed),
            logged(2, "/w/b", CleanupAction::Removed),
            logged(3, "/w/c", CleanupAction::Refused),
        ]);
        rig.event(Event::Opened);
        let view = rig.view().cleanup_log;
        // The rig pages by two.
        assert_eq!(view.rows.len(), 2);
        assert_eq!(view.rows[0].path, "/w/c");
        assert!(view.can_load_more);

        rig.take_asked();
        rig.input(WorktreeInput::LoadMoreCleanupLog);
        assert!(matches!(
            rig.take_asked().as_slice(),
            [Effect::LoadWorktreeCleanupLog { after: Some(_), .. }]
        ));
        let view = rig.view().cleanup_log;
        let paths: Vec<_> = view.rows.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, ["/w/c", "/w/b", "/w/a"]);
        assert!(!view.can_load_more);
        rig.input(WorktreeInput::LoadMoreCleanupLog);
        assert!(rig.take_asked().is_empty(), "nothing more to ask for");
    }

    #[test]
    fn a_stale_cleanup_log_answer_is_ignored_and_a_failure_shows() {
        let mut rig = Rig::new();
        rig.take_asked();
        let effects = rig.model.update(Event::Opened);
        let Some(Effect::LoadWorktreeCleanupLog { scope, token, .. }) = effects.get(1).cloned()
        else {
            panic!("the log was asked for");
        };
        assert!(rig.view().cleanup_log.loading);
        let page = |path: &str| Page {
            items: vec![logged(1, path, CleanupAction::Removed)],
            next: None,
        };
        // An older request's answer, and another scope's, change nothing.
        rig.model.update(Event::CleanupLogLoaded {
            token: token - 1,
            scope,
            page: page("/w/stale"),
            append: false,
        });
        rig.model.update(Event::CleanupLogLoaded {
            token,
            scope: SettingsScope::Repository(rig.apex),
            page: page("/w/elsewhere"),
            append: false,
        });
        assert!(rig.view().cleanup_log.loading && rig.view().cleanup_log.rows.is_empty());
        rig.model.update(Event::CleanupLogLoaded {
            token,
            scope,
            page: page("/w/fresh"),
            append: false,
        });
        assert_eq!(rig.view().cleanup_log.rows[0].path, "/w/fresh");

        rig.model.update(Event::CleanupLogFailed {
            token: token - 1,
            failure: ClientFailure::new(FailureKind::Other, "late"),
        });
        assert!(rig.view().cleanup_log.error.is_none());
        let effects = rig.model.update(Event::Opened);
        let Some(Effect::LoadWorktreeCleanupLog { token, .. }) = effects.get(1).cloned() else {
            panic!("the log was asked for again");
        };
        rig.model.update(Event::CleanupLogFailed {
            token,
            failure: ClientFailure::new(FailureKind::Other, "database is locked"),
        });
        let view = rig.view().cleanup_log;
        assert!(!view.loading);
        assert_eq!(view.error.as_deref(), Some("database is locked"));
        assert_eq!(view.rows.len(), 1, "the rows stay while a refresh fails");
    }

    #[test]
    fn cleaning_up_now_runs_shows_a_summary_and_reloads_the_log() {
        let mut rig = Rig::new();
        rig.daemon.set_cleanup_result(vec![
            entry("/w/a", CleanupAction::Removed, CleanupPolicy::Merged),
            entry("/w/b", CleanupAction::Removed, CleanupPolicy::Inactive),
            entry("/w/c", CleanupAction::Refused, CleanupPolicy::Deleted),
        ]);
        // A preview on screen is stale after a run.
        rig.input(WorktreeInput::PreviewCleanup);
        rig.model.preview.entries = Some(vec![entry(
            "/w/a",
            CleanupAction::WouldRemove,
            CleanupPolicy::Merged,
        )]);
        assert!(rig.view().clean_now.can_run && rig.view().clean_now.summary.is_none());
        assert_eq!(rig.view().clean_now.button_label, "Clean up now");
        rig.take_asked();

        // Answered by hand first, to see it running.
        let effects = rig.model.update(Event::Input(WorktreeInput::CleanUpNow));
        let Some(Effect::RunWorktreeCleanup { scope, token }) = effects.first().cloned() else {
            panic!("a cleanup was asked for");
        };
        assert!(rig.view().clean_now.running && !rig.view().clean_now.can_run);
        // A second tap while running asks for nothing.
        assert!(
            rig.model
                .update(Event::Input(WorktreeInput::CleanUpNow))
                .is_empty()
        );
        // A late answer of an older run is ignored.
        rig.model.update(Event::CleanupRan {
            token: token + 100,
            scope,
            entries: Vec::new(),
        });
        assert!(rig.view().clean_now.running);

        let entries = rig.daemon.cleanup_now_now(scope).unwrap_or_default();
        let effects = rig.model.update(Event::CleanupRan {
            token,
            scope,
            entries,
        });
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadWorktreeCleanupLog { after: None, .. }]
        ));
        rig.run(effects);
        let view = rig.view();
        assert!(!view.clean_now.running && view.clean_now.can_run);
        assert_eq!(
            view.clean_now.summary.as_deref(),
            Some("Removed 2 worktrees, kept 1.")
        );
        assert!(view.preview.summary.is_none() && view.preview.rows.is_empty());
        // The decisions the run recorded are in the log, newest first.
        assert_eq!(view.cleanup_log.rows[0].path, "/w/c");
        assert_eq!(view.cleanup_log.rows[0].action_label, "Kept");
    }

    #[test]
    fn a_cleanup_failure_shows_its_message_and_a_scope_switch_forgets_the_result() {
        let mut rig = Rig::new();
        let effects = rig.model.update(Event::Input(WorktreeInput::CleanUpNow));
        let Some(Effect::RunWorktreeCleanup { token, .. }) = effects.first().cloned() else {
            panic!("a cleanup was asked for");
        };
        rig.model.update(Event::CleanupFailed {
            token,
            failure: ClientFailure::new(FailureKind::Other, "git is missing"),
        });
        let view = rig.view().clean_now;
        assert!(!view.running && view.can_run);
        assert_eq!(view.error.as_deref(), Some("git is missing"));

        rig.input(WorktreeInput::CleanUpNow);
        rig.show(rig.apex);
        let view = rig.view().clean_now;
        assert!(view.summary.is_none() && view.error.is_none() && !view.running);
    }

    #[test]
    fn a_cleanup_summary_reads_in_plain_sentences() {
        let summary = |actions: &[CleanupAction]| {
            let entries: Vec<_> = actions
                .iter()
                .map(|action| entry("/a", *action, CleanupPolicy::Merged))
                .collect();
            clean_now_summary(&entries)
        };
        use CleanupAction::{Refused, Removed, WouldRemove};
        assert_eq!(summary(&[]), "Nothing to clean up.");
        assert_eq!(summary(&[Removed]), "Removed 1 worktree.");
        assert_eq!(
            summary(&[Removed, Removed, Refused]),
            "Removed 2 worktrees, kept 1."
        );
        assert_eq!(summary(&[Refused]), "Removed nothing, kept 1.");
        assert_eq!(
            summary(&[WouldRemove, WouldRemove]),
            "Dry run: would remove 2 worktrees."
        );
        assert_eq!(
            summary(&[WouldRemove, Refused]),
            "Dry run: would remove 1 worktree, kept 1."
        );
    }

    #[test]
    fn offline_the_cleanup_controls_are_disabled_and_ask_for_nothing() {
        let mut rig = Rig::new();
        rig.daemon.set_cleanup_log(vec![
            logged(1, "/w/a", CleanupAction::Removed),
            logged(2, "/w/b", CleanupAction::Removed),
            logged(3, "/w/c", CleanupAction::Removed),
        ]);
        rig.event(Event::Opened);
        assert!(rig.view().cleanup_log.can_load_more);
        rig.model.set_online(false);
        rig.take_asked();
        let view = rig.view();
        assert!(!view.clean_now.can_run && !view.cleanup_log.can_load_more);
        assert_eq!(view.cleanup_log.rows.len(), 2, "the rows stay readable");
        rig.input(WorktreeInput::CleanUpNow);
        rig.input(WorktreeInput::LoadMoreCleanupLog);
        assert!(rig.take_asked().is_empty());
    }

    #[test]
    fn a_repositorys_worktree_commands_show_with_approve_and_revoke_and_all_repositories_has_none()
    {
        let mut rig = Rig::new();
        assert!(rig.view().commands.is_none(), "not for All repositories");
        let apex = rig.apex;
        rig.daemon.set_worktree_commands(
            apex,
            Some("pnpm install"),
            Some("rm -rf node_modules"),
            &["worktree.json: unknown key"],
        );
        rig.show(apex);
        let commands = rig.view().commands.expect("commands");
        assert!(commands.loaded);
        assert_eq!(commands.warnings, ["worktree.json: unknown key"]);
        assert_eq!(
            commands
                .rows
                .iter()
                .map(|r| (
                    r.kind.as_str(),
                    r.command.as_str(),
                    r.approved,
                    r.can_approve,
                    r.can_revoke
                ))
                .collect::<Vec<_>>(),
            [
                ("create", "pnpm install", false, true, false),
                ("remove", "rm -rf node_modules", false, true, false),
            ]
        );
        assert_eq!(commands.rows[0].status_label, "Needs approval");
        assert_eq!(commands.rows[0].tone, Tone::Warning);

        // Approve sends the hash that was shown, and the answer replaces the rows.
        let hash = rig
            .daemon
            .worktree_commands_now(apex)
            .ok()
            .and_then(|c| c.create)
            .map(|c| c.hash)
            .expect("hash");
        rig.take_asked();
        rig.input(WorktreeInput::ApproveCommand {
            kind: "create".to_owned(),
        });
        assert_eq!(
            rig.take_asked(),
            [Effect::ApproveWorktreeCommand {
                repository_id: apex,
                kind: WorktreeCommandKind::Create,
                hash
            }]
        );
        let commands = rig.view().commands.expect("commands");
        assert!(commands.rows[0].approved && commands.rows[0].can_revoke);
        assert_eq!(commands.rows[0].status_label, "Approved");
        assert!(!commands.rows[1].approved, "the remove command is separate");

        rig.input(WorktreeInput::RevokeCommand {
            kind: "create".to_owned(),
        });
        assert!(!rig.view().commands.expect("commands").rows[0].approved);
        // An unknown kind does nothing.
        rig.take_asked();
        rig.input(WorktreeInput::ApproveCommand {
            kind: "other".to_owned(),
        });
        assert!(rig.take_asked().is_empty());
    }

    #[test]
    fn an_approval_of_text_that_changed_is_refused_and_the_commands_are_read_again() {
        let mut rig = Rig::new();
        let apex = rig.apex;
        rig.daemon
            .set_worktree_commands(apex, Some("pnpm install"), None, &[]);
        rig.show(apex);
        // The file changes under the screen.
        rig.daemon
            .set_worktree_commands(apex, Some("pnpm install --force"), None, &[]);
        rig.take_asked();
        rig.input(WorktreeInput::ApproveCommand {
            kind: "create".to_owned(),
        });
        let asked = rig.take_asked();
        assert!(matches!(
            asked.as_slice(),
            [
                Effect::ApproveWorktreeCommand { .. },
                Effect::LoadWorktreeCommands { .. }
            ]
        ));
        let commands = rig.view().commands.expect("commands");
        assert_eq!(commands.rows[0].command, "pnpm install --force");
        assert!(!commands.rows[0].approved);
    }

    #[test]
    fn setup_and_teardown_lists_are_approved_and_revoked_each_on_its_own() {
        let mut rig = Rig::new();
        let apex = rig.apex;
        rig.daemon.set_worktree_commands(apex, None, None, &[]);
        rig.daemon
            .set_worktree_lists(apex, &["pnpm install", "pnpm build"], &["pnpm stop"], 5);
        rig.show(apex);
        let rows = rig.view().commands.expect("commands").rows;
        assert_eq!(
            rows.iter()
                .map(|r| (
                    r.kind.as_str(),
                    r.label.as_str(),
                    r.command.as_str(),
                    r.timeout_label.as_deref(),
                    r.approved,
                ))
                .collect::<Vec<_>>(),
            [
                (
                    "worktreeSetup",
                    "Setup commands",
                    "pnpm install\npnpm build",
                    Some("Times out after 5 minutes"),
                    false
                ),
                (
                    "worktreeTeardown",
                    "Teardown commands",
                    "pnpm stop",
                    Some("Times out after 5 minutes"),
                    false
                ),
            ]
        );

        let approved = |rig: &Rig| {
            rig.view()
                .commands
                .expect("commands")
                .rows
                .iter()
                .map(|r| r.approved)
                .collect::<Vec<_>>()
        };
        for (kind, after) in [
            ("worktreeSetup", [true, false]),
            ("worktreeTeardown", [true, true]),
        ] {
            rig.input(WorktreeInput::ApproveCommand {
                kind: kind.to_owned(),
            });
            assert_eq!(approved(&rig), after);
        }
        rig.input(WorktreeInput::RevokeCommand {
            kind: "worktreeSetup".to_owned(),
        });
        assert_eq!(approved(&rig), [false, true]);
    }

    #[test]
    fn a_changed_list_needs_approval_again() {
        let mut rig = Rig::new();
        let apex = rig.apex;
        rig.daemon.set_worktree_commands(apex, None, None, &[]);
        rig.daemon
            .set_worktree_lists(apex, &["pnpm install"], &[], 5);
        rig.show(apex);
        let approve = || WorktreeInput::ApproveCommand {
            kind: "worktreeSetup".to_owned(),
        };
        rig.input(approve());
        assert!(rig.view().commands.expect("commands").rows[0].approved);

        // A new timeout alone keeps the approval.
        rig.daemon
            .set_worktree_lists(apex, &["pnpm install"], &[], 1);
        rig.event(Event::Opened);
        let row = &rig.view().commands.expect("commands").rows[0];
        assert!(row.approved);
        assert_eq!(
            row.timeout_label.as_deref(),
            Some("Times out after 1 minute")
        );

        // A new command does not.
        rig.daemon
            .set_worktree_lists(apex, &["pnpm install", "pnpm build"], &[], 1);
        rig.event(Event::Opened);
        let row = &rig.view().commands.expect("commands").rows[0];
        assert!(!row.approved && row.can_approve);

        // Approving what is on screen after the file changed again is refused and re-read.
        rig.daemon.set_worktree_lists(apex, &["make"], &[], 1);
        rig.input(approve());
        let row = &rig.view().commands.expect("commands").rows[0];
        assert_eq!(row.command, "make");
        assert!(!row.approved);
    }

    #[test]
    fn commands_cannot_be_approved_offline() {
        let mut rig = Rig::new();
        let apex = rig.apex;
        rig.daemon
            .set_worktree_commands(apex, Some("pnpm install"), None, &[]);
        rig.show(apex);
        rig.event(Event::Opened);
        rig.model.set_online(false);
        let row = &rig.view().commands.expect("commands").rows[0];
        assert!(!row.can_approve);
        assert_eq!(row.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        rig.take_asked();
        rig.input(WorktreeInput::ApproveCommand {
            kind: "create".to_owned(),
        });
        assert!(rig.take_asked().is_empty());
    }
}
