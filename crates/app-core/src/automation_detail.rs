//! An automation's detail (plan 9be2c046): its settings, Run now, Edit, Duplicate (created disabled),
//! Delete (with a confirmation) and its run history, where each run opens its chat and a skipped
//! run says why. Editing is [`crate::automation_editor`].
//!
//! The screen follows the redesigned routes (Automations UX round, artboard 2): a route toolbar
//! (Automations / name, Edit, Duplicate, ⋯ holding Delete, and Run now), a title with a next-run
//! pill and a meta line, Runs / Prompt / Worktrees tabs, a warning when the last run was refused
//! tool calls, and an inspector of [`PropertyRowView`] sections beside it.
//!
//! The automation and its first page of runs load here; later pages load on demand. A change to the
//! automation or to one of its runs (the app's entity stream) reloads both. A run carries its turn's
//! cost once the agent reported it; a row without one simply shows none. The inspector's next
//! runs come from `automation.preview`, asked again whenever the timing or its zone changes.

use std::time::Duration;

use ot_client::domain::{
    ApprovalState, AutomationCreatedVia, AutomationDraft, AutomationId, AutomationRun,
    AutomationRunStatus, AutomationRunTrigger, AutomationSpec, Destination, ItemAuthors,
    MisfirePolicy, Workspace, describe,
};
use ot_client::{AutomationListItem, Cursor, ItemLimit, ItemWatchStatus, Page};

use crate::app::{Intent, Tab};
use crate::automation_editor::{computer_only, if_interrupted_label, overlap_label};
use crate::automation_item_picker::{AutomationItemKind, AutomationItemPickerView};
use crate::automation_runs::{AutomationRunRowView, ThreadTitle, run_row};
use crate::automation_worktrees::{self, AutomationWorktreeInput, AutomationWorktrees};
use crate::automations::{
    APPROVE_FIRST, AWAITING_APPROVAL, AutomationNoteView, AutomationSetup, AutomationWrite,
    last_run_view, next_run_label, relative_time, timing_in, wait_note,
};
use crate::catalog::Catalog;
use crate::client::{ClientFailure, FailureKind};
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::composer::access_text;
use crate::composer_editor::{PromptSegment, mentions, prompt_segments};
use crate::effect::Effect;
use crate::file_icon::{FileIconKind, file_icon};
use crate::properties::PropertyRowView;
use crate::route_toolbar::{
    BreadcrumbView, CrumbView, PrimaryActionView, RouteToolbarView, ToolbarActionView,
    UnderlineTabView,
};
use crate::settings::SettingsPage;
use crate::toasts::{RetryTarget, Toast};

mod deliveries;
mod run;
mod run_log;
mod saved_state;
mod worktrees;

pub use deliveries::{
    AutomationDeliveriesTabView, AutomationDeliveryDetailView, AutomationDeliveryHeaderView,
    AutomationDeliveryRowView,
};

pub use run::{
    CommandRunInput, CommandRunNoticeView, CommandRunThreadView, CommandRunUpdate, CommandRunView,
    CommandRunWrite, CommandStepView,
};
pub(crate) use run::{CommandRunScreen, RunContext};
pub use saved_state::{
    AutomationSavedKeyView, AutomationSavedStateConfirmView, AutomationSavedStateView,
    SavedStateInput, SavedStateUpdate, SavedStateWrite,
};
pub use worktrees::{
    AutomationDetailWorktreeRowView, AutomationWorktreeConfirmView, AutomationWorktreesTabView,
};

/// How many upcoming runs the inspector lists.
pub const NEXT_RUNS_SHOWN: usize = 3;

/// The Prompt tab's label for an automation that runs a command.
const COMMAND_TAB: &str = "Command";

/// How often the repository is asked for new issues or pull requests, and so how often an open page
/// reads when that last was.
const CHECK_EVERY: Duration = Duration::from_secs(60);

/// What approving a command does and does not cover (plan 735b50a9, C5).
const APPROVAL_COVERS: &str = "Approving covers this command line, the folder and the trigger; changing one of them asks you again. It does not cover the contents of a script the command calls: later edits to that script run without asking.";

/// The detail's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AutomationDetailTab {
    /// The run history.
    #[default]
    Runs,
    /// The prompt, read-only, and the files it mentions; or the command.
    Prompt,
    /// The worktrees its runs left behind.
    Worktrees,
    /// A webhook automation's recorded deliveries and what became of each (plan 01a2a1b8).
    Deliveries,
    /// What its scripts keep between runs; only while there is some.
    SavedState,
}

impl AutomationDetailTab {
    pub const ALL: [Self; 5] = [
        Self::Runs,
        Self::Deliveries,
        Self::Prompt,
        Self::Worktrees,
        Self::SavedState,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Runs => "Runs",
            Self::Prompt => "Prompt",
            Self::Worktrees => "Worktrees",
            Self::Deliveries => "Deliveries",
            Self::SavedState => "Saved state",
        }
    }

    /// The tab drawn with `label`: [`Self::Prompt`] reads "Command" for an automation that runs one.
    #[must_use]
    pub fn of_label(label: &str) -> Option<Self> {
        if label == COMMAND_TAB {
            return Some(Self::Prompt);
        }
        Self::ALL.into_iter().find(|tab| tab.label() == label)
    }
}

/// What the user can do on the detail beyond the actions with intents of their own. A UI sends
/// these through `Intent::AutomationDetail`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutomationDetailInput {
    SetTab {
        tab: AutomationDetailTab,
    },
    /// The Worktrees tab's list: Remove (asks first for one with work in it), Confirm, Cancel,
    /// Remove all (`RemoveClean`: only the clean ones), Refresh, DismissNotice.
    Worktrees {
        input: AutomationWorktreeInput,
    },
    /// A worktree's ⋯ › Open in terminal: a shell in its folder.
    OpenWorktreeTerminal {
        checkout_id: String,
    },
    /// A worktree's ⋯ › Show in Finder.
    RevealWorktree {
        checkout_id: String,
    },
    /// A row of the Deliveries tab: show it in full.
    SelectDelivery {
        id: String,
    },
    /// The Saved state tab: open a key, delete one, clear all.
    SavedState {
        input: SavedStateInput,
    },
}

/// What can happen to an automation's detail.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Opened,
    Refresh,
    /// The automation loaded (`None`: there is none).
    Loaded {
        item: Option<AutomationListItem>,
    },
    LoadFailed {
        failure: ClientFailure,
    },
    /// A page of runs arrived. `generation` and `more` echo [`Effect::LoadAutomationRuns`].
    RunsLoaded {
        generation: u64,
        more: bool,
        page: Page<AutomationRun>,
    },
    RunsFailed {
        generation: u64,
        failure: ClientFailure,
    },
    LoadMoreTapped,
    RunNowTapped,
    EnabledTapped {
        enabled: bool,
    },
    /// The user accepts an automation an agent made.
    ApproveTapped,
    DuplicateTapped,
    /// Delete asks first: the view shows the confirmation.
    DeleteTapped,
    DeleteConfirmed,
    DeleteCancelled,
    /// A write from this screen went through (`item`: the automation as it is now, when the write
    /// returns it).
    Written {
        item: Option<AutomationListItem>,
    },
    WriteFailed {
        failure: ClientFailure,
    },
    Input(AutomationDetailInput),
    /// `automation.preview` answered for `spec` in `timezone`: the next fires, soonest first. An
    /// answer for a timing the automation no longer has is ignored.
    NextRunsLoaded {
        spec: AutomationSpec,
        timezone: String,
        fires: Vec<i64>,
    },
    NextRunsFailed {
        spec: AutomationSpec,
        timezone: String,
    },
    /// A minute passed: when it last checked may have moved. The fields echo
    /// [`Effect::TickAutomation`].
    Ticked {
        automation_id: AutomationId,
        token: u64,
    },
    /// The webhook deliveries arrived.
    DeliveriesLoaded {
        rows: Vec<ot_client::domain::WebhookDelivery>,
    },
    DeliveriesFailed {
        failure: ClientFailure,
    },
    /// A delivery was recorded or its run changed (`automation.subscribeDeliveries`).
    DeliveriesChanged {
        automation_id: AutomationId,
    },
    /// An answer for an automation's Worktrees tab (`Effect`s scoped to `automation_id`); one for
    /// another automation's is dropped.
    Worktrees {
        automation_id: AutomationId,
        event: automation_worktrees::Event,
    },
    /// An answer for an automation's Saved state tab; one for another automation's is dropped.
    SavedState {
        automation_id: AutomationId,
        update: SavedStateUpdate,
    },
}

/// A banner with buttons. Over the runs when the newest run was refused tool calls (the agent
/// reports success either way, so this is the only sign the work did not happen), and under the
/// title while an agent-made automation waits for approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationRunsWarningView {
    /// "The last run had 2 tool calls blocked", "An agent made this automation".
    pub title: String,
    pub message: String,
    pub tone: Tone,
    /// The whole command an approval is for, or the commands the run was refused, one per line, in
    /// code type.
    pub command: Option<String>,
    /// What else that approval covers: the folder, the trigger and what its agents may do.
    pub rows: Vec<PropertyRowView>,
    /// Under them: what approving does not cover, or how many refused calls are not named.
    pub note: Option<String>,
    /// Blocked calls: Open thread (when the run has one), then Edit allowed commands. Approval:
    /// Read the prompt (not for a command, which the banner shows), Approve (primary) and Delete.
    pub actions: Vec<ToolbarActionView>,
}

/// The Runs tab before the first run: when the first run is, and Run now to try it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationRunsEmptyView {
    /// "No runs yet".
    pub title: String,
    /// "The first run is in 14 h (Weekdays at 09:00). Run it now to see what it does."
    pub message: String,
    /// Run now (`Intent::RunAutomationNow`); `None` while it waits for approval, when the
    /// approval banner has the way forward.
    pub action: Option<ToolbarActionView>,
}

/// The Prompt tab: the prompt read-only, with its `@path` mentions drawn as in a thread, Copy and
/// Edit prompt, and the files it mentions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationPromptView {
    /// "Prompt", or "Command" for an automation that runs one.
    pub title: String,
    /// The shell line, in code type, in place of `segments`.
    pub command: Option<String>,
    /// The prompt cut into text and mentions; the pieces concatenate back to the prompt.
    pub segments: Vec<PromptSegment>,
    /// Shown instead of the prompt while there is none ("Loading…").
    pub empty_message: Option<String>,
    /// Copies the exact prompt (`Intent::CopyText`).
    pub copy: ToolbarActionView,
    /// Opens the editor (`Intent::OpenAutomationEditor`).
    pub edit: ToolbarActionView,
    /// "Files it mentions" (with the count); the section shows only when `files` is not empty.
    pub files_title: String,
    /// Each mentioned path once, in the order the prompt first mentions it.
    pub files: Vec<AutomationMentionedFileView>,
}

/// A file or folder the prompt mentions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationMentionedFileView {
    /// As written, relative to the run's checkout.
    pub path: String,
    pub icon: FileIconKind,
}

/// One titled group of the inspector's rows ("Where it runs", "Agent", "Options").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationInspectorSectionView {
    pub title: String,
    pub rows: Vec<PropertyRowView>,
}

/// An automation's detail, ready to draw. Edit it with `Intent::OpenAutomationEditor`.
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationDetailView {
    pub automation_id: String,
    /// The command run open over it, which is drawn in its place.
    pub run: Option<CommandRunView>,
    /// Automations / name; Edit and Duplicate; the ⋯ menu holding Delete; and the primary action:
    /// Run now, or Approve while an agent's automation waits for approval.
    pub toolbar: RouteToolbarView,
    /// The title, also the breadcrumb's last part.
    pub name: String,
    /// Beside the title: "Next run in 3 h", "Running now", "Disabled", "Waiting for your approval".
    pub next_run_pill: AutomationNoteView,
    /// Under the title, drawn with dots between: the timing, its zone (not for an interval), the
    /// repository, "agent · model · effort", and "Last ran 2 h ago" or "Never run".
    pub meta: Vec<String>,
    /// Runs (with the loaded count, `50+` while more pages wait), Prompt and Worktrees.
    pub tabs: Vec<UnderlineTabView>,
    pub tab: AutomationDetailTab,
    /// Over the runs: the newest run was refused tool calls.
    pub runs_warning: Option<AutomationRunsWarningView>,
    /// Under the title: the check for new issues or pull requests fails, why, and since when.
    pub watch_warning: Option<AutomationRunsWarningView>,
    /// "23 issues wait for a run: at most 20 start in an hour.", or else what its next run in line
    /// waits for.
    pub waiting_note: Option<String>,
    /// Run now of an automation that issues or pull requests start: pick which.
    pub item_picker: Option<AutomationItemPickerView>,
    /// Why a command automation cannot be changed here, and where to: on a paired device.
    pub read_only_note: Option<String>,
    /// The Prompt tab.
    pub prompt_tab: AutomationPromptView,
    /// The Worktrees tab.
    pub worktrees_tab: AutomationWorktreesTabView,
    /// The Deliveries tab; `None` unless the automation is an "On webhook" one.
    pub deliveries_tab: Option<AutomationDeliveriesTabView>,
    /// The Saved state tab; `None` while its scripts keep nothing.
    pub saved_state_tab: Option<AutomationSavedStateView>,
    /// The inspector under its Enabled switch (`enabled`, `can_toggle`): Next runs, Where it
    /// runs, Agent and Options.
    pub inspector: Vec<AutomationInspectorSectionView>,
    /// The inspector shows: the app's one inspector toggle, shared with the plan and task
    /// details (`Intent::ToggleInspector`).
    pub inspector_open: bool,
    pub enabled: bool,
    /// The timing in words, with its zone: "Weekdays at 09:00 (Europe/London)".
    pub description: String,
    pub timezone: String,
    /// "Next run in 3 h", "Disabled", "No more runs".
    pub next_run_label: String,
    pub next_run_ms: Option<i64>,
    /// "Completed 2 h ago".
    pub last_run_label: Option<String>,
    pub prompt: String,
    /// "A new thread each run", "Continues one thread".
    pub destination_label: String,
    /// The automation's own chat, once its first run made it (a "continues one chat" automation).
    pub chat_id: Option<String>,
    pub repository_name: String,
    /// "New worktree each run", or "Checkout: apex".
    pub workspace_label: String,
    /// The checkout's path, or "from origin/main (latest)" for a new worktree.
    pub workspace_detail: Option<String>,
    pub driver_name: String,
    pub model_label: String,
    pub effort_label: String,
    pub access_label: String,
    pub misfire_label: String,
    pub timeout_label: String,
    /// The shell commands a run may use without asking, one per entry; empty when none are set.
    pub allowed_commands: Vec<String>,
    /// "Runs on this Mac".
    pub runs_on: String,
    /// The v1 cron this automation was imported from when it could not be translated (D14): it
    /// imported disabled, with a placeholder timing.
    pub imported_cron: Option<String>,
    pub imported_note: Option<String>,
    /// An agent made this automation (`createdVia: mcp`): "Created by an agent".
    pub created_by_label: Option<String>,
    /// It waits for the user's approval: it is off, cannot run, and shows `approval_note` with
    /// an Approve button (`Intent::ApproveAutomation`).
    pub approval_pending: bool,
    pub approval_note: Option<String>,
    /// The warning banner while it waits for approval: Read the prompt, Approve and Delete.
    pub approval_banner: Option<AutomationRunsWarningView>,
    pub can_approve: bool,
    pub approve_disabled_reason: Option<String>,
    pub runs: Vec<AutomationRunRowView>,
    pub runs_loading: bool,
    pub has_more_runs: bool,
    pub can_load_more_runs: bool,
    pub runs_empty_message: Option<String>,
    /// The Runs tab's empty state once the runs have loaded and there are none.
    pub runs_empty: Option<AutomationRunsEmptyView>,
    pub can_run_now: bool,
    pub run_now_disabled_reason: Option<String>,
    pub can_edit: bool,
    pub edit_disabled_reason: Option<String>,
    /// The enabled switch (`Intent::SetAutomationEnabled`).
    pub can_toggle: bool,
    pub toggle_disabled_reason: Option<String>,
    pub can_duplicate: bool,
    pub duplicate_disabled_reason: Option<String>,
    pub can_delete: bool,
    pub delete_disabled_reason: Option<String>,
    /// Delete was tapped: show `delete_confirm_message` with Delete and Cancel
    /// (`Intent::ConfirmDeleteAutomation`, `Intent::CancelDeleteAutomation`).
    pub confirming_delete: bool,
    pub delete_confirm_message: String,
    pub working: bool,
    pub loading: bool,
    pub not_found: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

/// What the detail reads beside its own state.
pub(crate) struct Context<'a> {
    pub catalog: &'a Catalog,
    pub setup: Option<&'a AutomationSetup>,
    pub clock: &'a Clock,
    /// A thread's title, for a run about one.
    pub thread: ThreadTitle<'a>,
}

#[derive(Debug)]
pub struct AutomationDetailScreen {
    automation_id: AutomationId,
    item: Option<AutomationListItem>,
    runs: Vec<AutomationRun>,
    next: Option<Cursor>,
    generation: u64,
    loading: bool,
    runs_loading: bool,
    loaded_once: bool,
    not_found: bool,
    working: Option<AutomationWrite>,
    confirming_delete: bool,
    online: bool,
    /// This app is a paired device, which cannot change a command.
    remote: bool,
    error: Option<String>,
    tab: AutomationDetailTab,
    /// The timing the next runs were asked for, and their answer (`None` until it comes).
    preview_for: Option<(AutomationSpec, String)>,
    next_runs: NextRuns,
    /// The Worktrees tab's list: Settings' model, scoped to this automation.
    worktrees: AutomationWorktrees,
    /// The Deliveries tab of a webhook automation.
    deliveries: deliveries::Deliveries,
    /// The Saved state tab.
    saved: saved_state::SavedState,
    /// A minute's wait is on its way (its token is `tick`), to read the last check again.
    ticking: bool,
    tick: u64,
}

/// The inspector's upcoming runs.
#[derive(Debug, Clone, PartialEq)]
enum NextRuns {
    Waiting,
    Loaded(Vec<i64>),
    Failed,
}

impl AutomationDetailScreen {
    /// A detail for `automation_id`, showing `known` (the list's row) until it loads.
    #[must_use]
    pub fn new(automation_id: AutomationId, known: Option<AutomationListItem>) -> Self {
        Self {
            automation_id,
            item: known,
            runs: Vec::new(),
            next: None,
            generation: 0,
            loading: false,
            runs_loading: false,
            loaded_once: false,
            not_found: false,
            working: None,
            confirming_delete: false,
            online: false,
            remote: false,
            error: None,
            tab: AutomationDetailTab::default(),
            preview_for: None,
            next_runs: NextRuns::Waiting,
            worktrees: AutomationWorktrees::for_automation(automation_id),
            deliveries: deliveries::Deliveries::default(),
            saved: saved_state::SavedState::default(),
            ticking: false,
            tick: 0,
        }
    }

    #[must_use]
    pub const fn automation_id(&self) -> AutomationId {
        self.automation_id
    }

    /// The daemon says the automation does not exist (or was deleted).
    pub(crate) const fn is_not_found(&self) -> bool {
        self.not_found
    }

    pub(crate) fn item(&self) -> Option<&AutomationListItem> {
        self.item.as_ref()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        self.worktrees.set_online(online);
        if !online {
            self.deliveries.set_offline();
            self.saved.set_offline();
            self.loading = false;
            self.runs_loading = false;
            self.working = None;
        }
    }

    /// This app is a paired device: it may run, stop and turn off a command automation, never change
    /// or approve one (C17).
    pub(crate) fn set_remote(&mut self, remote: bool) {
        self.remote = remote;
    }

    fn command(&self) -> Option<&str> {
        self.item.as_ref()?.automation.draft.command()
    }

    /// Why this app cannot change the automation, however things stand.
    fn read_only(&self) -> Option<&'static str> {
        computer_only(&self.item.as_ref().filter(|_| self.remote)?.automation.draft)
    }

    fn load(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.generation += 1;
        self.loading = true;
        self.runs_loading = true;
        let mut effects = vec![
            Effect::LoadAutomation {
                automation_id: self.automation_id,
            },
            Effect::LoadAutomationRuns {
                automation_id: self.automation_id,
                after: None,
                generation: self.generation,
            },
        ];
        effects.extend(self.preview());
        // Read with the rest, so the tab's count is there before the tab is opened.
        effects.extend(self.worktrees.update(automation_worktrees::Event::Opened));
        effects.extend(self.deliveries_effects());
        effects.extend(self.load_saved_state());
        effects
    }

    /// How its check for new issues or pull requests goes; `None` when it makes none.
    fn watch(&self) -> Option<&ItemWatchStatus> {
        let item = self.item.as_ref()?;
        item.watch.as_ref().filter(|_| item.automation.enabled)
    }

    /// Wait for the next check, when there will be one.
    fn wait_for_check(&mut self) -> Vec<Effect> {
        if self.ticking || !self.online || self.watch().is_none() {
            return Vec::new();
        }
        self.ticking = true;
        self.tick += 1;
        vec![Effect::TickAutomation {
            automation_id: self.automation_id,
            token: self.tick,
            delay: CHECK_EVERY,
        }]
    }

    /// The wait is over. `on_top` is whether the page shows: behind another it reads nothing, and
    /// coming back to it does.
    pub(crate) fn ticked(&mut self, token: u64, on_top: bool) -> Vec<Effect> {
        if !self.ticking || token != self.tick {
            return Vec::new();
        }
        self.ticking = false;
        if !on_top || !self.online || self.watch().is_none() {
            return Vec::new();
        }
        vec![Effect::LoadAutomation {
            automation_id: self.automation_id,
        }]
    }

    /// Start a run on `item`, which its picker chose.
    pub(crate) fn run_on(&mut self, item: String) -> Vec<Effect> {
        self.write(AutomationWrite::RunNow { item: Some(item) })
    }

    /// The checkout of one of the Worktrees tab's rows, with its folder.
    pub(crate) fn worktree(
        &self,
        checkout_id: &str,
    ) -> Option<(ot_client::domain::CheckoutId, String)> {
        self.worktrees
            .rows()
            .iter()
            .find(|row| row.checkout_id.to_string() == checkout_id)
            .map(|row| (row.checkout_id, row.path.clone()))
    }

    /// Ask for the next runs when the automation's timing is not the one they were asked for.
    fn preview(&mut self) -> Vec<Effect> {
        let Some(draft) = self.item.as_ref().map(|i| &i.automation.draft) else {
            return Vec::new();
        };
        let key = (draft.spec.clone(), draft.timezone.clone());
        if !self.online || self.preview_for.as_ref() == Some(&key) {
            return Vec::new();
        }
        self.next_runs = NextRuns::Waiting;
        self.preview_for = Some(key.clone());
        vec![Effect::PreviewAutomationRuns {
            automation_id: self.automation_id,
            spec: key.0,
            timezone: key.1,
        }]
    }

    fn is_current_preview(&self, spec: &AutomationSpec, timezone: &str) -> bool {
        self.preview_for
            .as_ref()
            .is_some_and(|(s, tz)| s == spec && tz == timezone)
    }

    fn write_block(&self) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.item.is_none() {
            Some("The automation has not loaded".to_owned())
        } else if self.not_found {
            Some("That automation no longer exists".to_owned())
        } else if self.working.is_some() {
            Some("Saving…".to_owned())
        } else {
            None
        }
    }

    fn is_pending(&self) -> bool {
        self.item
            .as_ref()
            .is_some_and(|item| item.automation.approval_state == ApprovalState::Pending)
    }

    fn write(&mut self, write: AutomationWrite) -> Vec<Effect> {
        if self.write_block().is_some() {
            return Vec::new();
        }
        self.working = Some(write.clone());
        vec![Effect::WriteAutomation {
            automation_id: self.automation_id,
            write,
        }]
    }

    /// The newest settled runs that have a chat turn and no cost yet.
    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened | Event::Refresh => self.load(),
            Event::Loaded { item } => {
                self.loading = false;
                self.loaded_once = true;
                self.error = None;
                self.not_found = item
                    .as_ref()
                    .is_none_or(|i| i.automation.deleted_at.is_some());
                if let Some(item) = item.filter(|i| i.automation.deleted_at.is_none()) {
                    self.item = Some(item);
                }
                let mut effects = self.preview();
                effects.extend(self.wait_for_check());
                effects
            }
            Event::LoadFailed { failure } => {
                self.loading = false;
                self.error = failure.display();
                self.wait_for_check()
            }
            // The app asks `ticked`, which knows whether the page shows.
            Event::Ticked { .. } => Vec::new(),
            Event::RunsLoaded {
                generation,
                more,
                page,
            } => {
                if generation != self.generation {
                    return Vec::new();
                }
                self.runs_loading = false;
                self.loaded_once = true;
                self.next = page.next;
                if more {
                    for run in page.items {
                        if self.runs.iter().all(|r| r.id != run.id) {
                            self.runs.push(run);
                        }
                    }
                } else {
                    self.runs = page.items;
                }
                Vec::new()
            }
            Event::RunsFailed {
                generation,
                failure,
            } => {
                if generation == self.generation {
                    self.runs_loading = false;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::LoadMoreTapped => match &self.next {
                Some(after) if self.online && !self.runs_loading => {
                    self.runs_loading = true;
                    vec![Effect::LoadAutomationRuns {
                        automation_id: self.automation_id,
                        after: Some(after.clone()),
                        generation: self.generation,
                    }]
                }
                _ => Vec::new(),
            },
            Event::EnabledTapped { enabled: true }
            | Event::ApproveTapped
            | Event::DuplicateTapped
            | Event::DeleteTapped
            | Event::DeleteConfirmed
                if self.read_only().is_some() =>
            {
                Vec::new()
            }
            // An automation an agent made does neither until it is approved.
            Event::RunNowTapped | Event::EnabledTapped { enabled: true } if self.is_pending() => {
                Vec::new()
            }
            Event::RunNowTapped => self.write(AutomationWrite::RunNow { item: None }),
            Event::EnabledTapped { enabled } => self.write(AutomationWrite::SetEnabled(enabled)),
            Event::ApproveTapped => {
                if self.is_pending() {
                    self.write(AutomationWrite::Approve)
                } else {
                    Vec::new()
                }
            }
            Event::DuplicateTapped => self.write(AutomationWrite::Duplicate),
            Event::DeleteTapped => {
                if self.write_block().is_none() {
                    self.confirming_delete = true;
                }
                Vec::new()
            }
            Event::DeleteCancelled => {
                self.confirming_delete = false;
                Vec::new()
            }
            Event::DeleteConfirmed => {
                if !self.confirming_delete {
                    return Vec::new();
                }
                self.confirming_delete = false;
                self.write(AutomationWrite::Delete)
            }
            Event::Written { item } => {
                let wrote = self.working.take();
                if let Some(item) = item {
                    self.item = Some(item);
                }
                // A run now adds a run to the history.
                if matches!(wrote, Some(AutomationWrite::RunNow { .. })) {
                    return self.load();
                }
                self.preview()
            }
            Event::Input(AutomationDetailInput::SetTab { tab }) => {
                self.tab = tab;
                Vec::new()
            }
            Event::Input(AutomationDetailInput::SelectDelivery { id }) => {
                self.select_delivery(&id);
                Vec::new()
            }
            Event::Input(AutomationDetailInput::SavedState { input }) => {
                self.saved_state_input(input)
            }
            Event::SavedState {
                automation_id,
                update,
            } => {
                if automation_id == self.automation_id {
                    self.saved_state_updated(update)
                } else {
                    Vec::new()
                }
            }
            Event::DeliveriesLoaded { rows } => {
                self.deliveries_loaded(rows);
                Vec::new()
            }
            Event::DeliveriesFailed { failure } => {
                self.deliveries_failed(&failure);
                Vec::new()
            }
            Event::DeliveriesChanged { automation_id } => {
                if automation_id == self.automation_id {
                    // Its run changed too, and a new one may be past the loaded page.
                    self.load()
                } else {
                    Vec::new()
                }
            }
            Event::Input(AutomationDetailInput::Worktrees { input }) => self
                .worktrees
                .update(automation_worktrees::Event::Input(input)),
            Event::Input(AutomationDetailInput::RevealWorktree { checkout_id }) => self
                .worktree(&checkout_id)
                .map_or_else(Vec::new, |(_, path)| vec![Effect::RevealPath { path }]),
            // The app opens the shell: the terminals are its.
            Event::Input(AutomationDetailInput::OpenWorktreeTerminal { .. }) => Vec::new(),
            Event::Worktrees {
                automation_id,
                event,
            } => {
                if automation_id == self.automation_id {
                    self.worktrees.update(event)
                } else {
                    Vec::new()
                }
            }
            Event::NextRunsLoaded {
                spec,
                timezone,
                fires,
            } => {
                if self.is_current_preview(&spec, &timezone) {
                    self.next_runs = NextRuns::Loaded(fires);
                }
                Vec::new()
            }
            Event::NextRunsFailed { spec, timezone } => {
                // No toast: the inspector says it could not, and the next load asks again.
                if self.is_current_preview(&spec, &timezone) {
                    self.preview_for = None;
                    self.next_runs = NextRuns::Failed;
                }
                Vec::new()
            }
            Event::WriteFailed { failure } => {
                let wrote = self.working.take();
                // An automation that is gone is the screen's not-found state, not a toast.
                if failure.kind == FailureKind::NotFound {
                    self.not_found = true;
                    return Vec::new();
                }
                let Some(write) = wrote else {
                    return Vec::new();
                };
                let (title, retry) = match write {
                    AutomationWrite::SetEnabled(enabled) => (
                        "Could not update the automation",
                        Some(Intent::SetAutomationEnabled {
                            automation_id: self.automation_id.to_string(),
                            enabled,
                        }),
                    ),
                    AutomationWrite::Approve => (
                        "Could not approve the automation",
                        Some(Intent::ApproveAutomation),
                    ),
                    AutomationWrite::Duplicate => (
                        "Could not duplicate the automation",
                        Some(Intent::DuplicateAutomation),
                    ),
                    AutomationWrite::Delete => ("Could not delete the automation", None),
                    AutomationWrite::RunNow { .. } => {
                        ("Could not start the run", Some(Intent::RunAutomationNow))
                    }
                };
                match retry {
                    Some(intent) => Toast::action_failed_retry(
                        title,
                        &failure,
                        intent,
                        RetryTarget::Automation(self.automation_id),
                    ),
                    None => Toast::action_failed(title, &failure),
                }
            }
        }
    }

    pub(crate) fn view(&self, cx: &Context<'_>) -> AutomationDetailView {
        let now = cx.clock.now_ms();
        let block = self.write_block();
        // What a change needs, over what a run needs.
        let change = self
            .read_only()
            .map(str::to_owned)
            .or_else(|| block.clone());
        let runs_command = self.command().is_some();
        let item = self.item.as_ref();
        let automation = item.map(|i| &i.automation);
        let draft = automation.map(|s| &s.draft);
        let caps = draft.and_then(|d| {
            cx.setup
                .and_then(|setup| setup.capabilities.iter().find(|c| c.id == d.driver))
        });
        let (repository_name, workspace_label, workspace_detail) = draft.map_or_else(
            || (String::new(), String::new(), None),
            |d| workspace_text(cx, &d.workspace),
        );
        let runs: Vec<AutomationRunRowView> = self
            .runs
            .iter()
            .map(|run| run_row(run, now, None, cx.thread))
            .collect();
        let imported_cron = automation.and_then(|s| s.imported_cron.clone());
        let pending = self.is_pending();
        let by_agent = automation.is_some_and(|s| s.created_via == AutomationCreatedVia::Mcp);
        // A paired device may turn a command off, not on.
        let toggle_block = if automation.is_some_and(|s| s.enabled) {
            block.clone()
        } else {
            change.clone()
        }
        .or_else(|| pending.then(|| APPROVE_FIRST.to_owned()));
        let name = draft.map_or_else(
            || {
                if self.not_found {
                    "Automation".to_owned()
                } else {
                    "Loading…".to_owned()
                }
            },
            |d| d.name.clone(),
        );
        AutomationDetailView {
            automation_id: self.automation_id.to_string(),
            run: None,
            toolbar: self.toolbar(&name, block.as_deref(), change.as_deref(), pending),
            next_run_pill: self.next_run_pill(now),
            meta: self.meta(cx, now),
            tabs: self.tabs(),
            tab: self.tab,
            runs_warning: self.runs_warning(block.as_deref()),
            watch_warning: self.watch_warning(now),
            waiting_note: self.waiting_note().or_else(|| self.run_wait_note()),
            item_picker: None,
            read_only_note: self.read_only().map(|reason| format!("{reason}.")),
            prompt_tab: self.prompt_tab(change.as_deref()),
            worktrees_tab: worktrees::tab_view(&self.worktrees, draft, self.online, now),
            deliveries_tab: self.deliveries_tab(now),
            saved_state_tab: self.saved_state_tab(&name, now),
            inspector: self.inspector(cx, now),
            inspector_open: true,
            confirming_delete: self.confirming_delete,
            delete_confirm_message: format!(
                "Delete “{name}”? It stops firing. Its runs and threads stay{}.",
                if self.saved.count().is_some() {
                    ", and its saved state is deleted"
                } else {
                    ""
                }
            ),
            name,
            enabled: automation.is_some_and(|s| s.enabled),
            description: item.map(|i| i.description.clone()).unwrap_or_default(),
            timezone: draft.map(|d| d.timezone.clone()).unwrap_or_default(),
            next_run_label: automation.map_or_else(String::new, |s| {
                if pending {
                    AWAITING_APPROVAL.to_owned()
                } else {
                    next_run_label(&s.draft.spec, s.enabled, s.next_fire_at.map(|t| t.0), now)
                }
            }),
            created_by_label: by_agent.then(|| "Created by an agent".to_owned()),
            approval_pending: pending,
            approval_note: pending.then(|| {
                if runs_command {
                    "An agent made this automation. It stays off and cannot run, not even with Run \
                     now, until you approve it. Read the command first."
                } else {
                    "An agent made this automation. It stays off and cannot run, not even with Run \
                     now, until you approve it. Read the prompt and the access first."
                }
                .to_owned()
            }),
            approval_banner: pending.then(|| self.approval_banner(cx, change.as_deref())),
            runs_empty: (runs.is_empty() && !self.runs_loading && self.loaded_once)
                .then(|| self.runs_empty(block.as_deref(), now)),
            can_approve: pending && change.is_none(),
            approve_disabled_reason: if pending { change.clone() } else { None },
            next_run_ms: automation
                .filter(|s| s.enabled)
                .and_then(|s| s.next_fire_at)
                .map(|t| t.0),
            last_run_label: item.and_then(|i| i.last_run.as_ref()).map(|run| {
                let last = last_run_view(run, now);
                format!("{} {}", last.status_label, last.when_label)
            }),
            prompt: draft.map(|d| d.prompt.clone()).unwrap_or_default(),
            destination_label: draft.map_or_else(String::new, |d| {
                match d.destination {
                    Destination::NewChat => "A new thread each run",
                    Destination::Chat => "Continues one thread",
                }
                .to_owned()
            }),
            chat_id: automation.and_then(|s| s.chat_id).map(|id| id.to_string()),
            repository_name,
            workspace_label,
            workspace_detail,
            driver_name: draft.map_or_else(String::new, |d| {
                caps.map_or_else(|| d.driver.clone(), |c| c.name.clone())
            }),
            model_label: draft.map_or_else(String::new, |d| match &d.model {
                Some(model) => caps
                    .and_then(|c| c.models.iter().find(|m| &m.id == model))
                    .map_or_else(|| model.clone(), |m| m.name.clone()),
                None => "Default".to_owned(),
            }),
            effort_label: draft
                .and_then(|d| d.effort.clone())
                .unwrap_or_else(|| "Default".to_owned()),
            access_label: draft.map_or_else(String::new, |d| access_text(d.access).0.to_owned()),
            misfire_label: draft.map_or_else(String::new, |d| misfire_label(d.misfire).to_owned()),
            timeout_label: draft.map_or_else(String::new, |d| timeout_label(d.timeout_minutes)),
            allowed_commands: draft.map_or_else(Vec::new, |d| d.allowed_commands.clone()),
            runs_on: "Runs on this Mac".to_owned(),
            imported_note: imported_cron.as_ref().map(|_| {
                "Imported from v1 with a timing that could not be translated. Set a new timing, \
                 then enable it."
                    .to_owned()
            }),
            imported_cron,
            has_more_runs: self.next.is_some(),
            can_load_more_runs: self.next.is_some() && self.online && !self.runs_loading,
            runs_empty_message: (runs.is_empty() && !self.runs_loading).then(|| {
                if self.loaded_once {
                    "No runs yet.".to_owned()
                } else {
                    "Loading runs…".to_owned()
                }
            }),
            runs,
            runs_loading: self.runs_loading,
            can_run_now: block.is_none() && !pending,
            run_now_disabled_reason: block
                .clone()
                .or_else(|| pending.then(|| APPROVE_FIRST.to_owned())),
            can_edit: change.is_none(),
            edit_disabled_reason: change.clone(),
            can_toggle: toggle_block.is_none(),
            toggle_disabled_reason: toggle_block,
            can_duplicate: change.is_none(),
            duplicate_disabled_reason: change.clone(),
            can_delete: change.is_none(),
            delete_disabled_reason: change,
            working: self.working.is_some(),
            loading: self.loading,
            not_found: self.not_found,
            stale: !self.online,
            banner_tone: if self.error.is_some() || self.not_found {
                Tone::Danger
            } else {
                Tone::Neutral
            },
            banner: if self.not_found {
                Some("That automation no longer exists".to_owned())
            } else {
                self.error.clone()
            },
        }
    }

    /// `block` stops everything; `change` also stops what alters the automation.
    fn toolbar(
        &self,
        name: &str,
        block: Option<&str>,
        change: Option<&str>,
        pending: bool,
    ) -> RouteToolbarView {
        let id = self.automation_id.to_string();
        let gate = |action: ToolbarActionView, reason: Option<&str>| match reason {
            Some(reason) => action.disabled(reason),
            None => action,
        };
        let primary = if pending {
            gate(
                ToolbarActionView::new("Approve", Intent::ApproveAutomation),
                change,
            )
        } else {
            gate(
                ToolbarActionView::new("Run now", Intent::RunAutomationNow),
                block,
            )
        };
        RouteToolbarView {
            breadcrumb: Some(BreadcrumbView::new(
                vec![CrumbView::new(
                    "Automations",
                    Intent::OpenTab {
                        tab: Tab::Automations,
                    },
                )],
                name,
            )),
            secondary: vec![
                gate(
                    ToolbarActionView::new(
                        "Edit",
                        Intent::OpenAutomationEditor {
                            automation_id: Some(id),
                        },
                    ),
                    change,
                ),
                gate(
                    ToolbarActionView::new("Duplicate", Intent::DuplicateAutomation),
                    change,
                ),
            ],
            more: vec![gate(
                ToolbarActionView::new("Delete", Intent::DeleteAutomation),
                change,
            )],
            primary: Some(PrimaryActionView::new(primary)),
            ..RouteToolbarView::default()
        }
    }

    /// What the run next in line waits for, whole: the runs table has room for its first words only.
    fn run_wait_note(&self) -> Option<String> {
        let last = self.item.as_ref().and_then(|i| i.last_run.as_ref());
        // Newest first, so the last one that waits goes next.
        let next = self.runs.iter().rev().chain(last).find_map(wait_note)?;
        Some(format!("{next}."))
    }

    fn next_run_pill(&self, now: i64) -> AutomationNoteView {
        let Some(automation) = self.item.as_ref().map(|i| &i.automation) else {
            return AutomationNoteView {
                text: String::new(),
                tone: Tone::Neutral,
            };
        };
        let last = self.item.as_ref().and_then(|i| i.last_run.as_ref());
        let mut open = self.runs.iter().chain(last).filter(|r| r.status.is_open());
        let (running, waiting) = (
            open.clone().any(|r| wait_note(r).is_none()),
            open.next().is_some(),
        );
        let (text, tone) = if self.is_pending() {
            (AWAITING_APPROVAL.to_owned(), Tone::Warning)
        } else if running {
            ("Running now".to_owned(), Tone::Active)
        } else if waiting {
            ("Waiting its turn".to_owned(), Tone::Neutral)
        } else {
            let tone = if automation.enabled && automation.next_fire_at.is_some() {
                Tone::Active
            } else {
                Tone::Neutral
            };
            (
                next_run_label(
                    &automation.draft.spec,
                    automation.enabled,
                    automation.next_fire_at.map(|t| t.0),
                    now,
                ),
                tone,
            )
        };
        AutomationNoteView { text, tone }
    }

    fn meta(&self, cx: &Context<'_>, now: i64) -> Vec<String> {
        let Some(item) = self.item.as_ref() else {
            return Vec::new();
        };
        let draft = &item.automation.draft;
        let repository = repository_name(cx, &draft.workspace);
        let mut meta = vec![timing_in(&draft.spec, &repository)];
        // A zone says nothing about a length of time, or about what starts at no time.
        if !matches!(draft.spec, AutomationSpec::Interval { .. })
            && draft.spec.outside_trigger().is_none()
        {
            meta.push(draft.timezone.clone());
        }
        // The timing of one that issues or pull requests start names it.
        if !draft.spec.watches_items() {
            meta.push(repository);
        }
        if draft.command().is_some() {
            meta.push("Runs a command".to_owned());
        } else {
            let agent = agent_text(cx, draft.driver.as_str(), draft.model.as_deref());
            meta.push(
                [Some(agent.0), agent.1, draft.effort.clone()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" \u{b7} "),
            );
        }
        meta.push(item.last_run.as_ref().map_or_else(
            || "Never run".to_owned(),
            |run| {
                let when = last_run_view(run, now).when_label;
                if wait_note(run).is_some() {
                    format!("Queued {when}")
                } else {
                    format!("Last ran {when}")
                }
            },
        ));
        if let Some(watch) = self.watch() {
            meta.push(last_checked(watch, now));
        }
        meta
    }

    fn tabs(&self) -> Vec<UnderlineTabView> {
        AutomationDetailTab::ALL
            .into_iter()
            .filter(|tab| match tab {
                AutomationDetailTab::Deliveries => self.is_webhook(),
                AutomationDetailTab::SavedState => self.saved.count().is_some(),
                _ => true,
            })
            .map(|tab| {
                let selected = tab == self.tab;
                match tab {
                    AutomationDetailTab::Runs => {
                        let count = u32::try_from(self.runs.len()).unwrap_or(u32::MAX);
                        let view = UnderlineTabView::new(tab.label(), Some(count), selected);
                        if self.next.is_some() {
                            view.with_count_label(format!("{count}+"))
                        } else {
                            view
                        }
                    }
                    // Counted once the list has loaded: the same rows the tab shows.
                    AutomationDetailTab::Worktrees => UnderlineTabView::new(
                        tab.label(),
                        self.worktrees.is_loaded().then(|| {
                            u32::try_from(self.worktrees.rows().len()).unwrap_or(u32::MAX)
                        }),
                        selected,
                    ),
                    AutomationDetailTab::Deliveries => UnderlineTabView::new(
                        tab.label(),
                        self.deliveries
                            .loaded
                            .then(|| u32::try_from(self.deliveries.rows.len()).unwrap_or(u32::MAX)),
                        selected,
                    ),
                    AutomationDetailTab::SavedState => {
                        UnderlineTabView::new(tab.label(), self.saved.count(), selected)
                    }
                    AutomationDetailTab::Prompt if self.command().is_some() => {
                        UnderlineTabView::new(COMMAND_TAB, None, selected)
                    }
                    AutomationDetailTab::Prompt => {
                        UnderlineTabView::new(tab.label(), None, selected)
                    }
                }
            })
            .collect()
    }

    /// The Prompt tab. Whether a mentioned file exists is not shown: the file index covers a
    /// checkout's working tree, not the base branch a new worktree starts from.
    fn prompt_tab(&self, block: Option<&str>) -> AutomationPromptView {
        let command = self.command();
        let prompt = command.unwrap_or_else(|| {
            self.item
                .as_ref()
                .map_or("", |i| i.automation.draft.prompt.as_str())
        });
        let title = if command.is_some() {
            COMMAND_TAB
        } else {
            AutomationDetailTab::Prompt.label()
        };
        let noun = title.to_lowercase();
        let mut files: Vec<AutomationMentionedFileView> = Vec::new();
        // An `@` in a shell line is not a mention.
        let mentioned = if command.is_some() {
            Vec::new()
        } else {
            mentions(prompt, false)
        };
        for mention in mentioned {
            if !files.iter().any(|f| f.path == mention.path) {
                files.push(AutomationMentionedFileView {
                    icon: file_icon(&mention.path),
                    path: mention.path,
                });
            }
        }
        let empty_message = prompt.trim().is_empty().then(|| {
            if self.item.is_some() {
                "This automation has no prompt.".to_owned()
            } else {
                "Loading…".to_owned()
            }
        });
        let copy = ToolbarActionView::new(
            "Copy",
            Intent::CopyText {
                text: prompt.to_owned(),
                label: noun.clone(),
            },
        );
        let edit = ToolbarActionView::new(
            format!("Edit {noun}"),
            Intent::OpenAutomationEditor {
                automation_id: Some(self.automation_id.to_string()),
            },
        );
        AutomationPromptView {
            title: title.to_owned(),
            command: command.map(str::to_owned),
            segments: if command.is_some() {
                Vec::new()
            } else {
                prompt_segments(prompt)
            },
            copy: if empty_message.is_some() {
                copy.disabled("There is no prompt to copy.")
            } else {
                copy
            },
            edit: match (block, self.item.is_some()) {
                (Some(reason), _) => edit.disabled(reason),
                (None, false) => edit.disabled("The automation is still loading."),
                (None, true) => edit,
            },
            empty_message,
            files_title: format!("Files it mentions · {}", files.len()),
            files,
        }
    }

    /// The banner while an agent-made automation waits for approval. A command's shows everything
    /// the approval covers, and says what it does not (plan 735b50a9, C5).
    fn approval_banner(&self, cx: &Context<'_>, block: Option<&str>) -> AutomationRunsWarningView {
        let gate = |action: ToolbarActionView| match block {
            Some(reason) => action.disabled(reason),
            None => action,
        };
        let approve = gate(ToolbarActionView::new("Approve", Intent::ApproveAutomation));
        let delete = gate(ToolbarActionView::new("Delete", Intent::DeleteAutomation));
        let draft = self.item.as_ref().map(|item| &item.automation.draft);
        if let Some(draft) = draft
            && let Some(command) = draft.command()
        {
            return AutomationRunsWarningView {
                title: "An agent made this automation, which runs a command".to_owned(),
                message: "It stays off and cannot run, not even with Run now, until you approve \
                          it. The command runs with your full permissions."
                    .to_owned(),
                tone: Tone::Warning,
                command: Some(command.to_owned()),
                rows: vec![
                    PropertyRowView::new("Folder", folder_text(cx, &draft.workspace)),
                    PropertyRowView::new("Trigger", trigger_text(draft)),
                    PropertyRowView::new("Agents it starts", access_text(draft.agent_access).0),
                ],
                note: Some(APPROVAL_COVERS.to_owned()),
                actions: vec![approve, delete],
            };
        }
        AutomationRunsWarningView {
            command: None,
            rows: Vec::new(),
            note: None,
            title: "An agent made this automation".to_owned(),
            message: "It stays off and cannot run, not even with Run now, until you approve it. \
                      Read the prompt and check where it runs and what it may do first."
                .to_owned(),
            tone: Tone::Warning,
            actions: vec![
                ToolbarActionView::new(
                    "Read the prompt",
                    Intent::AutomationDetail {
                        input: AutomationDetailInput::SetTab {
                            tab: AutomationDetailTab::Prompt,
                        },
                    },
                ),
                approve,
                delete,
            ],
        }
    }

    /// The Runs tab before the first run.
    fn runs_empty(&self, block: Option<&str>, now: i64) -> AutomationRunsEmptyView {
        let automation = self.item.as_ref().map(|i| &i.automation);
        let try_it = "Run it now to see what it does.";
        let message = match automation {
            _ if self.is_pending() => "Nothing runs until you approve it.".to_owned(),
            Some(s) if !s.enabled => {
                format!("It is paused, so nothing runs on its own. {try_it}")
            }
            Some(s) if s.draft.spec.watches_items() => {
                format!(
                    "It starts by itself: {}.",
                    lower_first(&describe(&s.draft.spec))
                )
            }
            Some(s) => match s.next_fire_at {
                Some(at) => format!(
                    "The first run is {} ({}). {try_it}",
                    relative_time(now, at.0),
                    describe(&s.draft.spec)
                ),
                None => format!("No run is coming on its own. {try_it}"),
            },
            None => String::new(),
        };
        let action = (!self.is_pending()).then(|| {
            let run = ToolbarActionView::new("Run now", Intent::RunAutomationNow);
            match block {
                Some(reason) => run.disabled(reason),
                None => run,
            }
        });
        AutomationRunsEmptyView {
            title: "No runs yet".to_owned(),
            message,
            action,
        }
    }

    /// The warning while the check for new issues or pull requests fails: the reason, which says
    /// what to do, and when it last worked.
    fn watch_warning(&self, now: i64) -> Option<AutomationRunsWarningView> {
        let watch = self.watch()?;
        let error = watch.error.as_ref()?;
        let spec = &self.item.as_ref()?.automation.draft.spec;
        let kind = AutomationItemKind::of(spec)?;
        let noun = kind.noun();
        let worked = watch.succeeded_at.map_or_else(
            || "It has not worked since the automation was turned on.".to_owned(),
            |at| format!("It last worked {}.", relative_time(now, at.0)),
        );
        // A computer that is offline needs no setting.
        let actions = if watch.offline {
            Vec::new()
        } else {
            let (label, page) = match kind {
                AutomationItemKind::Issue => ("Issue tracker settings", SettingsPage::Issues),
                AutomationItemKind::PullRequest => {
                    ("Source control settings", SettingsPage::SourceControl)
                }
            };
            vec![ToolbarActionView::new(
                label,
                Intent::OpenSettingsPage { page },
            )]
        };
        Some(AutomationRunsWarningView {
            title: format!("Could not check for new {noun}s"),
            message: error.clone(),
            tone: if watch.offline {
                Tone::Neutral
            } else {
                Tone::Warning
            },
            command: None,
            rows: Vec::new(),
            note: Some(format!(
                "{}. {worked} It tries again by itself and then finds the {noun}s opened meanwhile.",
                last_checked(watch, now)
            )),
            actions,
        })
    }

    /// The issues or pull requests that wait because of a limit, in a line.
    fn waiting_note(&self) -> Option<String> {
        let watch = self.watch()?;
        let limit = watch.held_by?;
        let spec = &self.item.as_ref()?.automation.draft.spec;
        let noun = AutomationItemKind::of(spec)?.noun();
        let waiting = match watch.waiting {
            0 => return None,
            1 => format!("1 {noun} waits for a run"),
            n => format!("{n} {noun}s wait for a run"),
        };
        Some(match limit {
            ItemLimit::PerHour { runs } => {
                format!("{waiting}: at most {runs} start in an hour.")
            }
            ItemLimit::Waiting { runs } => {
                format!("{waiting}: {runs} runs already wait their turn.")
            }
        })
    }

    /// The warning when the automation's newest run settled with tool calls refused.
    fn runs_warning(&self, block: Option<&str>) -> Option<AutomationRunsWarningView> {
        let last = self.item.as_ref()?.last_run.as_ref()?;
        if last.permission_denials == 0 || last.status.is_open() {
            return None;
        }
        let calls = match last.permission_denials {
            1 => "1 tool call".to_owned(),
            n => format!("{n} tool calls"),
        };
        let mut actions = Vec::new();
        if let Some(chat_id) = last.chat_id {
            actions.push(ToolbarActionView::new(
                "Open thread",
                Intent::OpenChat {
                    chat_id: Some(chat_id.to_string()),
                },
            ));
        }
        let edit = ToolbarActionView::new(
            "Edit allowed commands",
            Intent::OpenAutomationEditor {
                automation_id: Some(self.automation_id.to_string()),
            },
        );
        actions.push(match block {
            Some(reason) => edit.disabled(reason),
            None => edit,
        });
        let refused = &last.refused_commands;
        let message = if refused.is_empty() {
            "The agent was refused permission, so part of the work did not happen, whatever the \
             run reported. Open the thread to see which command, then add it to the automation's \
             allowed commands or give it more access."
        } else {
            "Nobody answered these in time, so they were refused and part of the work did not \
             happen, whatever the run reported. Add what the run needs to the automation's allowed \
             commands or give it more access."
        };
        let note = match last.refused_unnamed() {
            _ if refused.is_empty() => None,
            0 => None,
            1 => Some("1 more call was refused. Open the thread to see it.".to_owned()),
            n => Some(format!(
                "{n} more calls were refused. Open the thread to see them."
            )),
        };
        Some(AutomationRunsWarningView {
            command: (!refused.is_empty()).then(|| refused.join("\n")),
            rows: Vec::new(),
            note,
            title: format!("The last run had {calls} blocked"),
            message: message.to_owned(),
            tone: Tone::Warning,
            actions,
        })
    }

    fn inspector(&self, cx: &Context<'_>, now: i64) -> Vec<AutomationInspectorSectionView> {
        let Some(automation) = self.item.as_ref().map(|i| &i.automation) else {
            return Vec::new();
        };
        let draft = &automation.draft;
        let section = |title: &str, rows: Vec<PropertyRowView>| AutomationInspectorSectionView {
            title: title.to_owned(),
            rows,
        };

        let next_runs = if self.is_pending() {
            vec![PropertyRowView::new("", AWAITING_APPROVAL).muted()]
        } else if !automation.enabled {
            vec![PropertyRowView::new("", "None while it is off").muted()]
        } else if automation.draft.spec == AutomationSpec::Webhook {
            vec![PropertyRowView::new("", "When a delivery arrives").muted()]
        } else if automation.draft.spec.watches_items() {
            vec![PropertyRowView::new("", describe(&automation.draft.spec)).muted()]
        } else {
            match &self.next_runs {
                NextRuns::Waiting => vec![PropertyRowView::new("", "Loading…").muted()],
                NextRuns::Failed => {
                    vec![PropertyRowView::new("", "Could not work them out").muted()]
                }
                NextRuns::Loaded(fires) if fires.is_empty() => {
                    vec![PropertyRowView::new("", "No more runs").muted()]
                }
                NextRuns::Loaded(fires) => fires
                    .iter()
                    .take(NEXT_RUNS_SHOWN)
                    .map(|&at| PropertyRowView::at(relative_time(now, at), at))
                    .collect(),
            }
        };

        let mut place = vec![PropertyRowView::new(
            "Repository",
            repository_name(cx, &draft.workspace),
        )];
        place.extend(workspace_rows(cx, &draft.workspace));
        let runs_command = draft.command().is_some();
        if !runs_command {
            let mut thread = PropertyRowView::new("Thread", destination_label(draft.destination));
            if draft.destination == Destination::Chat
                && let Some(chat_id) = automation.chat_id
            {
                thread = thread.with_link(Intent::OpenChat {
                    chat_id: Some(chat_id.to_string()),
                });
            }
            place.push(thread);
        }

        let (driver, model) = agent_text(cx, &draft.driver, draft.model.as_deref());
        let agent = vec![
            PropertyRowView::new("Agent", driver),
            PropertyRowView::new("Model", model.unwrap_or_else(|| "Default".to_owned())),
            PropertyRowView::new(
                "Effort",
                draft.effort.clone().unwrap_or_else(|| "Default".to_owned()),
            ),
            PropertyRowView::new("Access", access_text(draft.access).0),
            PropertyRowView::or_none("Allowed commands", Some(&draft.allowed_commands.join("\n"))),
        ];

        let command = vec![
            PropertyRowView::new("If interrupted", if_interrupted_label(draft.if_interrupted)),
            PropertyRowView::new("Agents it starts", access_text(draft.agent_access).0),
        ];

        let mut options = vec![
            PropertyRowView::new("Already running", overlap_label(draft.overlap)),
            PropertyRowView::new("Timeout", timeout_label(draft.timeout_minutes)),
            PropertyRowView::new(
                "Notify",
                if draft.notify_on_success {
                    "Every run"
                } else {
                    "Failures and usage limits"
                },
            ),
        ];
        // Nothing is missed when issues or pull requests start it: they are found later.
        if !draft.spec.watches_items() {
            options.insert(
                0,
                PropertyRowView::new("Missed run", misfire_label(draft.misfire)),
            );
        }
        if !draft.tags.is_empty() {
            options.push(PropertyRowView::new("Tags", draft.tags.join(", ")));
        }
        // Only an automation that makes a worktree per run keeps any.
        if matches!(draft.workspace, Workspace::NewWorktree { .. }) {
            options.push(PropertyRowView::new(
                "Keep worktrees",
                keep_label(draft.keep_worktrees, draft.keep_days),
            ));
        }
        options.push(PropertyRowView::new("Runs on", "This Mac"));

        let mut sections = vec![section("Next runs", next_runs)];
        let mut watches = item_rows(&draft.spec);
        if let Some(watch) = self.watch() {
            watches.push(match watch.checked_at {
                Some(at) => PropertyRowView::new("Last checked", relative_time(now, at.0)),
                None => PropertyRowView::new("Last checked", "Not yet").muted(),
            });
        }
        if !watches.is_empty() {
            sections.push(section("Starts on", watches));
        }
        sections.extend([
            section("Where it runs", place),
            if runs_command {
                section("Command", command)
            } else {
                section("Agent", agent)
            },
            section("Options", options),
        ]);
        sections
    }
}

/// Whether `run` has a view of its own: a command run that was not skipped.
pub(crate) fn opens_run(run: &AutomationRun) -> bool {
    run.command.is_some() && run.status != AutomationRunStatus::Skipped
}

pub(crate) fn cost_label(usd: f64) -> String {
    if usd > 0.0 && usd < 0.01 {
        "<$0.01".to_owned()
    } else {
        format!("${usd:.2}")
    }
}

/// "Checked 1 min ago".
fn last_checked(watch: &ItemWatchStatus, now: i64) -> String {
    watch.checked_at.map_or_else(
        || "Not checked yet".to_owned(),
        |at| format!("Checked {}", relative_time(now, at.0)),
    )
}

/// The misfire policy in words, with the rule it follows (D8).
pub(crate) const fn misfire_label(policy: MisfirePolicy) -> &'static str {
    match policy {
        MisfirePolicy::RunOnce => "Run once if missed (up to an hour late)",
        MisfirePolicy::Skip => "Skip missed runs",
    }
}

pub(crate) fn timeout_label(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// The trigger's tone: a run the clock started is neutral, one a person or a catch-up started
/// stands out.
pub(crate) const fn trigger_tone(trigger: AutomationRunTrigger) -> Tone {
    match trigger {
        AutomationRunTrigger::Schedule => Tone::Neutral,
        AutomationRunTrigger::RunNow
        | AutomationRunTrigger::Webhook
        | AutomationRunTrigger::Issue
        | AutomationRunTrigger::PullRequest => Tone::Active,
        AutomationRunTrigger::CatchUp | AutomationRunTrigger::Resume => Tone::Warning,
    }
}

const fn destination_label(destination: Destination) -> &'static str {
    match destination {
        Destination::NewChat => "A new thread each run",
        Destination::Chat => "Continues one thread",
    }
}

/// "Last 5", "Last 5, up to 30 days".
fn keep_label(keep: u32, days: Option<u32>) -> String {
    match days {
        Some(1) => format!("Last {keep}, up to 1 day"),
        Some(days) => format!("Last {keep}, up to {days} days"),
        None => format!("Last {keep}"),
    }
}

fn repository_name(cx: &Context<'_>, workspace: &Workspace) -> String {
    cx.catalog
        .repository(workspace.repository_id())
        .map_or_else(|| "Unknown repository".to_owned(), |r| r.name.clone())
}

/// The agent's name and, when the automation names one, its model's.
fn agent_text(cx: &Context<'_>, driver: &str, model: Option<&str>) -> (String, Option<String>) {
    let caps = cx
        .setup
        .and_then(|setup| setup.capabilities.iter().find(|c| c.id == driver));
    let name = caps.map_or_else(|| driver.to_owned(), |c| c.name.clone());
    let model = model.map(|model| {
        caps.and_then(|c| c.models.iter().find(|m| m.id == model))
            .map_or_else(|| model.to_owned(), |m| m.name.clone())
    });
    (name, model)
}

/// The inspector's rows for the workspace: a new worktree and what it branches from, or the
/// checkout and its path.
fn workspace_rows(cx: &Context<'_>, workspace: &Workspace) -> Vec<PropertyRowView> {
    let (_, label, detail) = workspace_text(cx, workspace);
    let detail = detail.map(|d| d.strip_prefix("from ").map_or(d.clone(), str::to_owned));
    let detail_label = match workspace {
        Workspace::NewWorktree { .. } => "Based on",
        Workspace::Checkout { .. } => "Path",
    };
    vec![
        PropertyRowView::new("Workspace", label),
        PropertyRowView::or_none(detail_label, detail.as_deref()),
    ]
}

/// `text` to go on a sentence with.
fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(chars).collect()
    })
}

/// The inspector's rows for which issues or pull requests start it; none for another trigger.
fn item_rows(spec: &AutomationSpec) -> Vec<PropertyRowView> {
    let (AutomationSpec::IssueOpened { authors, labels }
    | AutomationSpec::PullRequestOpened {
        authors, labels, ..
    }) = spec
    else {
        return Vec::new();
    };
    let authors = match authors {
        ItemAuthors::Me => "Only you".to_owned(),
        ItemAuthors::MeAnd { names } if names.is_empty() => "Only you".to_owned(),
        ItemAuthors::MeAnd { names } => format!("You, {}", names.join(", ")),
        ItemAuthors::Anyone => "Anyone".to_owned(),
    };
    let labels = if labels.is_empty() {
        "Any, or none".to_owned()
    } else {
        labels.join(" or ")
    };
    let mut rows = vec![
        PropertyRowView::new("Opened by", authors),
        PropertyRowView::new("Labels", labels),
    ];
    if let AutomationSpec::PullRequestOpened {
        check_out,
        from_forks,
        ..
    } = spec
    {
        rows.push(PropertyRowView::new(
            "Checks out",
            match (check_out, from_forks) {
                (false, _) => "The base branch",
                (true, false) => "The pull request, not from forks",
                (true, true) => "The pull request, also from forks",
            },
        ));
    }
    rows
}

/// Where a run works, in full: "/dev/apex", or "A new worktree of apex each run, from origin/main
/// (latest)".
fn folder_text(cx: &Context<'_>, workspace: &Workspace) -> String {
    let (repository, label, detail) = workspace_text(cx, workspace);
    match (workspace, detail) {
        (Workspace::NewWorktree { .. }, Some(from)) => {
            format!("A new worktree of {repository} each run, {from}")
        }
        (_, Some(path)) => path,
        (_, None) => format!("{label} of {repository}"),
    }
}

/// What starts it, with its zone: "Weekdays at 09:00 (Europe/London)".
fn trigger_text(draft: &AutomationDraft) -> String {
    let when = describe(&draft.spec);
    match draft.spec {
        AutomationSpec::Interval { .. } => when,
        _ if draft.spec.outside_trigger().is_some() => when,
        _ => format!("{when} ({})", draft.timezone),
    }
}

/// The repository's name, the workspace in words, and its detail line.
fn workspace_text(cx: &Context<'_>, workspace: &Workspace) -> (String, String, Option<String>) {
    let repository = cx.catalog.repository(workspace.repository_id());
    let name = repository.map_or_else(|| "Unknown repository".to_owned(), |r| r.name.clone());
    match workspace {
        Workspace::NewWorktree { base_branch, .. } => {
            let from = match base_branch {
                Some(branch) => format!("from {branch}"),
                None => format!(
                    "from origin/{} (latest)",
                    repository
                        .and_then(|r| r.default_branch.as_deref())
                        .unwrap_or("the default branch")
                ),
            };
            (name, "New worktree each run".to_owned(), Some(from))
        }
        Workspace::Checkout { checkout_id, .. } => {
            let checkout = cx
                .setup
                .and_then(|s| s.checkouts.iter().find(|c| c.id == *checkout_id));
            match checkout {
                Some(c) => (
                    name,
                    format!("Checkout: {}", c.display_name),
                    Some(c.path.clone()),
                ),
                None => (name, "Checkout".to_owned(), None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{
        AutomationRunStatus, ChatId, ChatTurnId, Checkout, CheckoutId, CheckoutKind, Repository,
        RepositoryId, UnixMillis,
    };

    use super::*;
    use crate::automations::run_status_label;
    use crate::automations::tests::{NOW, item, run};

    const HOUR: i64 = 3_600_000;

    pub(super) fn screen(known: Option<AutomationListItem>) -> AutomationDetailScreen {
        let id = known
            .as_ref()
            .map_or_else(AutomationId::new_v7, |i| i.automation.id);
        let mut screen = AutomationDetailScreen::new(id, known);
        screen.set_online(true);
        screen
    }

    pub(super) fn view(screen: &AutomationDetailScreen) -> AutomationDetailView {
        let catalog = Catalog::default();
        screen.view(&Context {
            catalog: &catalog,
            setup: None,
            thread: &|_| None,
            clock: &Clock::fixed(NOW),
        })
    }

    #[test]
    fn opening_loads_the_automation_and_its_runs_and_each_run_opens_its_chat() {
        let one = item("Daily digest", NOW - HOUR, true);
        let id = one.automation.id;
        let mut screen = screen(Some(one.clone()));
        assert_eq!(
            screen.update(Event::Opened),
            [
                Effect::LoadAutomation { automation_id: id },
                Effect::LoadAutomationRuns {
                    automation_id: id,
                    after: None,
                    generation: 1
                },
                Effect::PreviewAutomationRuns {
                    automation_id: id,
                    spec: one.automation.draft.spec.clone(),
                    timezone: one.automation.draft.timezone.clone(),
                },
                Effect::LoadAutomationWorktrees {
                    token: 1,
                    scope: Some(id)
                },
                Effect::LoadSavedState {
                    automation_id: id,
                    token: 1
                },
            ]
        );
        let (chat, turn) = (ChatId::new_v7(), ChatTurnId::new_v7());
        let mut done = run(id, AutomationRunStatus::Completed, None);
        done.chat_id = Some(chat);
        done.turn_id = Some(turn);
        done.trigger = AutomationRunTrigger::CatchUp;
        done.cost_usd = Some(0.1234);
        let mut skipped = run(
            id,
            AutomationRunStatus::Skipped,
            Some("the previous run was still running"),
        );
        skipped.started_at = None;
        skipped.finished_at = None;
        let effects = screen.update(Event::RunsLoaded {
            generation: 1,
            more: false,
            page: Page {
                items: vec![done.clone(), skipped],
                next: None,
            },
        });
        assert_eq!(effects, [], "the cost comes on the run: no chat is read");
        let v = view(&screen);
        let [first, second] = v.runs.as_slice() else {
            panic!("two runs");
        };
        assert_eq!(first.status_label, "Completed");
        assert_eq!(first.trigger_label, "Catch-up");
        assert_eq!(first.when_label, "2 h ago");
        assert_eq!(first.duration_label.as_deref(), Some("1m 30s"));
        assert_eq!(first.cost_label.as_deref(), Some("$0.12"));
        assert!(first.can_open_chat);
        assert_eq!(first.chat_id, Some(chat.to_string()));
        assert_eq!(second.status_label, "Skipped");
        assert_eq!(
            second.reason.as_deref(),
            Some("the previous run was still running")
        );
        assert!(!second.can_open_chat);
        assert_eq!(second.duration_label, None);
        assert_eq!(v.description, one.description);
        assert_eq!(v.next_run_label, "Next run in 3 h");
        assert_eq!(v.runs_on, "Runs on this Mac");
        assert_eq!(v.destination_label, "A new thread each run");
    }

    #[test]
    fn an_automation_an_agent_made_waits_for_approval() {
        let mut waiting = item("Agent's", NOW - HOUR, false);
        waiting.automation.created_via = AutomationCreatedVia::Mcp;
        waiting.automation.approval_state = ApprovalState::Pending;
        let id = waiting.automation.id;
        let mut screen = screen(Some(waiting));
        let v = view(&screen);
        assert!(v.approval_pending);
        assert_eq!(v.created_by_label.as_deref(), Some("Created by an agent"));
        assert_eq!(v.next_run_label, "Waiting for your approval");
        assert!(v.approval_note.is_some());
        assert!(v.can_approve);
        // It can be neither switched on nor run before it is approved.
        assert!(!v.can_toggle && !v.can_run_now);
        assert!(v.run_now_disabled_reason.is_some());
        assert_eq!(screen.update(Event::RunNowTapped), []);
        assert_eq!(
            screen.update(Event::ApproveTapped),
            [Effect::WriteAutomation {
                automation_id: id,
                write: AutomationWrite::Approve
            }]
        );
        assert!(!view(&screen).can_approve, "one approval in flight");

        // Approved: the marker and the button go, and it runs.
        let mut approved = item("Agent's", NOW - HOUR, true);
        approved.automation.id = id;
        approved.automation.created_via = AutomationCreatedVia::Mcp;
        screen.update(Event::Written {
            item: Some(approved),
        });
        let v = view(&screen);
        assert!(!v.approval_pending && !v.can_approve && v.approval_note.is_none());
        assert!(v.can_toggle && v.can_run_now);
        assert_eq!(v.created_by_label.as_deref(), Some("Created by an agent"));
        assert_eq!(
            screen.update(Event::ApproveTapped),
            [],
            "nothing to approve"
        );
    }

    #[test]
    fn waiting_for_approval_is_a_banner_with_read_the_prompt_approve_and_delete() {
        let mut waiting = item("Agent's", NOW - HOUR, false);
        waiting.automation.created_via = AutomationCreatedVia::Mcp;
        waiting.automation.approval_state = ApprovalState::Pending;
        let mut screen = screen(Some(waiting));
        let banner = view(&screen).approval_banner.expect("the approval banner");
        assert_eq!(banner.tone, Tone::Warning);
        assert_eq!(
            banner
                .actions
                .iter()
                .map(|a| (a.label.as_str(), &a.intent))
                .collect::<Vec<_>>(),
            [
                (
                    "Read the prompt",
                    &Intent::AutomationDetail {
                        input: AutomationDetailInput::SetTab {
                            tab: AutomationDetailTab::Prompt,
                        },
                    }
                ),
                ("Approve", &Intent::ApproveAutomation),
                ("Delete", &Intent::DeleteAutomation),
            ]
        );
        assert!(banner.actions.iter().all(ToolbarActionView::enabled));

        // Read the prompt switches to the Prompt tab.
        screen.update(Event::Input(AutomationDetailInput::SetTab {
            tab: AutomationDetailTab::Prompt,
        }));
        assert_eq!(view(&screen).tab, AutomationDetailTab::Prompt);

        // Offline, Approve and Delete say why they cannot be used; reading still works.
        screen.set_online(false);
        let banner = view(&screen).approval_banner.expect("the approval banner");
        let enabled: Vec<bool> = banner
            .actions
            .iter()
            .map(ToolbarActionView::enabled)
            .collect();
        assert_eq!(enabled, [true, false, false]);

        // An approved automation has no banner.
        let approved = screen_with_runs(item("Mine", NOW - HOUR, true), Vec::new());
        assert_eq!(view(&approved).approval_banner, None);
    }

    fn command_item(line: &str) -> AutomationListItem {
        let mut item = item("Agent's", NOW - HOUR, false);
        item.automation.created_via = AutomationCreatedVia::Mcp;
        item.automation.approval_state = ApprovalState::Pending;
        item.automation.draft.action = ot_client::domain::AutomationAction::Command {
            command: line.to_owned(),
        };
        item.automation.draft.prompt = String::new();
        item.automation.draft.driver = String::new();
        item
    }

    #[test]
    fn approving_a_command_shows_all_of_it_where_and_when_and_what_is_not_covered() {
        let line = format!(
            "python3 scripts/triage.py {}",
            "--label needs-triage ".repeat(40)
        );
        let waiting = command_item(&line);
        let checkout = waiting
            .automation
            .draft
            .workspace
            .checkout_id()
            .expect("a checkout");
        let screen = screen(Some(waiting.clone()));
        let setup = AutomationSetup {
            capabilities: Vec::new(),
            checkouts: vec![Checkout {
                id: checkout,
                repository_id: waiting.automation.draft.workspace.repository_id(),
                kind: CheckoutKind::Primary,
                path: "/dev/apex".to_owned(),
                branch: Some("main".to_owned()),
                display_name: "apex".to_owned(),
                foreign_skill_injection_enabled: false,
                busy: false,
                missing_since: None,
                managed: false,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
            }],
        };
        let v = screen.view(&Context {
            catalog: &Catalog::default(),
            setup: Some(&setup),
            thread: &|_| None,
            clock: &Clock::fixed(NOW),
        });
        let banner = v.approval_banner.expect("the approval banner");
        assert_eq!(banner.command.as_deref(), Some(line.as_str()), "never cut");
        let rows: Vec<_> = banner
            .rows
            .iter()
            .map(|row| (row.label.as_str(), row.value.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("Folder", "/dev/apex"),
                ("Trigger", "Weekdays at 09:00 (Europe/London)"),
                ("Agents it starts", "Supervised"),
            ]
        );
        assert!(
            banner
                .note
                .is_some_and(|note| note.contains("later edits to that script"))
        );
        assert!(banner.actions.iter().all(ToolbarActionView::enabled));

        // The tab, the meta line and the inspector speak of a command, not of an agent.
        assert!(v.tabs.iter().any(|tab| tab.label == "Command"));
        assert_eq!(
            AutomationDetailTab::of_label("Command"),
            Some(AutomationDetailTab::Prompt)
        );
        assert_eq!(v.prompt_tab.command.as_deref(), Some(line.as_str()));
        assert_eq!(v.prompt_tab.edit.label, "Edit command");
        assert!(v.meta.contains(&"Runs a command".to_owned()));
        assert!(v.inspector.iter().all(|section| section.title != "Agent"));
        assert_eq!(v.read_only_note, None);
    }

    #[test]
    fn a_paired_device_reads_a_command_automation_and_is_told_where_to_edit_it() {
        let mut item = command_item("make");
        let mut screen = screen(Some(item.clone()));
        screen.set_remote(true);
        let v = view(&screen);
        assert!(!v.can_edit && !v.can_duplicate && !v.can_delete && !v.can_approve);
        assert!(
            v.read_only_note
                .is_some_and(|note| note.contains("on the computer it runs on"))
        );
        assert!(!v.prompt_tab.edit.enabled());
        assert_eq!(screen.update(Event::ApproveTapped), []);
        assert_eq!(screen.update(Event::DuplicateTapped), []);
        screen.update(Event::DeleteTapped);
        assert!(!view(&screen).confirming_delete);

        // Approved and on: it can be run and turned off there, not turned back on.
        item.automation.approval_state = ApprovalState::Approved;
        item.automation.enabled = true;
        screen.update(Event::Loaded {
            item: Some(item.clone()),
        });
        let v = view(&screen);
        assert!(v.can_run_now && v.can_toggle && !v.can_edit);
        item.automation.enabled = false;
        screen.update(Event::Loaded { item: Some(item) });
        assert!(!view(&screen).can_toggle);
        assert_eq!(screen.update(Event::EnabledTapped { enabled: true }), []);
    }

    #[test]
    fn what_new_pull_requests_must_be_is_shown_and_a_phone_cannot_edit_it() {
        let mut item = item("Review", NOW - HOUR, true);
        item.automation.draft.spec = AutomationSpec::PullRequestOpened {
            authors: ItemAuthors::MeAnd {
                names: vec!["grace".to_owned()],
            },
            labels: vec!["bug".to_owned(), "docs".to_owned()],
            check_out: true,
            from_forks: true,
        };
        item.automation.draft.tags = vec!["review".to_owned()];
        let mut screen = screen(Some(item));
        let v = view(&screen);
        let rows: Vec<(&str, &str)> = v
            .inspector
            .iter()
            .flat_map(|section| &section.rows)
            .map(|row| (row.label.as_str(), row.value.as_str()))
            .collect();
        for row in [
            ("Opened by", "You, grace"),
            ("Labels", "bug or docs"),
            ("Checks out", "The pull request, also from forks"),
            ("Tags", "review"),
        ] {
            assert!(rows.contains(&row), "{row:?} in {rows:?}");
        }
        assert!(rows.iter().all(|(label, _)| *label != "Missed run"));
        assert!(v.can_edit && v.can_duplicate);
        screen.set_remote(true);
        let v = view(&screen);
        assert!(!v.can_edit && !v.can_duplicate && v.read_only_note.is_some());
    }

    fn screen_with_runs(
        known: AutomationListItem,
        runs: Vec<AutomationRun>,
    ) -> AutomationDetailScreen {
        let mut screen = screen(Some(known));
        screen.update(Event::Opened);
        screen.update(Event::RunsLoaded {
            generation: 1,
            more: false,
            page: Page {
                items: runs,
                next: None,
            },
        });
        screen
    }

    #[test]
    fn before_the_first_run_the_runs_tab_says_when_it_is_and_offers_run_now() {
        let mine = item("Mine", NOW - HOUR, true);
        let id = mine.automation.id;
        let first = screen_with_runs(mine, Vec::new());
        let empty = view(&first).runs_empty.expect("the empty state");
        assert_eq!(empty.title, "No runs yet");
        assert_eq!(
            empty.message,
            "The first run is in 3 h (Weekdays at 09:00). Run it now to see what it does."
        );
        let action = empty.action.expect("Run now");
        assert_eq!(action.intent, Intent::RunAutomationNow);
        assert!(action.enabled());

        // Paused: no run comes on its own, but Run now still tries it.
        let paused = screen_with_runs(item("Paused", NOW - HOUR, false), Vec::new());
        let empty = view(&paused).runs_empty.expect("the empty state");
        assert!(empty.message.starts_with("It is paused"));
        assert!(empty.action.is_some());

        // Waiting for approval: nothing to run until it is approved.
        let mut waiting = item("Agent's", NOW - HOUR, false);
        waiting.automation.approval_state = ApprovalState::Pending;
        let waiting = screen_with_runs(waiting, Vec::new());
        let empty = view(&waiting).runs_empty.expect("the empty state");
        assert_eq!(empty.message, "Nothing runs until you approve it.");
        assert_eq!(empty.action, None);

        // Before the runs have loaded there is no empty state, and once one exists neither.
        assert_eq!(view(&screen(Some(item("New", NOW, true)))).runs_empty, None);
        let ran = screen_with_runs(
            item("Ran", NOW - HOUR, true),
            vec![run(id, AutomationRunStatus::Completed, None)],
        );
        assert_eq!(view(&ran).runs_empty, None);
    }

    #[test]
    fn delete_asks_first_and_writes_only_once_confirmed() {
        let one = item("One", NOW - HOUR, true);
        let id = one.automation.id;
        let mut screen = screen(Some(one));
        assert_eq!(
            screen.update(Event::DeleteConfirmed),
            [],
            "nothing to confirm"
        );
        screen.update(Event::DeleteTapped);
        let v = view(&screen);
        assert!(v.confirming_delete);
        assert_eq!(
            v.delete_confirm_message,
            "Delete “One”? It stops firing. Its runs and threads stay."
        );
        screen.update(Event::DeleteCancelled);
        assert!(!view(&screen).confirming_delete);
        screen.update(Event::DeleteTapped);
        assert_eq!(
            screen.update(Event::DeleteConfirmed),
            [Effect::WriteAutomation {
                automation_id: id,
                write: AutomationWrite::Delete
            }]
        );
        assert!(view(&screen).working);
        assert!(!view(&screen).can_delete);
    }

    #[test]
    fn run_now_and_duplicate_write_and_run_now_reloads_the_history() {
        let one = item("One", NOW - HOUR, true);
        let id = one.automation.id;
        let mut screen = screen(Some(one));
        assert_eq!(
            screen.update(Event::DuplicateTapped),
            [Effect::WriteAutomation {
                automation_id: id,
                write: AutomationWrite::Duplicate
            }]
        );
        let failed = screen.update(Event::WriteFailed {
            failure: ClientFailure::new(FailureKind::Other, "no"),
        });
        assert_eq!(view(&screen).banner, None);
        assert_eq!(
            failed,
            [Effect::Toast(
                Toast::error("Could not duplicate the automation", "no").with_retry(
                    "Retry",
                    Intent::DuplicateAutomation,
                    RetryTarget::Automation(screen.automation_id())
                )
            )]
        );
        assert_eq!(
            screen.update(Event::RunNowTapped),
            [Effect::WriteAutomation {
                automation_id: id,
                write: AutomationWrite::RunNow { item: None }
            }]
        );
        let reload = screen.update(Event::Written { item: None });
        assert!(
            matches!(
                reload.as_slice(),
                [
                    Effect::LoadAutomation { .. },
                    Effect::LoadAutomationRuns { .. },
                    ..
                ]
            ),
            "{reload:?}"
        );
    }

    #[test]
    fn writes_are_off_while_offline_and_a_deleted_automation_says_so() {
        let one = item("One", NOW - HOUR, true);
        let mut screen = screen(Some(one));
        screen.set_online(false);
        let v = view(&screen);
        assert!(v.stale && !v.can_run_now && !v.can_edit && !v.can_duplicate && !v.can_delete);
        assert_eq!(v.run_now_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(screen.update(Event::RunNowTapped), []);
        screen.set_online(true);
        screen.update(Event::Loaded { item: None });
        let v = view(&screen);
        assert!(v.not_found && !v.can_edit);
        assert_eq!(
            v.banner.as_deref(),
            Some("That automation no longer exists")
        );
    }

    #[test]
    fn an_imported_automation_explains_its_cron() {
        let mut one = item("Nightly (v1)", NOW - HOUR, false);
        one.automation.imported_cron = Some("0 3 1 * *".to_owned());
        let screen = screen(Some(one));
        let v = view(&screen);
        assert_eq!(v.imported_cron.as_deref(), Some("0 3 1 * *"));
        assert!(v.imported_note.is_some());
        assert_eq!(v.next_run_label, "Disabled");
    }

    #[test]
    fn paging_asks_for_the_page_after_the_cursor() {
        let one = item("One", NOW - HOUR, true);
        let id = one.automation.id;
        let mut screen = screen(Some(one));
        screen.update(Event::Opened);
        let cursor = Cursor::new(UnixMillis(NOW), "r1");
        screen.update(Event::RunsLoaded {
            generation: 1,
            more: false,
            page: Page {
                items: vec![run(id, AutomationRunStatus::Skipped, Some("x"))],
                next: Some(cursor.clone()),
            },
        });
        assert!(view(&screen).can_load_more_runs);
        assert_eq!(
            screen.update(Event::LoadMoreTapped),
            [Effect::LoadAutomationRuns {
                automation_id: id,
                after: Some(cursor),
                generation: 1
            }]
        );
    }

    fn section<'a>(v: &'a AutomationDetailView, title: &str) -> &'a AutomationInspectorSectionView {
        v.inspector
            .iter()
            .find(|s| s.title == title)
            .unwrap_or_else(|| panic!("no {title} section"))
    }

    fn value<'a>(section: &'a AutomationInspectorSectionView, label: &str) -> &'a PropertyRowView {
        section
            .rows
            .iter()
            .find(|r| r.label == label)
            .unwrap_or_else(|| panic!("no {label} row"))
    }

    fn labels(section: &AutomationInspectorSectionView) -> Vec<&str> {
        section.rows.iter().map(|r| r.label.as_str()).collect()
    }

    fn repo(id: RepositoryId, name: &str, default_branch: Option<&str>) -> Repository {
        Repository {
            id,
            name: name.to_owned(),
            remote_url: None,
            default_branch: default_branch.map(str::to_owned),
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        }
    }

    fn view_with(
        screen: &AutomationDetailScreen,
        catalog: &Catalog,
        setup: Option<&AutomationSetup>,
    ) -> AutomationDetailView {
        screen.view(&Context {
            catalog,
            setup,
            thread: &|_| None,
            clock: &Clock::fixed(NOW),
        })
    }

    #[test]
    fn every_run_status_and_trigger_has_a_label_and_a_tone() {
        for &status in AutomationRunStatus::ALL {
            assert!(!run_status_label(status).is_empty(), "{status:?}");
            let _ = crate::automations::run_status_tone(status);
        }
        for &trigger in AutomationRunTrigger::ALL {
            assert!(
                !crate::automations::trigger_label(trigger).is_empty(),
                "{trigger:?}"
            );
        }
        assert_eq!(trigger_tone(AutomationRunTrigger::Schedule), Tone::Neutral);
        assert_eq!(trigger_tone(AutomationRunTrigger::RunNow), Tone::Active);
        assert_eq!(trigger_tone(AutomationRunTrigger::CatchUp), Tone::Warning);
        assert_eq!(trigger_tone(AutomationRunTrigger::Resume), Tone::Warning);
    }

    #[test]
    fn the_toolbar_has_the_breadcrumb_edit_duplicate_delete_and_run_now() {
        let one = item("Daily digest", NOW - HOUR, true);
        let id = one.automation.id.to_string();
        let v = view(&screen(Some(one)));
        let bar = &v.toolbar;
        assert_eq!(
            bar.breadcrumb.as_ref().map(BreadcrumbView::text).as_deref(),
            Some("Automations / Daily digest")
        );
        let secondary: Vec<&str> = bar.secondary.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(secondary, ["Edit", "Duplicate"]);
        assert_eq!(
            bar.secondary[0].intent,
            Intent::OpenAutomationEditor {
                automation_id: Some(id)
            }
        );
        assert_eq!(bar.more.len(), 1);
        assert_eq!(bar.more[0].intent, Intent::DeleteAutomation);
        let primary = bar.primary.as_ref().map(|p| &p.action);
        assert_eq!(primary.map(|a| a.label.as_str()), Some("Run now"));
        assert_eq!(primary.map(|a| &a.intent), Some(&Intent::RunAutomationNow));

        // Waiting for approval, the primary action is Approve.
        let mut waiting = item("Agent's", NOW - HOUR, false);
        waiting.automation.approval_state = ApprovalState::Pending;
        let v = view(&screen(Some(waiting)));
        let primary = v.toolbar.primary.map(|p| p.action);
        assert_eq!(primary.map(|a| a.intent), Some(Intent::ApproveAutomation));
        assert_eq!(v.next_run_pill.text, AWAITING_APPROVAL);
        assert_eq!(v.next_run_pill.tone, Tone::Warning);

        // Offline, every action says why it cannot.
        let mut offline = screen(Some(item("One", NOW, true)));
        offline.set_online(false);
        let bar = view(&offline).toolbar;
        assert!(bar.secondary.iter().chain(&bar.more).all(|a| !a.enabled()));
        assert!(bar.primary.is_some_and(|p| !p.action.enabled()));
    }

    #[test]
    fn the_pill_says_a_run_waits_its_turn_unless_another_is_going() {
        let mut one = item("Held", NOW, true);
        let id = one.automation.id;
        let mut held = run(id, AutomationRunStatus::Queued, None);
        held.queued_reason = Some("waiting for the run before it".to_owned());
        one.last_run = Some(held);
        let mut screen = screen(Some(one));
        let shown = view(&screen);
        assert_eq!(
            shown.waiting_note.as_deref(),
            Some("Waiting for the run before it.")
        );
        assert!(shown.meta.iter().any(|part| part.starts_with("Queued ")));
        let pill = shown.next_run_pill;
        assert_eq!(
            (pill.text.as_str(), pill.tone),
            ("Waiting its turn", Tone::Neutral)
        );
        screen.runs = vec![run(id, AutomationRunStatus::Running, None)];
        assert_eq!(view(&screen).next_run_pill.text, "Running now");
    }

    #[test]
    fn the_title_has_a_next_run_pill_and_a_meta_line() {
        let mut one = item("Daily digest", NOW - HOUR, true);
        one.last_run = Some(run(one.automation.id, AutomationRunStatus::Completed, None));
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![repo(
                one.automation.draft.workspace.repository_id(),
                "apex",
                None,
            )],
        });
        let screen = screen(Some(one));
        let v = view_with(&screen, &catalog, None);
        assert_eq!(v.next_run_pill.text, "Next run in 3 h");
        assert_eq!(v.next_run_pill.tone, Tone::Active);
        assert_eq!(
            v.meta,
            [
                "Weekdays at 09:00",
                "Europe/London",
                "apex",
                "claude \u{b7} opus \u{b7} medium",
                "Last ran 2 h ago"
            ]
        );

        // An interval has no zone, and an automation that never ran says so.
        let mut every = item("Every", NOW, false);
        every.automation.draft.spec = AutomationSpec::Interval {
            every: 30,
            unit: ot_client::domain::IntervalUnit::Minutes,
        };
        every.automation.draft.model = None;
        every.automation.draft.effort = None;
        let v = view(&screen_of(every));
        assert_eq!(
            v.meta,
            [
                "Every 30 minutes",
                "Unknown repository",
                "claude",
                "Never run"
            ]
        );
        assert_eq!(v.next_run_pill.text, "Disabled");
        assert_eq!(v.next_run_pill.tone, Tone::Neutral);
    }

    fn screen_of(item: AutomationListItem) -> AutomationDetailScreen {
        screen(Some(item))
    }

    #[test]
    fn tabs_count_the_loaded_runs_and_say_when_more_wait() {
        let one = item("One", NOW - HOUR, true);
        let id = one.automation.id;
        let mut screen = screen(Some(one));
        let v = view(&screen);
        let labels: Vec<&str> = v.tabs.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["Runs", "Prompt", "Worktrees"]);
        assert!(v.tabs[0].selected);
        assert_eq!(v.tab, AutomationDetailTab::Runs);
        screen.update(Event::Opened);
        screen.update(Event::RunsLoaded {
            generation: 1,
            more: false,
            page: Page {
                items: vec![
                    run(id, AutomationRunStatus::Completed, None),
                    run(id, AutomationRunStatus::Failed, Some("boom")),
                ],
                next: Some(Cursor::new(UnixMillis(NOW), "r")),
            },
        });
        let v = view(&screen);
        assert_eq!(v.tabs[0].count, Some(2));
        assert_eq!(v.tabs[0].count_label.as_deref(), Some("2+"));
        assert_eq!(v.tabs[1].count, None);
        assert_eq!(
            screen.update(Event::Input(AutomationDetailInput::SetTab {
                tab: AutomationDetailTab::Prompt
            })),
            []
        );
        let v = view(&screen);
        assert_eq!(v.tab, AutomationDetailTab::Prompt);
        assert!(v.tabs[1].selected && !v.tabs[0].selected);
    }

    #[test]
    fn the_warning_shows_only_when_the_last_run_had_tool_calls_blocked() {
        let chat = ChatId::new_v7();
        let with_last = |status, denials: u32, chat_id: Option<ChatId>| {
            let mut one = item("One", NOW - HOUR, true);
            let mut last = run(one.automation.id, status, None);
            last.permission_denials = denials;
            last.chat_id = chat_id;
            one.last_run = Some(last);
            view(&screen(Some(one)))
        };

        let v = with_last(AutomationRunStatus::Completed, 2, Some(chat));
        let warning = v.runs_warning.expect("a warning");
        assert_eq!(warning.title, "The last run had 2 tool calls blocked");
        assert_eq!(warning.tone, Tone::Warning);
        let labels: Vec<&str> = warning.actions.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["Open thread", "Edit allowed commands"]);
        assert_eq!(
            warning.actions[0].intent,
            Intent::OpenChat {
                chat_id: Some(chat.to_string())
            }
        );

        assert_eq!((warning.command, warning.note), (None, None), "no names");

        // The commands nobody answered for are named, the rest counted.
        let mut named = item("Named", NOW - HOUR, true);
        let mut last = run(named.automation.id, AutomationRunStatus::Completed, None);
        last.permission_denials = 3;
        last.refused_commands = vec!["git fetch".to_owned(), "gh pr list".to_owned()];
        named.last_run = Some(last);
        let warning = view(&screen(Some(named))).runs_warning.expect("a warning");
        assert_eq!(warning.command.as_deref(), Some("git fetch\ngh pr list"));
        assert!(warning.note.is_some_and(|n| n.starts_with("1 more call")));

        let one = with_last(AutomationRunStatus::Failed, 1, None)
            .runs_warning
            .expect("a failed run with a denial warns too");
        assert_eq!(one.title, "The last run had 1 tool call blocked");
        assert_eq!(one.actions.len(), 1, "no thread to open");

        assert_eq!(
            with_last(AutomationRunStatus::Completed, 0, Some(chat)).runs_warning,
            None,
            "no denials"
        );
        assert_eq!(
            with_last(AutomationRunStatus::Running, 1, Some(chat)).runs_warning,
            None,
            "still running"
        );
        assert_eq!(
            view(&screen(Some(item("Never", NOW, true)))).runs_warning,
            None
        );

        // Denials on an older run do not warn once a newer run went through.
        let mut one = item("One", NOW - HOUR, true);
        let id = one.automation.id;
        one.last_run = Some(run(id, AutomationRunStatus::Completed, None));
        let mut screen = screen(Some(one));
        let mut older = run(id, AutomationRunStatus::Completed, None);
        older.permission_denials = 3;
        screen.update(Event::Opened);
        screen.update(Event::RunsLoaded {
            generation: 1,
            more: false,
            page: Page {
                items: vec![run(id, AutomationRunStatus::Completed, None), older],
                next: None,
            },
        });
        assert_eq!(view(&screen).runs_warning, None);
    }

    #[test]
    fn next_runs_come_from_the_preview_and_follow_the_timing() {
        let one = item("One", NOW - HOUR, true);
        let id = one.automation.id;
        let spec = one.automation.draft.spec.clone();
        let tz = one.automation.draft.timezone.clone();
        let mut screen = screen(Some(one.clone()));
        let effects = screen.update(Event::Opened);
        let preview = Effect::PreviewAutomationRuns {
            automation_id: id,
            spec: spec.clone(),
            timezone: tz.clone(),
        };
        assert!(effects.contains(&preview), "{effects:?}");
        let rows = |screen: &AutomationDetailScreen| {
            section(&view(screen), "Next runs")
                .rows
                .iter()
                .map(|r| (r.label.clone(), r.at_ms, r.muted))
                .collect::<Vec<_>>()
        };
        assert_eq!(rows(&screen), [(String::new(), None, true)], "loading");
        // The same timing loading again asks nothing more.
        assert_eq!(
            screen.update(Event::Loaded {
                item: Some(one.clone())
            }),
            []
        );

        // An answer for another timing is ignored.
        let other = AutomationSpec::Cron {
            expression: "0 3 * * *".to_owned(),
        };
        screen.update(Event::NextRunsLoaded {
            spec: other,
            timezone: tz.clone(),
            fires: vec![NOW + HOUR],
        });
        assert_eq!(rows(&screen)[0].1, None);

        screen.update(Event::NextRunsLoaded {
            spec: spec.clone(),
            timezone: tz.clone(),
            fires: vec![NOW + HOUR, NOW + 2 * HOUR, NOW + 3 * HOUR, NOW + 4 * HOUR],
        });
        assert_eq!(
            rows(&screen),
            [
                ("in 1 h".to_owned(), Some(NOW + HOUR), false),
                ("in 2 h".to_owned(), Some(NOW + 2 * HOUR), false),
                ("in 3 h".to_owned(), Some(NOW + 3 * HOUR), false),
            ]
        );

        // A new timing asks again.
        let mut edited = one;
        edited.automation.draft.timezone = "America/New_York".to_owned();
        assert_eq!(
            screen.update(Event::Written { item: Some(edited) }),
            [Effect::PreviewAutomationRuns {
                automation_id: id,
                spec: spec.clone(),
                timezone: "America/New_York".to_owned(),
            }]
        );
        screen.update(Event::NextRunsFailed {
            spec,
            timezone: "America/New_York".to_owned(),
        });
        let failed = section(&view(&screen), "Next runs").rows[0].clone();
        assert_eq!(failed.value, "Could not work them out");
        assert!(failed.muted);
    }

    #[test]
    fn a_disabled_automation_lists_no_next_runs() {
        let v = view(&screen(Some(item("Off", NOW, false))));
        let rows = &section(&v, "Next runs").rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].value, "None while it is off");
    }

    #[test]
    fn where_it_runs_follows_the_workspace_kind() {
        // A new worktree from the default branch, then from a named branch.
        let mut one = item("Worktree", NOW, true);
        let repository_id = RepositoryId::new_v7();
        one.automation.draft.workspace = Workspace::NewWorktree {
            repository_id,
            base_branch: None,
            additional_repositories: Vec::new(),
        };
        one.automation.draft.keep_worktrees = 5;
        one.automation.draft.keep_days = Some(30);
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![repo(repository_id, "apex", Some("main"))],
        });
        let v = view_with(&screen(Some(one.clone())), &catalog, None);
        let place = section(&v, "Where it runs");
        assert_eq!(
            labels(place),
            ["Repository", "Workspace", "Based on", "Thread"]
        );
        assert_eq!(value(place, "Repository").value, "apex");
        assert_eq!(value(place, "Workspace").value, "New worktree each run");
        assert_eq!(value(place, "Based on").value, "origin/main (latest)");
        assert_eq!(
            value(section(&v, "Options"), "Keep worktrees").value,
            "Last 5, up to 30 days"
        );
        one.automation.draft.workspace = Workspace::NewWorktree {
            repository_id,
            base_branch: Some("release".to_owned()),
            additional_repositories: Vec::new(),
        };
        let v = view_with(&screen(Some(one)), &catalog, None);
        assert_eq!(
            value(section(&v, "Where it runs"), "Based on").value,
            "release"
        );

        // A known checkout shows its name and path; an unknown one says only "Checkout".
        let mut two = item("Checkout", NOW, true);
        let Workspace::Checkout { checkout_id, .. } = two.automation.draft.workspace.clone() else {
            panic!("the fixture uses a checkout");
        };
        two.automation.draft.workspace = Workspace::Checkout {
            repository_id,
            checkout_id,
        };
        let setup = AutomationSetup {
            capabilities: Vec::new(),
            checkouts: vec![checkout(checkout_id, repository_id)],
        };
        let v = view_with(&screen(Some(two.clone())), &catalog, Some(&setup));
        let place = section(&v, "Where it runs");
        assert_eq!(labels(place), ["Repository", "Workspace", "Path", "Thread"]);
        assert_eq!(value(place, "Workspace").value, "Checkout: apex main");
        assert_eq!(value(place, "Path").value, "/src/apex");
        assert!(
            !labels(section(&v, "Options")).contains(&"Keep worktrees"),
            "a checkout keeps no worktrees"
        );
        let v = view_with(&screen(Some(two)), &catalog, None);
        let place = section(&v, "Where it runs");
        assert_eq!(value(place, "Workspace").value, "Checkout");
        assert!(value(place, "Path").muted);
    }

    #[test]
    fn the_thread_row_follows_the_destination_kind() {
        let mut one = item("New each run", NOW, true);
        let v = view(&screen(Some(one.clone())));
        let thread = value(section(&v, "Where it runs"), "Thread");
        assert_eq!(thread.value, "A new thread each run");
        assert_eq!(thread.link, None);

        one.automation.draft.destination = Destination::Chat;
        let v = view(&screen(Some(one.clone())));
        let thread = value(section(&v, "Where it runs"), "Thread");
        assert_eq!(thread.value, "Continues one thread");
        assert_eq!(thread.link, None, "no thread until the first run");

        let chat = ChatId::new_v7();
        one.automation.chat_id = Some(chat);
        let v = view(&screen(Some(one)));
        assert_eq!(
            value(section(&v, "Where it runs"), "Thread").link,
            Some(Intent::OpenChat {
                chat_id: Some(chat.to_string())
            })
        );
    }

    #[test]
    fn the_agent_and_options_sections_spell_out_the_settings() {
        let mut one = item("One", NOW, true);
        one.automation.draft.allowed_commands =
            vec!["pnpm test".to_owned(), "cargo check *".to_owned()];
        one.automation.draft.notify_on_success = true;
        let v = view(&screen(Some(one.clone())));
        let agent = section(&v, "Agent");
        assert_eq!(
            labels(agent),
            ["Agent", "Model", "Effort", "Access", "Allowed commands"]
        );
        assert_eq!(value(agent, "Agent").value, "claude");
        assert_eq!(value(agent, "Model").value, "opus");
        assert_eq!(
            value(agent, "Allowed commands").value,
            "pnpm test\ncargo check *"
        );
        let options = section(&v, "Options");
        assert_eq!(
            labels(options),
            [
                "Missed run",
                "Already running",
                "Timeout",
                "Notify",
                "Runs on"
            ]
        );
        assert_eq!(value(options, "Timeout").value, "15 min");
        assert_eq!(value(options, "Notify").value, "Every run");
        assert_eq!(value(options, "Runs on").value, "This Mac");

        one.automation.draft.allowed_commands.clear();
        one.automation.draft.model = None;
        let v = view(&screen(Some(one)));
        let agent = section(&v, "Agent");
        assert!(value(agent, "Allowed commands").muted);
        assert_eq!(value(agent, "Model").value, "Default");
    }

    fn checkout(id: CheckoutId, repository_id: RepositoryId) -> Checkout {
        Checkout {
            id,
            repository_id,
            kind: CheckoutKind::Primary,
            path: "/src/apex".to_owned(),
            branch: Some("main".to_owned()),
            display_name: "apex main".to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy: false,
            missing_since: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
        }
    }

    #[test]
    fn timeouts_read_in_hours_and_minutes() {
        assert_eq!(timeout_label(15), "15 min");
        assert_eq!(timeout_label(60), "1 h");
        assert_eq!(timeout_label(90), "1 h 30 min");
    }

    #[test]
    fn the_prompt_tab_copies_the_exact_prompt_and_lists_each_mentioned_file_once() {
        let mut one = item("One", NOW - HOUR, true);
        let prompt = "Review @crates/api/src/lib.rs and @\"docs/a b.md\".\nThen @crates/api/src/lib.rs again, not `@code` or a@b.com.";
        one.automation.draft.prompt = prompt.to_owned();
        let id = one.automation.id.to_string();
        let tab = view(&screen_of(one)).prompt_tab;
        assert_eq!(
            tab.copy.intent,
            Intent::CopyText {
                text: prompt.to_owned(),
                label: "prompt".to_owned()
            }
        );
        assert!(tab.copy.enabled());
        assert_eq!(
            tab.edit.intent,
            Intent::OpenAutomationEditor {
                automation_id: Some(id)
            }
        );
        assert!(tab.edit.enabled());
        let paths: Vec<&str> = tab.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["crates/api/src/lib.rs", "docs/a b.md"]);
        assert_eq!(tab.files_title, "Files it mentions · 2");
        assert_eq!(tab.empty_message, None);
        let mentioned = tab
            .segments
            .iter()
            .filter(|s| matches!(s, PromptSegment::FileMention { .. }))
            .count();
        assert_eq!(mentioned, 3);
    }

    #[test]
    fn a_prompt_without_mentions_has_no_files() {
        let mut one = item("One", NOW - HOUR, true);
        one.automation.draft.prompt = "Summarise yesterday's commits.".to_owned();
        let tab = view(&screen_of(one)).prompt_tab;
        assert!(tab.files.is_empty());
        assert_eq!(
            tab.segments,
            [PromptSegment::Text {
                text: "Summarise yesterday's commits.".to_owned()
            }]
        );

        let loading = view(&screen(None)).prompt_tab;
        assert_eq!(loading.empty_message.as_deref(), Some("Loading…"));
        assert!(!loading.copy.enabled());
        assert!(!loading.edit.enabled());
    }

    #[test]
    fn edit_prompt_is_blocked_offline() {
        let mut screen = screen(Some(item("One", NOW - HOUR, true)));
        screen.set_online(false);
        let tab = view(&screen).prompt_tab;
        assert!(!tab.edit.enabled());
        assert!(tab.copy.enabled());
    }

    // ----- the Worktrees tab -----

    use ot_client::AutomationWorktreeState as S;

    fn worktree(
        automation_id: AutomationId,
        n: u128,
        state: S,
        run_at: i64,
    ) -> ot_client::AutomationWorktree {
        ot_client::AutomationWorktree {
            checkout_id: CheckoutId::from(uuid::Uuid::from_u128(n)),
            path: format!("/w/nightly-{n}"),
            branch: Some(format!("automation/nightly/{n}")),
            repository_id: RepositoryId::from(uuid::Uuid::from_u128(900)),
            repository_name: "apex".to_owned(),
            automation_id,
            automation_name: Some("Nightly".to_owned()),
            run_id: ot_client::domain::AutomationRunId::from(uuid::Uuid::from_u128(700 + n)),
            run_status: AutomationRunStatus::Completed,
            run_at: UnixMillis(run_at),
            chat_id: Some(ChatId::from(uuid::Uuid::from_u128(600 + n))),
            state,
            dirty: state == S::Dirty,
            unpushed: state == S::Unpushed,
            in_use: false,
            thread_checkout_ids: Vec::new(),
        }
    }

    /// An automation that makes a worktree per run, keeping 3 and none older than 10 days.
    fn nightly() -> AutomationListItem {
        let mut one = item("Nightly", NOW - HOUR, true);
        one.automation.draft.workspace = Workspace::NewWorktree {
            repository_id: RepositoryId::new_v7(),
            base_branch: None,
            additional_repositories: Vec::new(),
        };
        one.automation.draft.keep_worktrees = 3;
        one.automation.draft.keep_days = Some(10);
        one
    }

    /// `known` opened, with `rows` loaded beside another automation's worktree, which the tab drops.
    fn worktree_screen(
        known: AutomationListItem,
        rows: impl FnOnce(AutomationId) -> Vec<ot_client::AutomationWorktree>,
    ) -> AutomationDetailScreen {
        let id = known.automation.id;
        let mut screen = screen(Some(known));
        screen.update(Event::Opened);
        let mut all = rows(id);
        all.push(worktree(AutomationId::new_v7(), 99, S::Clean, NOW));
        screen.update(Event::Worktrees {
            automation_id: id,
            event: automation_worktrees::Event::Loaded {
                token: 1,
                rows: all,
            },
        });
        screen
    }

    fn worktrees_input(input: AutomationWorktreeInput) -> Event {
        Event::Input(AutomationDetailInput::Worktrees { input })
    }

    fn checkout_of(n: u128) -> String {
        CheckoutId::from(uuid::Uuid::from_u128(n)).to_string()
    }

    #[test]
    fn the_worktrees_tab_lists_this_automations_worktrees_and_counts_them() {
        let mut screen = worktree_screen(nightly(), |id| {
            vec![
                worktree(id, 1, S::Clean, NOW - HOUR),
                worktree(id, 2, S::Dirty, NOW - 2 * HOUR),
                worktree(id, 3, S::Unpushed, NOW - 3 * HOUR),
                worktree(id, 4, S::Moved, NOW - 4 * HOUR),
                worktree(id, 5, S::Unknown, NOW - 5 * HOUR),
                worktree(id, 6, S::Missing, NOW - 6 * HOUR),
            ]
        });
        let automation_id = screen.automation_id();
        screen.update(Event::Worktrees {
            automation_id,
            event: automation_worktrees::Event::SizesLoaded {
                token: 1,
                sizes: (1..=6)
                    .map(|n| ot_client::AutomationWorktreeSize {
                        checkout_id: CheckoutId::from(uuid::Uuid::from_u128(n)),
                        bytes: Some(1024 * 1024),
                        capped: false,
                    })
                    .collect(),
            },
        });
        let v = view(&screen);
        let tab = &v.worktrees_tab;
        assert_eq!(
            tab.rows.len(),
            6,
            "another automation's worktree is not here"
        );
        assert_eq!(v.tabs[2].count, Some(6), "the tab counts the rows");
        assert_eq!(tab.summary.as_deref(), Some("6 worktrees · 6.0 MB"));
        assert!(
            tab.keep_rule
                .starts_with("Keeps the newest 3 clean worktrees, none older than 10 days.")
        );
        assert_eq!(tab.empty_message, None);
        assert!(tab.remove_all.enabled());

        let first = &tab.rows[0];
        assert_eq!(first.worktree.title, "automation/nightly/1");
        assert_eq!(first.run_when_label, "1 h ago");
        assert_eq!(first.worktree.state_label, "Clean");
        assert!(!first.flagged);
        assert_eq!(first.removal_label, "After 3 more runs or 10 days");
        let menu: Vec<&str> = first.menu.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(menu, ["Open in terminal", "Show in Finder", "Remove"]);

        // Dirty, unpushed, moved and unknown are flagged, stay until removed, and ask first.
        for row in &tab.rows[1..5] {
            assert!(row.flagged, "{}", row.worktree.state_label);
            assert_eq!(row.removal_label, "Kept until you remove it");
            assert_eq!(row.removal_tone, Tone::Warning);
            assert_eq!(row.menu[2].label, "Remove…");
        }
        // A missing folder past the keep count goes with the next run's cleanup.
        let missing = &tab.rows[5];
        assert!(!missing.flagged);
        assert_eq!(missing.removal_label, "After the next run");
        assert!(!missing.menu[0].enabled() && !missing.menu[1].enabled());
        assert!(missing.menu[2].enabled());
    }

    #[test]
    fn removing_a_worktree_with_work_in_it_asks_first_and_only_the_confirm_forces() {
        for state in [S::Dirty, S::Unpushed, S::Moved, S::Unknown] {
            let mut screen = worktree_screen(nightly(), |id| vec![worktree(id, 1, state, NOW)]);
            let automation_id = screen.automation_id();
            assert_eq!(
                screen.update(worktrees_input(AutomationWorktreeInput::Remove {
                    checkout_id: checkout_of(1),
                })),
                [],
                "{state:?} asks before anything is removed"
            );
            let confirm = view(&screen).worktrees_tab.confirm.expect("asks");
            assert_eq!(confirm.title, "Remove automation/nightly/1?");
            assert!(!confirm.message.is_empty());
            assert_eq!(confirm.confirm.label, "Remove anyway");
            let effects = screen.update(worktrees_input(AutomationWorktreeInput::Confirm {
                checkout_id: checkout_of(1),
            }));
            assert!(
                matches!(
                    effects.as_slice(),
                    [Effect::RemoveAutomationWorktrees { force: true, scope: Some(s), .. }]
                        if *s == automation_id
                ),
                "{state:?}: {effects:?}"
            );
        }
        // A clean one goes at once, unforced.
        let mut screen = worktree_screen(nightly(), |id| vec![worktree(id, 1, S::Clean, NOW)]);
        assert!(matches!(
            screen
                .update(worktrees_input(AutomationWorktreeInput::Remove {
                    checkout_id: checkout_of(1),
                }))
                .as_slice(),
            [Effect::RemoveAutomationWorktrees { force: false, .. }]
        ));
    }

    #[test]
    fn remove_all_removes_only_this_automations_clean_worktrees() {
        let mut screen = worktree_screen(nightly(), |id| {
            vec![
                worktree(id, 1, S::Clean, NOW),
                worktree(id, 2, S::Dirty, NOW - HOUR),
            ]
        });
        let automation_id = screen.automation_id();
        let tab = view(&screen).worktrees_tab;
        assert_eq!(tab.remove_all.label, "Remove all");
        assert!(matches!(
            screen.update(Event::Input(AutomationDetailInput::Worktrees {
                input: AutomationWorktreeInput::RemoveClean,
            })).as_slice(),
            [Effect::RemoveCleanAutomationWorktrees { scope: Some(s), .. }] if *s == automation_id
        ));

        // With only work in progress left there is nothing Remove all may take.
        let screen = worktree_screen(nightly(), |id| vec![worktree(id, 2, S::Dirty, NOW)]);
        assert!(!view(&screen).worktrees_tab.remove_all.enabled());
    }

    #[test]
    fn an_automation_that_runs_in_its_checkout_says_it_leaves_no_worktrees() {
        let screen = worktree_screen(item("In place", NOW - HOUR, true), |_| Vec::new());
        let v = view(&screen);
        assert_eq!(v.tabs[2].count, Some(0));
        let tab = v.worktrees_tab;
        assert!(tab.rows.is_empty() && tab.summary.is_none());
        assert_eq!(tab.keep_rule, "");
        assert_eq!(
            tab.empty_message.as_deref(),
            Some("This automation runs in an existing checkout, so its runs leave no worktrees.")
        );
        // One that makes worktrees, before its first run.
        let screen = worktree_screen(nightly(), |_| Vec::new());
        assert_eq!(
            view(&screen).worktrees_tab.empty_message.as_deref(),
            Some("No run has left a worktree yet.")
        );
    }

    #[test]
    fn an_answer_for_another_automations_worktrees_is_dropped_and_finder_reveals_the_folder() {
        let mut screen = worktree_screen(nightly(), |id| vec![worktree(id, 1, S::Clean, NOW)]);
        screen.update(Event::Worktrees {
            automation_id: AutomationId::new_v7(),
            event: automation_worktrees::Event::Loaded {
                token: 1,
                rows: Vec::new(),
            },
        });
        assert_eq!(view(&screen).worktrees_tab.rows.len(), 1);
        assert_eq!(
            screen.update(Event::Input(AutomationDetailInput::RevealWorktree {
                checkout_id: checkout_of(1),
            })),
            [Effect::RevealPath {
                path: "/w/nightly-1".to_owned()
            }]
        );
    }

    #[test]
    fn the_removal_time_follows_the_keep_count_and_age() {
        let mut keep_count_only = nightly();
        keep_count_only.automation.draft.keep_days = None;
        let screen = worktree_screen(keep_count_only, |id| {
            vec![
                worktree(id, 1, S::Clean, NOW),
                worktree(id, 2, S::Clean, NOW - HOUR),
                worktree(id, 3, S::Clean, NOW - 2 * HOUR),
            ]
        });
        let labels: Vec<String> = view(&screen)
            .worktrees_tab
            .rows
            .into_iter()
            .map(|r| r.removal_label)
            .collect();
        assert_eq!(
            labels,
            ["After 3 more runs", "After 2 more runs", "After 1 more run"]
        );
        // Ten days old: the next run's cleanup takes it.
        let screen = worktree_screen(nightly(), |id| {
            vec![worktree(id, 1, S::Clean, NOW - 10 * 24 * HOUR - 1)]
        });
        assert_eq!(
            view(&screen).worktrees_tab.rows[0].removal_label,
            "After the next run"
        );
    }
}
