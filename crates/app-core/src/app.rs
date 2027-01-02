//! The whole app as one model: navigation between the screens, the connection, the status-event
//! cursor and the offline cache, around the five screen models.
//!
//! Both UIs hold exactly one [`App`] (through the driver): they send [`Intent`]s, and render the
//! [`AppView`] it publishes. See the crate docs for the flow.

use std::collections::HashSet;
use std::time::Duration;

use ot_client::RunSubjectName;
use ot_client::domain::DevicePreset;
use ot_client::domain::GoalAction;
use ot_client::domain::{
    AgentStatus, AgentsOff, AutomationId, AutomationRunId, ChatAccess, ChatAttention, ChatId,
    ChatTurnId, Checkout, CheckoutId, Destination, DriverCapabilities, IntervalUnit, MisfirePolicy,
    PermissionChoice, PlanId, PlanRun, PlanSort, ProjectId, Repository, RepositoryId, RunId,
    TaskId, UsageRange, Weekday, WhenBusy, WorkStatus,
};
use ot_client::{
    AutomationListItem, Change, ChatSent, EntityChanged, ProjectSummary, TaskStatusChanged,
};
use ot_commander::{Command, EntityKind, RowTarget};

use crate::Toast;
use crate::actions::shared::{PendingRun, SharedActionDialog};
use crate::actions::{
    self, Actions, ActionsInput, ActionsSettings, ProjectConfigBlock, ProjectConfigInput,
};
use crate::add_repository::{self, AddRepository, AddRepositoryInput};
use crate::agents;
use crate::attachment_preview::{self, AttachmentPreview, AttachmentPreviewView};
use crate::attachments::FileInput;
use crate::automation_detail::{self, AutomationDetailScreen, AutomationDetailView};
use crate::automation_editor::{
    self, AutomationEditorScreen, AutomationEditorView, AutomationTriggerKind,
};
use crate::automation_item_picker::{
    AutomationItemInput, AutomationItemsFound, AutomationItemsQuery, ItemPicker,
};
use crate::automation_runs::{
    self, AutomationRunsFilter, AutomationRunsInput, AutomationRunsScreen, AutomationRunsView,
    RunsAbout,
};
use crate::automation_worktrees;
use crate::automations::{
    self, AutomationSetup, AutomationWritten, AutomationsScreen, AutomationsView,
};
use crate::avatars::{self, AvatarKey};
use crate::cache::{self, CacheData};
use crate::catalog::{self, Catalog};
use crate::chat_changes::ChangesInput;
use crate::chat_list::{self, ChatListScreen, ChatListView};
use crate::chat_prefs::{ChatPrefs, WidthClass};
use crate::client::{ClientFailure, FailureKind};
use crate::commander::{self, Activated, CommanderScreen, CommanderView};
use crate::commander_prefs::{CommanderPrefs, RecentEntity, RecentEntityKind};
use crate::common::Clock;
use crate::composer::goal::GoalCommand;
use crate::composer::{self, ComposerScreen};
use crate::connection::{Connection, DaemonLifecycle};
pub use crate::connection::{ConnectionEvent, ConnectionStatus, ConnectionView};
use crate::context_chips::{PageChipInput, ReplyQuote, ReviewNote, TerminalExcerpt};
use crate::conversation::{
    self, APP_MESSAGE_TOKEN, ActivityFilter, ChatView, ConversationScreen, QuestionReply,
    RETRY_TOKEN, TurnItemView,
};
use crate::default_browser::DefaultBrowserStatus;
use crate::detail::{self, PlanDetailScreen, PlanDetailView};
use crate::dictation;
use crate::dictation_model::{self, DictationModel};
use crate::dictation_settings;
use crate::dictation_usage::{DictationRecord, DictationUsage};
use crate::dock::{Dock, ParkedChat};
use crate::effect::Effect;
use crate::issue_settings::IssueSettingsInput;
use crate::issues::{self, IssuesInput, IssuesScreen, IssuesView};
use crate::issues_prefs::IssuesPrefs;
use crate::link_prefs::{LinkPrefs, OpenLinksIn};
use crate::loop_validation::{self, LoopValidation, LoopValidationInput};
use crate::loops::{self, LoopsInput, LoopsModel, LoopsView, StackKey};
use crate::mcp_settings::{self, McpInput};
use crate::model_fetch::{self, ModelFetch};
use crate::needs_you;
use crate::notifications::NotifyPrefs;
use crate::offline_queue::{QueuedAction, RestOutcome};
use crate::permission_settings::PermissionSettingsInput;
use crate::plan_context::{self, PlanContextInput};
use crate::plan_layout::PlanTab;
use crate::plans::{self, PlanFilter, PlansScreen, PlansView};
use crate::problem::ScreenProblem;
use crate::project_context::{
    self, ContextAttach, ContextAttachInput, ContextAttachView, ContextInput,
};
use crate::project_editor::{self, ProjectEditorScreen, ProjectEditorView};
use crate::project_folders::{self, FolderInput};
use crate::projects::{
    self, ProjectDetailInput, ProjectDetailScreen, ProjectDetailView, ProjectsInput, ProjectsList,
    ProjectsView,
};
use crate::publish::{self, PublishInput};
use crate::pull_request_detail::{self, PullRequestInput, PullRequestPage};
use crate::pull_requests_page::{self, PullRequestsInput, PullRequestsPage};
use crate::repositories::{
    self, RepositoriesInput, RepositoriesScreen, RepositoriesView, RepositoryDetailInput,
    RepositoryDetailScreen, RepositoryDetailView,
};
use crate::repository_browser::{self, RepositoryBrowser, RepositoryBrowserInput};
use crate::repository_skills::{self, RepositorySkillsInput, RepositorySkillsScreen};
use crate::rewind::RewindInput;
use crate::route_toolbar::RouteToolbarView;
use crate::run_screen::{self, POLL_INTERVAL, RunScreen, RunView};
use crate::search::{self, DEBOUNCE, SearchScreen, SearchView};
use crate::session_commands::{SessionActionView, SessionCommand};
use crate::settings::{self, SettingsPage, SettingsScreen, SettingsView};
use crate::sidebar::{self, LivePlanView, LivePlans, LiveThreadView, LiveThreads};
use crate::skill_library::{
    self, SkillLibraryInput, SkillLibraryScreen, SkillLibraryView, SkillPageView,
};
use crate::source_control::{self, SourceControlInput};
use crate::stepper::StepperView;
use crate::task::{self, StepDirection, TaskDetailView};
use crate::task_changes::{self, TaskChangesInput};
use crate::task_panel::{self, TaskPanel, TaskTab};
use crate::terminal::{self, TerminalBuffers, TerminalPanelView, Terminals};
use crate::thread_chrome::{self, PlanLink};
use crate::thread_repositories::ThreadRepositoriesInput;
use crate::toasts::ToastView;
use crate::usage::{
    self, UsageBreakdown, UsageHoverStep, UsageMetric, UsageScreen, UsageScreenView,
};
use crate::window_tabs_file::SavedWindows;
use crate::worktree_settings::{self, WorktreeInput};

mod actions_wiring;
mod add_to_chat;
mod agent_tabs_wiring;
mod automation_screens;
mod browser_pane_wiring;
mod browser_wiring;
mod command_pages;
mod context_wiring;
mod devices_pane_wiring;
mod dock;
mod issues_wiring;
mod loop_wiring;
mod open_beside;
mod open_tabs;
mod prompt_links;
mod pull_requests_wiring;
mod saved_tabs;
mod side_chat;
mod skills_wiring;
mod snap_shot_wiring;
mod tab_targets;
mod thread_links;
pub(crate) mod toasts;
mod usage_wiring;
mod watch;
mod window_tabs;
pub use command_pages::CommandPage;
pub use open_tabs::{OpenTabKind, OpenTabState, OpenTabView, OpenTabsView, SplitView};
pub use tab_targets::TabTarget;
use toasts::{copy_text_effects, image_copied_toast, sample_toasts};
pub use window_tabs::WindowTabInput;
use window_tabs::{WindowTab, WindowTabs};

/// The top-level destinations. The tab stays highlighted while a plan or run opened from it is
/// on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    Plans,
    /// Loops and chains (OT plan 01a25266): the slots, the loops at work as a lineage tree, and
    /// the chains.
    Loops,
    Chats,
    /// Automation runs (plan 9be2c046): the automations list.
    Automations,
    Projects,
    Repositories,
    /// Every skill on this Mac and how it is used (plan 01a256a6).
    Skills,
    /// A repository's issues, from its tracker (OT plan 01a2344c).
    Issues,
    /// Pull requests of every repository, with saved views (OT plan 01a2a1b0).
    PullRequests,
    Search,
    Usage,
    Settings,
}

impl Tab {
    /// Every tab, in the order the sidebar, the bottom bar and the palette list them.
    pub const ORDER: [Self; 12] = [
        Self::Chats,
        Self::Plans,
        Self::Loops,
        Self::Automations,
        Self::Projects,
        Self::Repositories,
        Self::Skills,
        Self::Issues,
        Self::PullRequests,
        Self::Search,
        Self::Usage,
        Self::Settings,
    ];

    /// How many tabs the compact bottom bar shows before its More tab.
    pub const BOTTOM_BAR_SLOTS: usize = 4;

    /// The tabs the compact bottom bar shows: the first `BOTTOM_BAR_SLOTS` of [`Self::ORDER`].
    #[must_use]
    pub fn bar() -> &'static [Self] {
        &Self::ORDER[..Self::BOTTOM_BAR_SLOTS]
    }

    /// The tabs the More sheet lists: the rest of [`Self::ORDER`], in order.
    #[must_use]
    pub fn overflow() -> &'static [Self] {
        &Self::ORDER[Self::BOTTOM_BAR_SLOTS..]
    }
}

/// One tab to list in the tab bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabEntry {
    pub tab: Tab,
    /// How many items the tab's list holds: Threads, Plans, Automations, Projects and
    /// Repositories only. `None` when it is zero or not known yet (nothing is drawn), and for
    /// the other tabs.
    pub count: Option<u32>,
    /// "2 need you" on the Threads row while any thread does, and "1 need setup" on the Projects
    /// row while any project has no repository, "2 to check" on the Skills row: drawn in the warning tone in place of the count.
    /// `None` for every other tab.
    pub alert: Option<String>,
}

/// What the user can do. Ids are the strings the views carry; one that does not parse is ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Intent {
    /// Switch to a top-level screen, dropping any plan or run stacked on the current one.
    OpenTab {
        tab: Tab,
    },
    /// Open the Issues tab on a repository (a repository's "Issues" action), or on the one it
    /// showed last (`None`).
    OpenIssues {
        repository_id: Option<String>,
    },
    /// Something on the Usage page's Limits view, or the card `/usage-limits` opens (see
    /// [`crate::subscription_limits::SubscriptionLimitsInput`]).
    SubscriptionLimits {
        input: crate::subscription_limits::SubscriptionLimitsInput,
    },
    /// Something on the Usage page's Model prices sheet (see
    /// [`crate::usage_prices::UsagePricesInput`]).
    UsagePrices {
        input: crate::usage_prices::UsagePricesInput,
    },
    /// Something on the Welcome page (see [`crate::welcome::WelcomeInput`]).
    Welcome {
        input: crate::welcome::WelcomeInput,
    },
    /// Something on the feedback sheet (see [`crate::feedback::FeedbackInput`]).
    Feedback {
        input: crate::feedback::FeedbackInput,
    },
    /// Something on the Issues screen (see [`IssuesInput`]).
    Issues {
        input: IssuesInput,
    },
    /// Something on the Pull requests page (see [`PullRequestsInput`]).
    PullRequests {
        input: PullRequestsInput,
    },
    /// Something in Settings > Issues (see [`IssueSettingsInput`]).
    IssueSettings {
        input: IssueSettingsInput,
    },
    /// Something on Settings > Import or its one-time card (see
    /// [`crate::session_import::SessionImportInput`]).
    SessionImport {
        input: crate::session_import::SessionImportInput,
    },
    /// Something in Settings › Devices, or a Devices pane's first-time setup (see
    /// [`crate::devices_settings::DevicesSettingsInput`]).
    DevicesSettings {
        input: crate::devices_settings::DevicesSettingsInput,
    },
    /// Allow or refuse reading an agent's usage, on the Usage page or in Settings › Agent CLIs (see
    /// [`crate::usage_consent::UsageConsentInput`]).
    UsageConsent {
        input: crate::usage_consent::UsageConsentInput,
    },
    /// Add, change, try or remove an HTTP quota source, in Settings › Agent CLIs (see
    /// [`crate::usage_sources::UsageSourcesInput`]).
    UsageSources {
        input: crate::usage_sources::UsageSourcesInput,
    },
    /// Something in Settings › Secrets, or Check in a credential field (see
    /// [`crate::secrets_settings::SecretsInput`]).
    Secrets {
        input: crate::secrets_settings::SecretsInput,
    },
    /// Something with the switches of Settings > Agents (see
    /// [`crate::agent_switch_settings::AgentSwitchInput`]).
    AgentSwitches {
        input: crate::agent_switch_settings::AgentSwitchInput,
    },
    /// Something in Settings > Threads (see [`crate::thread_settings::ThreadSettingsInput`]).
    ThreadSettings {
        input: crate::thread_settings::ThreadSettingsInput,
    },
    /// The layers button of a scoped Settings row, and the popover it opens (see
    /// [`crate::setting_inspector::SettingInspectorInput`]).
    SettingInspector {
        input: crate::setting_inspector::SettingInspectorInput,
    },
    /// Something in Settings > Permissions (see [`PermissionSettingsInput`]).
    PermissionSettings {
        input: PermissionSettingsInput,
    },
    /// Link the issue at `url` to the chat on screen: what a paste into its composer does when
    /// `composer_editor::paste_action` answers `LinkIssue`. A failure is the composer's error.
    LinkPastedIssue {
        url: String,
    },
    /// The new thread page's "Start from an issue": stage the listed issue `key` (a chip above
    /// the field, a draft to edit, the field focused). The send that creates the thread links it.
    StartThreadFromIssue {
        key: String,
    },
    /// The staged issue chip's remove button: the thread will not be linked to it.
    ClearThreadIssue,
    /// A linked issue chip's remove button (`ChatView::linked_issues`).
    UnlinkChatIssue {
        repository_id: String,
        key: String,
    },
    /// A linked issue chip: open the issue in the Issues browser.
    OpenLinkedIssue {
        repository_id: String,
        key: String,
    },
    /// A pull request's page over the Pull requests list: from a row, a chip, a thread's details
    /// card or the palette.
    OpenPullRequest {
        repository_id: String,
        number: u64,
    },
    /// Work on a pull request: a new thread in a new worktree on its head, the pull request
    /// linked to it (from its page, a row of the list or a chip).
    WorkOnPullRequest {
        repository_id: String,
        number: u64,
    },
    /// "Work on PR" for a pull request known by its address (a chip).
    WorkOnPullRequestUrl {
        url: String,
    },
    /// A pull request known by its address (a chip, a `#` reference): its page when a registered
    /// repository's remote holds it, else the address in the browser.
    OpenPullRequestUrl {
        url: String,
    },
    /// Something on a pull request's page (see [`PullRequestInput`]).
    PullRequest {
        input: PullRequestInput,
    },
    /// Push the plan detail.
    OpenPlan {
        plan_id: String,
    },
    /// Show one task of a plan. From another task of the same plan (its previous or next) it
    /// replaces that task, so Back still returns to the plan; from anywhere else it is pushed.
    OpenTask {
        plan_id: String,
        task_id: String,
    },
    /// Step to the previous or next task of the plan, from the task on screen, wrapping at both
    /// ends; it opens the target the way `OpenTask` does from a sibling (route replaced, no
    /// reload). Resolved here rather than from an id the UI captured, so a keyboard shortcut
    /// registered once keeps stepping from wherever the screen is now. Does nothing off a task
    /// screen, before the plan's tasks load, or when the plan has a single task.
    StepTask {
        direction: StepDirection,
    },
    /// Open what a resolved reference in a description names (`ReferenceView::id`): its plan, or
    /// its task. An id that is not one of the screen's resolved references is ignored.
    OpenReference {
        id: String,
    },
    /// Push the live run screen: `run_id`, or by default the plan's active run, else its newest.
    OpenRun {
        plan_id: String,
        run_id: Option<String>,
    },
    /// Pop to the previous screen (the navigation bar's back button). It is itself a step in the
    /// history, so [`Intent::HistoryBack`] after it returns to the screen it left.
    Back,
    /// Go back through the navigation history, like a browser (⌘← / ⌘[): restore the screens as
    /// they were before the last navigation, across sidebar sections. It moves the active window
    /// tab only: every other tab keeps its own history. The view's `can_go_history_back` says
    /// whether it would do anything; it is ignored otherwise.
    HistoryBack,
    /// Undo a [`Intent::HistoryBack`] (⌘→ / ⌘]). Any other navigation clears what it could
    /// return to; the view's `can_go_forward` says whether it would do anything.
    HistoryForward,
    /// The window's tabs (plan 01a2785b): open, close, select, reopen and move one. Each tab
    /// keeps its own stack, history and scroll; see [`WindowTabInput`].
    WindowTab {
        input: WindowTabInput,
    },
    /// Open `target` in a new window (⇧⌘-click, a row menu's Open in New Window), on one tab with
    /// the stack it would get in a new tab; this window stays as it was. Only in a window group
    /// (`AppConfig::window_group`); alone, it opens in a new tab instead.
    OpenInNewWindow {
        target: TabTarget,
    },
    /// The page on show is scrolled `offset` pixels from its start, as the UI measures its main
    /// scroll column. Kept with the screen in the history, so [`Intent::HistoryBack`] can put
    /// the page back where it was (see [`PageScrollView`]). A UI sends it when scrolling settles,
    /// not for every pixel.
    SetPageScroll {
        offset: i32,
    },
    /// Reload what is on screen.
    Refresh,
    /// The connection banner's "Try again": try the daemon now, as a new start.
    RetryConnection,
    /// Settings › Paired devices › Test connection: try every address once and show each stage.
    TestConnection,
    /// Forward a port of the host to this device (remote desktop, plan 01a2a1cb, R14). `port` is
    /// what was typed; `chat_id` is the thread whose dev server it is.
    ForwardPort {
        port: String,
        chat_id: Option<String>,
    },
    /// Stop the forward on this device's `local_port`.
    StopForward {
        local_port: u16,
    },
    SetPlanFilter {
        filter: PlanFilter,
    },
    /// On the plans list: show only one project's plans (`None`: every project's).
    SetPlanProjectFilter {
        project_id: Option<String>,
    },
    /// On the plans list: show only the plans with no project (`false`: every project's again).
    SetPlanNoProjectFilter {
        no_project: bool,
    },
    /// On the plans list: show only plans whose title contains `title`, ignoring case (blank:
    /// every plan).
    SetPlanTitleFilter {
        title: String,
    },
    /// On the plans list: order the plans by `sort`.
    SetPlanSort {
        sort: PlanSort,
    },
    /// On the plans list: group the rows under their headers, or list them flat.
    SetPlansGrouped {
        grouped: bool,
    },
    /// A list row's Resume: open the plan and, once it has loaded, do what its Run plan button
    /// does (same checks, same reasons). Where the run is blocked the plan stays open, showing why.
    ResumePlan {
        plan_id: String,
    },
    /// Something on the Automations list: a choice, or a row's menu (see
    /// [`automations::AutomationsInput`]).
    Automations {
        input: automations::AutomationsInput,
    },
    /// Something on the Projects list (see [`ProjectsInput`]).
    Projects {
        input: ProjectsInput,
    },
    /// Something on a project's page (see [`ProjectDetailInput`]).
    ProjectDetail {
        input: ProjectDetailInput,
    },
    /// Push a project's detail.
    OpenProject {
        project_id: String,
    },
    /// Pin a project, or unpin it: ⇧⌘P on the highlighted one in a picker or the list.
    ToggleProjectPin {
        project_id: String,
    },
    /// Push the project editor: `project_id` edits that project, `None` creates one. `seed` is a
    /// random number from the view, which picks a new project's starting color.
    /// The scope bar of a scoped Settings page: an option's
    /// [`key`](crate::WorktreeScopeOptionView::key).
    ChooseSettingsScope {
        key: String,
    },
    /// The environment choice in front of the scope bar: an option's
    /// [`key`](crate::settings_environments::SettingsEnvironmentOptionView::key).
    ChooseSettingsEnvironment {
        key: String,
    },
    /// A project's Settings link: the scoped pages, showing that project.
    OpenProjectSettings {
        project_id: String,
    },
    OpenProjectEditor {
        project_id: Option<String>,
        seed: u64,
    },
    /// Push a repository's detail.
    OpenRepository {
        repository_id: String,
    },
    /// Push a repository's detail on its Agent setup tab: where a skipped MCP server is fixed.
    OpenRepositoryAgentSetup {
        repository_id: String,
    },
    /// On the usage screen: the window to summarise (fetches).
    SetUsageRange {
        range: UsageRange,
    },
    /// On the usage screen: one provider's usage (`None`: every provider's). Fetches.
    SetUsageProvider {
        provider: Option<String>,
    },
    /// On the usage screen: chart cost or tokens. Redraws from what is loaded.
    SetUsageMetric {
        metric: UsageMetric,
    },
    /// On the usage screen: the table by model or by day. Redraws from what is loaded.
    SetUsageBreakdown {
        breakdown: UsageBreakdown,
    },
    /// On the usage screen: whose usage to show, a [`crate::UsageMachineChoiceView::key`]. Fetches
    /// what is not loaded yet.
    SetUsageMachine {
        key: String,
    },
    /// On the usage screen: scan the agents' transcripts now, then reload.
    RefreshUsage,
    /// On the usage screen: the pointer is over the chart's bucket `index` (from
    /// `TimeSeriesChart::nearest_index`), or `None` when it leaves the plot or on Escape.
    HoverUsageChart {
        index: Option<u32>,
    },
    /// On the usage screen: an arrow key on the focused chart steps its hover.
    StepUsageChartHover {
        step: UsageHoverStep,
    },
    /// On the usage screen: the pointer is over the cost bar's segment `index` (from
    /// `ProportionBar::segment_at`), or `None` when it leaves the bar.
    HoverUsageCostSegment {
        index: Option<u32>,
    },
    /// Something on the Repositories list (see [`RepositoriesInput`]).
    Repositories {
        input: RepositoriesInput,
    },
    /// Something on a repository's page (see [`RepositoryDetailInput`]).
    RepositoryDetail {
        input: RepositoryDetailInput,
    },
    /// Something on a repository's Skills tab or on a skill's screen (see
    /// [`RepositorySkillsInput`]). Choosing Inherit, Shown or Hidden is `Intent::Mcp`'s
    /// `SkillsInput::SetRepository`.
    RepositorySkills {
        input: RepositorySkillsInput,
    },
    /// Something on the Skills list or on a skill's page (see [`SkillLibraryInput`]).
    SkillLibrary {
        input: SkillLibraryInput,
    },
    /// On a repository's detail.
    RenameRepository {
        name: String,
    },
    ArchiveRepository,
    UnarchiveRepository,
    /// Only a repository without history can be deleted; the view's `can_delete` says.
    DeleteRepository,
    /// On a repository's Checkouts tab: make the clone `checkout_id` the primary checkout; the
    /// old primary becomes a clone. The row's `can_make_primary` says whether it works.
    MakeCheckoutPrimary {
        checkout_id: String,
    },
    /// On a project's detail.
    LinkRepository {
        repository_id: String,
    },
    /// On the repositories list: the Add menu and its flows, Add folder, Clone and New project
    /// (open one with `AddRepositoryInput::Open`; see [`crate::add_repository`]). Only opening is
    /// refused off the list; the rest apply while a flow is open. A flow that ends well closes the
    /// sheet and opens the repository it made.
    AddRepository {
        input: AddRepositoryInput,
    },
    /// On a repository's detail: the Publish form for a repository with no remote (see
    /// [`crate::publish`]).
    Publish {
        input: PublishInput,
    },
    UnlinkRepository {
        repository_id: String,
    },
    DeleteProject,
    /// In the project editor: every keystroke and choice, and the save.
    SetProjectName {
        name: String,
    },
    SetProjectDescription {
        description: String,
    },
    SetProjectAbbreviation {
        abbreviation: String,
    },
    /// In the project editor: how generated titles of the project's threads read.
    SetProjectCommitInstructions {
        text: String,
    },
    SetProjectTitleStyle {
        style: String,
    },
    /// A swatch's hex, or a custom one as typed.
    SetProjectColor {
        hex: String,
    },
    /// A new random palette color; `seed` is the view's random number.
    ShuffleProjectColor {
        seed: u64,
    },
    /// An avatar the view has decoded and downscaled to about 256 px (PNG, JPEG or WebP, at most
    /// 512 KB); the model checks both and shows an error otherwise.
    SetProjectAvatar {
        mime: String,
        bytes: Vec<u8>,
    },
    RemoveProjectAvatar,
    SaveProject,
    /// On the plan detail: show a tab (Tasks, Brief, Runs, Output). It is kept while a task is
    /// open and Back returns.
    SetPlanTab {
        tab: crate::plan_layout::PlanTab,
    },
    /// On the plan detail: open the project picker.
    ChangePlanProject,
    /// In the picker: choose a project (`None`: no project). The repository follows it.
    PickPlanProject {
        project_id: Option<String>,
    },
    /// In the picker: choose one of the shown repositories (`None`: none).
    PickPlanRepository {
        repository_id: Option<String>,
    },
    /// In the picker: save the project and repository together.
    SavePlanProject,
    CancelPlanProject,
    /// The Loops view's controls, and a plan row's Start loop and Add to chain.
    Loops {
        input: LoopsInput,
    },
    /// On the plans list: load the next page (the view's `can_load_more` says whether it would
    /// do anything; it is ignored otherwise).
    LoadMorePlans,
    /// On the plan detail's run configuration: the driver runs use. Its models and efforts follow.
    SetPlanRunDriver {
        driver: String,
    },
    /// The model of every task of the plan; `None` is automatic.
    SetPlanRunModel {
        model: Option<String>,
    },
    /// The reasoning effort of every task of the plan; `None` is the driver's own.
    SetPlanRunEffort {
        effort: Option<String>,
    },
    /// Whether a run of the plan waits after each task until its work is approved.
    SetPlanReviewEachTask {
        on: bool,
    },
    /// On settings: read the agent CLIs again (the daemon may answer from a one-minute cache).
    RefreshAgents,
    /// On settings → Agents: update one agent CLI with the command the daemon reports for it.
    UpdateAgent {
        driver: String,
    },
    /// Download the embedding model that hybrid search needs, or retry a failed download. Settings
    /// and the keyword-only notices send it; see [`crate::model_fetch`].
    DownloadModel,
    /// Stop the model download. Partial files are kept: the next download resumes.
    CancelModelDownload,
    /// On the plan detail or the run screen: start a run of the plan. From the detail it also
    /// opens the new run.
    StartRun,
    /// On the plan detail or the run screen: ask the active run to stop.
    CancelRun,
    /// On the run screen: ask to close out a run left open (the view shows `close_out`).
    CloseOutRun,
    /// On the run screen's close-out confirmation: settle the run as this status (`COMPLETED`,
    /// `CANCELLED` or `FAILED`).
    CloseOutRunAs {
        status: String,
    },
    /// On the run screen: dismiss the close-out confirmation.
    CancelCloseOutRun,
    /// On the run screen: ask to mark a failed run recovered by hand (the view shows `recover`).
    MarkRunRecovered,
    /// The recover dialog's pull request number field changed (every keystroke).
    SetRecoverPrNumber {
        text: String,
    },
    /// On the recover dialog: settle the run `COMPLETED` with the pull request number entered.
    ConfirmMarkRunRecovered,
    /// On the run screen: dismiss the recover dialog.
    CancelMarkRunRecovered,
    /// The query box changed (every keystroke): searches after a pause.
    SetQuery {
        query: String,
    },
    /// Search now (the return key).
    SubmitQuery,
    /// The Search tab's Include archived switch.
    SetSearchIncludeArchived {
        include: bool,
    },
    /// On settings: show a one-time code to pair a phone.
    StartPairing,
    /// On settings: hide the pairing code.
    DismissPairing,
    /// On settings: what the device of the next pairing code may do (Full by default).
    /// On settings: rename this environment for every device (empty goes back to the host's name).
    RenameEnvironment {
        name: String,
    },
    /// On settings: rename a paired device.
    RenameDevice {
        device_id: String,
        name: String,
    },
    /// On settings: star or unstar this environment on this device.
    ToggleFavoriteEnvironment,
    /// The sidebar's switcher: list one environment's threads (`None`: every environment's).
    SelectEnvironment {
        id: Option<String>,
    },
    /// The sidebar's switcher: star or unstar the environment `id` on this device.
    FavoriteEnvironment {
        id: String,
    },
    /// The new thread page's host picker: run the thread on the environment `id` (`None`: Auto).
    PickHost {
        id: Option<String>,
    },
    /// A repository's Hosts card: how much of its new threads the environment `environment` gets,
    /// 0 to 100 (`self` is this app's own daemon; any other is a linked machine's key).
    SetHostWeight {
        repository_id: String,
        environment: String,
        weight: u8,
    },
    SetPairingAccess {
        preset: DevicePreset,
    },
    /// On settings: change what a paired device may do, without pairing it again.
    SetDeviceAccess {
        device_id: String,
        preset: DevicePreset,
    },
    /// On settings: revoke a paired device; its token stops working at once.
    RevokeDevice {
        device_id: String,
    },
    /// On settings: let in the device that asked (R4), giving it `preset`.
    ApproveAccessRequest {
        request_id: String,
        preset: DevicePreset,
    },
    /// On settings: turn a device that asked to be let in down.
    DenyAccessRequest {
        request_id: String,
    },
    /// On Devices: tick or untick a linked machine offered to this device (R3).
    ToggleMachineOffer {
        name: String,
    },
    /// On Devices: take a token for every ticked machine offered.
    AcceptMachineOffers,
    /// On Devices: turn the offered machines down.
    DeclineMachineOffers,
    /// On Machines: link a machine by its pairing code (`ot-pair://…`); `name` may be empty.
    LinkMachine {
        target: String,
        name: String,
    },
    /// On Machines: ask the machine at `address` (`host:port`) to let this one in by a short code.
    RequestMachineLink {
        address: String,
        name: String,
    },
    /// On Machines: call a linked machine something else.
    RenameMachine {
        name: String,
        new_name: String,
    },
    /// On Machines: unlink a machine, revoking this one's token there.
    UnlinkMachine {
        name: String,
    },
    /// On Machines: test an SSH host (`alias` or `user@host[:port]`) step by step.
    TestSshHost {
        target: String,
    },
    /// On Machines: open the host's first sign-in in the terminal panel.
    SignInSshHost {
        target: String,
    },
    /// On Machines: add an SSH host; `name` may be empty.
    AddSshHost {
        target: String,
        name: String,
    },
    /// On Machines: check an SSH machine's host again.
    ReconnectSshHost {
        name: String,
    },
    /// On Machines: stop waiting for a link made by code.
    CancelMachineLink {
        id: String,
    },
    /// On settings: turn phone access (the daemon serving phones over TCP+TLS) on or off.
    SetPhoneAccess {
        enabled: bool,
    },
    /// On settings: turn "Reach this Mac from anywhere" (the relay route) on or off.
    SetRelay {
        enabled: bool,
    },
    /// On settings: save the relay's address (`wss://…`).
    SetRelayUrl {
        url: String,
    },
    /// On settings › Automation runs: save the webhook relay's address (empty: the default).
    SetWebhookRelayUrl {
        url: String,
    },
    /// On settings › Automation runs: dismiss the notice that webhook deliveries were lost.
    DismissWebhookGap,
    /// On settings › Agents: add a folder to `extra_path` (the daemon checks it is an absolute directory).
    AddExtraPath {
        folder: String,
    },
    /// On settings › Agents: remove a folder from `extra_path`.
    RemoveExtraPath {
        folder: String,
    },
    /// On settings: turn "Wake this Mac for scheduled runs" on or off.
    SetWakeForAutomations {
        enabled: bool,
    },
    /// On settings › Automations: the limit on how many automations run at once.
    AutomationLimit {
        input: crate::automation_limit::AutomationLimitInput,
    },
    /// On settings › General: turn "Keep this Mac awake" on or off.
    SetKeepAwake {
        enabled: bool,
    },
    /// Settings › General's background activity profile and hold during turns.
    PowerSettings {
        input: crate::power_settings::PowerInput,
    },
    /// On settings › General: **Reset and ask** for otd's Screen Recording permission.
    AskForScreenRecording,
    /// The window came to the front: read otd's permissions again if Settings › General shows them.
    /// The user may have answered the macOS prompt or used System Settings meanwhile. The app's own
    /// permissions for SnapShots are read again too, while those are on. The shared
    /// actions on show are read from their file again too.
    CheckPermissions,
    /// On settings: turn notifications about automation runs on or off (this device only).
    SetNotificationsEnabled {
        enabled: bool,
    },
    /// On settings › Browser: where web links clicked in the app open (this device only).
    SetOpenLinksIn {
        open_links_in: OpenLinksIn,
    },
    /// On settings: notify about every run that completes (true) or about failures only.
    SetNotifyEveryRun {
        every_run: bool,
    },
    /// On settings: save the address phone access listens on and the addresses a pairing code
    /// carries (comma-separated). An empty `bind` leaves it as it is.
    SetPhoneAddresses {
        bind: String,
        advertise: String,
    },
    /// On settings: something in the Source control section (OT plan 9be2c046): opening it, the scope
    /// picker, a switch or field, a host mapping, a reset, a token or a refresh.
    SourceControl {
        input: SourceControlInput,
    },
    /// On settings: something in the Worktrees section (OT plan 4ae66d2c): the scope picker, a field, an
    /// Advanced group, a reset or the cleanup preview.
    Worktrees {
        input: WorktreeInput,
    },
    /// On settings → Worktrees: something in the automation-run worktrees list (plan 9be2c046):
    /// remove one (the second tap, with its confirmation, for work that is not pushed), remove
    /// the clean ones, prune branches.
    /// On an agent's report about OpenThrottle, in its thread or in Settings › Diagnostics.
    AgentFeedback {
        input: crate::agent_feedback::AgentFeedbackInput,
    },
    /// On Settings › Open source licences (OT plan 01a2d21b).
    Licenses {
        input: crate::licenses::LicensesInput,
    },
    /// On Settings › Diagnostics (OT plan 01a2d21b).
    Diagnostics {
        input: crate::diagnostics::DiagnosticsInput,
    },
    /// Settings › Storage: read the sizes again.
    RefreshStorage,
    /// Settings › Storage: Reclaim.
    ReclaimStorage,
    /// Settings › Storage: keep logs or recordings for `days`, or everything for `None`. Keeping
    /// less asks first (`StorageView::confirm`).
    SetRetention {
        kind: crate::storage::RetentionKind,
        days: Option<u32>,
    },
    /// The answers to that dialog.
    ConfirmRetention,
    CancelRetention,
    /// A memory notice's "Stop heaviest": ask before stopping the run whose CLI is `pid`.
    AskStopHeaviest {
        pid: u32,
    },
    ConfirmStopHeaviest,
    CancelStopHeaviest,
    /// A disk notice's Reclaim: open Settings › Storage and reclaim.
    ReclaimFromNotice,
    /// Settings › Updates: Check now.
    CheckUpdates,
    /// Settings › Updates: follow `stable` or `nightly`.
    SetUpdateTrack {
        track: String,
    },
    /// Settings › Updates: Check automatically.
    SetCheckUpdatesAutomatically {
        on: bool,
    },
    /// Settings › Updates: Install and restart.
    InstallUpdate,
    /// Settings › Updates: Update everything.
    UpdateEverything,
    /// Settings › Updates: retry one row of "Update everything".
    RetryUpdate {
        key: String,
    },
    /// Settings › Updates: copy the package manager's command.
    CopyUpdateCommand,
    AutomationWorktrees {
        input: crate::automation_worktrees::AutomationWorktreeInput,
    },
    /// In a thread's Browser pane (plan 01a27bad). `chat_id` is the thread the pane is drawn
    /// for: input for another thread's pane is dropped, and `Show` moves the pane to its thread.
    /// `None` (a shortcut) is the pane on screen.
    BrowserPane {
        chat_id: Option<String>,
        input: crate::browser_pane::BrowserPaneInput,
    },
    /// In a thread's Devices pane (plan 01a2a1bd). `chat_id` as for `BrowserPane`.
    DevicesPane {
        chat_id: Option<String>,
        input: crate::devices_pane::DevicesPaneInput,
    },
    /// The agent's browser tabs (plan 01a27bad): the floating preview over a thread, or the
    /// docked one in its Browser pane (`Thread`, `owner_id` the chat's id), or the run page's
    /// (`Run`, the run's id). Input for an owner the slot no longer follows is dropped, but
    /// `Show`, which moves the slot to it.
    AgentTabs {
        slot: crate::agent_preview::AgentTabsSlot,
        owner_id: String,
        input: crate::agent_preview::AgentTabsInput,
    },
    /// On settings → Terminal: something in the shell rows (plan 01a2445b).
    TerminalSettings {
        input: crate::terminal_settings::TerminalSettingsInput,
    },
    /// On settings → Agents: something in the background text section (plan 01a23a7f).
    TextGen {
        input: crate::textgen_settings::TextGenInput,
    },
    /// On settings → Agents: something in the local models section (plan 22da6d99).
    AgentModels {
        input: crate::agent_models_settings::AgentModelsInput,
    },
    LocalModels {
        input: crate::local_models_settings::LocalModelsInput,
    },
    /// Something in Settings › Browser (plan 01a25310).
    Browser {
        input: crate::browser_settings::BrowserInput,
    },
    /// On settings → Connected agents: something on the page (plan 01a23a7f).
    AgentClients {
        input: crate::agent_clients_settings::AgentClientsInput,
    },
    /// On settings, or a repository's screen: something in the MCP servers section (OT plan c95247a4):
    /// the catalog, the connect form, a server's manage panel, a switch or a repository override.
    Mcp {
        input: McpInput,
    },

    /// Something in a repository page's Loop validation section: approve or withdraw a file's
    /// list, or edit the setting.
    /// Approve or revoke the sites of a repository's `.openthrottle/browser.json`.
    RepositoryBrowser {
        repository_id: String,
        input: RepositoryBrowserInput,
    },
    /// Open a repository's page at its Browser sites block.
    OpenBrowserSites {
        repository_id: String,
    },
    LoopValidation {
        repository_id: String,
        input: LoopValidationInput,
    },

    // ----- project actions and their terminals (plan 69db36ec) -----
    /// Something in a repository's actions editor (on its screen): the form, delete, reorder.
    Actions {
        repository_id: String,
        input: ActionsInput,
    },
    /// Run an action in its repository's checkout (the thread's worktree, else the main
    /// checkout): the terminal it returns takes the focus and the panel opens.
    RunAction {
        action_id: String,
    },
    /// Something in a repository page's Shared actions block (plan 01a2bf50): approve, revoke, hide
    /// or show one, or its shortcut.
    ProjectConfig {
        repository_id: String,
        input: ProjectConfigInput,
    },
    /// "Approve and run" in the dialog over a shared action, on the text that hashes to `hash`.
    ApproveSharedAction {
        hash: String,
    },
    /// Close that dialog; nothing is approved.
    DismissSharedAction,
    /// A chord from the UI (`cmd+alt+r`): run the current repository's action that has it.
    RunActionShortcut {
        chord: String,
    },
    /// Show or hide the terminal panel at the bottom.
    ToggleTerminalPanel,
    /// Open the user's login shell in a new terminal (plan 74423800): in the thread's worktree,
    /// else the main checkout of the repository on screen, else the home folder. Its tab takes the
    /// focus and the panel opens.
    NewTerminal,
    /// Focus the terminal tab before or after the focused one, wrapping (⌘⇧[ and ⌘⇧]).
    StepTerminal {
        direction: StepDirection,
    },
    /// Close the focused terminal's tab, stopping it first when it runs (⌘W in a terminal).
    CloseFocusedTerminal,
    /// Make a terminal's tab the focused one.
    FocusTerminal {
        terminal_id: String,
    },
    /// Keystrokes or a paste, for a running terminal.
    TerminalInput {
        terminal_id: String,
        data: Vec<u8>,
    },
    /// The terminal grid's size changed.
    ResizeTerminal {
        terminal_id: String,
        rows: u16,
        cols: u16,
    },
    /// The terminal is being used here, with this grid: make it the terminal's size again, whatever
    /// another client set since (plan 01a2bf4e, decision 11).
    ClaimTerminalSize {
        terminal_id: String,
        rows: u16,
        cols: u16,
    },
    /// Clear a running terminal (⌘K): the daemon drops its scrollback and everything above the
    /// cursor's line, and every widget showing it redraws from the cleared screen.
    ClearTerminal {
        terminal_id: String,
    },
    StopTerminal {
        terminal_id: String,
    },
    /// Run the terminal's action again in the same checkout; the new terminal takes the focus.
    RestartTerminal {
        terminal_id: String,
    },
    /// Close a terminal's tab, stopping it first when it runs.
    DismissTerminal {
        terminal_id: String,
    },
    /// Terminate in the close confirm (`TerminalPanelView::close_confirm`): close that shell.
    ConfirmCloseTerminal {
        terminal_id: String,
    },
    /// Cancel or Esc in the close confirm: the shell runs on.
    CancelCloseTerminal {
        terminal_id: String,
    },
    /// ⌘F (Ctrl+Shift+F off macOS) in the terminal panel: open the find bar over the focused
    /// terminal, or put the keyboard back in its field.
    OpenTerminalSearch,
    /// Esc in the find bar.
    CloseTerminalSearch,
    /// The find field's text.
    SetTerminalSearchQuery {
        query: String,
    },
    /// The find bar's Match case toggle.
    SetTerminalSearchCaseSensitive {
        case_sensitive: bool,
    },
    /// Enter (`Next`: the older match, up) or ⇧Enter (`Previous`: the newer one, down) in the find
    /// bar, wrapping.
    StepTerminalSearch {
        direction: StepDirection,
    },

    // ----- chat (ADR-24) -----
    /// Show a conversation by pushing it over the chat list (the compact layout). `None` is a new
    /// chat. From a conversation it replaces that one instead of stacking another.
    OpenChat {
        chat_id: Option<String>,
    },
    /// A subagent's or delegated chat's card, the Agents rows of the details column, or the
    /// Needs-you item of a delegated chat (plan 01a29ab9): the chat shows beside the current one,
    /// reusing a tab that already shows it. With `parent_chat_id`, this tab first shows the
    /// parent (bringing forward a tab that already does), so the chat opens beside it. ⌘-click
    /// opens it in a new tab instead, as for every link (`tab_target` is the thread).
    OpenChatBeside {
        chat_id: String,
        parent_chat_id: Option<String>,
    },
    /// A fork's "Side chat of <parent>" (plan 01a29ab9): the tab or split pane that already shows
    /// the parent comes forward, else this tab opens it.
    OpenParentChat {
        chat_id: String,
    },
    /// Add to chat (plan 01a29ab9) on the open side chat's or subagent's reply: a quote of the
    /// reply of turn `turn_id` (the latest finished one when `None`), or of `text` when part of it
    /// was selected, and this thread's link chip, at the end of its parent's draft, the parent
    /// focused. Offered while `ChatView::add_to_chat` is enabled.
    AddToParentChat {
        turn_id: Option<String>,
        text: Option<String>,
    },
    /// Open a new thread, focused, with a workspace preselected: the repository's primary
    /// checkout, else the project's only active repository's (ADR-25). A default, not a choice:
    /// it is never remembered, and a plain `OpenChat { chat_id: None }` starts unseeded again.
    NewThreadIn {
        repository_id: Option<String>,
        project_id: Option<String>,
    },
    /// Open a conversation with its changes review open (a To review row's Review).
    ReviewChat {
        chat_id: String,
    },
    /// Show a conversation beside the list (the wide layout): the route stays where it is. `None`
    /// is a new chat.
    SelectChat {
        chat_id: Option<String>,
    },
    RenameChat {
        chat_id: String,
        title: String,
    },
    PinChat {
        chat_id: String,
        pinned: bool,
    },
    /// Unlink a pull request, by address, from the open thread; it stays unlinked.
    UnlinkPullRequest {
        url: String,
    },
    /// Delete a chat now; the list view's `undo` offers to bring it back for five seconds.
    DeleteChat {
        chat_id: String,
    },
    /// The toast's Undo: bring back what the last delete, archive or unarchive did.
    UndoDeleteChat,
    LoadMoreChats,
    /// Switch the list between the chats and the archived chats (the view's `archived` says which).
    ToggleArchivedChats,
    /// Show a status tab of the thread list (`ChatListView::tabs`, in `ChatTab::ALL` order).
    SetChatTab {
        tab: chat_list::ChatTab,
    },
    /// Sort the thread list (`ChatListView::sort_options`).
    SetChatSort {
        sort: ot_client::domain::ChatSort,
    },
    /// The thread list's title filter changed (empty clears it). The daemon filters, so every
    /// page matches, not only the loaded ones.
    SetChatTitleFilter {
        title: String,
    },
    /// Limit the thread list to one project's threads, or all with no id.
    SetChatProjectFilter {
        project_id: Option<String>,
    },
    /// Lay the thread list out by status or by the user's groups (`ChatListView::grouping_options`).
    SetChatGrouping {
        grouping: chat_list::ChatGrouping,
    },
    /// Turn one detail of the thread rows on or off (`ChatListView::row_details`).
    SetRowDetail {
        detail: chat_list::RowDetail,
        on: bool,
    },
    /// Show the default details on the thread rows again.
    ResetRowDetails,
    /// Show or hide one row or section of the thread details column
    /// (`ThreadPropertiesView::menu`), on every thread.
    SetThreadDetail {
        detail: crate::thread_details::ThreadDetail,
        on: bool,
    },
    /// Show every row of the thread details column again.
    ResetThreadDetails,
    /// Open or close the Settled section; opening it loads its first page.
    ToggleSettledChats,
    /// Load the next page of the Settled section (`ChatSectionView::can_load_more`).
    LoadMoreSettledChats,
    /// Snooze or wake threads, and the snooze dialog and the Snoozed section (plan 01a29436).
    Snooze {
        input: crate::snooze::SnoozeInput,
    },
    /// A chat row was dropped on a section: on Settled it settles the chat, on Snoozed it opens
    /// the snooze dialog for it; on Active, a group or Pinned it reactivates a settled chat or
    /// wakes a snoozed one, and then groups or pins it.
    DropChat {
        chat_id: String,
        target: chat_list::ChatDropTarget,
    },
    /// A chat row was dropped on a pinned row: a pinned chat takes that row's place and any other
    /// is pinned just before it.
    PlaceChat {
        chat_id: String,
        target_id: String,
    },
    /// Throw away the open draft, text and attachments both; a toast offers to put it back for
    /// five seconds.
    DiscardDraft,
    /// The close button of the notice over a draft a prompt link opened (plan 01a29e9e).
    DismissLinkNotice,
    /// The remove button of the pull request chip on a draft a prompt link opened: the thread
    /// starts on the draft's default target instead of the pull request's branch.
    RemoveLinkPullRequest,
    /// Cmd+S in the composer: stash the draft, or open the list of stashes when it is empty.
    StashChatDraft,
    /// Mark up an unsent image (see [`crate::composer::markup`]).
    Markup {
        input: composer::MarkupInput,
    },
    /// Preview the attachment with this id (a composer chip's `attachment_id`, a sent turn's
    /// attachment).
    PreviewAttachment {
        attachment_id: String,
    },
    CloseAttachmentPreview,
    /// Show the previewed Markdown as its source, or rendered.
    ShowPreviewSource {
        source: bool,
    },
    /// Open a copy of the previewed file, or show it in Finder.
    OpenPreviewedAttachment {
        reveal: bool,
    },
    /// Up (`older`) or Down in the composer: recall a sent prompt (plan 01a29437).
    RecallChatPrompt {
        older: bool,
    },
    /// Close the list of stashes.
    CloseChatStashes,
    /// Put this stash (`StashRowView::id`) into the composer, stashing the draft there first.
    PickChatStash {
        stash_id: String,
    },
    DeleteChatStash {
        stash_id: String,
    },
    /// The archived chat bar's Unarchive.
    UnarchiveChat {
        chat_id: String,
    },
    /// Run a row's menu entry (`ChatRowView::actions`).
    ChatRowAction {
        chat_id: String,
        action: chat_list::RowAction,
    },
    /// Click a row's box (or alt- or shift-click the row) to pick it for the bulk bar.
    PickChat {
        chat_id: String,
        mode: chat_list::PickMode,
    },
    /// A row's quick button pressed, dragged over other rows and released
    /// (`ChatRowView::quick_action`, `ChatListView::range`).
    DragChats {
        input: chat_list::ChatRangeInput,
    },
    /// The bulk bar's "Select all N".
    PickAllChats,
    /// Esc in the list, or the bulk bar's close: pick nothing.
    ClearChatPicks,
    /// A bulk bar button (`ChatListView::bulk`); Delete opens its confirmation.
    BulkChats {
        action: chat_list::BulkAction,
    },
    /// The bulk bar's Move to group menu (`ChatBulkView::group_targets`); no id takes the
    /// picked threads out of their group.
    BulkMoveChats {
        group_id: Option<String>,
    },
    /// Delete the picked threads, after the bar's confirmation.
    ConfirmBulkDelete,
    CancelBulkDelete,
    /// A letter typed while the list has focus and no text field is editing: acts on the selected
    /// row. Case-insensitive; only the first character counts.
    /// Show the previous or next thread that needs you in the list's panel (`N` is the next one,
    /// by `ChatShortcut`); it wraps.
    NeedsYouStep {
        direction: StepDirection,
    },
    /// Allow the permission request the panel shows once (`NeedsYouPermissionView::request_id`).
    NeedsYouAllow {
        request_id: String,
    },
    /// Allow it, and every later request of its thread the rule shown on its card covers
    /// (`NeedsYouPermissionView::always_label`).
    NeedsYouAlwaysAllow {
        request_id: String,
    },
    /// Allow it, and every later request of its repository the rule on the button covers
    /// (`NeedsYouPermissionView::repository_label`, plan 01a29438).
    NeedsYouAlwaysAllowInRepository {
        request_id: String,
    },
    /// Allow it on every run of the automation that started its turn, with the scope the button
    /// names (`NeedsYouPermissionView::automation`, plan 01a2804e).
    NeedsYouAllowOnAutomation {
        request_id: String,
    },
    /// Deny it.
    NeedsYouDeny {
        request_id: String,
    },
    /// Pick option `index` of the question the panel shows (`NeedsYouOptionView::index`).
    NeedsYouPick {
        request_id: String,
        index: u32,
    },
    /// Send the panel's free-text reply: a question's answer in the user's own words, or the
    /// message a denied permission request tells the agent. Blank is ignored.
    NeedsYouReply {
        request_id: String,
        text: String,
    },
    ChatShortcut {
        key: String,
    },
    /// The chat sidebar's filter field changed (every keystroke; Escape sends an empty one).
    /// `ChatListView::filter` is the text to show; ignored in the archived view.
    SetChatFilter {
        query: String,
    },
    /// A row's title field opened or closed without saving (`RenameChat` saves).
    CancelRenameChat,
    /// Move a chat into a group, or out of its group with no `group_id`. Pinning and grouping are
    /// exclusive: moving in unpins.
    MoveChatToGroup {
        chat_id: String,
        group_id: Option<String>,
    },
    /// Open the new-group name field (`ChatListView::new_group`); a given chat moves into the group
    /// once it exists.
    StartNewChatGroup {
        chat_id: Option<String>,
    },
    CancelNewChatGroup,
    /// Create the group named in the new-group field.
    CreateChatGroup {
        name: String,
    },
    /// Collapse or expand a group's section.
    /// Collapse or expand a project's section of the thread list (the Project grouping); the
    /// device remembers which are collapsed.
    ToggleChatProject {
        project_id: String,
    },
    ToggleChatGroup {
        group_id: String,
    },
    StartRenameChatGroup {
        group_id: String,
    },
    CancelRenameChatGroup,
    RenameChatGroup {
        group_id: String,
        name: String,
    },
    /// Delete a group; its chats stay in the sidebar, ungrouped.
    DeleteChatGroup {
        group_id: String,
    },
    /// Pin a group, or unpin it: pinned groups come first.
    PinChatGroup {
        group_id: String,
    },
    /// A group menu's Mark all read, Settle all or Archive all, on every thread showing in the
    /// group; Archive all asks first (`ChatListView::group_confirm`).
    ChatGroupAction {
        group_id: String,
        action: chat_list::GroupBulkAction,
    },
    ConfirmGroupArchive,
    CancelGroupArchive,
    /// Drag a group onto another: it takes that group's place in the order.
    MoveChatGroup {
        group_id: String,
        target_id: String,
    },
    /// Stop the running turn of the conversation on screen.
    StopChat,
    LoadEarlierTurns,
    /// Answer a permission prompt on a running turn: `choice` allow, or deny with an optional
    /// `message` (blank is none; ignored for allow). With `AlwaysAllow`, `scope` is the index of
    /// the picked `PermissionCardView::scopes` entry; none is the card's default scope.
    AnswerPermission {
        turn_id: String,
        request_id: String,
        choice: PermissionChoice,
        message: Option<String>,
        scope: Option<u32>,
    },
    /// Revoke the "always allow" rule `rule_id` of the thread on screen
    /// (`AllowedRuleView::rule_id`): its next request asks again.
    RevokeAllowedRule {
        rule_id: String,
    },
    /// Allow or deny a delegated chat's tool prompt shown in its parent's thread (a `ChildAsk`
    /// item, plan 01a2344c). The answer goes to the child.
    AnswerChildPermission {
        child_chat_id: String,
        child_turn_id: String,
        request_id: String,
        choice: PermissionChoice,
    },
    /// Give the secret a running turn waits for, or refuse it (plan 01a2c5bb). The value is in the
    /// intent and its effect only, and neither prints it.
    AnswerSecret {
        turn_id: String,
        request_id: String,
        answer: ot_client::SecretAnswer,
    },
    /// The "Wake on PR activity" switch of the open thread.
    SetWakeOnPr {
        on: bool,
    },
    /// Delete the private file of a secret the open thread was given.
    RemoveSecret {
        secret_id: String,
    },
    /// Answer a clarifying question on a running turn: one reply per question, or `None` to
    /// decline. A blank answer keeps the card open.
    /// Files picked, pasted or dropped onto a question of an open question card: they upload as
    /// the composer's do and go with `AnswerQuestion`.
    AttachAnswerFiles {
        turn_id: String,
        request_id: String,
        question: String,
        files: Vec<FileInput>,
    },
    /// Take a chip (`QuestionView::files`' id) off a question card.
    RemoveAnswerFile {
        turn_id: String,
        request_id: String,
        attachment_id: String,
    },
    AnswerQuestion {
        turn_id: String,
        request_id: String,
        answers: Option<Vec<QuestionReply>>,
    },
    /// A sandboxed surface in the thread (the visual or MCP App of tool call `call_id`, plan
    /// 01a2344c) posted `json` to its host: pass on every message its relay hears. `dark` is
    /// whether the UI shows dark now (an app's theme).
    SurfaceMessage {
        call_id: String,
        json: String,
        dark: bool,
    },
    /// Show the MCP App or visual of tool call `call_id` full screen, as the user asked (its
    /// header's expand button). Whatever was full screen goes back inline.
    EnterAppFullscreen {
        call_id: String,
    },
    /// Close the full screen MCP App or visual (`TurnItemView::App`'s and `Visual`'s
    /// `fullscreen`): it goes back inline.
    LeaveAppFullscreen,
    /// The plan picker of a visual's Attach to plan (`ConversationView::attach_visual`).
    AttachVisual {
        input: crate::attach_visual::AttachVisualInput,
    },
    /// The picker of Continue on another machine… (`ConversationView::continue_on`), plan
    /// 01a2a1cb, R13.
    ContinueOn {
        input: crate::continue_on::ContinueOnInput,
    },
    /// Allow or deny what a sandboxed surface asked to do (`TurnItemView::AppAsk`).
    AnswerAppAsk {
        call_id: String,
        ask_id: u64,
        choice: PermissionChoice,
    },
    EditQueuedTurn {
        turn_id: String,
        prompt: String,
    },
    RemoveQueuedTurn {
        turn_id: String,
    },
    /// Hand a queued message to the running turn without stopping it (`chat.steer`).
    SteerQueuedTurn {
        turn_id: String,
    },
    SendQueuedTurnNow {
        turn_id: String,
    },
    /// Send a failed turn's prompt again, with its settings.
    /// A button of the usage-limit card on the open thread's latest turn (plan 01a29ab9).
    UsageLimit {
        action: crate::usage_limit::UsageLimitAction,
    },
    RetryTurn {
        turn_id: String,
    },
    SetChatDraft {
        text: String,
    },
    /// A paste `composer_editor::paste_action` says is too long for the draft.
    AttachPastedText {
        text: String,
        selection_start: u32,
        selection_end: u32,
    },
    /// Undo on the last long paste: its text goes in the draft instead of the file.
    UndoPastedText,
    /// API keys pasted into the composer. A value is in the intent only, and is never printed.
    ComposerKeys {
        input: composer::PastedKeysInput,
    },
    /// Add a secret by hand from anywhere: opens a new thread when no composer is on screen.
    AddSecret,
    /// Files picked, pasted or dropped onto the composer (plans b8f7f54e, 01a27582): images, and
    /// any UTF-8 text file. Each becomes a chip that uploads; a refused one is named in the
    /// composer's attachment error. Set `paste_has_text` when they came with a paste that also
    /// carried text: the paste is then text, and the files are ignored.
    AttachChatFiles {
        files: Vec<FileInput>,
        paste_has_text: bool,
    },
    /// Files dropped on a thread's row: open the thread as a click does, then attach them to its
    /// draft, unsent, with the checks of `AttachChatFiles`. They join what the draft already
    /// holds, and wait for the thread to finish loading. Ignored for an archived thread, an
    /// unknown one, and while offline.
    AttachFilesToChat {
        chat_id: String,
        files: Vec<FileInput>,
    },
    /// A page element or page region the user pointed at in a browser tab (plan 01a27bad): a
    /// chip in the composer's draft, sent as untrusted page content with its crop.
    AttachPageChip {
        chip: PageChipInput,
    },
    /// A captured window (plan 01a2bf4e): a chip in the draft on screen, or in a new thread's when
    /// none can take it, with its picture, and its app, title and app text sent as untrusted
    /// content.
    AttachWindow {
        window: crate::snap_shot::Capture,
    },
    /// Add to chat on a terminal's selection: a chip on the thread's message, its token at the
    /// caret. `text` is the selection as the terminal widget gives it.
    AddTerminalExcerpt {
        terminal_id: String,
        text: String,
    },
    /// Cite: `text`, selected in the reply of the open thread's turn `turn_id`, becomes a quote
    /// chip on the message, with its token at the caret and its comment field focused. Offered
    /// while `ChatView::can_cite`.
    CiteReply {
        turn_id: String,
        text: String,
    },
    /// The comment typed on a quote chip (`ContextChipView::id`).
    SetQuoteComment {
        attachment_id: String,
        comment: String,
    },
    /// A quote chip's comment field took the keyboard (`ContextChipView::focus_comment`).
    QuoteCommentFocused {
        attachment_id: String,
    },
    /// Upload a captured window's picture again, after its upload failed (`ContextChipView::retry`).
    RetryChatAttachment {
        attachment_id: String,
    },
    /// Take an image or page chip (`ComposerAttachmentView::id`, `ContextChipView::id`) out of the
    /// composer's draft.
    RemoveChatAttachment {
        attachment_id: String,
    },
    /// The caret in the composer's draft moved to this UTF-16 offset. Send it after
    /// `SetChatDraft` on every edit and selection change: the `@` menu follows the caret.
    SetChatCaret {
        position: u32,
    },
    /// A key the composer's open `/` or `@` menu takes (see `ComposerView::slash_commands` and
    /// `ComposerView::file_mentions`). Accept on a session command runs it.
    MentionKey {
        key: composer::MentionKey,
    },
    /// An entry of the composer's `/` menu was picked by click or tap: a skill is written into
    /// the draft as `/slug `, a session command runs.
    PickSlashCommand {
        index: u32,
    },
    /// An entry of the composer's `@` menu was picked by click or tap.
    PickMention {
        index: u32,
    },
    /// A folder picked in the system panel or dropped on the composer: the draft mentions its
    /// path. Nothing is uploaded.
    MentionFolder {
        path: String,
    },
    /// A pull request's URL pasted alone over this selection (UTF-16 offsets): it becomes a chip.
    AttachPastedPullRequest {
        url: String,
        selection_start: u32,
        selection_end: u32,
    },
    /// The composer's driver picker, on a new chat only (a chat keeps its driver). Remembered
    /// for the next new chat.
    SetChatDriver {
        driver: String,
    },
    SetChatModel {
        model: String,
    },
    SetChatEffort {
        effort: String,
    },
    /// The model chip opened its picker: the search is empty and the rail shows the composer's
    /// agent.
    OpenModelPicker,
    CloseModelPicker,
    /// The model picker's search text: it lists every agent's models that match.
    SetModelPickerQuery {
        text: String,
    },
    /// The model picker's rail: show this agent's models.
    BrowseModelPickerAgent {
        driver: String,
    },
    /// A model in the picker, of any agent: another agent's switches a new thread to it first.
    PickChatModel {
        driver: String,
        model: String,
    },
    /// The effort slider's arrow keys: this many stops up, or down when negative.
    StepChatEffort {
        by: i32,
    },
    /// "Use this for new threads" in the model picker: new threads start on the agent, model
    /// and effort on screen. Kept across launches.
    SetUseForNewThreads {
        on: bool,
    },
    SetChatAccess {
        access: ChatAccess,
    },
    /// The composer's Browser toggle: give the thread the browser toolset, or take it away.
    SetChatBrowser {
        enabled: bool,
    },
    /// The composer's Devices switch: let the thread's agent use devices, or stop it.
    SetChatDevices {
        enabled: bool,
    },
    /// The browser profile beside the composer's Browser toggle (`None`: the default one).
    SetChatBrowserProfile {
        profile_id: Option<String>,
    },
    /// Add or remove a checkout from the composer's targets.
    ToggleChatTarget {
        checkout_id: String,
    },
    /// Make a selected target the working directory (first).
    SetChatPrimaryTarget {
        checkout_id: String,
    },
    /// The target picker's search text.
    SetChatTargetFilter {
        text: String,
    },
    /// Open or close a repository's group in the target picker; `None` is the "Other" group.
    ToggleChatTargetGroup {
        repository_id: Option<String>,
    },
    /// Keep elevated access in the next app session.
    SetChatRemember {
        remember: bool,
    },
    /// Settings › Composer: a message sent while the agent works steers (else it queues).
    SetSteerFollowUps {
        enabled: bool,
    },
    /// Settings › Composer: suggest the next message after each turn.
    SetSuggestPrompts {
        enabled: bool,
    },
    /// Tab on the composer's suggestion: put it in the draft.
    AcceptSuggestedPrompt,
    /// Esc on the composer's suggestion: drop it.
    DismissSuggestedPrompt,
    /// Settings › Composer: style Markdown while typing (on) or use a plain text field (off).
    SetLiveMarkdown {
        enabled: bool,
    },
    /// Send the draft (the return key): it queues while a turn runs. A draft that is exactly a
    /// session command (`/clear`, `/compact`, `/restart`) runs it instead. While a plan or task
    /// screen's dock drives the conversation, the turn carries the dock's subject, as with
    /// `SendDockChat`.
    SendChat,
    /// Clear, compact or restart the agent session of the conversation on screen (the chat menu,
    /// or an entry of the composer's `/` menu, which also empties the draft).
    RunSessionCommand {
        command: SessionCommand,
    },
    /// Pause, resume or clear the goal of the thread on screen (its strip).
    ControlGoal {
        action: GoalAction,
    },
    /// Show all of the goal's criteria, or one line of it.
    ToggleGoalDetails,
    /// Start dictating into the composer's draft (the microphone button).
    StartDictation,
    /// Stop dictating: the final transcript is added to the draft.
    StopDictation,
    /// Stop dictating and add nothing.
    CancelDictation,
    /// The dictation shortcut: start, or stop when listening.
    ToggleDictation,
    /// Ask again whether the speech model is installed: the app became active, or Settings
    /// opened. The OS can install or remove it behind the app's back.
    CheckDictationModel,
    /// Download the speech model (Settings › Dictation).
    InstallDictationModel,
    /// Settings › SnapShots: a switch, the shortcut or a permission (see [`crate::snap_shot`]).
    SnapShots {
        input: crate::snap_shot::SnapShotInput,
    },
    /// Take SnapShot: capture the window in front of all but this app's into the draft. Says why
    /// when SnapShots are off; nothing without an engine.
    TakeSnapShot,
    /// Open Settings at its Dictation section, on the General page: where the speech model is
    /// downloaded.
    OpenDictationSettings,
    /// Open Settings at its Local models section, on the Agents page: where the `local` agent's
    /// endpoint is chosen.
    OpenLocalModelsSettings,
    /// Open Settings on its MCP Servers page.
    OpenMcpSettings,
    /// Show one page of Settings. It replaces the page on show rather than stacking on it, so
    /// history Back does not walk through settings pages.
    OpenSettingsPage {
        page: SettingsPage,
    },
    /// A Search settings hit: show `page` of Settings, scrolled to the row whose
    /// `setting_key` is `key` and highlighted for a moment.
    OpenSettingsRow {
        page: SettingsPage,
        key: String,
    },
    /// On a project's detail: add, import, remove or rescan its folders (OT plan a2a61f62). The
    /// shell opens its folder panel when `ProjectFoldersView::add_panel_request` or
    /// `import_panel_request` changes, and answers with `FolderChosen`, `WorkspaceChosen` or
    /// `PanelCancelled`.
    ProjectFolders {
        input: FolderInput,
    },
    /// On a project's page: its context (plan 3ec070a7).
    ProjectContext {
        input: ContextInput,
    },
    /// On a plan's detail: which of its project's context it gets.
    PlanContext {
        input: PlanContextInput,
    },
    /// In the "Add to project context" dialog (`AppView::context_attach`), which
    /// `RowAction::AddToContext` opens.
    ContextAttach {
        input: ContextAttachInput,
    },
    /// On a conversation: the changes panel (OT plan a2a61f62).
    Changes {
        input: ChangesInput,
    },
    /// On a conversation: the rewind picker.
    /// Bring back what Edit from here hid.
    UndoEdit,
    Rewind {
        input: RewindInput,
    },
    /// On a conversation: add repositories to the thread, or take back a queued one.
    ThreadRepositories {
        input: ThreadRepositoriesInput,
    },
    /// A new chat's worktree picker: add the repository to the worktree, or take it out. The
    /// first one is the primary.
    ToggleWorktreeRepository {
        repository_id: String,
    },
    /// A new chat's worktree picker: start in the folders of the target picker instead of a new
    /// worktree.
    UseCheckout,
    /// Make a repository of the new chat's worktree its primary (first).
    SetWorktreePrimary {
        repository_id: String,
    },
    /// A thread's worktree could not use a repository's create command until it is approved: open
    /// Settings on Worktrees, showing that repository's commands.
    OpenWorktreeApproval {
        repository_id: String,
    },
    /// Open or close one activity group of the conversation on screen.
    ToggleActivityGroup {
        group_id: String,
    },
    /// Open or close one step's detail inside an activity group.
    ToggleActivityStep {
        group_id: String,
        step_id: String,
    },
    /// Open every activity group of the thread, or close them all when every one is open.
    ToggleAllActivityGroups,
    /// How much of a turn's work every thread shows.
    SetActivityVisibility {
        visibility: conversation::ActivityVisibility,
    },
    /// How diffs are drawn on this device: layout, palette, hidden whitespace, folded files.
    SetDiffOptions {
        options: crate::diff_options::DiffOptions,
    },
    /// The Files view lists gitignored files too, on this device (plan 01a29eaa).
    SetShowIgnoredFiles {
        show: bool,
    },
    /// Open the Changes view when a turn that edited files finishes in the thread on screen, on
    /// this device (Settings › Threads, plan 01a29eaa).
    SetAutoOpenChanges {
        on: bool,
    },
    /// Leave credits to an agent out of the commit message proposed for a merge, on this device
    /// (Settings › Threads, plan 01a2a1b0).
    SetStripAgentCredits {
        on: bool,
    },
    /// Open the file at `path` (a link or a code span in a reply: absolute, or relative to the
    /// thread's checkout, with an optional `:line`) in the Files view of the thread on screen.
    OpenFilePath {
        path: String,
    },
    /// Save a copy of the file at `path` (named as `OpenFilePath` reads it) of the thread on
    /// screen: a save panel asks where.
    DownloadFilePath {
        path: String,
    },
    /// How much of a thread a screen reader is told (Settings › Appearance).
    SetAnnouncementLevel {
        level: conversation::AnnouncementLevel,
    },
    /// ⌘F in a thread (Ctrl+F off macOS), the palette's "Find in thread", or the header's search
    /// button on iOS: open the find bar over the thread on screen, or put the keyboard back in
    /// its field.
    OpenThreadFind,
    /// The find field's text.
    SetThreadFindQuery {
        text: String,
    },
    /// Return in the find bar: the next older match, wrapping to the newest.
    NextThreadFindMatch,
    /// ⇧Return in the find bar: the next newer match, wrapping to the oldest.
    PreviousThreadFindMatch,
    /// Esc in the find bar: close it and fold back what it opened.
    CloseThreadFind,
    /// On a conversation: a turn's "12 steps hidden" line.
    ToggleHiddenSteps {
        turn_id: String,
    },
    /// Pick which steps an open activity line lists.
    SetActivityFilter {
        group_id: String,
        filter: ActivityFilter,
    },
    /// The failure badge on a folded activity line: open it on the Failed filter, with its first
    /// failed step open.
    ShowActivityFailures {
        group_id: String,
    },
    /// Open in Terminal on a command step: a new shell where "current" points (the thread's
    /// worktree), with the command typed at its prompt but not run.
    OpenCommandInTerminal {
        command: String,
    },
    /// Open or close a resolved question's or permission request's full card (its `id`).
    ToggleResolvedCard {
        card_id: String,
    },
    /// "Not now" on a worktree approval prompt of the conversation on screen.
    DismissWorktreePrompt {
        repository_id: String,
    },
    /// Open or close the session drawer (OT plan 180bae08), and remember it for the current width
    /// class (⌘I, Ctrl+I off Apple platforms). Ignored unless a thread is on screen.
    ToggleChatDrawer,
    /// Open or close the plan and task inspector (details and run configuration, OT plan
    /// 2472466d), and remember it for the current width class. One choice covers both screens.
    ToggleInspector,
    /// Show or hide the inspector, idempotently: the presentation binding a UI hands its framework
    /// (SwiftUI's `.inspector(isPresented:)` writes its value back), where a toggle could fire
    /// twice and reopen it. Saves only when the value changes.
    SetInspectorOpen {
        open: bool,
    },
    /// Whether a wide window's plan or task screen has folded its inspector into a sheet, because
    /// the main column beside it would be too narrow (a 701px window with the sidebar open). A
    /// folded inspector is the narrow one: its open state and default are the narrow width
    /// class's, so a plan opens with the sheet closed.
    SetInspectorFolded {
        folded: bool,
    },
    /// Expand the plan chat dock into its thread, or collapse it to its composer row (the expand
    /// button), and remember it for the current width class. Ignored unless a plan or task
    /// screen is on top.
    ToggleChatDock,
    /// Expand or collapse the plan chat dock, idempotently: Escape, the collapse control and the
    /// narrow sheet's presentation binding (SwiftUI's `isPresented` writes its value back, where a
    /// toggle could fire twice and reopen it). Saves only when the value changes. Ignored unless
    /// a plan or task screen is on top.
    SetChatDockExpanded {
        expanded: bool,
    },
    /// Send the dock's draft (the return key in the dock's composer) to the plan's chat, creating
    /// the chat on the plan's first message. The turn carries the chip's subject: the plan, and
    /// the task on a task screen. A collapsed dock expands. Like `SendChat` otherwise: it queues
    /// while a turn runs, and a draft that is exactly a session command runs it. Ignored unless a
    /// plan or task screen is on top.
    SendDockChat,
    /// ⌘↵: as `SendChat`, but while a turn runs do what the queue or steer setting does not.
    SendChatOther,
    /// The same for `SendDockChat`.
    SendDockChatOther,
    /// Clear the dock's chip: turns go without a subject until the screen shows another one (a
    /// step to another task, or between the plan and a task, brings the chip back).
    ClearDockSubject,
    /// Open the plan's chat on the Chats tab as a normal chat (pushed over the list on a narrow
    /// window, beside it on a wide one). Ignored until the plan has a chat (`DockView::chat_id`).
    OpenDockChat,
    /// Hide the navigation sidebar (the tabs column on a wide window), or show it again (⌘B,
    /// Ctrl+B off Apple platforms). Not remembered across launches.
    ToggleSidebar,
    /// Leave Settings for the screen the user opened it from ("Back to app" and Esc in the
    /// Settings sidebar), or for Plans when there is none. Ignored outside Settings.
    LeaveSettings,
    /// Hide or show the navigation sidebar, idempotently: the binding a UI hands its framework
    /// (SwiftUI's `NavigationSplitView(columnVisibility:)` writes its value back, sometimes more
    /// than once per click while the view is still on its way), where a toggle would flip twice.
    SetSidebarHidden {
        hidden: bool,
    },
    /// Set the navigation sidebar's width, in unscaled points (it follows the text size like the
    /// `--ot-layout-sidebar` token), kept within [`SIDEBAR_MIN`] and [`SIDEBAR_MAX`]; `None` goes
    /// back to the default (fit the content, at least the least width). Saved per window. A
    /// drag sends only its final width.
    SetSidebarWidth {
        width: Option<u32>,
    },
    /// The window's width class. The UI sends it at startup and again whenever the window crosses
    /// its wide/narrow breakpoint (macOS is always wide, iOS narrow); until then the app assumes
    /// wide. It picks which remembered drawer state, or default, a chat opens with.
    SetWidthClass {
        width: WidthClass,
    },
    /// The local time zone as seconds east of UTC, so the sidebar's "Today" starts at local
    /// midnight. Send it at launch and when the zone changes.
    SetUtcOffset {
        seconds: i32,
    },

    // ----- the ⌘K palette (plan e563d222) -----
    /// Show the palette over the current screen, with an empty query.
    OpenCommander,
    /// Hide the palette (Escape, a click outside).
    CloseCommander,
    /// ⌘K (Ctrl+K off Apple platforms): open the palette, or close it when open.
    ToggleCommander,
    /// The palette's query box changed (every keystroke): looks ids and search up after a pause.
    SetCommanderQuery {
        query: String,
    },
    /// Move the palette's selection (arrow keys: -1 up, 1 down), wrapping around.
    MoveCommanderSelection {
        delta: i32,
    },
    /// Activate a row by its id (a click). An enabled row closes the palette and does what it
    /// says; a disabled one is selected so its reason shows, and nothing happens.
    ActivateCommanderRow {
        row_id: String,
    },
    /// Activate the selected row (the return key). A row whose page another tab already shows
    /// (`CommanderRowView::open_tab`) selects that tab instead.
    ActivateCommanderSelection,
    /// Activate a row in a new tab (⌘-click on it): what it opens goes in a background tab right
    /// after the active one, even when another tab shows it. A row that opens no page (a command
    /// such as Start run) does what it says, as `ActivateCommanderRow` does.
    ActivateCommanderRowInNewTab {
        row_id: String,
    },
    /// Activate the selected row in a new tab (⌘↵), as `ActivateCommanderRowInNewTab` does.
    ActivateCommanderSelectionInNewTab,
    /// Activate a row in a new window (⇧⌘-click on it), as `Intent::OpenInNewWindow` does, even
    /// when a tab already shows it. A row that opens no page does what it says, here.
    ActivateCommanderRowInNewWindow {
        row_id: String,
    },
    /// Activate the selected row in a new window (⇧⌘↵).
    ActivateCommanderSelectionInNewWindow,

    // ----- toasts (plan f0d67eeb) -----
    /// A toast's button, by the `ToastView` and `ToastActionView` ids.
    ToastAction {
        toast_id: u64,
        action_id: u8,
    },
    /// The toast's close button, or a swipe.
    DismissToast {
        toast_id: u64,
    },
    /// The pointer entered or left the toast: a hovered toast's timer is paused.
    SetToastHovered {
        toast_id: u64,
        hovered: bool,
    },
    /// Copy `text` and confirm with a "Copied <label>" toast that lasts two seconds; copying again
    /// replaces it.
    CopyText {
        text: String,
        label: String,
    },
    /// Save `text` as a file the user picks the place of, `name` being the one suggested (a theme's
    /// Export). A toast says where it went.
    SaveTextFile {
        name: String,
        text: String,
    },
    /// Copy a picture (a reply's table) as a PNG; `ImageCopied` confirms it.
    CopyImage {
        png: Vec<u8>,
    },
    /// How a `CopyImage` went, or why the picture could not be drawn: a toast either way.
    ImageCopied {
        error: Option<String>,
    },
    /// Open the theme picker over the screen, or close it, putting the theme back (⌥⌘A).
    ToggleThemePicker,
    /// The theme picker is done, whether a theme was kept or not.
    CloseThemePicker,
    /// Change the color scheme to the next of System, Light and Dark (⌥⇧⌘A).
    CycleAppearance,
    /// The color scheme `CycleAppearance` changed to: a toast says it.
    AppearanceCycled {
        scheme: crate::AppearanceScheme,
    },
    /// Turn broadcast mode on or off: the UI keeps it.
    ToggleBroadcastMode,
    /// What `ToggleBroadcastMode` changed it to: a toast says it.
    BroadcastModeChanged {
        on: bool,
    },
    // ----- the run screen (plans UX round) -----
    /// A row of the run's task rail: show that task's output only, and close the narrow sheet.
    SelectRunTask {
        task_id: String,
    },
    /// The output switch: the selected task only, or All tasks.
    SetRunTaskOnly {
        task_only: bool,
    },
    /// The find-in-output box's text.
    SetRunFind {
        query: String,
    },
    /// Follow the newest output on or off (the user scrolling up turns it off).
    SetRunFollow {
        follow: bool,
    },
    /// Open or close the run's task rail sheet on a narrow window.
    SetRunRailOpen {
        open: bool,
    },
    /// Open or close the task screen's rail sheet on a narrow window.
    SetTaskRailOpen {
        open: bool,
    },
    /// Pick the task screen's Output, Changes, Summary or Messages tab.
    SetTaskTab {
        tab: TaskTab,
    },
    /// The task screen's Changes tab.
    TaskChanges {
        input: TaskChangesInput,
    },
    /// Move a task to a status by hand. `status` is the wire form (`PENDING`, `IN_PROGRESS`, …),
    /// and only the statuses the task screen's menu offers are taken; anything else is ignored.
    SetTaskStatus {
        task_id: String,
        status: String,
    },
    /// Copy the output as the run screen shows it for the current switch and find text.
    CopyRunOutput,
    /// Open a terminal in the run's worktree.
    OpenRunWorktree,
    /// Open a terminal in the thread on screen's working checkout (its worktree, or its primary
    /// checkout when it has no worktree).
    OpenThreadWorktree,
    /// Open a web link (the run's pull request) in the browser. Only links
    /// `markdown::is_safe_link` accepts are opened.
    OpenUrl {
        url: String,
    },
    /// Open `url` in a new tab of the Browser pane of the thread on screen, showing the pane
    /// (beside the chat in a wide window): a running dev server's Open, a local link in a terminal
    /// (plan 01a27bad). With no thread on screen it opens in the system browser instead.
    OpenInBrowserPane {
        url: String,
    },
    /// A new standalone Browser page in a window tab of its own, selected (⌘K's New browser tab,
    /// plan 01a27bad): otd makes the page, then its address bar takes the keyboard, or `url`
    /// opens in its first tab.
    NewBrowserPage {
        url: Option<String>,
    },
    /// A link clicked in a reply or a sent prompt: [`crate::link_router::route`] says where it
    /// goes (a thread, a Browser pane tab, the system browser).
    OpenLink {
        url: String,
    },
    /// A link macOS handed the app as the default browser (plan 01a27bad), at launch or while it
    /// runs: routed as [`Intent::OpenLink`] is, but a page opens in a Browser page (never the
    /// system browser, which is this app). One that comes before otd answers waits until it does.
    OpenOpenedLink {
        url: String,
    },
    /// Raise a fixed set of sample toasts, one of each kind plus one waiting behind them
    /// (`OT_APP_TOASTS=sample`, for screenshots of both apps).
    ShowSampleToasts,
    /// The platform could not hand a link to the system browser: show an error toast with the
    /// reason (and Copy). Sent by a UI whose opener failed.
    LinkNotOpened {
        reason: String,
    },

    // ----- automation runs (plan 9be2c046) -----
    /// Push an automation's detail.
    OpenAutomation {
        automation_id: String,
    },
    /// Push one command run of an automation (plan 735b50a9).
    OpenAutomationRun {
        automation_id: String,
        run_id: String,
    },
    /// Something on the open command run: Cancel, Resume, Start over, a step's output, or earlier
    /// output of its log.
    CommandRun {
        input: automation_detail::CommandRunInput,
    },
    /// Answer a command run's question, from its own view or the Needs-you panel: `choice` is one
    /// of its options' labels, `note` what the user added.
    AnswerRunQuestion {
        run_id: String,
        name: String,
        choice: String,
        note: Option<String>,
    },
    /// Push the automation editor (a sheet): `automation_id` edits that automation, `None` creates one.
    OpenAutomationEditor {
        automation_id: Option<String>,
    },
    /// Push the editor for a new automation prefilled from an example (the first-run screen's
    /// "Start from an example"). Nothing is saved until the user saves.
    OpenAutomationExample {
        example: crate::automation_editor::AutomationExample,
    },
    /// On the list or a detail: switch an automation on or off.
    SetAutomationEnabled {
        automation_id: String,
        enabled: bool,
    },
    /// On an automation's detail: approve an automation an agent made. It is enabled and starts firing.
    /// There is no such action over MCP; the daemon refuses it for an agent's connection.
    ApproveAutomation,
    /// On an automation's detail: fire it now (trigger `runNow`).
    RunAutomationNow,
    /// The dialog Run now opens for an automation that issues or pull requests start.
    AutomationItem {
        input: AutomationItemInput,
    },
    /// The runs of every automation, those `filter` names: an automation list's Runs, or a run's
    /// subject or tag.
    OpenAutomationRuns {
        filter: AutomationRunsFilter,
    },
    /// Something on that list: a filter, or Load more.
    AutomationRuns {
        input: AutomationRunsInput,
    },
    /// On an automation's detail: make a disabled copy, named `<name> (copy)`, and open it.
    DuplicateAutomation,
    /// On an automation's detail: ask to delete it (the view shows `confirming_delete`).
    DeleteAutomation,
    ConfirmDeleteAutomation,
    CancelDeleteAutomation,
    /// On an automation's detail: load the next page of its runs.
    LoadMoreAutomationRuns,
    /// Something on an automation's detail without an intent of its own: a tab (see
    /// [`automation_detail::AutomationDetailInput`]).
    AutomationDetail {
        input: automation_detail::AutomationDetailInput,
    },
    /// The device's IANA time zone (`Europe/London`), for new automations' default. The app reads
    /// `TZ` and `/etc/localtime` itself; a shell that knows better sends this at launch.
    SetDeviceTimezone {
        timezone: String,
    },
    /// In the automation editor: every field and choice, and the save.
    SetAutomationName {
        name: String,
    },
    SetAutomationPrompt {
        prompt: String,
    },
    SetAutomationDestination {
        destination: Destination,
    },
    SetAutomationWhenBusy {
        when_busy: WhenBusy,
    },
    /// `None`: no project, so every repository is offered.
    SetAutomationProject {
        project_id: Option<String>,
    },
    SetAutomationRepository {
        repository_id: String,
    },
    /// Add a repository to the new worktree each run makes, or take it out again.
    ToggleAutomationAdditionalRepository {
        repository_id: String,
    },
    /// An existing checkout, or `None` for a new worktree each run.
    SetAutomationWorkspace {
        checkout_id: Option<String>,
    },
    /// The branch a new worktree starts from; empty is `origin/<default branch>` (latest).
    SetAutomationBaseBranch {
        branch: String,
    },
    SetAutomationDriver {
        driver: String,
    },
    SetAutomationModel {
        model: String,
    },
    SetAutomationEffort {
        effort: String,
    },
    SetAutomationAccess {
        access: ChatAccess,
    },
    SetAutomationTriggerKind {
        kind: AutomationTriggerKind,
    },
    /// The editor's webhook fields and actions (plan 01a2a1b8): filters, caps, the sample
    /// preview, rotate (behind a confirm) and the reveal's Done.
    AutomationWebhook {
        input: crate::automation_editor::WebhookInput,
    },
    /// The editor's action (send a prompt or run a command), the command's fields and "When
    /// already running" (plan 735b50a9).
    AutomationCommand {
        input: crate::automation_editor::AutomationCommandInput,
    },
    /// Whose issues or pull requests start it, the labels, the checkout, and the tags of any
    /// automation (plan a499dbeb).
    AutomationItems {
        input: crate::automation_editor::AutomationItemsInput,
    },
    /// At a time: `HH:MM`.
    SetAutomationTime {
        time: String,
    },
    ToggleAutomationWeekday {
        weekday: Weekday,
    },
    /// Once: `YYYY-MM-DD` and `HH:MM`.
    SetAutomationOnceDate {
        date: String,
    },
    SetAutomationOnceTime {
        time: String,
    },
    /// Every: the number as typed, and the unit.
    SetAutomationInterval {
        every: String,
    },
    SetAutomationIntervalUnit {
        unit: IntervalUnit,
    },
    /// Advanced, Cron: the 5-field expression as typed.
    SetAutomationCron {
        expression: String,
    },
    SetAutomationTimezone {
        timezone: String,
    },
    SetAutomationMisfire {
        policy: MisfirePolicy,
    },
    /// As typed: minutes, or for a command the unit picked beside it.
    SetAutomationTimeout {
        minutes: String,
    },
    /// The editor's "notify when a run completes" switch (saved with the rest).
    SetAutomationNotifyOnSuccess {
        enabled: bool,
    },
    /// The editor's "compact between runs" switch (saved with the rest).
    SetAutomationCompactBetweenRuns {
        enabled: bool,
    },
    /// The editor's allowed commands, one per line, as typed (saved with the rest).
    SetAutomationAllowedCommands {
        text: String,
    },
    /// The editor's "worktrees kept" count, as typed (saved with the rest).
    SetAutomationKeepWorktrees {
        text: String,
    },
    /// The editor's worktree age limit in days, as typed; empty is none (saved with the rest).
    SetAutomationKeepDays {
        text: String,
    },
    /// The editor's enabled switch (saved with the rest).
    SetAutomationDraftEnabled {
        enabled: bool,
    },
    SaveAutomation,
}

/// Everything that can happen to the app.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Which agents are switched off, and where (`chat.agentsOff`).
    AgentsOffLoaded(AgentsOff),
    /// A reading of the machine `environment` (this app's daemon when none), or `None` when the
    /// follow was lost.
    HostStats {
        environment: Option<String>,
        stats: Option<ot_client::HostStats>,
    },
    /// The host health notices that hold (`host.subscribeNotices`).
    HostNotices(Vec<ot_client::HostNotice>),
    /// `host.stopRun` answered.
    HostRunStopped {
        name: String,
        result: Result<(), ClientFailure>,
    },
    /// `/fork` made `chat` (see `Effect::ForkFromComposer`): it opens with `draft`, and the
    /// `typed` command leaves the thread it was written in.
    ForkedFromComposer {
        chat: Box<ot_client::domain::Chat>,
        typed: String,
        draft: String,
    },
    /// `/side` or `/btw` forked `chat` (see `Effect::ForkSideChat`): `message` goes to it, and it
    /// shows beside its parent, the `typed` command leaving the parent's composer.
    SideChatForked {
        chat: Box<ot_client::domain::Chat>,
        typed: String,
        message: Option<crate::side_chat::SideMessage>,
    },
    /// `chat.fork` refused the side chat of `chat_id`; `message` is its reason.
    SideChatRefused {
        chat_id: ChatId,
        message: String,
    },
    /// `chat.get` of a parent thread, for Add to chat (`Effect::LoadParentChat`): `None` when the
    /// daemon has no such chat. A failed read is not sent.
    ParentChatLoaded {
        chat_id: ChatId,
        chat: Option<Box<ot_client::domain::Chat>>,
    },
    /// The attachment preview's answers.
    Preview(attachment_preview::Event),
    Intent(Intent),
    /// The Welcome page's setting was read, or its tools were installed.
    Welcome(crate::welcome::Event),
    /// A `feedback.file` ended.
    Feedback(crate::feedback::FeedbackEvent),
    /// A start's grace period ran out (`Effect::StartingDeadline`); `generation` makes one from
    /// an earlier start a no-op.
    StartingDeadline {
        generation: u64,
    },
    /// Every effect of the refresh `generation` (`Effect::SettleRefresh`) has finished: the
    /// header's refresh button stops spinning, unless a newer refresh is under way.
    RefreshSettled {
        generation: u64,
    },
    /// The host reports what it is doing about the daemon it manages.
    DaemonLifecycle(DaemonLifecycle),
    /// The host replaced the daemon it manages because it was running (process `pid`) but not
    /// answering; whatever it was running was stopped.
    DaemonReplaced {
        pid: u32,
    },
    /// From the other windows of the app (plan 01a2785b): see [`crate::window_group`].
    Window(crate::window_group::WindowEvent),
    /// A toast timer ran out (`Effect::ToastTimer`); `generation` makes a stale one a no-op.
    ToastExpired {
        toast_id: u64,
        generation: u64,
    },
    Plans(plans::Event),
    /// The sidebar's live plans (see [`crate::sidebar`]).
    LivePlans(sidebar::Event),
    /// The sidebar's live threads (see [`crate::sidebar`]).
    LiveThreads(sidebar::ThreadEvent),
    /// A linked environment's connection reported (plan 01a2a1cb, R12).
    Environment(crate::environment_set::Event),
    /// The Loops view (see [`crate::loops`]).
    Loops(loops::Event),
    Detail(detail::Event),
    Run(run_screen::Event),
    TaskPanel(task_panel::Event),
    TaskChanges(task_changes::Event),
    Search(search::Event),
    Usage(usage::Event),
    /// What is left of the subscriptions (see [`crate::subscription_limits`]).
    SubscriptionLimits(crate::subscription_limits::Event),
    /// The model prices' answers (see [`crate::usage_prices`]).
    UsagePrices(crate::usage_prices::Event),
    /// The Pull requests page's answers (see [`crate::pull_requests_page`]).
    PullRequests(pull_requests_page::Event),
    /// A pull request page's answers (see [`crate::pull_request_detail`]).
    PullRequest(pull_request_detail::Event),
    Settings(settings::Event),
    /// An issues call answered (see [`crate::issues`]).
    Issues(issues::Event),
    /// `issues.list` answered for the new thread page's "Start from an issue".
    NewThreadIssues {
        token: u64,
        repository_id: RepositoryId,
        result: Result<Vec<ot_client::domain::IssueSummary>, ClientFailure>,
    },
    /// The linked environments that hold the repository the new thread starts in, with the
    /// repository's host weights (plan 01a2a1cb, R12).
    HostOptions {
        token: u64,
        repository_id: RepositoryId,
        options: Vec<crate::host_choice::HostOption>,
        weights: std::collections::BTreeMap<String, u8>,
    },
    /// A repository's host weights, as its settings hold them.
    HostWeights {
        repository_id: RepositoryId,
        weights: std::collections::BTreeMap<String, u8>,
    },
    ChatList(chat_list::Event),
    Conversation(conversation::Event),
    Composer(composer::Event),
    /// The agent CLIs and the drivers' capabilities (`agents.list`).
    Agents(agents::Event),
    /// What the dictation engine reported (see [`crate::dictation`]).
    Dictation(dictation::Event),
    /// What the dictation engine reported about its speech model.
    DictationModel(dictation_model::ModelEvent),
    /// The driver logged a dictation session: fold it into settings' summary.
    DictationRecorded(DictationRecord),
    /// What the SnapShots engine reported (see [`crate::snap_shot`]).
    SnapShot(crate::snap_shot::Event),
    /// The ⌘K palette's timers and lookups.
    Commander(commander::Event),
    /// The embedding model's status and download (see [`crate::model_fetch`]).
    Model(model_fetch::Event),
    /// A `chat.send` finished: the composer's (`token` from 1) or a Retry's ([`RETRY_TOKEN`]).
    ChatSendFinished {
        token: u64,
        result: Result<ChatSent, ClientFailure>,
    },
    Catalog(catalog::Event),
    /// `chat.forPlan` answered for the plan chat dock of `plan_id`.
    PlanChatLoaded {
        plan_id: PlanId,
        outcome: Result<Option<ot_client::domain::ChatListItem>, ClientFailure>,
    },
    Automations(automations::Event),
    AutomationDetail(automation_detail::Event),
    AutomationEditor(automation_editor::Event),
    /// Runs by subject or tag arrived, or the tags to filter by.
    AutomationRuns(automation_runs::Event),
    /// The issues or pull requests to run an automation on arrived.
    AutomationItemsFound {
        automation_id: AutomationId,
        query: AutomationItemsQuery,
        outcome: Result<AutomationItemsFound, ClientFailure>,
    },
    /// Something arrived for the command run `run_id`; dropped unless it is the open one.
    CommandRun {
        run_id: AutomationRunId,
        update: automation_detail::CommandRunUpdate,
    },
    /// `commandRuns.answer` answered.
    RunQuestionAnswered {
        run_id: AutomationRunId,
        name: String,
        outcome: Result<(), ClientFailure>,
    },
    /// `automation.get` answered for a detail or an editor.
    AutomationLoaded {
        automation_id: AutomationId,
        outcome: Result<Option<AutomationListItem>, ClientFailure>,
    },
    /// The drivers' capabilities and the registered checkouts, for the automation screens.
    AutomationSetupLoaded {
        capabilities: Vec<DriverCapabilities>,
        checkouts: Vec<Checkout>,
    },
    AutomationSetupFailed {
        failure: ClientFailure,
    },
    AutomationWritten {
        automation_id: AutomationId,
        outcome: Result<AutomationWritten, ClientFailure>,
    },
    /// A repository's project actions, or the checkouts a run goes to (plan 69db36ec).
    Actions(actions::Event),
    /// A repository's loop commands were read or written.
    LoopValidation(loop_validation::Event),
    RepositoryBrowser(repository_browser::Event),
    /// A thread's browser tabs, a tab's stream, or a change's answer (plan 01a27bad).
    BrowserPane(crate::browser_pane::BrowserPaneEvent),
    /// A thread's device tabs, the devices, or a device's stream (plan 01a2a1bd).
    DevicesPane(crate::devices_pane::DevicesPaneEvent),
    /// `Effect::CreateBrowserPage` answered: the new page's id, with the address to open in it.
    BrowserPageCreated {
        url: Option<String>,
        outcome: Result<ChatId, ClientFailure>,
    },
    /// `Effect::FindCommandPage` answered: the tabs of the page's thread, `None` when they could
    /// not be read.
    CommandPageFound {
        page: CommandPage,
        asked: bool,
        tabs: Option<ot_client::BrowserTabs>,
    },
    /// An agent's browser tabs or the watched one's stream, for one slot (plan 01a27bad).
    AgentTabs {
        slot: crate::agent_preview::AgentTabsSlot,
        event: crate::agent_preview::AgentTabsEvent,
    },
    /// The terminals of project actions: the list, the focused one's output, a run's answer.
    Terminal(terminal::Event),
    /// A repository's checkouts loaded.
    Repository(repositories::Event),
    /// A repository's skills, or one skill's files, were read.
    RepositorySkills(repository_skills::Event),
    /// The skills on this Mac, or what was read of their usage.
    SkillLibrary(skill_library::Event),
    /// Something came back for an add flow (folder, clone, new project).
    AddRepository(add_repository::Event),
    /// Something came back for a repository's Publish form.
    Publish {
        repository_id: RepositoryId,
        event: publish::Event,
    },
    RepositoryWritten {
        repository_id: RepositoryId,
        /// The repository after the write; `None` once it is deleted.
        outcome: Result<Option<Repository>, ClientFailure>,
    },
    ProjectDetail(projects::Event),
    /// `Effect::AttachContextThread` answered.
    ContextAttached {
        chat_id: ChatId,
        project_id: ProjectId,
        outcome: Result<(), ClientFailure>,
    },
    ProjectWritten {
        project_id: ProjectId,
        /// The project after the write; `None` once it is deleted.
        outcome: Result<Option<ProjectSummary>, ClientFailure>,
    },
    Editor(project_editor::Event),
    Avatar(avatars::Event),
    /// A run was started (by either screen's intent).
    RunStarted {
        plan_id: PlanId,
        run: PlanRun,
    },
    StartFailed {
        plan_id: PlanId,
        failure: ClientFailure,
    },
    CancelRequested {
        run: PlanRun,
    },
    CancelFailed {
        plan_id: PlanId,
        failure: ClientFailure,
    },
    Connection(ConnectionEvent),
    /// The status stream is established: nothing between the cursor and now is missed from here.
    StatusSubscribed,
    StatusSubscribeFailed(ClientFailure),
    StatusChanged(TaskStatusChanged),
    /// A project or repository changed (the same event stream as the status changes).
    EntityChanged(EntityChanged),
    /// The stream closed: the daemon went away.
    StatusStreamEnded,
}

/// How the app is configured.
#[derive(Clone, Debug)]
pub struct AppConfig {
    /// Where the daemon is, as settings shows it.
    pub socket_label: String,
    /// Which daemon this is, so what waits offline for one never goes to another.
    pub daemon_key: String,
    /// What waits for the daemon, read by the driver at startup.
    pub offline_queue: Vec<QueuedAction>,
    /// The pull request writes that wait for the daemon, read by the driver at startup
    /// (`pull_request_offline`).
    pub pull_request_queue: Vec<crate::pull_request_offline::QueuedWrite>,
    /// Where the offline cache lives, as settings shows it.
    pub cache_label: Option<String>,
    /// How often an open run's output is polled.
    pub poll_interval: Duration,
    /// How long typing pauses before a search is sent.
    pub debounce: Duration,
    /// Why this app cannot pair phones, when it cannot (a phone is a client of the daemon, not a
    /// place to start pairing). `None` on the desktop.
    pub pairing_unavailable: Option<String>,
    /// Where "now" comes from, for the chat sidebar's age sections.
    pub clock: Clock,
    /// The composer's remembered choices, read by the driver at startup.
    pub chat_prefs: ChatPrefs,
    /// How long typing pauses in the ⌘K palette before ids and search are looked up.
    pub commander_debounce: Duration,
    /// The palette's recents, read by the driver at startup.
    pub commander_prefs: CommanderPrefs,
    /// The Issues list's remembered view, read by the driver at startup.
    pub issues_prefs: IssuesPrefs,
    /// This machine's home folder, which the session drawer shows as `~`. From `$HOME`.
    pub home: Option<String>,
    /// This device's notification setting, read by the driver at startup.
    pub notify_prefs: NotifyPrefs,
    /// Where web links open, read by the driver at startup.
    pub link_prefs: LinkPrefs,
    /// This device's favorite environments, read by the driver at startup.
    pub environment_prefs: crate::environment_prefs::EnvironmentPrefs,
    /// The linked environments this window also connects to, as `(id, name)` (plan 01a2a1cb,
    /// R12): the driver sets it from the tokens held.
    pub linked_environments: Vec<(String, String)>,
    /// Asks the system about its default browser (the driver sets it from
    /// `Options::default_browser`); `None` where it cannot be asked.
    pub default_browser: Option<fn() -> DefaultBrowserStatus>,
    /// The app notifies about automation runs (the driver sets it): it follows the automation list
    /// even when the list is not on screen.
    pub notifications_available: bool,
    /// Notifications only reach the log: the shell has no system delivery (the driver sets it).
    pub notifications_log_only: bool,
    /// The device's IANA time zone, the default of a new automation (`TZ`, else `/etc/localtime`,
    /// else UTC). `Intent::SetDeviceTimezone` replaces it.
    pub timezone: String,
    /// A dictation engine is configured, so the composer offers the microphone. The driver sets it
    /// from `Options::dictation`.
    pub dictation_available: bool,
    /// What the SnapShots engine can do; `None` with no engine, which hides the feature. The
    /// driver sets it from `Options::snap_shots`.
    pub snap_shots: Option<crate::snap_shot::SnapShotSupport>,
    /// Where Settings › SnapShots' test capture keeps its picture for the UI to read
    /// (`Controller::snap_shot_test_picture`).
    pub snap_shot_test: crate::snap_shot::TestPicture,
    /// The dictation sessions logged so far, read by the driver at startup.
    pub dictation_usage: DictationUsage,
    /// This client runs on the machine the daemon runs on (its Unix socket), so it can pick a
    /// folder with a native panel; otherwise Add folder browses the daemon's folders. The
    /// driver sets it from the connection.
    pub same_host: bool,
    /// Show the Welcome page to a data folder that has not finished or skipped it: the desktop
    /// app on its own daemon.
    pub welcome: bool,
    /// The UI has the theme picker and can change the color scheme: ⌘K offers both.
    pub appearance_commands: bool,
    /// The platform can install the command-line tools (the Welcome page's step).
    pub cli_tools: bool,
    /// How long a start may take before the app says the daemon is unreachable.
    pub starting_grace: Duration,
    /// Where the terminals' bytes are kept for the UI to read (`Controller::terminal_bytes`). The
    /// driver shares it with the controller; a default config makes its own.
    pub terminal_buffers: std::sync::Arc<TerminalBuffers>,
    /// The tabs open when the app last quit, read by the driver at startup; `None` opens one tab
    /// on Plans.
    pub window_tabs: Option<SavedWindows>,
    /// The app is one window of several, each with its own driver, in a window group
    /// (`crate::window_group`): daemon news goes out as `Effect::NewsToast` and a toast's link as
    /// `Effect::OpenLink`, for the group to settle.
    pub window_group: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            socket_label: String::new(),
            daemon_key: String::new(),
            offline_queue: Vec::new(),
            pull_request_queue: Vec::new(),
            cache_label: None,
            poll_interval: POLL_INTERVAL,
            debounce: DEBOUNCE,
            pairing_unavailable: None,
            clock: Clock::system(),
            chat_prefs: ChatPrefs::default(),
            commander_debounce: commander::DEBOUNCE,
            commander_prefs: CommanderPrefs::default(),
            issues_prefs: IssuesPrefs::default(),
            home: std::env::var("HOME").ok().filter(|h| !h.is_empty()),
            notify_prefs: NotifyPrefs::default(),
            link_prefs: LinkPrefs::default(),
            environment_prefs: crate::environment_prefs::EnvironmentPrefs::default(),
            linked_environments: Vec::new(),
            default_browser: None,
            notifications_available: false,
            notifications_log_only: false,
            timezone: automation_editor::device_timezone(),
            dictation_available: false,
            snap_shots: None,
            snap_shot_test: crate::snap_shot::TestPicture::default(),
            dictation_usage: DictationUsage::default(),
            same_host: true,
            welcome: false,
            appearance_commands: false,
            cli_tools: false,
            starting_grace: crate::connection::STARTING_GRACE,
            terminal_buffers: TerminalBuffers::new(),
            window_tabs: None,
            window_group: false,
        }
    }
}

/// Where a commander row opens what it stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenIn {
    /// Here: in the active tab, or the tab or window that already shows it.
    Here,
    /// In a background tab (⌘↵, ⌘-click).
    NewTab,
    /// In a new window (⇧⌘↵, ⇧⌘-click).
    NewWindow,
}

/// What a commander result (a plan, a task, a thread, a context item's project) opens, for the
/// "already open in a tab" rule. Commands are not results: they always run here.
fn commander_result_target(target: &RowTarget) -> Option<TabTarget> {
    let RowTarget::Entity {
        kind,
        id,
        plan_id,
        project_id,
    } = target
    else {
        return None;
    };
    Some(match kind {
        EntityKind::Plan => TabTarget::Plan {
            plan_id: id.clone(),
        },
        EntityKind::Task => TabTarget::Task {
            plan_id: plan_id.clone()?,
            task_id: id.clone(),
        },
        EntityKind::Chat => TabTarget::Thread {
            chat_id: Some(id.clone()),
        },
        EntityKind::Context => TabTarget::Project {
            project_id: project_id.clone()?,
        },
        EntityKind::Note => return None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Route {
    Plans,
    Detail(PlanId),
    Task {
        plan_id: PlanId,
        task_id: TaskId,
    },
    Run {
        plan_id: PlanId,
        run_id: Option<RunId>,
    },
    Projects,
    Project(ProjectId),
    ProjectEditor,
    Repositories,
    Repository(RepositoryId),
    /// One skill of a repository over its page: `path` is the skill's folder.
    Skill {
        repository_id: RepositoryId,
        path: String,
    },
    Skills,
    /// One skill of the Skills list over it, by name.
    SkillPage(String),
    Issues,
    /// The Pull requests page (`PullRequestsView`).
    PullRequests,
    /// One pull request over the list (`PullRequestDetailView`).
    PullRequest {
        repository_id: RepositoryId,
        number: u64,
    },
    /// One issue over the list (`IssuesView::detail`).
    Issue {
        repository_id: RepositoryId,
        key: String,
    },
    Search,
    Usage,
    /// The Loops view (`AppView::loops`).
    Loops,
    /// One stack of it (`LoopsView::panel`).
    LoopDetail(StackKey),
    /// One page of Settings; `Tab::Settings` opens General.
    Settings(SettingsPage),
    /// The chat list; on a wide layout it also shows the selected conversation.
    Chats,
    /// One conversation (the chat on the app's conversation screen, or a new one) over the list.
    Chat,
    Automations,
    Automation(AutomationId),
    /// One command run (`AutomationDetailView::run`).
    AutomationRun {
        automation_id: AutomationId,
        run_id: AutomationRunId,
    },
    AutomationEditor,
    /// The runs of every automation by subject and tag (plan a499dbeb).
    AutomationRuns(AutomationRunsFilter),
    /// A standalone Browser page (plan 01a27bad): a window tab's browser outside any thread, by
    /// its page id (minted by otd as a thread's is, see `browser.pages.create`).
    Browser(ChatId),
}

impl Route {
    /// The plan whose detail screen this route reads from.
    const fn detail_plan(&self) -> Option<PlanId> {
        match self {
            Self::Detail(plan_id) | Self::Task { plan_id, .. } => Some(*plan_id),
            _ => None,
        }
    }

    const fn tab(&self) -> Tab {
        match self {
            Self::Plans | Self::Detail(_) | Self::Task { .. } | Self::Run { .. } => Tab::Plans,
            Self::Projects | Self::Project(_) | Self::ProjectEditor => Tab::Projects,
            Self::Repositories | Self::Repository(_) | Self::Skill { .. } => Tab::Repositories,
            Self::Skills | Self::SkillPage(_) => Tab::Skills,
            Self::Issues | Self::Issue { .. } => Tab::Issues,
            Self::PullRequests | Self::PullRequest { .. } => Tab::PullRequests,
            Self::Search => Tab::Search,
            Self::Usage => Tab::Usage,
            Self::Loops | Self::LoopDetail(_) => Tab::Loops,
            Self::Settings(_) => Tab::Settings,
            Self::Chats | Self::Chat => Tab::Chats,
            Self::Automations
            | Self::Automation(_)
            | Self::AutomationRun { .. }
            | Self::AutomationRuns(_)
            | Self::AutomationEditor => Tab::Automations,
            // The in-app browser sits with the threads: a page gone falls back to their list.
            Self::Browser(_) => Tab::Chats,
        }
    }
}

/// The current screen's view.
// One view is alive at a time and is rebuilt every frame; boxing would only add an indirection that
// the UniFFI records (which mirror these fields one to one) cannot express.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum ScreenView {
    Plans {
        view: PlansView,
    },
    PlanDetail {
        view: PlanDetailView,
    },
    TaskDetail {
        view: TaskDetailView,
    },
    Run {
        view: RunView,
    },
    Projects {
        view: ProjectsView,
    },
    ProjectDetail {
        view: ProjectDetailView,
    },
    ProjectEditor {
        view: ProjectEditorView,
    },
    Repositories {
        view: RepositoriesView,
    },
    RepositoryDetail {
        view: RepositoryDetailView,
    },
    Skills {
        view: SkillLibraryView,
    },
    SkillPage {
        view: SkillPageView,
    },
    /// The Issues tab: the list, with the open issue in `view.detail` while one is open (a wide
    /// layout draws both, a narrow one the detail alone).
    Issues {
        view: IssuesView,
    },
    PullRequests {
        view: pull_requests_page::PullRequestsView,
    },
    PullRequest {
        view: pull_request_detail::PullRequestDetailView,
    },
    Search {
        view: SearchView,
    },
    Usage {
        view: UsageScreenView,
    },
    /// The Loops view: what it draws is `AppView::loops`, current on every screen.
    Loops,
    /// One stack's detail: draw `LoopsView::panel` of `AppView::loops`.
    LoopDetail,
    Settings {
        view: SettingsView,
    },
    /// The chat list, with the selected conversation beside it on a wide layout (a compact one
    /// draws only the list).
    ChatList {
        view: ChatListView,
        selected: Option<ChatView>,
    },
    /// One conversation; `list` is the sidebar for a wide layout to keep beside it.
    Chat {
        view: ChatView,
        list: ChatListView,
    },
    Automations {
        view: AutomationsView,
    },
    /// One automation; `list` is the automations list for a wide layout to keep beside it, live like
    /// the sidebar beside a chat.
    AutomationDetail {
        view: AutomationDetailView,
        list: AutomationsView,
    },
    /// The runs of every automation, by subject and tag.
    AutomationRuns {
        view: AutomationRunsView,
    },
    /// The editor, opened over the list and (when it came from one) an automation's detail, which a
    /// wide layout keeps drawn beneath it.
    AutomationEditor {
        view: AutomationEditorView,
        list: AutomationsView,
        detail: Option<AutomationDetailView>,
    },
    /// A standalone Browser page (plan 01a27bad): the Browser pane outside any thread. Draw it
    /// as a thread's pane, with `page_id` where a thread's id goes (`Intent::BrowserPane`'s
    /// `chat_id`); it has no composer, so nothing is attached to one.
    Browser {
        page_id: String,
        view: crate::browser_pane::BrowserPaneView,
    },
}

/// The whole app, ready to draw: render [`AppView::screen`] under a navigation bar showing
/// `title` (and a back button when `can_go_back`), a tab bar with `tab` selected, and a
/// connection indicator from `connection`. Back and Forward in the Go menu (and ⌘← / ⌘→) follow
/// `can_go_history_back` and `can_go_forward`.
/// Copies into `into` the text that fields echo back as they are typed in (the composer's draft
/// and caret, the list title filters, an automation's name) from `from`, when both show the same
/// screen. Returns whether any of it differed. The driver uses it to tell a push that only echoes
/// typing, which the field already shows, from one that changes something else (plan f7745a8b).
pub(crate) fn adopt_echo(from: &AppView, into: &mut AppView) -> bool {
    fn text(from: &str, into: &mut String) -> bool {
        if from == into.as_str() {
            return false;
        }
        from.clone_into(into);
        true
    }
    fn composer(from: &ChatView, into: &mut ChatView) -> bool {
        let (from, into) = (&from.composer, &mut into.composer);
        let caret = from.draft_caret != into.draft_caret;
        into.draft_caret = from.draft_caret;
        text(&from.draft, &mut into.draft) | caret
    }
    fn list(from: &ChatListView, into: &mut ChatListView) -> bool {
        text(&from.title_filter, &mut into.title_filter)
    }
    match (&from.screen, &mut into.screen) {
        (ScreenView::Plans { view: a }, ScreenView::Plans { view: b }) => {
            text(&a.title, &mut b.title)
        }
        (ScreenView::Chat { view: a, list: la }, ScreenView::Chat { view: b, list: lb }) => {
            composer(a, b) | list(la, lb)
        }
        (
            ScreenView::ChatList {
                view: la,
                selected: a,
            },
            ScreenView::ChatList {
                view: lb,
                selected: b,
            },
        ) => {
            let selected = match (a, b) {
                (Some(a), Some(b)) => composer(a, b),
                _ => false,
            };
            list(la, lb) | selected
        }
        (
            ScreenView::AutomationEditor { view: a, .. },
            ScreenView::AutomationEditor { view: b, .. },
        ) => text(&a.name, &mut b.name),
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppView {
    pub screen: ScreenView,
    /// The navigation bar's title.
    pub title: String,
    /// The selected tab.
    pub tab: Tab,
    /// The tab the sidebar draws selected: the area of the screen on show, which is not always
    /// `tab` (a plan opened from an issue sits on the Issues stack but highlights Plans).
    pub sidebar_tab: Tab,
    /// The tabs to list, in display order.
    pub tabs: Vec<TabEntry>,
    /// The window's open tabs, for the tab strip and the narrow window's tabs button (plan
    /// 01a2785b). Not to be confused with `tabs`, the sidebar's sections.
    pub open_tabs: OpenTabsView,
    /// The plans to list under Plans in the sidebar: up to [`crate::LIVE_PLANS_SHOWN`] that are
    /// running, blocked or out of contact, plans that need you first.
    pub live_plans: Vec<LivePlanView>,
    /// The threads that need you or are working, nested under Threads.
    pub live_threads: Vec<LiveThreadView>,
    /// The environment switcher over the sidebar: `None` while this app has only its own daemon
    /// (plan 01a2a1cb, R12).
    pub environments: Option<crate::environment_set::EnvironmentSwitcherView>,
    /// The Loops view in the sidebar (OT plan 01a25266): slots, the loops and chains at work as
    /// a lineage tree, Recent, and every chain's editor. Kept fresh whatever screen is on show.
    pub loops: LoopsView,
    /// `Intent::Back` does something: a screen is stacked on the tab's root. It drives the
    /// navigation bar's back button, which goes up the stack, never across tabs.
    pub can_go_back: bool,
    /// `Intent::HistoryBack` does something. It differs from `can_go_back`: after switching tabs
    /// there is nothing to pop, but history returns to the previous tab.
    pub can_go_history_back: bool,
    /// `Intent::HistoryForward` does something.
    pub can_go_forward: bool,
    /// Where the page on show starts: a UI scrolls there each time `seq` changes.
    pub page_scroll: PageScrollView,
    pub connection: ConnectionView,
    /// The version of an update that is available, downloading or ready: the tray offers it.
    pub update_available: Option<String>,
    /// The worst host health notice's title: the status item's line.
    pub host_warning: Option<String>,
    /// The question before "Stop heaviest" stops a run.
    pub host_stop: Option<crate::host_notices::HostStopConfirmView>,
    /// The question before a shared action that is not approved runs (plan 01a2bf50).
    pub shared_action: Option<crate::actions::SharedActionDialogView>,
    /// An `Intent::Refresh` is still reading: the header's refresh button spins until it is done.
    pub refreshing: bool,
    /// The screen on show failed its last refresh; `None` while all is well, loading included.
    /// Both apps draw it as one banner (see [`crate::ScreenProblem`]).
    pub problem: Option<ScreenProblem>,
    /// The one-time "Found N sessions" card (plan 01a29eb2): `None` once it was dismissed, and
    /// when no session waits to be imported.
    pub import_card: Option<crate::session_import::SessionImportCardView>,
    /// The Welcome page, while it is open, over the whole window.
    pub welcome: Option<Box<crate::welcome::WelcomeView>>,
    /// The ⌘K palette, drawn over `screen` while it is open; `None` while it is closed.
    pub commander: Option<CommanderView>,
    /// The theme picker is open over the screen ([`crate::theme_picker`]); never with the palette.
    pub theme_picker: bool,
    /// The navigation sidebar is hidden (`Intent::ToggleSidebar`). Only a wide layout has one;
    /// a narrow one keeps its tab bar whatever this says.
    pub sidebar_hidden: bool,
    /// The sidebar's chosen width in unscaled points, within [`SIDEBAR_MIN`] and
    /// [`SIDEBAR_MAX`]; `None`: the default width.
    pub sidebar_width: Option<u32>,
    /// The window's title: the active tab's title, after what the chat in focus needs
    /// (`Needs approval · Fix flaky test`), and how many other chats wait on the user (see
    /// [`crate::window_title`]). It tells the windows apart in the Window menu and Mission
    /// Control (plan 01a2785b).
    pub window_title: String,
    /// The bottom panel of project-action terminals; drawn while `open` (plan 69db36ec).
    pub terminal_panel: TerminalPanelView,
    /// The canonical chords (`cmd+alt+r`) of the current repository's actions, so a UI claims
    /// only a key press that runs one (`Intent::RunActionShortcut`) and leaves every other chord
    /// alone (plan 69db36ec).
    pub action_chords: Vec<String>,
    /// The toasts to draw, newest first, at most three (plan f0d67eeb).
    pub toasts: Vec<ToastView>,
    /// The attachment preview, drawn over the screen while it is open.
    pub attachment_preview: Option<AttachmentPreviewView>,
    /// The Mark up editor, drawn over the screen while it is open.
    pub markup: Option<composer::MarkupView>,
    /// How many more are waiting behind them: "+N more".
    pub toast_overflow: u32,
    /// The screen's route toolbar, for the header: breadcrumb, actions and the primary action.
    /// `None` keeps the header's plain title (only the plan detail supplies one so far).
    pub toolbar: Option<RouteToolbarView>,
    /// The "Add to project context" dialog, drawn over the screen while it is open.
    pub context_attach: Option<ContextAttachView>,
    /// The "Report a bug" / "Request a feature" sheet, drawn over any screen while it is open.
    pub feedback: Option<crate::feedback::FeedbackSheetView>,
    /// The split's other pane, as its own tab shows it (plan 01a2785b). `None` without a split,
    /// and for a tab on a thread: the app has one conversation, the focused pane's, so the UI
    /// draws a card that focuses the pane instead. Set by [`App::view_split`], never by `view`.
    pub beside: Option<Box<BesidePaneView>>,
}

/// What differs in the split's other pane from the app view around it: its page and its header's
/// back, forward and title (plan 01a2785b). The sidebar, connection and terminal are the window's.
#[derive(Clone, Debug, PartialEq)]
pub struct BesidePaneView {
    pub screen: ScreenView,
    pub title: String,
    pub can_go_back: bool,
    pub can_go_history_back: bool,
    pub can_go_forward: bool,
    pub problem: Option<ScreenProblem>,
    pub toolbar: Option<RouteToolbarView>,
}

/// Where the page on show should be scrolled (plan 01a25804). `seq` counts navigations: when it
/// changes, the UI scrolls the page's main scroll column to `offset` pixels from its start, once
/// the page has drawn enough to reach it. `offset` is where the page was left when
/// [`Intent::HistoryBack`] returned to it, and 0 (the top) after every other navigation,
/// [`Intent::HistoryForward`] included.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageScrollView {
    pub seq: u64,
    pub offset: i32,
}

/// The app model.
#[derive(Debug)]
pub struct App {
    config: AppConfig,
    /// The local time zone as seconds east of UTC (`Intent::SetUtcOffset`).
    utc_offset_secs: i32,
    link: Connection,
    /// The active tab of the window: its stack, history and scroll (plan 01a2785b). The screens
    /// below are single: they show this tab's stack, and selecting another tab enters its stack.
    tab: WindowTab,
    /// The window's other tabs, in order, and the ones closed lately.
    window_tabs: WindowTabs,
    /// The tabs as last handed to the driver to save, and a change not yet taken
    /// ([`App::take_tabs_to_save`]).
    tabs_saved: SavedWindows,
    tabs_to_save: Option<SavedWindows>,
    /// In a window group, the other windows' tabs, by window (`WindowEvent::OtherWindows`).
    other_windows: Vec<(u64, crate::window_tabs_file::SavedWindow)>,
    /// Where the UI was last told to scroll the page.
    page_scroll: PageScrollView,
    /// The last `Intent::Refresh`, counted, and whether its effects are still running: the
    /// header's refresh button spins meanwhile (see [`AppView::refreshing`]).
    refresh_generation: u64,
    refreshing: bool,
    plans: PlansScreen,
    /// The plans under Plans in the sidebar: running, blocked or out of contact.
    live_plans: LivePlans,
    /// The threads under Threads in the sidebar: those that need you or are working.
    live_threads: LiveThreads,
    /// This daemon and the linked environments shown with it (plan 01a2a1cb, R12).
    environments: crate::environment_set::EnvironmentSet,
    /// The machine readings thread details is following.
    host_watch: Option<crate::host_stats::HostWatch>,
    host_notices: crate::host_notices::HostNotices,
    /// The host weights of the repository whose page is open (plan 01a2a1cb, R12).
    repository_hosts: Option<(RepositoryId, std::collections::BTreeMap<String, u8>)>,
    /// The Loops view: every loop and chain (see [`crate::loops`]).
    loops: LoopsModel,
    detail: Option<PlanDetailScreen>,
    /// The last route entered showed `detail`'s plan (the plan or one of its tasks): moving to
    /// another of its routes needs no reload, the status stream keeps it fresh (plan f7745a8b).
    detail_entered: bool,
    /// A plan whose Run plan to press once its detail has loaded (`Intent::ResumePlan`).
    resume: Option<PlanId>,
    run: Option<RunScreen>,
    /// The task screen's tab, rail sheet, and what it loaded of the task on screen.
    task_panel: TaskPanel,
    preview: AttachmentPreview,
    search: SearchScreen,
    usage: UsageScreen,
    usage_prices: crate::usage_prices::UsagePrices,
    subscription_limits: crate::subscription_limits::SubscriptionLimits,
    pull_requests: PullRequestsPage,
    pull_request: PullRequestPage,
    settings: SettingsScreen,
    /// Totals over the dictation log, for the settings debug line.
    dictation_usage: DictationUsage,
    /// The dictation engine's speech model; the composer reads it to know whether it can start.
    dictation_model: DictationModel,
    /// SnapShots' permissions, and the captures waiting for a draft.
    snap_shots: crate::snap_shot::SnapShots,
    /// The embedding model: whether it is installed, and its download.
    model: ModelFetch,
    /// Projects and repositories: names, badges and pickers read them from here.
    catalog: Catalog,
    repositories: RepositoriesScreen,
    repository: Option<RepositoryDetailScreen>,
    /// The skills of the repository on top (or the one its skill screen is over).
    repo_skills: Option<RepositorySkillsScreen>,
    /// The Skills list and a skill's page.
    skill_library: SkillLibraryScreen,
    /// The Issues tab (OT plan 01a2344c).
    issues: IssuesScreen,
    /// The bug report / feature request sheet (OT plan 01a27b06).
    feedback: crate::feedback::Feedback,
    welcome: crate::welcome::Welcome,
    /// The new thread page: the open issues it offers and the one staged (see [`crate::new_thread`]).
    new_thread: crate::new_thread::NewThread,
    /// The Add menu's flows, drawn as a sheet over the repositories list.
    add: AddRepository,
    project: Option<ProjectDetailScreen>,
    /// The open "Add to project context" dialog.
    context_attach: Option<ContextAttach>,
    /// What the user picked on the Projects list; the project page steps along its order.
    projects_list: ProjectsList,
    editor: Option<ProjectEditorScreen>,
    /// The avatars in the avatar cache, and the ones already asked for (a failed ask is not
    /// repeated until the next connection).
    avatars: HashSet<AvatarKey>,
    avatars_asked: HashSet<AvatarKey>,
    chat_list: ChatListScreen,
    conversation: Option<ConversationScreen>,
    composer: ComposerScreen,
    /// The draft last discarded, with the token its toast's Undo carries.
    discarded_draft: Option<(u64, crate::composer::DiscardedDraft)>,
    discard_token: u64,
    /// Prompt links (plan 01a29e9e) waiting for the composer's setup, which their parameters
    /// are matched against, in the order they came.
    prompt_links: Vec<crate::link_router::PromptLink>,
    /// "Work on PR" asked before the composer's setup was read.
    work_on_pulls: Vec<crate::prompt_link_resolve::PendingPullRequest>,
    /// The last link draft slot handed out (`ComposerDraftTarget::Link`).
    link_slot: u32,
    /// A thread link's prompt put under its draft, with the token its toast's Undo carries.
    link_undo: Option<(u64, crate::composer::LinkAppended)>,
    /// The plan chat dock of the plan on screen, or last on screen (see [`crate::dock`]).
    dock: Option<Dock>,
    /// The plan whose dock the conversation and composer belong to now; `None` while they are
    /// the Chats tab's.
    conversation_plan: Option<PlanId>,
    /// The Chats tab's conversation, set aside while a dock drives the app's one conversation:
    /// shown again when the Chats tab opens.
    parked_chat: ParkedChat,
    /// The agent CLIs and driver capabilities last read, for a screen opened later.
    agent_setup: Option<(Vec<AgentStatus>, Vec<DriverCapabilities>)>,
    /// The ⌘K palette, over whatever screen is on top.
    commander: CommanderScreen,
    theme_picker: bool,
    /// Automation runs (plan 9be2c046): the list, an automation's detail and the editor, and what they
    /// share (the drivers' capabilities and the checkouts).
    automations: AutomationsScreen,
    automation: Option<AutomationDetailScreen>,
    /// The command run on screen (plan 735b50a9); dropped once no page of the tab shows it.
    automation_run: Option<automation_detail::CommandRunScreen>,
    automation_editor: Option<AutomationEditorScreen>,
    /// The Runs view (plan a499dbeb).
    automation_runs: Option<AutomationRunsScreen>,
    /// The runs about the issue or pull request last opened.
    runs_about: RunsAbout,
    /// Run now asks which issue or pull request.
    item_picker: Option<ItemPicker>,
    automation_setup: Option<AutomationSetup>,
    /// The agents switched off, for a screen that opens later.
    agents_off: AgentsOff,
    /// The device's time zone, the default of a new automation.
    timezone: String,
    /// Counts the conversations opened, so a late answer for an earlier one is never applied.
    conversation_epoch: u64,
    /// What the UI last said about its width, for the session drawer's remembered state.
    width: WidthClass,
    /// The inspector is a sheet on a wide window (`Intent::SetInspectorFolded`).
    inspector_folded: bool,
    /// The navigation sidebar is hidden (`Intent::ToggleSidebar`).
    sidebar_hidden: bool,
    /// The sidebar's chosen width (`Intent::SetSidebarWidth`), unscaled.
    sidebar_width: Option<u32>,
    /// Bumped each time a new thread is asked for; see `ChatView::focus_composer`.
    composer_focus: u64,
    /// The `conversation_epoch` of the new thread `composer_focus` was bumped for.
    composer_focus_epoch: u64,
    /// What each thread showed when it was left: the header's Chat / Changes switch and the split.
    /// Kept for the app session; a thread not listed shows Chat.
    thread_panes: std::collections::HashMap<ChatId, crate::chat_changes::ThreadPane>,
    /// The Browser pane of the thread it was last shown for (plan 01a27bad).
    browser_pane: crate::browser_pane::BrowserPaneModel,
    /// The Devices pane of the thread it was last shown for (plan 01a2a1bd).
    devices_pane: crate::devices_pane::DevicesPaneModel,
    /// Links macOS handed the app before otd answered (`Intent::OpenOpenedLink`), opened in order
    /// once it does.
    opened_links: Vec<String>,
    /// The page defaults were asked for so a waiting opened link knows where it lands
    /// (`browser.openedLinkTarget`); the links wait until they answer.
    opened_links_await_pages: bool,
    /// Threads a link said are on a linked machine (`?machine=<name>`), by id: each opens the
    /// screen that says where it is (`thread_links`).
    threads_elsewhere: std::collections::HashMap<ChatId, String>,
    /// Parents of side chats and subagents the thread list does not hold, for Add to chat.
    parent_chats: std::collections::HashMap<ChatId, crate::add_to_chat::ParentState>,
    /// The thread on screen's agent tabs, and the run page's (plan 01a27bad).
    agent_tabs_thread: crate::agent_preview::AgentTabsModel,
    agent_tabs_run: crate::agent_preview::AgentTabsModel,
    /// Project actions and the checkouts they run in (plan 69db36ec).
    actions: Actions,
    /// The actions editor of the repository the user last changed something in.
    actions_settings: Option<ActionsSettings>,
    /// The Shared actions block of the repository page last on top.
    project_config: Option<ProjectConfigBlock>,
    /// The open question before a shared action runs.
    shared_action: Option<SharedActionDialog>,
    /// A run the daemon refused as unapproved: asked about once the list was read again.
    refused_run: Option<PendingRun>,
    /// The Browser pages opened for previews of actions run from no thread.
    preview_pages: Vec<browser_pane_wiring::PreviewPage>,
    /// What the shared actions were last read for: the thread on screen (its epoch) or the
    /// repository's page, and the repository.
    actions_read_for: Option<(Option<u64>, RepositoryId)>,
    /// The Loop validation section of the repository page on top.
    loop_validation: Option<LoopValidation>,
    /// The Browser sites block of the repository page last on top.
    repository_browser: Option<RepositoryBrowser>,
    /// That page is on top: coming back to it reads the block again.
    repository_browser_shown: bool,
    /// The terminals of project actions and their bottom panel.
    terminals: Terminals,
    /// The newest event id seen, status or entity (one log): where the streams resume.
    cursor: Option<i64>,
    cache: CacheData,
    /// The toasts, with their timers and the clock they run on (see `app/toasts.rs`).
    toasts: toasts::Toasts,
    /// What the daemon's events have shown so far, for the "pull request opened" and "run
    /// settled" toasts (see `app/watch.rs`).
    watch: watch::Watch,
    /// One window of several (`AppConfig::window_group`).
    window_group: bool,
}

/// The warning for `Event::DaemonReplaced`. Keyed, so a repeat replaces it instead of stacking.
fn daemon_replaced_toast(pid: u32) -> crate::toasts::Toast {
    crate::toasts::Toast::warning("OpenThrottle was restarted")
        .with_body(format!(
            "It stopped answering, so the app restarted it (process {pid}). Any run it was \
             doing was stopped."
        ))
        .with_key("daemon-replaced")
}

/// The settings line for dictation usage: the summary, or "No sessions yet" when dictation is
/// available but unused; none when it is neither.
fn dictation_usage_text(available: bool, usage: &DictationUsage) -> Option<String> {
    usage
        .line()
        .or_else(|| available.then(|| "No sessions yet".to_owned()))
}

impl App {
    fn dictation_usage_line(&self) -> Option<String> {
        dictation_usage_text(self.config.dictation_available, &self.dictation_usage)
    }

    /// Settings' Dictation page: the mic's answer while the model is missing.
    fn open_dictation_settings(&mut self) -> Vec<Effect> {
        self.open_settings_section(dictation_settings::ANCHOR)
    }

    /// The Settings page that holds the section `anchor`, scrolled to it.
    fn open_settings_section(&mut self, anchor: &str) -> Vec<Effect> {
        let page = SettingsPage::of_anchor(anchor).unwrap_or_default();
        let effects = self.open_settings_page(page);
        self.settings.reveal(anchor);
        effects
    }

    /// Show `page` of Settings. From another page of Settings it replaces the one on show and
    /// is no step in the history; from anywhere else it is opening the tab on that page.
    fn open_settings_page(&mut self, page: SettingsPage) -> Vec<Effect> {
        if matches!(self.tab.stack.as_slice(), [Route::Settings(_)]) {
            self.tab.history.replace_current();
        }
        self.tab.stack = vec![Route::Settings(page)];
        self.enter()
    }

    /// Hand the speech model's state to the screens that show it.
    fn share_dictation_model(&mut self) {
        let view = self.dictation_model.view();
        self.settings
            .set_dictation(self.config.dictation_available, view.clone());
        self.composer.set_dictation_model(view);
    }

    /// A new app, optionally restoring the offline `cache`. It starts connecting: the driver
    /// reports the connection.
    #[must_use]
    pub fn new(mut config: AppConfig, cache: Option<CacheData>, now_ms: i64) -> Self {
        let saved_tabs = config.window_tabs.take();
        let restored = cache.is_some();
        let cache = cache.unwrap_or(CacheData {
            version: cache::VERSION,
            ..CacheData::default()
        });
        let mut plans = PlansScreen::new();
        plans.restore(cache.plans.clone());
        let mut catalog = Catalog::default();
        catalog.restore(cache.catalog.clone());
        let mut settings =
            SettingsScreen::new(config.socket_label.clone(), config.cache_label.clone());
        settings.set_cache_saved_at((cache.saved_at > 0).then_some(cache.saved_at));
        settings.set_pairing_unavailable(config.pairing_unavailable.clone());
        let mut terminals = Terminals::new(std::sync::Arc::clone(&config.terminal_buffers));
        terminals.set_remote(settings.is_remote());
        settings.set_poll(config.poll_interval);
        settings.restore_worktrees(cache.worktree_settings.clone());
        settings.set_worktrees_clock(config.clock.clone());
        settings.set_linked_environments(config.linked_environments.clone());
        settings.set_catalog(&catalog);
        let live_threads_clock = config.clock.clone();
        let environments = crate::environment_set::EnvironmentSet::new(
            config.daemon_key.clone(),
            config.linked_environments.clone(),
        );
        let mut chat_list = ChatListScreen::new(config.clock.clone());
        chat_list.set_catalog(&catalog);
        chat_list.restore(cache.chats.clone());
        chat_list.restore_queue(std::mem::take(&mut config.offline_queue));
        chat_list.update(chat_list::Event::SetTimezone(config.timezone.clone()));
        chat_list.restore_view_prefs(
            config
                .chat_prefs
                .chat_grouping
                .as_deref()
                .and_then(chat_list::ChatGrouping::from_key),
            &config.chat_prefs.collapsed_projects,
        );
        let mut composer = ComposerScreen::new(config.chat_prefs.clone());
        composer.set_dictation_available(config.dictation_available);
        composer.set_clock(config.clock.clone());
        let dictation_usage = config.dictation_usage.clone();
        let mut dictation_model = DictationModel::new();
        dictation_model.set_available(config.dictation_available);
        settings.set_notifications(
            config
                .notifications_available
                .then_some(config.notify_prefs),
            config.notifications_log_only,
        );
        settings.set_link_prefs(config.link_prefs);
        settings.set_environment_prefs(config.daemon_key.clone(), config.environment_prefs.clone());
        let snap_shots = crate::snap_shot::SnapShots::with_picture(
            config.snap_shots,
            config.snap_shot_test.clone(),
        );
        settings.set_snap_shots(config.snap_shots.is_some());
        settings.set_dictation(config.dictation_available, dictation_model.view());
        settings.set_dictation_usage(dictation_usage_text(
            config.dictation_available,
            &config.dictation_usage,
        ));
        let (config_same_host, config_debounce) = (config.same_host, config.debounce);
        let config_starting_grace = config.starting_grace;
        let mut app = Self {
            search: SearchScreen::new(config.debounce),
            usage: UsageScreen::new(),
            usage_prices: crate::usage_prices::UsagePrices::default(),
            subscription_limits: crate::subscription_limits::SubscriptionLimits::default(),
            pull_requests: {
                let mut page = PullRequestsPage::new();
                page.restore(cache.pull_requests.list.clone());
                page
            },
            pull_request: {
                let mut page = PullRequestPage::new();
                page.restore(
                    cache.pull_requests.opened.clone(),
                    std::mem::take(&mut config.pull_request_queue),
                );
                page
            },
            issues: {
                let mut issues = IssuesScreen::new(config.clock.clone());
                issues.set_prefs(config.issues_prefs.clone());
                issues.restore(cache.issues.clone());
                issues.set_catalog(&catalog);
                issues
            },
            feedback: crate::feedback::Feedback::default(),
            welcome: crate::welcome::Welcome::new(config.welcome, config.cli_tools),
            new_thread: crate::new_thread::NewThread::default(),
            cursor: cache.usable_cursor(now_ms),
            chat_list,
            conversation: None,
            composer,
            discarded_draft: None,
            discard_token: 0,
            prompt_links: Vec::new(),
            work_on_pulls: Vec::new(),
            link_slot: 0,
            link_undo: None,
            dock: None,
            conversation_plan: None,
            parked_chat: ParkedChat::Nothing,
            agent_setup: None,
            theme_picker: false,
            commander: CommanderScreen::new(
                config.commander_debounce,
                config.commander_prefs.clone(),
            ),
            automations: {
                let mut automations = AutomationsScreen::new(config.clock.clone());
                automations.set_notify(
                    config
                        .notifications_available
                        .then_some(config.notify_prefs),
                );
                automations.set_remote(config.pairing_unavailable.is_some());
                automations
            },
            automation: None,
            automation_run: None,
            automation_editor: None,
            automation_runs: None,
            runs_about: RunsAbout::default(),
            item_picker: None,
            automation_setup: None,
            agents_off: AgentsOff::default(),
            timezone: config.timezone.clone(),
            conversation_epoch: 0,
            width: WidthClass::default(),
            inspector_folded: false,
            sidebar_hidden: false,
            sidebar_width: None,
            composer_focus: 0,
            composer_focus_epoch: 0,
            thread_panes: std::collections::HashMap::new(),
            browser_pane: crate::browser_pane::BrowserPaneModel::default(),
            devices_pane: crate::devices_pane::DevicesPaneModel::default(),
            opened_links: Vec::new(),
            opened_links_await_pages: false,
            threads_elsewhere: std::collections::HashMap::new(),
            parent_chats: std::collections::HashMap::new(),
            agent_tabs_thread: crate::agent_preview::AgentTabsModel::new(
                crate::agent_preview::AgentTabsSlot::Thread,
            ),
            agent_tabs_run: crate::agent_preview::AgentTabsModel::new(
                crate::agent_preview::AgentTabsSlot::Run,
            ),
            actions: Actions::default(),
            actions_settings: None,
            project_config: None,
            shared_action: None,
            refused_run: None,
            preview_pages: Vec::new(),
            actions_read_for: None,
            loop_validation: None,
            repository_browser: None,
            repository_browser_shown: false,
            terminals,
            toasts: toasts::Toasts::new(&config.clock),
            window_group: config.window_group,
            watch: watch::Watch::default(),
            config,
            utc_offset_secs: 0,
            link: Connection::new(config_starting_grace, restored),
            tab: WindowTab::first(),
            window_tabs: WindowTabs::default(),
            tabs_saved: SavedWindows::default(),
            tabs_to_save: None,
            other_windows: Vec::new(),
            page_scroll: PageScrollView::default(),
            refresh_generation: 0,
            refreshing: false,
            plans,
            live_plans: LivePlans::default(),
            live_threads: LiveThreads::new(live_threads_clock),
            host_watch: None,
            host_notices: Default::default(),
            environments,
            repository_hosts: None,
            loops: LoopsModel::default(),
            detail: None,
            detail_entered: false,
            resume: None,
            run: None,
            task_panel: TaskPanel::default(),
            preview: AttachmentPreview::default(),
            settings,
            dictation_usage,
            dictation_model,
            snap_shots,
            model: ModelFetch::new(),
            catalog,
            repositories: RepositoriesScreen::new(),
            repository: None,
            repo_skills: None,
            skill_library: SkillLibraryScreen::new(),
            add: AddRepository::new(config_same_host, config_debounce),
            project: None,
            context_attach: None,
            projects_list: ProjectsList::default(),
            editor: None,
            avatars: HashSet::new(),
            avatars_asked: HashSet::new(),
            cache,
        };
        if let Some(saved) = saved_tabs {
            app.restore_tabs(saved);
        }
        app.tabs_saved = app.saved_tabs();
        app
    }

    /// The offline cache as it should be written now.
    pub fn snapshot(&mut self, now_ms: i64) -> CacheData {
        self.remember();
        self.cache.version = cache::VERSION;
        self.cache.saved_at = now_ms;
        self.cache.cursor = self.cursor;
        self.cache.plans = self.plans.snapshot();
        self.cache.catalog = self.catalog.snapshot();
        self.cache.worktree_settings = self.settings.worktrees_snapshot();
        self.cache.chats = self.chat_list.snapshot();
        self.cache.issues = self.issues.snapshot();
        self.cache.pull_requests = crate::pull_request_offline::PullRequestsSnapshot {
            list: self.pull_requests.saved(),
            opened: self.pull_request.saved(),
        };
        self.settings.set_cache_saved_at(Some(now_ms));
        self.cache.clone()
    }

    fn remember(&mut self) {
        fn upsert<T>(list: &mut Vec<T>, item: T, max: usize, same: impl Fn(&T) -> bool) {
            list.retain(|existing| !same(existing));
            list.insert(0, item);
            list.truncate(max);
        }
        if let Some(snapshot) = self.detail.as_ref().and_then(PlanDetailScreen::snapshot) {
            let id = snapshot.plan.id;
            upsert(&mut self.cache.details, snapshot, cache::MAX_PLANS, |s| {
                s.plan.id == id
            });
        }
        if let Some(snapshot) = self.run.as_ref().and_then(RunScreen::snapshot) {
            let id = snapshot.plan_id;
            upsert(&mut self.cache.runs, snapshot, cache::MAX_PLANS, |s| {
                s.plan_id == id
            });
        }
        if let Some(snapshot) = self
            .conversation
            .as_ref()
            .and_then(ConversationScreen::snapshot)
        {
            let id = snapshot.chat.id;
            upsert(
                &mut self.cache.conversations,
                snapshot,
                cache::MAX_CHATS,
                |s| s.chat.id == id,
            );
        }
    }

    fn online(&self) -> bool {
        self.link.online()
    }

    fn set_online(&mut self, online: bool) -> Vec<Effect> {
        let effects = self.pull_request.set_online(online);
        self.pull_requests.set_online(online);
        self.plans.set_online(online);
        self.live_plans.set_online(online);
        self.live_threads.set_online(online);
        self.loops.set_online(online);
        if let Some(detail) = &mut self.detail {
            detail.set_online(online);
        }
        if let Some(run) = &mut self.run {
            run.set_online(online);
        }
        self.search.set_online(online);
        self.usage.set_online(online);
        self.usage_prices.set_online(online);
        self.subscription_limits.set_online(online);
        self.skill_library.set_online(online);
        self.issues.set_online(online);
        self.commander.set_online(online);
        self.settings.set_online(online);
        self.chat_list.set_online(online);
        self.composer.set_online(online);
        if let Some(conversation) = &mut self.conversation {
            conversation.set_online(online);
        }
        if let Some(repository) = &mut self.repository {
            repository.set_online(online);
        }
        self.add.set_online(online);
        if let Some(dialog) = self.context_attach.as_mut().filter(|_| !online) {
            dialog.offline();
        }
        if let Some(project) = &mut self.project {
            project.set_online(online);
        }
        if let Some(editor) = &mut self.editor {
            editor.set_online(online);
        }
        self.automations.set_online(online);
        if let Some(run) = &mut self.automation_run {
            run.set_online(online);
        }
        if let Some(automation) = &mut self.automation {
            automation.set_online(online);
        }
        if let Some(runs) = &mut self.automation_runs {
            runs.set_online(online);
        }
        self.runs_about.set_online(online);
        if let Some(editor) = &mut self.automation_editor {
            editor.set_online(online);
        }
        self.actions.set_online(online);
        self.terminals.set_online(online);
        if !online {
            self.catalog.mark_stale();
        }
        effects
    }

    /// Apply an event and return the effects it calls for.
    /// The feedback sheet, while it is open.
    #[must_use]
    pub const fn feedback_sheet(&self) -> Option<&crate::feedback::FeedbackSheet> {
        self.feedback.sheet()
    }

    /// The tab of the plan on top of the stack, once its detail is loaded; `None` on any other
    /// screen.
    fn shown_plan_tab(&self) -> Option<PlanTab> {
        let Some(Route::Detail(id)) = self.tab.stack.last() else {
            return None;
        };
        self.detail
            .as_ref()
            .filter(|detail| detail.plan_id() == *id)
            .map(PlanDetailScreen::tab)
    }

    /// Go to a step of the history: its screens, then the plan tab it showed.
    fn revisit(&mut self, entry: HistoryEntry) -> Vec<Effect> {
        self.tab.stack = entry.stack;
        let mut effects = self.enter();
        if let Some(tab) = entry.plan_tab
            && self.shown_plan_tab().is_some_and(|shown| shown != tab)
        {
            effects.extend(self.detail_intent(detail::Event::TabPicked(tab)));
        }
        effects
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        // Every stack change, wherever it comes from (an intent, a palette row, a started run, a
        // saved project, a delete), is one step in the history, except a history move itself.
        let before = self.tab.stack.clone();
        let scroll_before = self.tab.scroll_offset;
        let tab_before = self.tab.id;
        let plan_tab_before = self.shown_plan_tab();
        let deleted = deleted_route(&event);
        self.tab.history.moved = false;
        self.tab.history.restored_scroll = None;
        let mut effects = self.apply(event);
        self.route_new_thread_sends(&mut effects);
        self.place_limits_card(&mut effects);
        effects.extend(self.prompt_links_due());
        effects.extend(self.snap_shots_due());
        let (gone, left) = self.leave_gone_stacks();
        effects.extend(left);
        let (fell_back, left) = self.leave_missing_restored();
        effects.extend(left);
        effects.extend(self.start_resumed());
        self.resolve_toasts(&mut effects);
        self.dock_after_event();
        self.composer_secrets_sync();
        effects.extend(self.snap_shot_page_sync());
        effects.extend(self.previews_sync());
        effects.extend(self.actions_sync());
        effects.extend(self.composer_actions_sync());
        effects.extend(self.loop_validation_sync());
        effects.extend(self.repository_browser_sync());
        effects.extend(self.new_thread_sync());
        effects.extend(self.repository_hosts_sync());
        effects.extend(self.host_sync());
        effects.extend(self.settings.diagnostics_shown(
            self.tab.stack.last() == Some(&Route::Settings(SettingsPage::Diagnostics)),
        ));
        effects.extend(self.settings.licenses_shown(
            self.tab.stack.last() == Some(&Route::Settings(SettingsPage::Licenses)),
        ));
        // Another tab was selected: its stack is no step in this one's history, and its page goes
        // back to where it was left.
        let switched = self.tab.id != tab_before;
        if switched {
            self.tab.history.moved = false;
            self.tab.history.restored_scroll = None;
        } else if !self.tab.history.moved
            && (self.tab.stack != before
                // Another tab of the plan on show is a step too, so Back returns to the last one.
                || (plan_tab_before.is_some()
                    && self.shown_plan_tab().is_some()
                    && self.shown_plan_tab() != plan_tab_before))
        {
            self.tab
                .history
                .record(before.clone(), scroll_before, plan_tab_before);
        }
        if !switched && !fell_back && self.tab.stack != before {
            // Moved on from where the launch put it: no longer a restored place.
            self.tab.restored = false;
        }
        effects.extend(
            self.composer
                .sync_drafts(switched || self.tab.stack != before),
        );
        effects.extend(self.composer.sync_prepared());
        effects.extend(self.link_append_sync());
        if switched || self.tab.stack != before {
            // Another page: where it was left when the history went back to it, else its top.
            if !switched {
                self.tab.scroll_offset = self.tab.history.restored_scroll.take().unwrap_or(0);
            }
            self.page_scroll = PageScrollView {
                seq: self.page_scroll.seq + 1,
                offset: self.tab.scroll_offset,
            };
        }
        let was_in_settings = matches!(before.last(), Some(Route::Settings(_)));
        let in_settings = matches!(self.tab.stack.last(), Some(Route::Settings(_)));
        if !switched && !was_in_settings && in_settings {
            // Arriving at Settings remembers where from, for "Back to app".
            self.tab.settings_return = before;
        }
        if was_in_settings && !in_settings {
            if !switched {
                self.tab.settings_return.clear();
            }
            // Nothing on screen watches for a new device any more.
            self.settings.update(settings::Event::Left);
        }
        if let Some(route) = deleted {
            self.forget_in_every_tab(&route);
        }
        for route in &gone {
            self.forget_in_every_tab(route);
        }
        self.watch_open_tabs();
        self.note_tabs_changed();
        effects
    }

    /// Press Run plan for a plan a list row asked to resume, once its detail has loaded. Leaving
    /// the plan, or the plan failing to load, drops the request.
    fn start_resumed(&mut self) -> Vec<Effect> {
        let Some(id) = self.resume else {
            return Vec::new();
        };
        let on_top = matches!(self.tab.stack.last(), Some(Route::Detail(top)) if *top == id);
        let Some(screen) = self.detail.as_mut().filter(|d| on_top && d.plan_id() == id) else {
            self.resume = None;
            return Vec::new();
        };
        match screen.load_state() {
            detail::LoadState::Loading => Vec::new(),
            detail::LoadState::Failed => {
                self.resume = None;
                Vec::new()
            }
            detail::LoadState::Ready => {
                self.resume = None;
                screen.update(detail::Event::StartTapped)
            }
        }
    }

    fn apply(&mut self, event: Event) -> Vec<Effect> {
        let watched = self.watch_event(&event);
        let mut effects = match event {
            Event::Intent(intent) => self.intent(intent),
            Event::ToastExpired {
                toast_id,
                generation,
            } => {
                self.toast_expired(toast_id, generation);
                Vec::new()
            }
            Event::Window(event) => self.window_event(event),
            Event::Plans(event) => self.plans.update(event),
            Event::LivePlans(event) => self.live_plans.update(event),
            Event::LiveThreads(event) => self.live_threads.update(event),
            Event::Environment(event) => {
                // An environment coming up may hold the repository: read the hosts again.
                if matches!(
                    &event,
                    crate::environment_set::Event::State {
                        state: crate::environment_set::State::Online,
                        ..
                    }
                ) {
                    self.new_thread.hosts.invalidate();
                }
                // The same machines, for Settings' environment choice.
                let state = match &event {
                    crate::environment_set::Event::State { id, state } => {
                        Some(crate::settings_environments::Event::State {
                            id: id.clone(),
                            state: state.clone(),
                        })
                    }
                    _ => None,
                };
                self.environments.update(event);
                state.map_or_else(Vec::new, |event| self.settings_environments_event(event))
            }
            Event::Loops(event) => self.loops.update(event),
            Event::Detail(event) => {
                let mut effects = self
                    .detail
                    .as_mut()
                    .map_or_else(Vec::new, |d| d.update(event));
                effects.extend(self.retitle_recents());
                effects
            }
            Event::Run(event) => self.run.as_mut().map_or_else(Vec::new, |r| r.update(event)),
            Event::TaskPanel(task_panel::Event::StatusSet {
                plan_id,
                task_id,
                status,
            }) => {
                let _ = self.task_panel.update(task_panel::Event::StatusSet {
                    plan_id,
                    task_id,
                    status,
                });
                if let Some(detail) = self.detail.as_mut() {
                    detail.update(detail::Event::TaskStatus {
                        plan_id,
                        task_id,
                        status,
                    });
                }
                Vec::new()
            }
            Event::TaskPanel(event) => self.task_panel.update(event),
            Event::Preview(event) => self.preview.update(event),
            Event::TaskChanges(event) => self.task_panel.changes_event(event),
            Event::Actions(event) => self.actions_event(event),
            Event::LoopValidation(event) => self.loop_validation_event(event),
            Event::RepositoryBrowser(event) => self.repository_browser_event(event),
            Event::BrowserPane(event) => self.browser_pane_event(event),
            Event::DevicesPane(event) => self.devices_pane_event(event),
            Event::BrowserPageCreated { url, outcome } => self.browser_page_created(url, outcome),
            Event::CommandPageFound { page, asked, tabs } => {
                self.command_page_found(page, asked, tabs)
            }
            Event::AgentTabs { slot, event } => self.agent_tabs_event(slot, event),
            Event::Terminal(event) => {
                let mut effects = self.terminals.update(event);
                effects.extend(self.first_shell());
                effects
            }
            Event::Search(event) => {
                let effects = self.search.update(event);
                self.settings.set_search_mode(self.search.last_mode());
                effects
            }
            Event::PullRequests(event) => self.pull_requests.update(event),
            Event::PullRequest(event) => self.pull_request_event(event),
            Event::Usage(event) => {
                // A rescan asked for on Usage can finish after the user moved on to Skills.
                let scanned = matches!(event, usage::Event::Loaded { .. })
                    && matches!(
                        self.tab.stack.last(),
                        Some(Route::Skills | Route::SkillPage(_))
                    );
                let mut effects = self.usage.update(event);
                if scanned {
                    effects.extend(self.skill_library_event(skill_library::Event::Scanned));
                }
                effects
            }
            Event::UsagePrices(event) => self.usage_prices_event(event),
            Event::SubscriptionLimits(event) => self.subscription_limits_event(event),
            Event::Settings(settings::Event::Environments(event)) => {
                self.settings_environments_event(event)
            }
            // The lists every picker draws from changed: read them again.
            Event::Settings(
                event @ settings::Event::AgentModels(crate::agent_models_settings::Event::Saved(_)),
            ) => {
                let mut effects = self.settings.update(event);
                effects.extend(self.composer.update(composer::Event::ReloadSetup));
                effects.extend([Effect::LoadAgents, Effect::LoadAutomationSetup]);
                // The open thread's drawer names its model too.
                if let Some(conversation) = &mut self.conversation {
                    effects.extend(conversation.update(conversation::Event::Refresh));
                }
                effects
            }
            Event::Settings(settings::Event::UsageConsent(event)) => {
                self.usage_consent_event(event)
            }
            Event::Settings(event) => {
                // The people and labels the issue pickers hold are of the tracker and login that
                // were set.
                if matches!(
                    &event,
                    settings::Event::Issues(
                        crate::issue_settings::Event::Written { .. }
                            | crate::issue_settings::Event::CredentialChanged { .. }
                    ) | settings::Event::SourceControl(
                        crate::source_control::Event::Written { .. }
                    ) | settings::Event::Inspector(crate::setting_inspector::Event::Cleared { .. })
                ) {
                    self.issues.forget_candidates();
                }
                // Approving a repository's create command and setup list (whichever it has)
                // settles the thread's prompt for it.
                let approval = match &event {
                    settings::Event::Worktrees(worktree_settings::Event::CommandWritten {
                        repository_id,
                        outcome: Ok(commands),
                        ..
                    }) => {
                        let mut asked = [&commands.create, &commands.setup]
                            .into_iter()
                            .flatten()
                            .peekable();
                        asked
                            .peek()
                            .is_some()
                            .then(|| (*repository_id, asked.all(|command| command.approved)))
                    }
                    _ => None,
                };
                // The composer's Browser toggle reads the same status the Settings section does.
                // `browser.status` without a profile: the default profile's.
                let browser = match &event {
                    settings::Event::Browser(
                        crate::browser_settings::Event::Loaded(status)
                        | crate::browser_settings::Event::Saved(status),
                    ) => Some(status.clone()),
                    _ => None,
                };
                // And the profiles it may pick beside the toggle.
                let profiles = match &event {
                    settings::Event::Browser(
                        crate::browser_settings::Event::ProfilesLoaded { profiles, .. }
                        | crate::browser_settings::Event::ProfilesChanged { profiles, .. },
                    ) => Some(profiles.clone()),
                    _ => None,
                };
                // The Browser pane applies the page defaults Settings › Browser reads and saves.
                let pages = matches!(
                    event,
                    settings::Event::Browser(
                        crate::browser_settings::Event::PagesLoaded(_)
                            | crate::browser_settings::Event::PageWritten(_)
                    )
                );
                let pages_answered = matches!(
                    event,
                    settings::Event::Browser(
                        crate::browser_settings::Event::PagesLoaded(_)
                            | crate::browser_settings::Event::PagesLoadFailed(_)
                    )
                );
                let mut effects = match &event {
                    settings::Event::Mcp(mcp_settings::Event::SkillsWriteFailed { failure }) => {
                        self.skill_write_failed(failure)
                    }
                    _ => Vec::new(),
                };
                let updates = matches!(&event, settings::Event::Updates(_));
                if updates {
                    self.settings.restore_updates(self.composer.update_prefs());
                }
                // The version this device last saw decides whether "Updated to" shows.
                if matches!(
                    &event,
                    settings::Event::Updates(
                        crate::updates::Event::Status(_) | crate::updates::Event::LocalChecked(_)
                    )
                ) {
                    self.settings
                        .set_known_version(self.composer.last_version().map(str::to_owned));
                }
                let checked = matches!(
                    &event,
                    settings::Event::Secrets(crate::secrets_settings::Event::Checked { .. })
                );
                effects.extend(self.settings.update(event));
                if checked {
                    for save in self.settings.checked_saves() {
                        effects.extend(self.intent(save));
                    }
                }
                if let Some(version) = self.settings.take_version_to_save() {
                    effects.extend(self.composer.remember_last_version(&version));
                }
                if updates && let Some(prefs) = self.settings.update_prefs() {
                    effects.extend(self.composer.remember_update_prefs(prefs));
                }
                if pages && let Some(defaults) = self.settings.browser_page_defaults() {
                    let commands = self.browser_pane.set_page_defaults(defaults.clone());
                    effects.extend(commands.into_iter().map(Effect::BrowserPane));
                    let float = defaults.agent_tabs_float;
                    effects.extend(self.agent_tabs_set_float(float));
                    effects.extend(self.devices_pane_set_float(float));
                }
                // Opened links that waited for where they land go now, read or not.
                if pages_answered {
                    effects.extend(self.opened_links_pages_answered());
                }
                if let Some(status) = browser {
                    effects.extend(
                        self.composer
                            .update(composer::Event::BrowserStatusLoaded(status)),
                    );
                }
                if let Some(profiles) = profiles {
                    effects.extend(
                        self.composer
                            .update(composer::Event::BrowserProfilesLoaded(profiles)),
                    );
                }
                if let Some((repository_id, approved)) = approval {
                    effects.extend(self.conversation_intent(
                        conversation::Event::WorktreeApprovalChanged {
                            repository_id,
                            approved,
                        },
                    ));
                }
                effects
            }
            Event::Feedback(event) => {
                let (triage, mut effects) = self.feedback.event(event);
                if let Some(chat) = triage {
                    effects.extend(self.open_chat_focused(Some(chat.to_string()), true));
                    self.composer_focus += 1;
                    self.composer_focus_epoch = self.conversation_epoch;
                }
                effects
            }
            Event::Welcome(event) => {
                let was_open = self.welcome.is_open();
                self.welcome.event(event);
                if !was_open && self.welcome.is_open() {
                    self.enter_welcome_step()
                } else {
                    Vec::new()
                }
            }
            Event::Issues(issues::Event::LinkedToChat { token, result }) => {
                self.issue_linked(token, result)
            }
            Event::Issues(issues::Event::PlanCreated { token, result }) => {
                self.plan_created_from_issue(token, result)
            }
            Event::HostOptions {
                token,
                repository_id,
                options,
                weights,
            } => {
                self.new_thread
                    .hosts
                    .loaded(token, repository_id, options, weights);
                Vec::new()
            }
            Event::HostWeights {
                repository_id,
                weights,
            } => {
                self.repository_hosts = Some((repository_id, weights));
                Vec::new()
            }
            Event::NewThreadIssues {
                token,
                repository_id,
                result,
            } => {
                self.new_thread.listed(token, repository_id, result);
                Vec::new()
            }
            Event::Issues(event) => {
                // A thread started from the issue's dock joins the thread list; the issue stays on
                // screen.
                if let issues::Event::Asked {
                    result:
                        Ok(issues::LinkedChat {
                            created: Some(chat),
                            ..
                        }),
                    ..
                } = &event
                {
                    self.chat_list.upsert_chat((**chat).clone(), false);
                }
                let written = matches!(event, issues::Event::Written { .. });
                let was_open = written && self.issues.open_issue().is_some();
                let mut effects = self.issues.update(event);
                // A deleted issue's screen has nothing left to show: back to the list.
                if was_open
                    && self.issues.open_issue().is_none()
                    && matches!(self.tab.stack.last(), Some(Route::Issue { .. }))
                {
                    self.tab.stack.pop();
                    effects.extend(self.enter());
                }
                effects
            }
            Event::ChatList(event) => {
                // A Search tab hit on a thread just unarchived loses its Archived mark.
                if let chat_list::Event::Unarchived { chat } = &event {
                    self.search.chat_unarchived(chat.id);
                }
                let forked = match &event {
                    chat_list::Event::Forked { chat } => Some(chat.id),
                    _ => None,
                };
                let changed = match &event {
                    chat_list::Event::Changed { item, .. } => Some(item.chat.id),
                    _ => None,
                };
                let restored = match &event {
                    chat_list::Event::Restored { chat } => Some(chat.clone()),
                    _ => None,
                };
                // The conversation on screen reads the chat's archived state from these.
                let fresh = match &event {
                    chat_list::Event::Changed { item, .. } => Some(item.chat.clone()),
                    chat_list::Event::Archived { chat }
                    | chat_list::Event::Unarchived { chat }
                    | chat_list::Event::ChatSettled { chat }
                    | chat_list::Event::ChatUnsettled { chat, .. }
                    | chat_list::Event::ChatSnoozed { chat }
                    | chat_list::Event::ChatWoken { chat }
                    | chat_list::Event::Updated { chat } => Some(chat.clone()),
                    chat_list::Event::RestSent {
                        outcome: RestOutcome::Done(chat),
                        ..
                    } => Some((**chat).clone()),
                    _ => None,
                };
                if let Some(chat) = &fresh {
                    self.note_parent_chat(chat);
                }
                // The sidebar's live threads follow the same feed.
                let mut effects = match &event {
                    chat_list::Event::Changed { item, .. } => self
                        .live_threads
                        .update(sidebar::ThreadEvent::Changed(Box::new(item.clone()))),
                    // Read before the offline queue was sent, they may list what it put to rest.
                    chat_list::Event::QueueSent { lost: false, .. } => {
                        self.live_threads.update(sidebar::ThreadEvent::Refresh)
                    }
                    _ => Vec::new(),
                };
                if let (chat_list::Event::Changed { item, .. }, Some(run)) =
                    (&event, &mut self.automation_run)
                {
                    run.chat_changed(item);
                }
                // So does an open project page's Threads tab.
                let project = self.project.as_mut().filter(|p| {
                    in_stack(
                        &self.tab.stack,
                        |route| matches!(route, Route::Project(id) if *id == p.project_id()),
                    )
                });
                if let (chat_list::Event::Changed { item, .. }, Some(project)) = (&event, project) {
                    let project_id = project.project_id();
                    let exists = self.catalog.project(project_id).is_some();
                    effects.extend(project.update(
                        projects::Event::Threads {
                            project_id,
                            event: crate::scoped_chats::Event::Changed(Box::new(item.clone())),
                        },
                        exists,
                    ));
                }
                // A thread in the project's context may be stale now, or gone.
                let moved = match &event {
                    chat_list::Event::Changed { item, .. } => Some(item.chat.id),
                    chat_list::Event::Deleted { chat } | chat_list::Event::Restored { chat } => {
                        Some(chat.id)
                    }
                    _ => None,
                };
                if let (Some(chat_id), Some(project_id)) =
                    (moved, self.project.as_ref().map(|p| p.project_id()))
                {
                    effects.extend(self.project_context_event(
                        project_id,
                        project_context::Event::ChatChanged { chat_id },
                    ));
                }
                if let Some(chat_id) = moved {
                    effects.extend(
                        self.plan_context_event(plan_context::Event::ChatChanged { chat_id }),
                    );
                }
                // And an open repository page's.
                if let chat_list::Event::Changed { item, .. } = &event
                    && let Some(repository_id) = self.repository.as_ref().map(|r| r.repository_id())
                {
                    effects.extend(self.repository_on_stack(repositories::Event::Threads {
                        repository_id,
                        event: crate::scoped_chats::Event::Changed(Box::new(item.clone())),
                    }));
                }
                effects.extend(self.chat_list.update(event));
                if let Some(chat) = fresh.as_ref().filter(|c| c.deleted_at.is_some()) {
                    effects.extend(self.dock_chat_deleted(chat));
                }
                if let Some(chat) = fresh.as_ref().or(restored.as_ref()) {
                    effects.extend(self.dock_chat_live(chat));
                }
                if let Some(chat) = fresh {
                    effects.extend(
                        self.conversation_intent(conversation::Event::ChatRowChanged {
                            chat: Box::new(chat),
                        }),
                    );
                }
                if let Some(chat_id) = changed {
                    // Its linked issues may have changed with it.
                    effects.extend(
                        self.conversation_intent(conversation::Event::ChatChanged { chat_id }),
                    );
                }
                if let Some(chat_id) = forked {
                    // Show the fork: pushed over the list on a narrow layout.
                    let push = self.width == WidthClass::Narrow;
                    effects.extend(self.open_chat(Some(chat_id.to_string()), push));
                }
                effects
            }
            Event::ForkedFromComposer { chat, typed, draft } => {
                if let Some(source) = chat.forked_from_chat_id {
                    self.composer.forked(source, &typed, chat.id, draft);
                }
                self.apply(Event::ChatList(chat_list::Event::Forked { chat: *chat }))
            }
            Event::SideChatForked {
                chat,
                typed,
                message,
            } => self.side_chat_forked(*chat, &typed, message),
            Event::SideChatRefused { chat_id, message } => {
                self.composer.side_chat_refused(chat_id, message);
                Vec::new()
            }
            Event::ParentChatLoaded { chat_id, chat } => {
                self.parent_chat_loaded(chat_id, chat.map(|c| *c));
                Vec::new()
            }
            Event::Conversation(event) => self.conversation_event(event),
            Event::Composer(event) => {
                let effects = self.composer.update(event);
                self.chat_list
                    .set_capabilities(self.composer.capabilities());
                effects
            }
            Event::Agents(event) => self.agents_event(event),
            Event::AgentsOffLoaded(off) => self.agents_off_loaded(off),
            Event::Dictation(event) => self.composer.update(composer::Event::Dictation(event)),
            Event::DictationModel(event) => {
                if self.dictation_model.update(event) {
                    self.share_dictation_model();
                }
                Vec::new()
            }
            Event::Model(event) => {
                let mut effects = self.model.update(event);
                if self.model.take_installed() {
                    // The model arrived: search again, so a keyword-only notice does not outlive it.
                    effects.extend(self.search.update(search::Event::Refresh));
                    effects.extend(self.commander_event(commander::Event::Refresh));
                }
                effects
            }
            Event::DictationRecorded(record) => {
                self.dictation_usage.add(&record);
                self.settings
                    .set_dictation_usage(self.dictation_usage_line());
                Vec::new()
            }
            Event::SnapShot(event) => self.snap_shot_event(event),
            Event::Commander(event) => self.commander_event(event),
            Event::ChatSendFinished { token, result } => self.chat_send_finished(token, result),
            Event::PlanChatLoaded { plan_id, outcome } => self.plan_chat_loaded(plan_id, outcome),
            Event::Catalog(event) => {
                self.catalog.update(event);
                self.catalog_changed()
            }
            Event::Automations(event) => self.automations.update(event),
            Event::AutomationDetail(automation_detail::Event::Ticked {
                automation_id,
                token,
            }) => self.automation_ticked(automation_id, token),
            Event::AutomationDetail(event) => self
                .automation
                .as_mut()
                .map_or_else(Vec::new, |d| d.update(event)),
            Event::AutomationEditor(event) => self.automation_editor_event(event),
            Event::AutomationRuns(event) => self.automation_runs_event(event),
            Event::AutomationItemsFound {
                automation_id,
                query,
                outcome,
            } => {
                if let Some(picker) = self.item_picker.as_mut() {
                    picker.found(automation_id, &query, outcome);
                }
                Vec::new()
            }
            Event::CommandRun { run_id, update } => self.command_run_updated(run_id, update),
            Event::RunQuestionAnswered {
                run_id,
                name,
                outcome,
            } => self.run_question_answered(run_id, name, outcome),
            Event::AutomationLoaded {
                automation_id,
                outcome,
            } => self.automation_loaded(automation_id, outcome),
            Event::AutomationSetupLoaded {
                capabilities,
                checkouts,
            } => {
                let setup = AutomationSetup {
                    capabilities,
                    checkouts,
                };
                let effects = match &mut self.automation_editor {
                    Some(editor) => editor.set_setup(&setup),
                    None => Vec::new(),
                };
                self.automation_setup = Some(setup);
                effects
            }
            Event::AutomationSetupFailed { .. } => Vec::new(),
            Event::AutomationWritten {
                automation_id,
                outcome,
            } => self.automation_written(automation_id, outcome),
            Event::Repository(event) => match self.repository.as_mut() {
                Some(screen) => {
                    let known = self.catalog.repository(screen.repository_id());
                    screen.update(event, known)
                }
                None => Vec::new(),
            },
            Event::RepositorySkills(event) => {
                if let Some(screen) = self.repo_skills.as_mut() {
                    screen.update(event.clone());
                }
                // Dropped there unless it is the file the open skill's page asked for.
                self.skill_library_event(skill_library::Event::File(event))
            }
            Event::SkillLibrary(event) => self.skill_library_event(event),
            Event::RepositoryWritten {
                repository_id,
                outcome,
            } => self.repository_written(repository_id, outcome),
            Event::AddRepository(event) => self.add.update(event),
            Event::Publish {
                repository_id,
                event,
            } => match self.repository.as_mut() {
                Some(screen) if screen.repository_id() == repository_id => {
                    screen.publish_event(event)
                }
                _ => Vec::new(),
            },
            Event::ProjectDetail(event) => match self.project.as_mut() {
                Some(screen) => {
                    let exists = self.catalog.project(screen.project_id()).is_some();
                    screen.update(event, exists)
                }
                None => Vec::new(),
            },
            Event::ContextAttached {
                chat_id,
                project_id,
                outcome,
            } => self.context_attached(chat_id, project_id, outcome),
            Event::ProjectWritten {
                project_id,
                outcome,
            } => self.project_written(project_id, outcome),
            Event::Editor(event) => self.editor_event(event),
            Event::Avatar(event) => {
                match event {
                    avatars::Event::Known(keys) => self.avatars.extend(keys),
                    avatars::Event::Loaded(key) => {
                        self.avatars.retain(|(id, _)| *id != key.0);
                        self.avatars.insert(key);
                        // The image moved on since the catalog was read. No event says so when it
                        // is a file in the repository.
                        let known = self.catalog.project(key.0);
                        if known.is_some_and(|p| p.project.avatar_version != Some(key.1)) {
                            return self.load_catalog();
                        }
                    }
                    // Already in `avatars_asked`: not repeated until the next connection.
                    avatars::Event::Failed(_) => {}
                }
                Vec::new()
            }
            Event::RunStarted { plan_id, run } => self.run_started(plan_id, run),
            Event::StartFailed { plan_id, failure } => self.for_plan(
                plan_id,
                |d| {
                    d.update(detail::Event::StartFailed {
                        failure: failure.clone(),
                    })
                },
                |r| {
                    r.update(run_screen::Event::StartFailed {
                        failure: failure.clone(),
                    })
                },
            ),
            Event::CancelRequested { run } => {
                let mut effects = self.detail.as_mut().map_or_else(Vec::new, |d| {
                    d.update(detail::Event::CancelRequested { run: run.clone() })
                });
                effects.extend(self.run.as_mut().map_or_else(Vec::new, |r| {
                    r.update(run_screen::Event::CancelRequested { run })
                }));
                effects
            }
            Event::CancelFailed { plan_id, failure } => self.for_plan(
                plan_id,
                |d| {
                    d.update(detail::Event::CancelFailed {
                        failure: failure.clone(),
                    })
                },
                |r| {
                    r.update(run_screen::Event::CancelFailed {
                        failure: failure.clone(),
                    })
                },
            ),
            Event::StartingDeadline { generation } => self.link.deadline(generation),
            Event::RefreshSettled { generation } => {
                if generation == self.refresh_generation {
                    self.refreshing = false;
                }
                Vec::new()
            }
            Event::DaemonLifecycle(lifecycle) => self.link.host(lifecycle),
            Event::DaemonReplaced { pid } => {
                self.link.replaced();
                vec![Effect::NewsToast(daemon_replaced_toast(pid))]
            }
            Event::HostStats { environment, stats } => {
                if let Some(watch) = self
                    .host_watch
                    .as_mut()
                    .filter(|watch| watch.environment == environment)
                {
                    watch.stats = stats;
                }
                Vec::new()
            }
            Event::HostNotices(notices) => {
                let (effects, ended) = self.host_notices.changed(notices);
                for key in ended {
                    self.dismiss_toast_key(&key);
                }
                effects
            }
            Event::HostRunStopped { name, result } => match result {
                Ok(()) => {
                    self.dismiss_toast_key(crate::host_notices::toast_key(
                        ot_client::HostNoticeKind::Memory,
                    ));
                    vec![Effect::Toast(Toast::success(format!("Stopping {name}")))]
                }
                Err(failure) => Toast::action_failed("Could not stop the agent", &failure),
            },
            Event::Connection(ConnectionEvent::Connected) => {
                self.link.connected();
                // The old connection's follow went with it.
                self.host_watch = None;
                self.avatars_asked.clear();
                let sent = self.set_online(true);
                // What waited goes first: the lists are read once it is done.
                let mut effects = self.chat_list.send_queue();
                effects.extend(sent);
                effects.push(Effect::Subscribe { since: self.cursor });
                effects.push(Effect::SubscribeHostNotices);
                effects.push(Effect::SubscribeThemes);
                effects.extend(self.settings.reload_agent_feedback());
                effects.extend(self.devices_pane_online());
                effects.extend(self.settings.import_card_check());
                effects.extend(
                    self.settings
                        .update(settings::Event::Updates(crate::updates::Event::Connected)),
                );
                effects.extend(self.open_waiting_links());
                effects.extend(self.welcome.connected());
                if self.welcome.is_open() {
                    effects.extend(self.enter_welcome_step());
                }
                effects
            }
            Event::Connection(ConnectionEvent::Lost { reason }) => self.lost(reason),
            Event::Connection(ConnectionEvent::TimedOut { reason }) => {
                if self.online() {
                    vec![Effect::CheckConnection { reason }]
                } else {
                    Vec::new()
                }
            }
            Event::Connection(ConnectionEvent::Route(route)) => {
                self.link.set_route(route);
                self.settings.set_route(route);
                Vec::new()
            }
            Event::Connection(ConnectionEvent::Attempts(attempts)) => {
                self.link.set_attempts(attempts);
                Vec::new()
            }
            Event::StatusSubscribed => {
                self.link.subscribed();
                self.reload()
            }
            Event::StatusSubscribeFailed(failure) => match failure.kind {
                FailureKind::CursorTooOld => {
                    // The daemon no longer holds what we missed: forget the cursor and every
                    // cached detail, subscribe from now and reload.
                    self.cursor = None;
                    self.cache.details.clear();
                    self.cache.runs.clear();
                    vec![Effect::Subscribe { since: None }]
                }
                _ => {
                    self.link.subscription_failed(failure.to_string());
                    self.lost(format!("Could not follow task updates: {failure}"))
                }
            },
            Event::StatusChanged(change) => self.status_changed(&change),
            Event::EntityChanged(change) => self.entity_changed(&change),
            Event::StatusStreamEnded => {
                if self.online() {
                    self.lost("The daemon closed the connection".to_owned())
                } else {
                    Vec::new()
                }
            }
        };
        effects.extend(watched);
        effects.extend(self.arm_run_polls());
        self.resolve_reload_plans(&mut effects);
        effects.extend(self.chat_list.set_open_chat(self.open_chat_id()));
        self.live_threads.set_resting(self.chat_list.resting());
        effects.extend(self.chat_list.set_needs_you(
            self.live_threads.rows(),
            self.chat_list.resting(),
            self.automations.questions(),
        ));
        effects.extend(self.drop_closed_run());
        self.add.set_root(self.settings.repositories_root());
        if self.add.wants_root() {
            effects.push(Effect::LoadWorktreeSettings {
                scope: ot_client::domain::SettingsScope::Global,
            });
        }
        effects.extend(self.repository_arrived());
        effects.extend(self.repository_published());
        effects.extend(self.pair_for_welcome());
        effects.dedup();
        effects
    }

    fn welcome_input(&mut self, input: crate::welcome::WelcomeInput) -> Vec<Effect> {
        use crate::welcome::WelcomeInput;
        let (was_open, step) = (self.welcome.is_open(), self.welcome.step());
        let mut effects = self.welcome.input(input);
        if input == WelcomeInput::PairPhone && was_open {
            let view = self.settings_view_now();
            if view.can_pair {
                effects.extend(self.settings.update(settings::Event::PairTapped));
            } else if view.pair_needs_phone_access {
                self.welcome.pair_wanted = true;
                effects.extend(
                    self.settings
                        .update(settings::Event::PhoneAccessTapped { enabled: true }),
                );
            }
        }
        let left_phone = was_open
            && step == crate::welcome::WelcomeStep::Phone
            && (!self.welcome.is_open() || self.welcome.step() != step);
        if left_phone {
            // The code is a secret that works once: it does not wait in the background.
            self.welcome.pair_wanted = false;
            effects.extend(self.settings.update(settings::Event::DismissPairing));
        }
        if self.welcome.is_open() {
            if !was_open || self.welcome.step() != step {
                effects.extend(self.enter_welcome_step());
            }
        } else if was_open {
            // Back to what is under the page.
            effects.extend(match self.tab.stack.last() {
                Some(Route::Settings(page)) => {
                    let page = *page;
                    self.settings.update(settings::Event::Opened { page })
                }
                _ => self.settings.update(settings::Event::Left),
            });
        }
        effects
    }

    /// Load what the Welcome page's step shows.
    fn enter_welcome_step(&mut self) -> Vec<Effect> {
        match self.welcome.step().settings_page() {
            Some(page) => self.settings.update(settings::Event::Opened { page }),
            None => Vec::new(),
        }
    }

    /// "Pair a phone" turned phone access on: show the code once phones can reach this computer.
    fn pair_for_welcome(&mut self) -> Vec<Effect> {
        if !self.welcome.pair_wanted {
            return Vec::new();
        }
        let view = self.settings_view_now();
        if view.can_pair {
            self.welcome.pair_wanted = false;
            return self.settings.update(settings::Event::PairTapped);
        }
        if view
            .phone_access
            .as_ref()
            .is_some_and(|phone| phone.error.is_some())
        {
            self.welcome.pair_wanted = false;
        }
        Vec::new()
    }

    fn settings_view_now(&self) -> crate::settings::SettingsView {
        let connection = self.connection_view();
        self.settings.view((
            &connection.label,
            connection.tone,
            connection.detail.as_deref(),
        ))
    }

    fn welcome_view(&self) -> Option<crate::welcome::WelcomeView> {
        self.welcome.is_open().then(|| {
            self.welcome.view(crate::welcome::Parts {
                settings: self.settings_view_now(),
                add_actions: crate::add_repository::add_actions(self.online()),
                add: self.add.view(),
                repositories: self
                    .catalog
                    .repositories()
                    .iter()
                    .map(|repository| repository.name.clone())
                    .collect(),
            })
        })
    }

    /// A finished add flow made a repository: put it in the catalog, refresh the list, and open
    /// it when the list is what the user is looking at.
    fn repository_arrived(&mut self) -> Vec<Effect> {
        let Some(arrival) = self.add.take_arrival() else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        if let Some(repository) = arrival.repository {
            self.catalog.put_repository(repository);
            effects.extend(self.catalog_changed());
        }
        if self.tab.stack.last() == Some(&Route::Repositories) && !self.welcome.is_open() {
            self.tab.stack.push(Route::Repository(arrival.id));
            effects.extend(self.enter());
        } else {
            effects.push(Effect::LoadCatalog);
        }
        effects
    }

    /// A repository was published: its row now has a remote. When the forge's repository was
    /// registered already, that one is kept and the screen moves to it.
    fn repository_published(&mut self) -> Vec<Effect> {
        let Some(published) = self.repository.as_mut().and_then(|r| r.take_published()) else {
            return Vec::new();
        };
        let kept = published.repository.id;
        let moved = published.merged_from.is_some();
        self.catalog.put_repository(published.repository);
        let mut effects = self.catalog_changed();
        effects.push(Effect::LoadCatalog);
        // The merge kept one primary checkout and made the other folder a clone.
        if let Some(demoted) = published.demoted_checkout {
            effects.push(Effect::Toast(
                crate::toasts::Toast::info("Folder is now a clone")
                    .with_body(format!(
                        "{} is the repository's primary checkout; {} stays registered as a clone.",
                        published.checkout.path, demoted.path
                    ))
                    .with_retry(
                        "Make primary",
                        Intent::MakeCheckoutPrimary {
                            checkout_id: demoted.id.to_string(),
                        },
                        crate::toasts::RetryTarget::Repository(kept),
                    ),
            ));
        }
        if moved
            && let Some(top) = self.tab.stack.last_mut()
            && matches!(top, Route::Repository(_))
        {
            *top = Route::Repository(kept);
            effects.extend(self.enter());
        }
        effects
    }

    /// The conversation being looked at: always on its own screen, and beside the list only on a
    /// wide layout. Looking at an unread chat reads it.
    fn open_chat_id(&self) -> Option<ChatId> {
        let chat_id = self.selected_chat()?;
        let showing = match self.tab.stack.last() {
            Some(Route::Chat) => true,
            Some(Route::Chats) => self.width == WidthClass::Wide,
            // An expanded dock shows its plan's chat.
            Some(Route::Detail(_) | Route::Task { .. }) => {
                self.conversation_plan.is_some() && self.composer.dock_expanded(self.width)
            }
            _ => false,
        };
        showing.then_some(chat_id)
    }

    /// Turn a screen's [`Effect::ReloadPlans`] into the list's own first-page load, in its place:
    /// only the list knows its filter and which page load is current.
    fn resolve_reload_plans(&mut self, effects: &mut Vec<Effect>) {
        if let Some(at) = effects.iter().position(|e| *e == Effect::ReloadPlans) {
            effects.retain(|e| *e != Effect::ReloadPlans);
            let mut reload = self.plans.update(plans::Event::Refresh);
            // The repository page's Plans tab lists plans too.
            if let Some(screen) = self.repository.as_mut().filter(|r| {
                in_stack(
                    &self.tab.stack,
                    |route| matches!(route, Route::Repository(id) if *id == r.repository_id()),
                )
            }) {
                reload.extend(screen.plans_changed());
            }
            effects.splice(at..at, reload);
        }
    }

    /// Hand `event` to the repository page while it is in the stack.
    fn repository_on_stack(&mut self, event: repositories::Event) -> Vec<Effect> {
        let Some(screen) = self.repository.as_mut().filter(|r| {
            in_stack(
                &self.tab.stack,
                |route| matches!(route, Route::Repository(id) if *id == r.repository_id()),
            )
        }) else {
            return Vec::new();
        };
        let known = self.catalog.repository(screen.repository_id());
        screen.update(event, known)
    }

    /// Run `detail` and `run` on the screens showing `plan_id`.
    fn for_plan(
        &mut self,
        plan_id: PlanId,
        detail: impl FnOnce(&mut PlanDetailScreen) -> Vec<Effect>,
        run: impl FnOnce(&mut RunScreen) -> Vec<Effect>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let Some(d) = self.detail.as_mut().filter(|d| d.plan_id() == plan_id) {
            effects.extend(detail(d));
        }
        if let Some(r) = self.run.as_mut().filter(|r| r.plan_id() == plan_id) {
            effects.extend(run(r));
        }
        effects
    }

    /// A change to this device's notification setting: saved, handed to the automation list, and,
    /// when it just turned on, the list is followed from now on.
    fn change_notifications(&mut self, event: settings::Event) -> Vec<Effect> {
        let mut effects = self.settings.update(event);
        self.automations.set_notify(self.settings.notify_prefs());
        if self.automations.is_watching() && self.online() {
            effects.extend(self.automations.watch());
        }
        effects
    }

    fn lost(&mut self, reason: String) -> Vec<Effect> {
        let effects = self.link.lost(reason);
        self.set_online(false);
        // What it streamed went with the connection: nothing to ask for.
        self.devices_pane.set_online(false);
        effects
    }

    /// Everything on screen is read again: after (re)connecting, once the stream is up, so
    /// nothing changes unseen between the snapshot and the first event.
    fn reload(&mut self) -> Vec<Effect> {
        let mut effects = self.plans.update(plans::Event::Refresh);
        effects.extend(self.live_plans.update(sidebar::Event::Refresh));
        effects.extend(self.live_threads.update(sidebar::ThreadEvent::Refresh));
        effects.extend(self.loops.update(loops::Event::Refresh));
        if let Some(detail) = self
            .detail
            .as_mut()
            .filter(|d| in_stack(&self.tab.stack, |r| r.detail_plan() == Some(d.plan_id())))
        {
            effects.extend(detail.update(detail::Event::Refresh));
        }
        if let Some(run) = self.run.as_mut().filter(|r| {
            in_stack(
                &self.tab.stack,
                |route| matches!(route, Route::Run { plan_id, .. } if *plan_id == r.plan_id()),
            )
        }) {
            effects.extend(run.update(run_screen::Event::Refresh));
        }
        if in_stack(&self.tab.stack, |r| {
            matches!(r, Route::Task { task_id, .. }
                if self.task_panel.task().is_some_and(|(_, on)| on == *task_id))
        }) {
            effects.extend(self.task_panel.refresh());
        }
        effects.push(Effect::LoadCatalog);
        if let Some(repository) = self.repository.as_mut().filter(|r| {
            in_stack(
                &self.tab.stack,
                |route| matches!(route, Route::Repository(id) if *id == r.repository_id()),
            )
        }) {
            let id = repository.repository_id();
            let known = self.catalog.repository(id);
            effects.extend(repository.update(repositories::Event::Refresh, known));
            effects.extend(self.loop_validation_refresh());
            effects.extend(self.repository_browser_refresh());
            effects.extend(self.project_config_refresh());
            // Its MCP block (and `.mcp.json` scan) too: opened offline, it asked for nothing.
            effects.extend(self.settings.mcp_opened_for_repository(id));
            let online = self.online();
            if self
                .repo_skills
                .as_ref()
                .is_some_and(|s| s.repository_id() == id && s.detail_path().is_none())
            {
                effects.extend(self.skills_screen(id).load(online));
            }
        }
        if let Some(project) = self.project.as_mut().filter(|p| {
            in_stack(
                &self.tab.stack,
                |route| matches!(route, Route::Project(id) if *id == p.project_id()),
            )
        }) {
            let exists = self.catalog.project(project.project_id()).is_some();
            effects.extend(project.update(projects::Event::Refresh, exists));
        }
        effects.extend(self.add.reconnected());
        effects.extend(self.actions.reconnect());
        if let Some(model) = self.loop_validation.as_mut() {
            model.reconnect();
        }
        if let Some(model) = self.repository_browser.as_mut() {
            model.reconnect();
        }
        if let Some(block) = self.project_config.as_mut() {
            block.reconnect();
        }
        effects.extend(self.terminals.reconnect());
        // Followed while it is on screen, and whether or not it is, for notifications and for
        // the Automations tab's count.
        effects.extend(self.automations.follow());
        if let Some(automation) = self.automation.as_mut().filter(|s| {
            in_stack(
                &self.tab.stack,
                |route| matches!(route, Route::Automation(id) if *id == s.automation_id()),
            )
        }) {
            effects.extend(automation.update(automation_detail::Event::Refresh));
        }
        if self.automation_run_in_stack() {
            effects.extend(self.refresh_automation_run());
        }
        effects.extend(self.refresh_run_lists());
        if self.tab.stack.last() == Some(&Route::AutomationEditor)
            && let Some(editor) = self.automation_editor.as_mut()
        {
            if let Some(id) = editor.automation_id().filter(|_| editor.needs_automation()) {
                effects.push(Effect::LoadAutomation { automation_id: id });
            }
            effects.extend(editor.refresh());
        }
        if matches!(
            self.tab.stack.last(),
            Some(Route::Automation(_) | Route::AutomationEditor)
        ) {
            effects.push(Effect::LoadAutomationSetup);
        }
        effects.extend(self.search.update(search::Event::Refresh));
        if in_stack(&self.tab.stack, |route| *route == Route::PullRequests) {
            effects.extend(
                self.pull_requests
                    .update(pull_requests_page::Event::Refresh),
            );
        }
        if matches!(self.tab.stack.last(), Some(Route::PullRequest { .. })) {
            effects.extend(self.pull_request.reconnected());
        }
        if in_stack(&self.tab.stack, |route| *route == Route::Usage) {
            effects.extend(self.read_usage(usage::Event::Refresh));
        }
        // Wherever the user is: the sidebar counts the skills worth a look.
        effects.extend(self.skill_library_event(skill_library::Event::Refresh));
        effects.extend(self.commander_event(commander::Event::Refresh));
        effects.extend(self.model.reload());
        if matches!(self.tab.stack.last(), Some(Route::Settings(_))) {
            effects.extend(self.settings.update(settings::Event::Refresh));
        }
        let dock = self.dock_reload();
        let chats_open = self.chat_list.is_open();
        if chats_open {
            effects.extend(self.chat_list.update(chat_list::Event::Refresh));
        } else {
            // Followed unseen too, for the Threads tab's count.
            effects.extend(self.chat_list.follow());
        }
        // An issue's "Link to chat" menu reads the checkouts too.
        if matches!(
            self.tab.stack.last(),
            Some(Route::Issues | Route::Issue { .. })
        ) {
            effects.extend(self.issues.reconnected());
        }
        let issue_open = matches!(self.tab.stack.last(), Some(Route::Issue { .. }));
        let thread_held = self.conversation.is_some();
        if chats_open || thread_held || dock.drives_conversation || issue_open {
            effects.extend(self.composer.update(composer::Event::ReloadSetup));
        }
        // On screen or not, and however it was opened (a link never opens the Threads list):
        // its stream went with the connection, and coming back to it does not read it again.
        if let Some(conversation) = &mut self.conversation {
            effects.extend(conversation.update(conversation::Event::Refresh));
        }
        effects.extend(dock.effects);
        effects
    }

    fn conversation_event(&mut self, event: conversation::Event) -> Vec<Effect> {
        let open_before = self.dock_open_turns();
        let loaded_chat = match &event {
            conversation::Event::Loaded {
                chat: Some(item), ..
            } => Some(item.chat.clone()),
            _ => None,
        };
        let written_chat = match &event {
            conversation::Event::ThreadRepositories {
                event:
                    crate::thread_repositories::Event::Added {
                        outcome: Ok(chat), ..
                    }
                    | crate::thread_repositories::Event::PendingRemoved {
                        outcome: Ok(chat), ..
                    },
                ..
            } => Some(chat.clone()),
            _ => None,
        };
        if let Some(chat) = written_chat {
            let running = self
                .conversation
                .as_ref()
                .is_some_and(ConversationScreen::has_open_turn);
            self.chat_list.upsert_chat(chat, running);
        }
        // An "Open diff" opens its pane once the changes arrive: remember it for the thread.
        let changes_read = matches!(
            event,
            conversation::Event::Changes {
                event: crate::chat_changes::Event::Loaded { .. },
                ..
            }
        );
        let loaded = matches!(event, conversation::Event::Loaded { .. });
        let load_failed = matches!(event, conversation::Event::LoadFailed { .. });
        let mut effects = self
            .conversation
            .as_mut()
            .map_or_else(Vec::new, |c| c.update(event));
        // A thread that was just moved: open the new one.
        if let Some(url) = self
            .conversation
            .as_mut()
            .and_then(ConversationScreen::take_continue_open)
        {
            effects.extend(self.intent(Intent::OpenLink { url }));
        }
        if changes_read {
            self.remember_thread_pane();
        }
        if loaded && self.composer.recall_wants_earlier() {
            let source = self.recall_source();
            effects.extend(
                self.composer
                    .update(composer::Event::RecallResumed { source }),
            );
            effects.extend(self.load_earlier_for_recall());
        } else if load_failed {
            effects.extend(self.composer.update(composer::Event::RecallFailed));
        }
        if let Some(chat) = loaded_chat
            && self
                .conversation
                .as_ref()
                .and_then(ConversationScreen::chat_id)
                == Some(chat.id)
        {
            effects.extend(self.load_parent_chat(&chat));
            effects.extend(self.composer.update(composer::Event::ChatLoaded(chat)));
        }
        effects.extend(self.refresh_after_dock_turn(&open_before));
        effects.extend(self.suggest_next_prompt());
        effects
    }

    /// A turn that completed in the thread on screen gets a suggested next message; any other
    /// change of its latest turn drops the one there was.
    fn suggest_next_prompt(&mut self) -> Vec<Effect> {
        let Some(conversation) = self.conversation.as_mut() else {
            return Vec::new();
        };
        let finished = conversation.take_finished();
        self.composer
            .suggestion_follows(conversation.latest_turn_id());
        match finished {
            Some(turn_id) if self.shows_thread() => self.composer.suggest_after(turn_id),
            _ => Vec::new(),
        }
    }

    /// Whether this window shows the thread's messages: a plan's collapsed dock does not.
    fn shows_thread(&self) -> bool {
        let collapsed = match self.tab.stack.last() {
            Some(Route::Detail(plan_id) | Route::Task { plan_id, .. }) => {
                !self.composer.dock_expanded(self.width)
                    && !self
                        .detail
                        .as_ref()
                        .is_some_and(|d| d.plan_id() == *plan_id && d.tab() == crate::PlanTab::Chat)
            }
            _ => false,
        };
        !collapsed && self.thread_on_screen()
    }

    fn chat_send_finished(
        &mut self,
        token: u64,
        result: Result<ChatSent, ClientFailure>,
    ) -> Vec<Effect> {
        let mine = self.composer.owns(token);
        let remote = self.new_thread.take_remote(token);
        // Asked whatever the outcome, so a failed send is not steered later.
        let steer = self.composer.take_steer(token);
        let mut effects = Vec::new();
        match result {
            Ok(sent) => {
                let running = !sent.queued;
                // It queued behind the running turn: now hand it over. A turn that ended in
                // the meantime has already started it.
                if steer && sent.queued {
                    effects.push(Effect::SteerQueuedTurn {
                        turn_id: sent.turn.id,
                    });
                }
                // A thread of a linked environment is listed by that environment's own feed.
                if !remote {
                    self.chat_list.upsert_chat(sent.chat.clone(), running);
                    self.dock_chat_sent(&sent.chat);
                }
                let applies = self.conversation.as_ref().is_some_and(|c| {
                    c.chat_id() == Some(sent.chat.id) || (c.chat_id().is_none() && mine)
                });
                // The send that creates the thread links the issue staged on the new thread page.
                let creates = mine
                    && self
                        .conversation
                        .as_ref()
                        .is_some_and(|c| c.chat_id().is_none());
                if creates && let Some(staged) = self.new_thread.take_staged() {
                    effects.push(Effect::LinkChatIssue {
                        chat_id: sent.chat.id,
                        reference: staged.reference,
                    });
                }
                if mine && let Some(content) = self.composer.take_composed(token) {
                    effects.push(Effect::SaveSentDraft {
                        turn_id: sent.turn.id,
                        content,
                    });
                }
                if mine {
                    effects.extend(self.composer.update(composer::Event::Sent {
                        token,
                        chat: sent.chat.clone(),
                    }));
                }
                if applies && let Some(conversation) = &mut self.conversation {
                    effects.extend(conversation.update(conversation::Event::Sent {
                        sent: Box::new(sent),
                    }));
                }
            }
            Err(failure) => {
                // A send that raced an archive: the archived bar says so, not an error.
                let raced = matches!(
                    failure.conflict.as_deref(),
                    Some(ot_client::Conflict::ChatArchived { chat_id })
                        if self.conversation_chat_id() == Some(*chat_id)
                );
                if raced {
                    effects.extend(self.conversation_intent(conversation::Event::ArchivedOnSend));
                }
                if mine {
                    effects.extend(
                        self.composer
                            .update(composer::Event::SendFailed { token, failure }),
                    );
                } else if (token == RETRY_TOKEN || token == APP_MESSAGE_TOKEN)
                    && !raced
                    && let Some(conversation) = &mut self.conversation
                {
                    effects.extend(conversation.update(conversation::Event::ActionFailed {
                        message: Some(failure.message),
                    }));
                }
            }
        }
        effects
    }

    /// Show the conversation for `chat_id` (`None`: a new chat) on the Chats tab, unless it is
    /// the one showing. A conversation a plan's dock set aside stays set aside no more.
    fn show_conversation(&mut self, chat_id: Option<ChatId>) -> Vec<Effect> {
        self.parked_chat = ParkedChat::Nothing;
        self.switch_conversation(chat_id, None, None)
    }

    /// Switch the app's one conversation to `chat_id` (`None`: a new chat), unless it is the one
    /// showing, and hand it to the dock of `plan` (`None`: the Chats tab). `found` is the chat's row when the caller
    /// has it. The chat already showing just changes hands.
    fn switch_conversation(
        &mut self,
        chat_id: Option<ChatId>,
        plan: Option<PlanId>,
        found: Option<ot_client::domain::ChatListItem>,
    ) -> Vec<Effect> {
        // A new thread shows only in the slot asked for: a link's draft is a new thread of its own.
        let showing = self.conversation.as_ref().is_some_and(|c| {
            c.chat_id() == chat_id
                && (chat_id.is_some()
                    || (self.conversation_plan == plan && self.composer.shows_link_slot()))
        });
        self.conversation_plan = plan;
        if showing {
            self.composer.open_link_slot(None);
            return Vec::new();
        }
        self.remember();
        let known = chat_id
            .and_then(|id| self.chat_list.chat(id))
            .cloned()
            .or(found);
        self.conversation_epoch += 1;
        if chat_id.is_none() {
            self.new_thread.reset();
        }
        // A seed lasts for the thread it was opened with: any other new thread starts unseeded.
        self.composer.seed_repository(None);
        let mut conversation = ConversationScreen::new(chat_id, known.as_ref())
            .with_epoch(self.conversation_epoch)
            .with_drawer_context(self.config.clock.clone(), self.config.home.clone())
            .with_utc_offset(self.utc_offset_secs);
        if let Some(snapshot) =
            chat_id.and_then(|id| self.cache.conversations.iter().find(|s| s.chat.id == id))
        {
            conversation.restore(snapshot.clone());
        }
        conversation.set_online(self.online());
        conversation.set_visibility(self.composer.activity_visibility());
        conversation.set_announcement_level(self.composer.announcements());
        let _ = conversation.set_diff_options(self.composer.diff_options());
        let _ = conversation.set_files_show_ignored(self.composer.files_show_ignored());
        conversation.set_auto_open_changes(self.composer.auto_open_changes());
        if let Some(pane) = chat_id.and_then(|id| self.thread_panes.get(&id)) {
            conversation.restore_changes_pane(*pane);
        }
        let chat = known
            .map(|item| item.chat)
            .or_else(|| conversation.chat().cloned());
        let mut effects = self.composer.update(composer::Event::Opened {
            chat_id,
            chat,
            plan_id: plan,
        });
        effects.extend(conversation.update(conversation::Event::Opened));
        self.conversation = Some(conversation);
        effects.extend(self.composer.update(composer::Event::LoadSetup));
        effects
    }

    /// Delete a chat, from its row menu or `Intent::DeleteChat`: the row leaves the list at once,
    /// the dock forgets it, and when it is the thread on show, the panel switches to a new thread.
    /// The route is untouched, so Back never returns to the deleted thread: the conversation is
    /// not part of the history.
    fn delete_chat(&mut self, chat_id: ChatId) -> Vec<Effect> {
        let mut effects = self
            .chat_list
            .update(chat_list::Event::DeleteTapped { chat_id });
        if !effects.contains(&Effect::DeleteChat { chat_id }) {
            return effects;
        }
        if let Some(dock) = &mut self.dock {
            dock.forget(chat_id);
        }
        self.forget_thread_in_tabs(chat_id);
        if self.selected_chat() == Some(chat_id) {
            self.parked_chat = ParkedChat::Nothing;
            let plan = self.conversation_plan;
            effects.extend(self.switch_conversation(None, plan, None));
            self.cache.conversations.retain(|s| s.chat.id != chat_id);
            self.composer_focus += 1;
            self.composer_focus_epoch = self.conversation_epoch;
        }
        effects
    }

    fn open_chat(&mut self, chat_id: Option<String>, push: bool) -> Vec<Effect> {
        let chat_id = match chat_id.map(|id| id.parse::<ChatId>()).transpose() {
            Ok(chat_id) => chat_id,
            Err(_) => return Vec::new(),
        };
        let mut effects = self.show_conversation(chat_id);
        match self.tab.stack.last() {
            Some(Route::Chat) => {}
            Some(Route::Chats) if push => self.tab.stack.push(Route::Chat),
            // A row of the Project page's Threads tab: back returns to the page, on that tab.
            Some(Route::Project(_)) if push && chat_id.is_some() => {
                self.tab.stack.push(Route::Chat)
            }
            Some(Route::Chats) => {}
            _ => {
                self.tab.stack = if push {
                    vec![Route::Chats, Route::Chat]
                } else {
                    vec![Route::Chats]
                };
                effects.extend(self.chat_list.update(chat_list::Event::Opened));
            }
        }
        effects
    }

    /// `Intent::SetTaskStatus`: only for the task on screen, only to a status its menu offers, and
    /// not while offline.
    fn set_task_status(&mut self, task_id: &str, status: &str) -> Vec<Effect> {
        let Some(&Route::Task {
            plan_id,
            task_id: shown,
        }) = self.tab.stack.last()
        else {
            return Vec::new();
        };
        let (Ok(task_id), Ok(status)) = (task_id.parse::<TaskId>(), status.parse::<WorkStatus>())
        else {
            return Vec::new();
        };
        let current = self
            .detail
            .as_ref()
            .filter(|d| d.plan_id() == plan_id)
            .and_then(|d| d.tasks().iter().find(|t| t.id == task_id))
            .map(|t| t.status);
        let allowed = current.is_some_and(|c| task::status_choices(c).contains(&status));
        if task_id != shown || !allowed || !self.online() {
            return Vec::new();
        }
        vec![Effect::SetTaskStatus {
            plan_id,
            task_id,
            status,
        }]
    }

    fn status_changed(&mut self, change: &TaskStatusChanged) -> Vec<Effect> {
        self.cursor = Some(
            self.cursor
                .map_or(change.event_id, |c| c.max(change.event_id)),
        );
        self.plans.update(plans::Event::TaskStatus {
            plan_id: change.plan_id,
            task_id: change.task_id,
            status: change.status,
        });
        // The Loops view's running loops and chain entries show their task position. No other
        // screen does, and opening Loops reads it again.
        let queue_effects = if matches!(
            self.tab.stack.last(),
            Some(Route::Loops | Route::LoopDetail(_))
        ) {
            self.loops.update(loops::Event::RunMoved)
        } else {
            Vec::new()
        };
        // The sidebar's live plans follow every task, whichever screen is open.
        let mut effects = self.live_plans.update(sidebar::Event::TaskStatus {
            plan_id: change.plan_id,
            task_id: change.task_id,
            status: change.status,
        });
        effects.extend(queue_effects);
        // The repository page's Plans tab shows each plan's progress.
        effects.extend(self.repository_on_stack(repositories::Event::PlanChanged {
            plan_id: change.plan_id,
        }));
        if let Some(detail) = &mut self.detail {
            detail.update(detail::Event::TaskStatus {
                plan_id: change.plan_id,
                task_id: change.task_id,
                status: change.status,
            });
        }
        if let Some(run) = &mut self.run {
            run.update(run_screen::Event::TaskStatusChanged {
                plan_id: change.plan_id,
                task_id: change.task_id,
                status: change.status,
            });
        }
        if self.task_panel.task() == Some((change.plan_id, change.task_id)) {
            // The task on screen moved: its output and messages may have too.
            effects.extend(self.task_panel.refresh());
        }
        effects.push(Effect::Persist);
        effects
    }

    /// Which agents are off arrived: every screen that picks one leaves those out.
    fn retention_event(&mut self, event: crate::storage::RetentionEvent) -> Vec<Effect> {
        self.settings
            .update(settings::Event::Storage(crate::storage::Event::Retention(
                event,
            )))
    }

    fn agents_off_loaded(&mut self, off: AgentsOff) -> Vec<Effect> {
        self.loops.set_agents_off(&off);
        if let Some(detail) = &mut self.detail {
            detail.set_agents_off(&off);
        }
        if let Some(editor) = &mut self.automation_editor {
            editor.set_agents_off(&off);
        }
        self.agents_off = off.clone();
        self.composer.update(composer::Event::AgentsOffLoaded(off))
    }

    /// The agent CLIs arrived (or could not): every screen that picks a driver or lists them.
    fn agents_event(&mut self, event: agents::Event) -> Vec<Effect> {
        match event {
            agents::Event::Loaded {
                agents,
                capabilities,
                path,
            } => {
                self.agent_setup = Some((agents.clone(), capabilities.clone()));
                self.loops.set_agent_setup(&agents, &capabilities);
                let mut effects = self
                    .composer
                    .update(composer::Event::AgentsLoaded(agents.clone()));
                effects.extend(
                    self.settings
                        .update(settings::Event::AgentsLoaded(agents.clone())),
                );
                self.share_usage_consent();
                effects.extend(
                    self.settings
                        .update(settings::Event::CapabilitiesLoaded(capabilities.clone())),
                );
                if let Some(path) = path {
                    effects.extend(self.settings.update(settings::Event::PathLoaded(path)));
                }
                if let Some(detail) = &mut self.detail {
                    effects.extend(detail.update(detail::Event::AgentsLoaded {
                        agents,
                        capabilities,
                    }));
                }
                effects
            }
            agents::Event::Failed { message } => self
                .settings
                .update(settings::Event::AgentsFailed { message }),
        }
    }

    /// The catalog changed (loaded, or a write's answer put in it): tell the screens that read
    /// it, and fetch the avatars that are not cached.
    fn catalog_changed(&mut self) -> Vec<Effect> {
        if let Some(detail) = &mut self.detail {
            detail.set_catalog(&self.catalog);
        }
        if let Some(editor) = &mut self.editor
            && let Some(id) = editor.project_id()
            && let Some(summary) = self.catalog.project(id)
        {
            editor.project_loaded(&summary.project);
        }
        if let Some(editor) = &mut self.automation_editor {
            editor.set_catalog(&self.catalog);
        }
        self.loops.set_catalog(&self.catalog);
        self.chat_list.set_catalog(&self.catalog);
        let mut effects = vec![Effect::Persist];
        effects.extend(self.settings.set_catalog(&self.catalog));
        effects.extend(self.issues.set_catalog(&self.catalog));
        effects.extend(self.avatar_requests());
        effects
    }

    /// One `LoadAvatar` for each project avatar (id, version) that is neither cached nor already
    /// asked for.
    fn avatar_requests(&mut self) -> Vec<Effect> {
        // A repository's icon has its old version again when an upload over it is removed, and the
        // cache dropped that image meanwhile: only a project's current version counts as held.
        let catalog = &self.catalog;
        let current = |(id, version): &AvatarKey| {
            catalog
                .project(*id)
                .is_none_or(|p| p.project.avatar_version == Some(*version))
        };
        self.avatars.retain(current);
        self.avatars_asked.retain(current);
        if !self.online() {
            return Vec::new();
        }
        let mut effects = Vec::new();
        for summary in self.catalog.all_projects() {
            let project = &summary.project;
            if let Some(version) = project.avatar_version {
                let key = (project.id, version);
                if !self.avatars.contains(&key) && self.avatars_asked.insert(key) {
                    effects.push(Effect::LoadAvatar {
                        project_id: project.id,
                        version,
                    });
                }
            }
        }
        effects
    }

    fn load_catalog(&self) -> Vec<Effect> {
        if self.online() {
            vec![Effect::LoadCatalog]
        } else {
            Vec::new()
        }
    }

    fn entity_changed(&mut self, event: &EntityChanged) -> Vec<Effect> {
        self.cursor = Some(
            self.cursor
                .map_or(event.event_id, |c| c.max(event.event_id)),
        );
        // Settings are not in the catalog; the screens that show them refetch on their own.
        if let Change::WorktreeSettingsChanged(scope) = event.change {
            let mut effects = self.settings.update(settings::Event::Worktrees(
                worktree_settings::Event::Changed(scope),
            ));
            // A repository's loop commands and their approvals change with it.
            if let ot_client::domain::SettingsScope::Repository(id) = scope {
                effects.extend(self.loop_validation_changed(id));
                effects.extend(self.repository_browser_changed(id));
            }
            effects.push(Effect::Persist);
            return effects;
        }
        // Nor are MCP servers: Settings and a repository's screen read them with `mcp.list`.
        if event.change == Change::McpServersChanged {
            let mut effects = self
                .settings
                .update(settings::Event::Mcp(mcp_settings::Event::Changed));
            effects.push(Effect::Persist);
            return effects;
        }
        // Nor are agents' reports: the threads and Settings read them with `agentFeedback.list`.
        if event.change == Change::AgentFeedbackChanged {
            let mut effects = self.settings.reload_agent_feedback();
            effects.push(Effect::Persist);
            return effects;
        }
        // Nor is skill visibility: Settings reads it with `skills.list`.
        if event.change == Change::SkillsChanged {
            let mut effects = self
                .settings
                .update(settings::Event::Mcp(mcp_settings::Event::SkillsChanged));
            effects.extend(self.skill_library_event(skill_library::Event::CatalogChanged));
            effects.push(Effect::Persist);
            return effects;
        }
        // Nor are project actions: the lists in use read their repository's again.
        if let Change::ProjectActionsChanged(id) = event.change {
            let mut effects = self.actions.changed(id);
            effects.push(Effect::Persist);
            return effects;
        }
        // Nor is a plan's runs changing outside their lifecycle (a pull request merged).
        if let Change::PlanRunsChanged(_) = event.change {
            // A run that went stale or ended moves a plan in or out of the sidebar's live list.
            let mut effects = self.live_plans.update(sidebar::Event::Refresh);
            // A run settling emits no loop event: the running loops' progress comes from here.
            effects.extend(self.loops.update(loops::Event::RunMoved));
            effects.push(Effect::Persist);
            return effects;
        }
        // Nor is a task's review: the Changes tab reads it again when that task is on screen. It
        // may also have moved the task in or out of review, which every list of tasks shows.
        if let Change::TaskReviewChanged(id) = event.change {
            let mut effects = self.task_panel.review_changed(id);
            effects.push(Effect::ReloadPlans);
            effects.extend(self.live_plans.update(sidebar::Event::Refresh));
            let mut plan = None;
            if let Some(detail) = self
                .detail
                .as_mut()
                .filter(|d| d.tasks().iter().any(|t| t.id == id))
            {
                plan = Some(detail.plan_id());
                effects.extend(detail.update(detail::Event::Refresh));
            }
            if let Some(run) = self
                .run
                .as_mut()
                .filter(|r| Some(r.plan_id()) == plan || r.has_task(id))
            {
                effects.extend(run.update(run_screen::Event::Refresh));
            }
            effects.push(Effect::Persist);
            return effects;
        }
        // Nor is project context: an open project page lists its own again.
        if let Change::ProjectContextChanged(id) = event.change {
            let mut effects = self.project_context_event(id, project_context::Event::Load);
            effects.extend(self.plan_context_of_project(id));
            effects.push(Effect::Persist);
            return effects;
        }
        // Nor is a plan the daemon reopened (a task's review sent): every list of plans shows its
        // status, and so does its open detail and run.
        if let Change::PlanStatusChanged(id) = event.change {
            let mut effects = vec![Effect::ReloadPlans];
            effects.extend(self.live_plans.update(sidebar::Event::Refresh));
            effects
                .extend(self.repository_on_stack(repositories::Event::PlanChanged { plan_id: id }));
            if let Some(detail) = self.detail.as_mut().filter(|d| d.plan_id() == id) {
                effects.extend(detail.update(detail::Event::Refresh));
            }
            if let Some(run) = self.run.as_mut().filter(|r| r.plan_id() == id) {
                effects.extend(run.update(run_screen::Event::Refresh));
            }
            effects.push(Effect::Persist);
            return effects;
        }
        if let Change::PlanContextChanged(id) = event.change {
            let mut effects = Vec::new();
            if self.detail.as_ref().is_some_and(|d| d.plan_id() == id) {
                effects = self.plan_context_event(plan_context::Event::Load);
            }
            effects.push(Effect::Persist);
            return effects;
        }
        // Nor are loops and chains: the Loops view reads them all, so a loop another client (or
        // a delegating agent) started or changed shows here.
        if matches!(
            event.change,
            Change::ChainChanged(_) | Change::LoopChanged(_)
        ) {
            let mut effects = self.loops.update(loops::Event::Refresh);
            // Every plans list shows its rows' queue place (slot line or chain), which this moves.
            effects.push(Effect::ReloadPlans);
            // A loop starting or ending moves its plan in or out of the sidebar's live list.
            if let Change::LoopChanged(_) = event.change {
                effects.extend(self.live_plans.update(sidebar::Event::Refresh));
            }
            effects.push(Effect::Persist);
            return effects;
        }
        let mut effects = vec![Effect::LoadCatalog, Effect::Persist];
        if matches!(
            event.change,
            Change::RepositoryChanged(_) | Change::RepositoryDeleted(_)
        ) {
            // A checkout may have been added or removed.
            effects.extend(self.actions.checkouts_changed());
        }
        let (project_id, repository_id) = match event.change {
            Change::ProjectChanged(id) | Change::ProjectDeleted(id) => {
                // A project's plans (and their badges) may have moved.
                effects.push(Effect::ReloadPlans);
                (Some(id), None)
            }
            Change::ProjectAvatarChanged(id) => (Some(id), None),
            Change::RepositoryChanged(id) | Change::RepositoryDeleted(id) => (None, Some(id)),
            // Handled above: they are not in the catalog.
            Change::WorktreeSettingsChanged(_)
            | Change::McpServersChanged
            | Change::SkillsChanged
            | Change::ProjectActionsChanged(_)
            | Change::PlanRunsChanged(_)
            | Change::ProjectContextChanged(_)
            | Change::PlanContextChanged(_)
            | Change::PlanStatusChanged(_)
            | Change::LoopChanged(_)
            | Change::ChainChanged(_)
            | Change::TaskReviewChanged(_)
            | Change::AgentFeedbackChanged => (None, None),
            // The catalog load above re-reads the name.
            Change::EnvironmentChanged => (None, None),
            Change::AutomationChanged(id)
            | Change::AutomationDeleted(id)
            | Change::AutomationRunChanged(id) => {
                // The open automation's detail follows its own changes and its runs'. (The list has
                // its own stream.)
                if let Some(screen) = self.automation.as_mut().filter(|s| {
                    s.automation_id() == id
                        && in_stack(&self.tab.stack, |r| *r == Route::Automation(id))
                }) {
                    effects.extend(screen.update(automation_detail::Event::Refresh));
                }
                if self
                    .automation_run
                    .as_ref()
                    .is_some_and(|run| run.automation_id() == id)
                {
                    effects.extend(self.refresh_automation_run());
                }
                effects.extend(self.refresh_run_lists());
                (None, None)
            }
        };
        if let Some(id) = project_id
            && let Some(screen) = self.project.as_mut().filter(|p| {
                p.project_id() == id && in_stack(&self.tab.stack, |r| *r == Route::Project(id))
            })
        {
            let exists = self.catalog.project(id).is_some();
            effects.extend(screen.update(projects::Event::Refresh, exists));
        }
        if let Some(id) = repository_id
            && let Some(screen) = self.repository.as_mut().filter(|r| {
                r.repository_id() == id
                    && in_stack(&self.tab.stack, |r| *r == Route::Repository(id))
            })
        {
            let known = self.catalog.repository(id);
            effects.extend(screen.update(repositories::Event::Refresh, known));
        }
        // The open plan may have moved to another project, or lost its repository.
        let repository_text = repository_id.map(|id| id.to_string());
        if let Some(detail) = self.detail.as_mut().filter(|d| {
            in_stack(&self.tab.stack, |r| r.detail_plan() == Some(d.plan_id()))
                && d.plan().is_some_and(|plan| {
                    project_id.is_some_and(|id| plan.project_id == Some(id))
                        || repository_text
                            .as_ref()
                            .is_some_and(|text| plan.repository_id.as_ref() == Some(text))
                })
        }) {
            effects.extend(detail.update(detail::Event::Refresh));
        }
        effects
    }

    fn repository_written(
        &mut self,
        id: RepositoryId,
        outcome: Result<Option<Repository>, ClientFailure>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        let event = match outcome {
            Ok(Some(repository)) => {
                self.catalog.put_repository(repository);
                effects.extend(self.catalog_changed());
                repositories::Event::Written
            }
            Ok(None) => {
                self.catalog.remove_repository(id);
                effects.extend(self.catalog_changed());
                if self.tab.stack.last() == Some(&Route::Repository(id)) {
                    self.tab.stack.pop();
                    effects.extend(self.enter());
                }
                self.repository = None;
                return effects;
            }
            Err(failure) => repositories::Event::WriteFailed { failure },
        };
        if let Some(screen) = self.repository.as_mut().filter(|r| r.repository_id() == id) {
            let known = self.catalog.repository(id);
            effects.extend(screen.update(event, known));
        }
        effects
    }

    fn project_written(
        &mut self,
        id: ProjectId,
        outcome: Result<Option<ProjectSummary>, ClientFailure>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        let event = match outcome {
            Ok(Some(summary)) => {
                self.catalog.put_project(summary);
                effects.extend(self.catalog_changed());
                projects::Event::Written
            }
            Ok(None) => {
                self.catalog.remove_project(id);
                effects.extend(self.catalog_changed());
                // Its plans stay, unlinked from it.
                effects.push(Effect::ReloadPlans);
                if self.tab.stack.last() == Some(&Route::Project(id)) {
                    self.tab.stack.pop();
                    effects.extend(self.enter());
                }
                self.project = None;
                return effects;
            }
            // A write no project page is waiting for: a pin from a picker or the list, or a
            // repository added from the Repositories list.
            Err(failure)
                if !self
                    .project
                    .as_ref()
                    .is_some_and(|p| p.project_id() == id && p.is_writing()) =>
            {
                return Toast::action_failed("Could not change the project", &failure);
            }
            Err(failure) => projects::Event::WriteFailed { failure },
        };
        if let Some(screen) = self.project.as_mut().filter(|p| p.project_id() == id) {
            let exists = self.catalog.project(id).is_some();
            effects.extend(screen.update(event, exists));
        }
        effects
    }

    fn editor_event(&mut self, event: project_editor::Event) -> Vec<Effect> {
        let saved = match &event {
            project_editor::Event::Saved {
                summary,
                avatar_failure,
            } => Some(((**summary).clone(), avatar_failure.is_none())),
            _ => None,
        };
        let created = self
            .editor
            .as_ref()
            .is_some_and(|e| e.project_id().is_none());
        let mut effects = self
            .editor
            .as_mut()
            .map_or_else(Vec::new, |e| e.update(event));
        if let Some((summary, clean)) = saved {
            let id = summary.project.id;
            self.catalog.put_project(summary);
            effects.extend(self.catalog_changed());
            if clean && self.tab.stack.last() == Some(&Route::ProjectEditor) {
                if created {
                    // A new project opens on its own detail, with Back to the list.
                    if let Some(top) = self.tab.stack.last_mut() {
                        *top = Route::Project(id);
                    }
                } else {
                    self.tab.stack.pop();
                }
                effects.extend(self.enter());
            }
        }
        effects
    }

    /// An intent for the project editor, when it is on top.
    fn editor_intent(&mut self, event: project_editor::Event) -> Vec<Effect> {
        match (self.tab.stack.last(), self.editor.as_mut()) {
            (Some(Route::ProjectEditor), Some(editor)) => editor.update(event),
            _ => Vec::new(),
        }
    }

    /// The skills screen of repository `id`, made when another repository's (or none) is held.
    fn skills_screen(&mut self, id: RepositoryId) -> &mut RepositorySkillsScreen {
        if self
            .repo_skills
            .as_ref()
            .map(RepositorySkillsScreen::repository_id)
            != Some(id)
        {
            self.repo_skills = Some(RepositorySkillsScreen::new(id));
        }
        self.repo_skills
            .get_or_insert_with(|| RepositorySkillsScreen::new(id))
    }

    /// A repository's page opened or refreshed: read its skills (and the visibility Settings
    /// keeps, which `mcp_opened_for_repository` asks for).
    fn skills_opened(&mut self, id: RepositoryId) -> Vec<Effect> {
        let online = self.online();
        let screen = self.skills_screen(id);
        screen.close_detail();
        screen.load(online)
    }

    /// An intent for the Skills tab or a skill's screen.
    fn skills_intent(&mut self, input: RepositorySkillsInput) -> Vec<Effect> {
        let (id, on_skill) = match self.tab.stack.last() {
            Some(Route::Repository(id)) => (*id, false),
            Some(Route::Skill { repository_id, .. }) => (*repository_id, true),
            _ => return Vec::new(),
        };
        let online = self.online();
        match input {
            RepositorySkillsInput::SetFilter { text } => {
                self.skills_screen(id).set_filter(text);
                Vec::new()
            }
            RepositorySkillsInput::SetHiddenOnly { hidden_only } => {
                self.skills_screen(id).set_hidden_only(hidden_only);
                Vec::new()
            }
            RepositorySkillsInput::Rescan => {
                let screen = self.skills_screen(id);
                if on_skill {
                    let path = screen.detail_path().map(str::to_owned);
                    let mut effects = screen.load(online);
                    if let Some(path) = path {
                        effects.extend(screen.open_detail(&path, online));
                    }
                    effects
                } else {
                    screen.load(online)
                }
            }
            RepositorySkillsInput::Open { path } => {
                if on_skill {
                    return Vec::new();
                }
                let known = self.skills_screen(id).order().contains(&path);
                if !known {
                    return Vec::new();
                }
                self.tab.stack.push(Route::Skill {
                    repository_id: id,
                    path,
                });
                self.enter()
            }
            RepositorySkillsInput::Step { direction } => {
                if !on_skill {
                    return Vec::new();
                }
                let screen = self.skills_screen(id);
                let order = screen.order();
                let Some(at) = screen
                    .detail_path()
                    .and_then(|path| order.iter().position(|p| p == path))
                else {
                    return Vec::new();
                };
                let Some(stepper) = StepperView::around(&order, at, "K", "J") else {
                    return Vec::new();
                };
                let Some(next) = (match direction {
                    StepDirection::Previous => stepper.prev_id,
                    StepDirection::Next => stepper.next_id,
                }) else {
                    return Vec::new();
                };
                if let Some(top) = self.tab.stack.last_mut() {
                    *top = Route::Skill {
                        repository_id: id,
                        path: next,
                    };
                }
                self.enter()
            }
            RepositorySkillsInput::SelectFile { path } => {
                if !on_skill {
                    return Vec::new();
                }
                self.skills_screen(id).select_file(path, online)
            }
            RepositorySkillsInput::SetRendered { rendered } => {
                self.skills_screen(id).set_rendered(rendered);
                Vec::new()
            }
            RepositorySkillsInput::CopyPath => self
                .skills_screen(id)
                .selected_path()
                .filter(|_| on_skill)
                .map_or_else(Vec::new, |text| {
                    crate::app::toasts::copy_text_effects(text, "path")
                }),
            RepositorySkillsInput::RevealInFinder => self
                .skills_screen(id)
                .selected_path()
                .filter(|_| on_skill)
                .map_or_else(Vec::new, |path| vec![Effect::RevealPath { path }]),
            RepositorySkillsInput::OpenInEditor => self
                .skills_screen(id)
                .selected_path()
                .filter(|_| on_skill)
                .map_or_else(Vec::new, |path| vec![Effect::OpenInEditor { path }]),
            RepositorySkillsInput::BackToList | RepositorySkillsInput::BackToRepository => {
                if !on_skill {
                    return Vec::new();
                }
                let tab = if input == RepositorySkillsInput::BackToList {
                    repositories::RepositoryTab::Skills
                } else {
                    repositories::RepositoryTab::AgentSetup
                };
                self.tab.stack.pop();
                let mut effects = self.enter();
                if let Some(screen) = self.repository.as_mut().filter(|r| r.repository_id() == id) {
                    effects.extend(screen.set_tab(tab));
                }
                effects
            }
        }
    }

    /// An intent for a repository's detail, when it is on top.
    fn repository_intent(&mut self, event: repositories::Event) -> Vec<Effect> {
        match (self.tab.stack.last(), self.repository.as_mut()) {
            (Some(Route::Repository(id)), Some(screen)) if screen.repository_id() == *id => {
                let known = self.catalog.repository(*id);
                screen.update(event, known)
            }
            _ => Vec::new(),
        }
    }

    /// A choice on the repositories list; "Add to a project" is a write.
    fn repositories_intent(&mut self, input: RepositoriesInput) -> Vec<Effect> {
        if let RepositoriesInput::AddToProject {
            repository_id,
            project_id,
        } = &input
        {
            let (Ok(repository_id), Ok(project_id)) = (repository_id.parse(), project_id.parse())
            else {
                return Vec::new();
            };
            if !self.online()
                || self.catalog.repository(repository_id).is_none()
                || self.catalog.project(project_id).is_none()
            {
                return Vec::new();
            }
            return vec![Effect::WriteProject {
                project_id,
                write: projects::ProjectWrite::Link(repository_id),
            }];
        }
        self.repositories.update(input)
    }

    /// Replace the repository page on top with the previous or next repository in the list's
    /// order.
    fn step_repository(&mut self, direction: StepDirection) -> Vec<Effect> {
        let Some(Route::Repository(id)) = self.tab.stack.last().cloned() else {
            return Vec::new();
        };
        let ids = repositories::ordered_ids(&self.catalog, self.repositories.list());
        let text = id.to_string();
        let Some(at) = ids.iter().position(|i| *i == text) else {
            return Vec::new();
        };
        let Some(stepper) = StepperView::around(&ids, at, "K", "J") else {
            return Vec::new();
        };
        let target = match direction {
            StepDirection::Previous => stepper.prev_id,
            StepDirection::Next => stepper.next_id,
        };
        let Some(next) = target.and_then(|t| t.parse().ok()) else {
            return Vec::new();
        };
        if let Some(top) = self.tab.stack.last_mut() {
            *top = Route::Repository(next);
        }
        // The next repository opens on the same tab, its own list read afresh.
        let tab = self.repository.as_ref().map(RepositoryDetailScreen::tab);
        let mut effects = self.enter();
        if let (Some(tab), Some(screen)) = (tab, self.repository.as_mut()) {
            effects.extend(screen.set_tab(tab));
        }
        effects
    }

    /// The Loops view's input; the ones that open, leave and step the detail route move the stack.
    fn loops_intent(&mut self, input: LoopsInput) -> Vec<Effect> {
        match input {
            LoopsInput::SelectStack { stack_id } => {
                let Some(key) =
                    StackKey::parse(&stack_id).filter(|key| self.loops.stack_exists(*key))
                else {
                    return Vec::new();
                };
                let route = Route::LoopDetail(key);
                if self.tab.stack.last() == Some(&route) {
                    return Vec::new();
                }
                self.tab.stack.push(route);
                self.enter()
            }
            LoopsInput::CloseStack => {
                if !matches!(self.tab.stack.last(), Some(Route::LoopDetail(_))) {
                    return Vec::new();
                }
                self.tab.stack.pop();
                if self.tab.stack.is_empty() {
                    self.tab.stack.push(Route::Loops);
                }
                self.enter()
            }
            LoopsInput::StepStack { delta } => {
                let Some(Route::LoopDetail(key)) = self.tab.stack.last_mut() else {
                    return Vec::new();
                };
                let Some(next) = self.loops.step_stack(*key, delta) else {
                    return Vec::new();
                };
                *key = next;
                self.enter()
            }
            input => self.loops.update(loops::Event::Input(input)),
        }
    }

    /// Leave the detail of every stack the daemon no longer has (deleted here or by another
    /// client): the routes that are gone, and what the screen beneath needs.
    fn leave_gone_stacks(&mut self) -> (Vec<Route>, Vec<Effect>) {
        if self.loops.overview().is_none() {
            return (Vec::new(), Vec::new());
        }
        let top = self.tab.stack.last().cloned();
        let gone: Vec<Route> = self
            .tab
            .stack
            .iter()
            .filter(
                |route| matches!(route, Route::LoopDetail(key) if !self.loops.stack_exists(*key)),
            )
            .cloned()
            .collect();
        if gone.is_empty() {
            return (gone, Vec::new());
        }
        self.tab.stack.retain(|route| !gone.contains(route));
        if self.tab.stack.is_empty() {
            self.tab.stack.push(Route::Loops);
        }
        let effects = if self.tab.stack.last() == top.as_ref() {
            Vec::new()
        } else {
            self.enter()
        };
        (gone, effects)
    }

    /// Replace the project page on top with the previous or next project in the list's order.
    fn step_project(&mut self, direction: StepDirection) -> Vec<Effect> {
        let Some(Route::Project(id)) = self.tab.stack.last().cloned() else {
            return Vec::new();
        };
        let ids = projects::ordered_ids(&self.catalog, &self.projects_list);
        let text = id.to_string();
        let Some(at) = ids.iter().position(|i| *i == text) else {
            return Vec::new();
        };
        let Some(stepper) = StepperView::around(&ids, at, "K", "J") else {
            return Vec::new();
        };
        let target = match direction {
            StepDirection::Previous => stepper.prev_id,
            StepDirection::Next => stepper.next_id,
        };
        let Some(next) = target.and_then(|t| t.parse().ok()) else {
            return Vec::new();
        };
        if let Some(top) = self.tab.stack.last_mut() {
            *top = Route::Project(next);
        }
        self.enter()
    }

    /// Pin the project, or unpin it. Nothing offline, or for an archived one, which no list or
    /// picker shows.
    fn toggle_project_pin(&self, id: ProjectId) -> Vec<Effect> {
        match self.catalog.project(id) {
            Some(summary) if self.online() && summary.project.archived_at.is_none() => {
                vec![Effect::WriteProject {
                    project_id: id,
                    write: projects::ProjectWrite::SetPinned(summary.project.pinned_at.is_none()),
                }]
            }
            _ => Vec::new(),
        }
    }

    /// How many enabled automations run in a repository that follows the project; `None` until the
    /// automations have loaded.
    fn enabled_automations_of(&self, id: ProjectId) -> Option<u32> {
        self.automations.enabled_where(|repository| {
            self.catalog
                .project_followed_by(repository)
                .is_some_and(|p| p.id == id)
        })
    }

    /// An intent for a project's detail, when it is on top.
    fn project_intent(&mut self, event: projects::Event) -> Vec<Effect> {
        match (self.tab.stack.last(), self.project.as_mut()) {
            (Some(Route::Project(id)), Some(screen)) if screen.project_id() == *id => {
                let exists = self.catalog.project(*id).is_some();
                screen.update(event, exists)
            }
            _ => Vec::new(),
        }
    }

    /// An intent for the plan's detail (its project picker), when it is on top.
    /// The run screen, while it is the screen on top.
    fn run_on_top(&self) -> Option<&RunScreen> {
        match self.tab.stack.last() {
            Some(Route::Run { plan_id, .. }) => {
                self.run.as_ref().filter(|r| r.plan_id() == *plan_id)
            }
            _ => None,
        }
    }

    fn run_event(&mut self, event: run_screen::Event) -> Vec<Effect> {
        match (self.tab.stack.last(), self.run.as_mut()) {
            (Some(Route::Run { plan_id, .. }), Some(screen)) if screen.plan_id() == *plan_id => {
                screen.update(event)
            }
            _ => Vec::new(),
        }
    }

    /// The width class the inspector's open state belongs to: a folded inspector is a sheet, as
    /// on a narrow window, so it keeps the narrow state (closed until asked for).
    fn inspector_width(&self) -> WidthClass {
        if self.inspector_folded {
            WidthClass::Narrow
        } else {
            self.width
        }
    }

    fn detail_intent(&mut self, event: detail::Event) -> Vec<Effect> {
        match (self.tab.stack.last(), self.detail.as_mut()) {
            (Some(Route::Detail(id)), Some(screen)) if screen.plan_id() == *id => {
                screen.update(event)
            }
            _ => Vec::new(),
        }
    }

    fn run_started(&mut self, plan_id: PlanId, run: PlanRun) -> Vec<Effect> {
        let from_detail =
            matches!(self.tab.stack.last(), Some(Route::Detail(id)) if *id == plan_id);
        let mut effects = self.for_plan(
            plan_id,
            |d| d.update(detail::Event::RunStarted { run: run.clone() }),
            |r| r.update(run_screen::Event::RunStarted { run: run.clone() }),
        );
        if from_detail {
            // Starting from the detail takes you to the live run.
            self.tab.stack.push(Route::Run {
                plan_id,
                run_id: Some(run.id),
            });
            effects.extend(self.enter());
            if let Some(screen) = self.run.as_mut() {
                effects.extend(screen.update(run_screen::Event::RunStarted { run }));
            }
        }
        effects
    }

    fn intent(&mut self, intent: Intent) -> Vec<Effect> {
        // A credential that is a 1Password reference is checked before it is saved.
        let intent = match self.settings.hold_for_check(intent) {
            Ok(intent) => intent,
            Err(effects) => return effects,
        };
        match intent {
            Intent::OpenTab { tab } => {
                self.tab.stack = vec![tab.root()];
                self.enter()
            }
            Intent::ToastAction {
                toast_id,
                action_id,
            } => self.toast_action(toast_id, action_id),
            Intent::DismissToast { toast_id } => {
                self.dismiss_toast(toast_id);
                Vec::new()
            }
            Intent::SetToastHovered { toast_id, hovered } => {
                self.hover_toast(toast_id, hovered);
                Vec::new()
            }
            Intent::CopyText { text, label } => copy_text_effects(text, &label),
            Intent::SaveTextFile { name, text } => vec![Effect::SaveTextFile { name, text }],
            Intent::CopyImage { png } => vec![Effect::CopyImage { png }],
            Intent::ImageCopied { error } => vec![Effect::Toast(image_copied_toast(error))],
            Intent::ToggleThemePicker => {
                self.theme_picker = !self.theme_picker && self.config.appearance_commands;
                // One thing over the screen at a time: both take the keyboard.
                if self.theme_picker {
                    self.commander_event(commander::Event::Closed)
                } else {
                    Vec::new()
                }
            }
            Intent::CloseThemePicker => {
                self.theme_picker = false;
                Vec::new()
            }
            Intent::CycleAppearance => vec![Effect::CycleAppearance],
            Intent::AppearanceCycled { scheme } => vec![Effect::Toast(
                crate::Toast::info(format!("Appearance: {}", scheme.label()))
                    .with_key("appearance"),
            )],
            Intent::ToggleBroadcastMode => vec![Effect::ToggleBroadcastMode],
            Intent::BroadcastModeChanged { on } => vec![Effect::Toast(
                crate::Toast::info(format!(
                    "Broadcast mode is {}",
                    if on { "on" } else { "off" }
                ))
                .with_key("broadcast-mode"),
            )],
            Intent::ShowSampleToasts => sample_toasts(),
            Intent::LinkNotOpened { reason } => vec![Effect::Toast(
                crate::Toast::error("Link not opened", reason).with_key("link-not-opened"),
            )],
            Intent::OpenIssues { repository_id } => self.open_issues(repository_id.as_deref()),
            Intent::Feedback {
                input: crate::feedback::FeedbackInput::Investigate,
            } => {
                let driver = self.composer.default_driver();
                self.feedback.investigate(Some(driver))
            }
            Intent::Feedback { input } => self.feedback.input(input),
            Intent::Welcome { input } => self.welcome_input(input),
            Intent::Issues { input } => self.issues_intent(input),
            Intent::PullRequests { input } => self
                .pull_requests
                .update(pull_requests_page::Event::Input(input)),
            Intent::LinkPastedIssue { url } => {
                self.conversation_intent(conversation::Event::LinkIssue { reference: url })
            }
            Intent::StartThreadFromIssue { key } => self.stage_thread_issue(&key),
            Intent::ClearThreadIssue => {
                self.new_thread.clear_staged();
                Vec::new()
            }
            Intent::UnlinkChatIssue { repository_id, key } => {
                match repository_id.parse::<RepositoryId>() {
                    Ok(repository_id) => {
                        self.conversation_intent(conversation::Event::UnlinkIssueTapped {
                            repository_id,
                            key,
                        })
                    }
                    Err(_) => Vec::new(),
                }
            }
            Intent::OpenLinkedIssue { repository_id, key } => {
                self.open_linked_issue(&repository_id, key)
            }
            Intent::OpenPullRequest {
                repository_id,
                number,
            } => self.open_pull_request(&repository_id, number),
            Intent::OpenPullRequestUrl { url } => self.open_pull_request_url(url),
            Intent::WorkOnPullRequest {
                repository_id,
                number,
            } => self.work_on_pull_request(&repository_id, number),
            Intent::WorkOnPullRequestUrl { url } => match self.pull_request_of_url(&url) {
                Some((repository_id, number)) => {
                    self.work_on_pull_request(&repository_id.to_string(), number)
                }
                None => self.intent(crate::Intent::OpenUrl { url }),
            },
            Intent::PullRequest { input } => {
                self.pull_request_event(pull_request_detail::Event::Input(input))
            }
            Intent::IssueSettings { input } => self.settings.update(settings::Event::Issues(
                crate::issue_settings::Event::Input(input),
            )),
            Intent::SessionImport { input } => self.settings.update(settings::Event::Import(
                crate::session_import::Event::Input(input),
            )),
            Intent::DevicesSettings { input } => self.settings.update(
                settings::Event::HostDevices(crate::devices_settings::Event::Input(input)),
            ),
            Intent::UsageConsent { input } => self.settings.update(settings::Event::UsageConsent(
                crate::usage_consent::Event::Input(input),
            )),
            Intent::UsageSources { input } => self.settings.update(settings::Event::UsageSources(
                crate::usage_sources::Event::Input(input),
            )),
            Intent::Secrets { input } => self.settings.update(settings::Event::Secrets(
                crate::secrets_settings::Event::Input(input),
            )),
            Intent::AgentSwitches { input } => self.settings.update(
                settings::Event::AgentSwitches(crate::agent_switch_settings::Event::Input(input)),
            ),
            Intent::ThreadSettings { input } => self.settings.update(settings::Event::Threads(
                crate::thread_settings::Event::Input(input),
            )),
            Intent::SettingInspector { input } => self.settings.update(settings::Event::Inspector(
                crate::setting_inspector::Event::Input(input),
            )),
            Intent::PermissionSettings { input } => self.settings.update(
                settings::Event::Permissions(crate::permission_settings::Event::Input(input)),
            ),
            Intent::OpenPlan { plan_id } => match plan_id.parse() {
                Ok(plan_id) => {
                    self.tab.stack.push(Route::Detail(plan_id));
                    let mut effects = self.enter();
                    effects.extend(self.remember_plan(plan_id, None));
                    effects
                }
                Err(_) => Vec::new(),
            },
            Intent::OpenTask { plan_id, task_id } => {
                let (Ok(plan_id), Ok(task_id)) = (plan_id.parse(), task_id.parse()) else {
                    return Vec::new();
                };
                let route = Route::Task { plan_id, task_id };
                let mut effects = match self.tab.stack.last() {
                    Some(Route::Task { plan_id: on, .. }) if *on == plan_id => {
                        // Stepping along the plan: no reload, the plan is already on hand.
                        if let Some(top) = self.tab.stack.last_mut() {
                            *top = route;
                        }
                        self.task_panel
                            .use_diff_options(self.composer.diff_options());
                        self.task_panel.open(plan_id, task_id)
                    }
                    _ => {
                        self.tab.stack.push(route);
                        self.enter()
                    }
                };
                effects.extend(self.remember_task(plan_id, task_id, None, None));
                effects
            }
            Intent::StepTask { direction } => {
                let Some(&Route::Task { plan_id, task_id }) = self.tab.stack.last() else {
                    return Vec::new();
                };
                let target = self
                    .detail
                    .as_ref()
                    .filter(|d| d.plan_id() == plan_id)
                    .and_then(|d| {
                        let tasks = d.tasks();
                        let index = tasks.iter().position(|t| t.id == task_id)?;
                        task::neighbour(tasks, index, direction).map(|t| t.id)
                    });
                match target {
                    Some(target) => self.intent(Intent::OpenTask {
                        plan_id: plan_id.to_string(),
                        task_id: target.to_string(),
                    }),
                    None => Vec::new(),
                }
            }
            Intent::OpenReference { id } => {
                let target = self.detail.as_ref().and_then(|d| d.reference_target(&id));
                match target {
                    Some((plan_id, None)) => self.intent(Intent::OpenPlan {
                        plan_id: plan_id.to_string(),
                    }),
                    Some((plan_id, Some(task_id))) => self.intent(Intent::OpenTask {
                        plan_id: plan_id.to_string(),
                        task_id: task_id.to_string(),
                    }),
                    None => Vec::new(),
                }
            }
            Intent::OpenRun { plan_id, run_id } => {
                let Ok(plan_id) = plan_id.parse() else {
                    return Vec::new();
                };
                let run_id = run_id.and_then(|id| id.parse().ok());
                self.tab.stack.push(Route::Run { plan_id, run_id });
                self.enter()
            }
            Intent::Projects { input } => {
                self.projects_list.update(input);
                Vec::new()
            }
            Intent::ProjectDetail { input } => match input {
                ProjectDetailInput::ToggleCompleted => {
                    self.project_intent(projects::Event::ToggleCompleted)
                }
                ProjectDetailInput::Step { direction } => self.step_project(direction),
                ProjectDetailInput::AskDelete => self.project_intent(projects::Event::AskDelete),
                ProjectDetailInput::CancelDelete => {
                    self.project_intent(projects::Event::CancelDelete)
                }
                ProjectDetailInput::TogglePin => {
                    let pinned = self
                        .project
                        .as_ref()
                        .and_then(|p| self.catalog.project(p.project_id()))
                        .is_some_and(|p| p.project.pinned_at.is_some());
                    self.project_intent(projects::Event::PinTapped(!pinned))
                }
                ProjectDetailInput::AskArchive => {
                    let automations = self
                        .project
                        .as_ref()
                        .and_then(|p| self.enabled_automations_of(p.project_id()));
                    self.project_intent(projects::Event::AskArchive { automations })
                }
                ProjectDetailInput::CancelArchive => {
                    self.project_intent(projects::Event::CancelArchive)
                }
                ProjectDetailInput::Archive => self.project_intent(projects::Event::ArchiveTapped),
                ProjectDetailInput::Unarchive => {
                    self.project_intent(projects::Event::UnarchiveTapped)
                }
                ProjectDetailInput::SetTab { tab } => {
                    self.project_intent(projects::Event::SetTab(tab))
                }
                ProjectDetailInput::ShowMoreThreads => match self.project.as_ref() {
                    Some(p) => {
                        let project_id = p.project_id();
                        self.project_intent(projects::Event::Threads {
                            project_id,
                            event: crate::scoped_chats::Event::LoadMore,
                        })
                    }
                    None => Vec::new(),
                },
            },
            Intent::ToggleProjectPin { project_id } => match project_id.parse() {
                Ok(id) => self.toggle_project_pin(id),
                Err(_) => Vec::new(),
            },
            Intent::OpenProject { project_id } => match project_id.parse() {
                Ok(id) => {
                    self.tab.stack.push(Route::Project(id));
                    self.enter()
                }
                Err(_) => Vec::new(),
            },
            Intent::OpenRepository { repository_id } => match repository_id.parse() {
                Ok(id) => {
                    self.tab.stack.push(Route::Repository(id));
                    self.enter()
                }
                Err(_) => Vec::new(),
            },
            Intent::OpenRepositoryAgentSetup { repository_id } => match repository_id.parse() {
                Ok(id) => {
                    self.tab.stack.push(Route::Repository(id));
                    let mut effects = self.enter();
                    if let Some(screen) =
                        self.repository.as_mut().filter(|r| r.repository_id() == id)
                    {
                        effects.extend(screen.set_tab(repositories::RepositoryTab::AgentSetup));
                    }
                    effects
                }
                Err(_) => Vec::new(),
            },
            Intent::OpenBrowserSites { repository_id } => repository_id
                .parse()
                .map_or_else(|_| Vec::new(), |id| self.open_browser_sites(id)),
            Intent::RepositoryBrowser {
                repository_id,
                input,
            } => repository_id.parse().map_or_else(
                |_| Vec::new(),
                |id| self.repository_browser_input(id, input),
            ),
            Intent::ChooseSettingsScope { key } => self.settings.choose_scope(&key),
            Intent::ChooseSettingsEnvironment { key } => self.settings.update(
                settings::Event::Environments(crate::settings_environments::Event::Chosen { key }),
            ),
            Intent::OpenProjectSettings { project_id } => match project_id.parse() {
                Ok(id) => {
                    self.settings
                        .show_scope(ot_client::domain::SettingsScope::Project(id));
                    self.open_settings_page(SettingsPage::Worktrees)
                }
                Err(_) => Vec::new(),
            },
            Intent::OpenProjectEditor { project_id, seed } => {
                let id = match project_id.map(|text| text.parse::<ProjectId>()) {
                    Some(Ok(id)) => Some(id),
                    Some(Err(_)) => return Vec::new(),
                    None => None,
                };
                let mut editor = match id {
                    Some(id) => {
                        ProjectEditorScreen::edit(id, self.catalog.project(id).map(|p| &p.project))
                    }
                    None => ProjectEditorScreen::create(seed),
                };
                editor.set_online(self.online());
                self.editor = Some(editor);
                self.tab.stack.push(Route::ProjectEditor);
                self.enter()
            }
            Intent::Back => {
                if self.tab.stack.len() > 1 {
                    self.tab.stack.pop();
                    self.enter()
                } else {
                    Vec::new()
                }
            }
            Intent::HistoryBack => {
                let current = (self.tab.stack.clone(), self.shown_plan_tab());
                match self
                    .tab
                    .history
                    .back((&current.0, current.1), self.tab.scroll_offset)
                {
                    Some(entry) => self.revisit(entry),
                    None => Vec::new(),
                }
            }
            Intent::WindowTab { input } => self.window_tab_intent(input),
            Intent::OpenInNewWindow { target } => self.open_in_new_window(target),
            Intent::SetPageScroll { offset } => {
                self.tab.scroll_offset = offset;
                Vec::new()
            }
            Intent::HistoryForward => {
                let current = (self.tab.stack.clone(), self.shown_plan_tab());
                match self
                    .tab
                    .history
                    .forward((&current.0, current.1), self.tab.scroll_offset)
                {
                    Some(entry) => self.revisit(entry),
                    None => Vec::new(),
                }
            }
            Intent::RetryConnection => self.link.retry(),
            Intent::Refresh => self.refresh(),
            Intent::SetUsageRange { range } => self.usage.update(usage::Event::SetRange(range)),
            Intent::SetUsageProvider { provider } => {
                self.usage.update(usage::Event::SetProvider(provider))
            }
            Intent::SetUsageMetric { metric } => self.usage.update(usage::Event::SetMetric(metric)),
            Intent::SetUsageBreakdown { breakdown } => {
                self.usage.update(usage::Event::SetBreakdown(breakdown))
            }
            Intent::UsagePrices { input } => {
                self.usage_prices_event(crate::usage_prices::Event::Input(input))
            }
            Intent::SubscriptionLimits { input } => {
                self.subscription_limits_event(crate::subscription_limits::Event::Input(input))
            }
            Intent::SetUsageMachine { key } => {
                self.usage_machines_event(usage::Event::SetMachine(key))
            }
            Intent::RefreshUsage => self.usage_machines_event(usage::Event::Rescan),
            Intent::HoverUsageChart { index } => self
                .usage
                .update(usage::Event::HoverChart(index.map(index_of))),
            Intent::StepUsageChartHover { step } => {
                self.usage.update(usage::Event::StepChartHover(step))
            }
            Intent::HoverUsageCostSegment { index } => self
                .usage
                .update(usage::Event::HoverCostSegment(index.map(index_of))),
            Intent::SetPlanFilter { filter } => self.plans.update(plans::Event::SetFilter(filter)),
            Intent::SetPlanProjectFilter { project_id } => {
                let project = match project_id.map(|text| text.parse::<ProjectId>()) {
                    Some(Ok(id)) => Some(id),
                    Some(Err(_)) => return Vec::new(),
                    None => None,
                };
                let mut effects = project.map_or_else(Vec::new, |id| {
                    self.commander.record_project(&id.to_string())
                });
                effects.extend(self.plans.update(plans::Event::SetProject(project)));
                effects
            }
            Intent::SetPlanNoProjectFilter { no_project } => {
                self.plans.update(plans::Event::SetNoProject(no_project))
            }
            Intent::SetPlanTitleFilter { title } => {
                self.plans.update(plans::Event::SetTitle(title))
            }
            Intent::SetPlanSort { sort } => self.plans.update(plans::Event::SetSort(sort)),
            Intent::SetPlansGrouped { grouped } => {
                self.plans.update(plans::Event::SetGrouped(grouped))
            }
            Intent::ResumePlan { plan_id } => match plan_id.parse() {
                Ok(id) => {
                    let mut effects = self.intent(Intent::OpenPlan { plan_id });
                    self.resume = Some(id);
                    effects.extend(self.start_resumed());
                    effects
                }
                Err(_) => Vec::new(),
            },
            Intent::LoadMorePlans => self.plans.update(plans::Event::LoadMore),
            Intent::Loops { input } => self.loops_intent(input),
            Intent::Repositories { input } => self.repositories_intent(input),
            Intent::RepositoryDetail { input } => match input {
                RepositoryDetailInput::SetTab { tab } => {
                    match (self.tab.stack.last(), self.repository.as_mut()) {
                        (Some(Route::Repository(id)), Some(screen))
                            if screen.repository_id() == *id =>
                        {
                            screen.set_tab(tab)
                        }
                        _ => Vec::new(),
                    }
                }
                RepositoryDetailInput::Step { direction } => self.step_repository(direction),
                RepositoryDetailInput::AskDelete => {
                    self.repository_intent(repositories::Event::AskDelete)
                }
                RepositoryDetailInput::CancelDelete => {
                    self.repository_intent(repositories::Event::CancelDelete)
                }
                RepositoryDetailInput::PullNow => match self.repository.as_ref() {
                    Some(r) => {
                        let repository_id = r.repository_id();
                        self.repository_intent(repositories::Event::Pull {
                            repository_id,
                            event: crate::repository_pull::Event::PullNow,
                        })
                    }
                    None => Vec::new(),
                },
                RepositoryDetailInput::ShowMoreThreads => match self.repository.as_ref() {
                    Some(r) => {
                        let repository_id = r.repository_id();
                        self.repository_intent(repositories::Event::Threads {
                            repository_id,
                            event: crate::scoped_chats::Event::LoadMore,
                        })
                    }
                    None => Vec::new(),
                },
            },
            Intent::RepositorySkills { input } => self.skills_intent(input),
            Intent::SkillLibrary { input } => self.skill_library_intent(input),
            Intent::RenameRepository { name } => {
                self.repository_intent(repositories::Event::RenameTapped { name })
            }
            Intent::ArchiveRepository => self.repository_intent(repositories::Event::ArchiveTapped),
            Intent::UnarchiveRepository => {
                self.repository_intent(repositories::Event::UnarchiveTapped)
            }
            Intent::DeleteRepository => self.repository_intent(repositories::Event::DeleteTapped),
            Intent::MakeCheckoutPrimary { checkout_id } => match checkout_id.parse() {
                Ok(checkout_id) => {
                    self.repository_intent(repositories::Event::MakePrimaryTapped { checkout_id })
                }
                Err(_) => Vec::new(),
            },
            Intent::AddRepository { input } => {
                // A flow opens over the repositories list or the projects list only.
                if matches!(input, AddRepositoryInput::Open { .. })
                    && !self.welcome.is_open()
                    && !matches!(
                        self.tab.stack.last(),
                        Some(Route::Repositories | Route::Projects)
                    )
                {
                    return Vec::new();
                }
                self.add.input(input)
            }
            Intent::Publish { input } => match (self.tab.stack.last(), self.repository.as_mut()) {
                (Some(Route::Repository(id)), Some(screen)) if screen.repository_id() == *id => {
                    let known = self.catalog.repository(*id);
                    screen.publish_input(input, known)
                }
                _ => Vec::new(),
            },
            Intent::LinkRepository { repository_id } => match repository_id.parse() {
                Ok(repository_id) => {
                    self.project_intent(projects::Event::LinkTapped { repository_id })
                }
                Err(_) => Vec::new(),
            },
            Intent::UnlinkRepository { repository_id } => match repository_id.parse() {
                Ok(repository_id) => {
                    self.project_intent(projects::Event::UnlinkTapped { repository_id })
                }
                Err(_) => Vec::new(),
            },
            Intent::DeleteProject => self.project_intent(projects::Event::DeleteTapped),
            Intent::SetProjectName { name } => {
                self.editor_intent(project_editor::Event::NameChanged(name))
            }
            Intent::SetProjectDescription { description } => {
                self.editor_intent(project_editor::Event::DescriptionChanged(description))
            }
            Intent::SetProjectCommitInstructions { text } => {
                self.editor_intent(project_editor::Event::CommitInstructionsChanged(text))
            }
            Intent::SetProjectTitleStyle { style } => {
                self.editor_intent(project_editor::Event::TitleStyleChanged(style))
            }
            Intent::SetProjectAbbreviation { abbreviation } => {
                self.editor_intent(project_editor::Event::AbbreviationChanged(abbreviation))
            }
            Intent::SetProjectColor { hex } => {
                self.editor_intent(project_editor::Event::ColorChanged(hex))
            }
            Intent::ShuffleProjectColor { seed } => {
                self.editor_intent(project_editor::Event::Shuffle { seed })
            }
            Intent::SetProjectAvatar { mime, bytes } => {
                self.editor_intent(project_editor::Event::SetAvatar { mime, bytes })
            }
            Intent::RemoveProjectAvatar => self.editor_intent(project_editor::Event::RemoveAvatar),
            Intent::SaveProject => self.editor_intent(project_editor::Event::SaveTapped),
            Intent::SetPlanTab { tab } => self.detail_intent(detail::Event::TabPicked(tab)),
            Intent::ChangePlanProject => {
                let mut effects = self.detail_intent(detail::Event::ChangeProjectTapped);
                // The picker is drawn in the inspector: a closed one opens to show it.
                let picker_open = self
                    .detail
                    .as_ref()
                    .is_some_and(detail::PlanDetailScreen::editing_project);
                if picker_open && !self.composer.inspector_open(self.inspector_width()) {
                    effects.extend(
                        self.composer
                            .set_inspector_open(self.inspector_width(), true),
                    );
                }
                effects
            }
            Intent::PickPlanProject { project_id } => {
                match project_id.map(|text| text.parse::<ProjectId>()) {
                    Some(Ok(id)) => self.detail_intent(detail::Event::ProjectPicked(Some(id))),
                    Some(Err(_)) => Vec::new(),
                    None => self.detail_intent(detail::Event::ProjectPicked(None)),
                }
            }
            Intent::PickPlanRepository { repository_id } => {
                match repository_id.map(|text| text.parse::<RepositoryId>()) {
                    Some(Ok(id)) => self.detail_intent(detail::Event::RepositoryPicked(Some(id))),
                    Some(Err(_)) => Vec::new(),
                    None => self.detail_intent(detail::Event::RepositoryPicked(None)),
                }
            }
            Intent::SavePlanProject => self.detail_intent(detail::Event::SaveProjectTapped),
            Intent::CancelPlanProject => self.detail_intent(detail::Event::CancelProjectEdit),
            Intent::StartRun => match self.tab.stack.last() {
                Some(Route::Detail(_)) => self
                    .detail
                    .as_mut()
                    .map_or_else(Vec::new, |d| d.update(detail::Event::StartTapped)),
                Some(Route::Run { .. }) => self
                    .run
                    .as_mut()
                    .map_or_else(Vec::new, |r| r.update(run_screen::Event::StartTapped)),
                _ => Vec::new(),
            },
            Intent::CancelRun => match self.tab.stack.last() {
                Some(Route::Detail(_)) => self
                    .detail
                    .as_mut()
                    .map_or_else(Vec::new, |d| d.update(detail::Event::CancelTapped)),
                Some(Route::Run { .. }) => self
                    .run
                    .as_mut()
                    .map_or_else(Vec::new, |r| r.update(run_screen::Event::CancelTapped)),
                _ => Vec::new(),
            },
            Intent::CloseOutRun => self.run_event(run_screen::Event::CloseOutTapped),
            Intent::CloseOutRunAs { status } => match status.parse() {
                Ok(status) => self.run_event(run_screen::Event::CloseOutChosen(status)),
                Err(_) => Vec::new(),
            },
            Intent::CancelCloseOutRun => self.run_event(run_screen::Event::CloseOutDismissed),
            Intent::MarkRunRecovered => self.run_event(run_screen::Event::RecoverTapped),
            Intent::SetRecoverPrNumber { text } => {
                self.run_event(run_screen::Event::RecoverDraftChanged(text))
            }
            Intent::ConfirmMarkRunRecovered => self.run_event(run_screen::Event::RecoverConfirmed),
            Intent::CancelMarkRunRecovered => self.run_event(run_screen::Event::RecoverDismissed),
            Intent::SelectRunTask { task_id } => match task_id.parse() {
                Ok(id) => self.run_event(run_screen::Event::TaskSelected(id)),
                Err(_) => Vec::new(),
            },
            Intent::SetRunTaskOnly { task_only } => {
                self.run_event(run_screen::Event::ScopeSet { task_only })
            }
            Intent::SetRunFind { query } => self.run_event(run_screen::Event::FindChanged(query)),
            Intent::SetRunFollow { follow } => self.run_event(run_screen::Event::FollowSet(follow)),
            Intent::SetRunRailOpen { open } => self.run_event(run_screen::Event::RailOpenSet(open)),
            Intent::SetTaskRailOpen { open } => {
                self.task_panel.set_rail_open(open);
                Vec::new()
            }
            Intent::SetTaskTab { tab } => self.task_panel.set_tab(tab),
            Intent::TaskChanges { input } => self.task_panel.changes_input(input),
            Intent::SetTaskStatus { task_id, status } => self.set_task_status(&task_id, &status),
            Intent::CopyRunOutput => {
                let text = self.run_on_top().map(RunScreen::output_text);
                text.filter(|t| !t.is_empty())
                    .map_or_else(Vec::new, |t| copy_text_effects(t, "output"))
            }
            Intent::OpenRunWorktree => {
                let checkout = self.run_on_top().and_then(RunScreen::checkout_id);
                checkout.map_or_else(Vec::new, |id| self.terminals.open_shell(Some(id), None))
            }
            Intent::OpenThreadWorktree => {
                let checkout = self.thread_targets().first().copied();
                let chat_id = self.run_thread();
                checkout.map_or_else(Vec::new, |id| self.terminals.open_shell(Some(id), chat_id))
            }
            Intent::OpenUrl { url } => {
                if crate::markdown::is_safe_link(&url) {
                    vec![Effect::OpenUrl { url }]
                } else {
                    Vec::new()
                }
            }
            Intent::OpenInBrowserPane { url } => self.open_in_browser_pane(url),
            Intent::OpenLink { url } => self.open_link(&url),
            Intent::OpenOpenedLink { url } => self.open_opened_link(url),
            Intent::NewBrowserPage { url } => vec![Effect::CreateBrowserPage { url }],
            Intent::SetQuery { query } => {
                self.update(Event::Search(search::Event::QueryChanged(query)))
            }
            Intent::SubmitQuery => self.update(Event::Search(search::Event::Submit)),
            Intent::SetSearchIncludeArchived { include } => self.update(Event::Search(
                search::Event::IncludeArchivedChanged(include),
            )),
            Intent::StartPairing => self.settings.update(settings::Event::PairTapped),
            Intent::TestConnection => self.settings.update(settings::Event::TestConnectionTapped),
            Intent::ForwardPort { port, chat_id } => self
                .settings
                .update(settings::Event::ForwardTapped { port, chat_id }),
            Intent::StopForward { local_port } => self
                .settings
                .update(settings::Event::ForwardStopTapped { local: local_port }),
            Intent::DismissPairing => self.settings.update(settings::Event::DismissPairing),
            Intent::SetPhoneAccess { enabled } => self
                .settings
                .update(settings::Event::PhoneAccessTapped { enabled }),
            Intent::SetRelay { enabled } => self
                .settings
                .update(settings::Event::RelayTapped { enabled }),
            Intent::SetRelayUrl { url } => {
                self.settings.update(settings::Event::RelayUrlSaved { url })
            }
            Intent::SetWebhookRelayUrl { url } => self
                .settings
                .update(settings::Event::WebhookRelayUrlSaved { url }),
            Intent::DismissWebhookGap => self
                .settings
                .update(settings::Event::WebhookRelayGapDismissed),
            Intent::AddExtraPath { folder } => self
                .settings
                .update(settings::Event::ExtraPathAddTapped { folder }),
            Intent::RemoveExtraPath { folder } => self
                .settings
                .update(settings::Event::ExtraPathRemoveTapped { folder }),
            Intent::SetWakeForAutomations { enabled } => self
                .settings
                .update(settings::Event::WakeTapped { enabled }),
            Intent::AutomationLimit { input } => self.settings.update(
                settings::Event::AutomationLimit(crate::automation_limit::Event::Input(input)),
            ),
            Intent::PowerSettings { input } => {
                self.settings
                    .update(settings::Event::Power(crate::power_settings::Event::Input(
                        input,
                    )))
            }
            Intent::SetKeepAwake { enabled } => self
                .settings
                .update(settings::Event::KeepAwakeTapped { enabled }),
            Intent::AskForScreenRecording => self
                .settings
                .update(settings::Event::ScreenRecordingAskTapped),
            Intent::CheckPermissions => {
                let mut effects = self.settings.update(settings::Event::WindowFocused);
                effects.extend(
                    self.snap_shots
                        .check_permissions(self.composer.snap_shots()),
                );
                effects.extend(self.shared_actions_reread());
                // A project's picture may be a file in its repository, which nothing watches.
                effects.extend(self.load_catalog());
                effects
            }
            Intent::SetNotificationsEnabled { enabled } => {
                self.change_notifications(settings::Event::NotifyEnabledTapped { enabled })
            }
            Intent::SetOpenLinksIn { open_links_in } => self
                .settings
                .update(settings::Event::OpenLinksInTapped { open_links_in }),
            Intent::SetNotifyEveryRun { every_run } => {
                self.change_notifications(settings::Event::NotifyScopeTapped { every_run })
            }
            Intent::SetPhoneAddresses { bind, advertise } => self
                .settings
                .update(settings::Event::PhoneAddressesTapped { bind, advertise }),
            Intent::Worktrees { input } => {
                self.settings
                    .update(settings::Event::Worktrees(worktree_settings::Event::Input(
                        input,
                    )))
            }
            Intent::SourceControl { input } => self.settings.update(
                settings::Event::SourceControl(source_control::Event::Input(input)),
            ),
            Intent::AgentFeedback { input } => self.settings.update(
                settings::Event::AgentFeedback(crate::agent_feedback::Event::Input(input)),
            ),
            Intent::Licenses { input } => {
                self.settings
                    .update(settings::Event::Licenses(crate::licenses::Event::Input(
                        input,
                    )))
            }
            Intent::Diagnostics { input } => self.settings.update(settings::Event::Diagnostics(
                crate::diagnostics::Event::Input(input),
            )),
            Intent::RefreshStorage => self
                .settings
                .update(settings::Event::Storage(crate::storage::Event::Refresh)),
            Intent::AskStopHeaviest { pid } => {
                self.host_notices.ask_stop(pid);
                Vec::new()
            }
            Intent::ConfirmStopHeaviest => self.host_notices.confirm_stop(),
            Intent::CancelStopHeaviest => {
                self.host_notices.cancel_stop();
                Vec::new()
            }
            Intent::ReclaimFromNotice => {
                let mut effects = self.intent(Intent::OpenSettingsPage {
                    page: SettingsPage::Storage,
                });
                effects.extend(
                    self.settings
                        .update(settings::Event::Storage(crate::storage::Event::Reclaim)),
                );
                effects
            }
            Intent::SetRetention { kind, days } => {
                self.retention_event(crate::storage::RetentionEvent::Set { kind, days })
            }
            Intent::ConfirmRetention => {
                self.retention_event(crate::storage::RetentionEvent::Confirm)
            }
            Intent::CancelRetention => self.retention_event(crate::storage::RetentionEvent::Cancel),
            Intent::ReclaimStorage => self
                .settings
                .update(settings::Event::Storage(crate::storage::Event::Reclaim)),
            Intent::CheckUpdates => self
                .settings
                .update(settings::Event::Updates(crate::updates::Event::CheckNow)),
            Intent::SetUpdateTrack { track } => {
                self.settings
                    .update(settings::Event::Updates(crate::updates::Event::SetTrack(
                        track,
                    )))
            }
            Intent::SetCheckUpdatesAutomatically { on } => self.settings.update(
                settings::Event::Updates(crate::updates::Event::SetCheckAutomatically(on)),
            ),
            Intent::InstallUpdate => self
                .settings
                .update(settings::Event::Updates(crate::updates::Event::Install)),
            Intent::UpdateEverything => self.settings.update(settings::Event::Updates(
                crate::updates::Event::UpdateEverything,
            )),
            Intent::RetryUpdate { key } => self
                .settings
                .update(settings::Event::Updates(crate::updates::Event::Retry(key))),
            Intent::CopyUpdateCommand => self
                .settings
                .update(settings::Event::Updates(crate::updates::Event::CopyCommand)),
            Intent::AutomationWorktrees { input } => self.settings.update(
                settings::Event::AutomationWorktrees(automation_worktrees::Event::Input(input)),
            ),
            Intent::TerminalSettings { input } => self.settings.update(settings::Event::Terminal(
                crate::terminal_settings::Event::Input(input),
            )),
            Intent::TextGen { input } => self.settings.update(settings::Event::TextGen(
                crate::textgen_settings::Event::Input(input),
            )),
            Intent::AgentClients { input } => self.settings.update(settings::Event::AgentClients(
                crate::agent_clients_settings::Event::Input(input),
            )),
            Intent::Browser { input } => self.settings.update(settings::Event::Browser(
                crate::browser_settings::Event::Input(input),
            )),
            Intent::AgentModels { input } => self.settings.update(settings::Event::AgentModels(
                crate::agent_models_settings::Event::Input(input),
            )),
            Intent::LocalModels { input } => self.settings.update(settings::Event::LocalModels(
                crate::local_models_settings::Event::Input(input),
            )),
            Intent::Mcp { input } => self
                .settings
                .update(settings::Event::Mcp(mcp_settings::Event::Input(input))),
            Intent::RenameEnvironment { name } => self
                .settings
                .update(settings::Event::RenameEnvironmentTapped { name }),
            Intent::RenameDevice { device_id, name } => match device_id.parse() {
                Ok(device_id) => self
                    .settings
                    .update(settings::Event::RenameDeviceTapped { device_id, name }),
                Err(_) => Vec::new(),
            },
            Intent::SelectEnvironment { id } => {
                self.environments
                    .update(crate::environment_set::Event::Filter(id));
                Vec::new()
            }
            Intent::FavoriteEnvironment { id } => {
                self.settings.update(settings::Event::FavoriteOf(id))
            }
            Intent::PickHost { id } => {
                self.new_thread.hosts.pick(id);
                // It was about the other machine.
                self.composer.close_limits_card();
                Vec::new()
            }
            Intent::SetHostWeight {
                repository_id,
                environment,
                weight,
            } => self.set_host_weight(&repository_id, environment, weight),
            Intent::ToggleFavoriteEnvironment => {
                self.settings.update(settings::Event::FavoriteToggled)
            }
            Intent::SetPairingAccess { preset } => self
                .settings
                .update(settings::Event::PairingAccessChosen(preset)),
            Intent::SetDeviceAccess { device_id, preset } => match device_id.parse() {
                Ok(device_id) => self
                    .settings
                    .update(settings::Event::DeviceAccessChosen { device_id, preset }),
                Err(_) => Vec::new(),
            },
            Intent::ApproveAccessRequest { request_id, preset } => self
                .settings
                .update(settings::Event::ApproveRequestTapped { request_id, preset }),
            Intent::DenyAccessRequest { request_id } => self
                .settings
                .update(settings::Event::DenyRequestTapped { request_id }),
            Intent::ToggleMachineOffer { name } => {
                self.settings.update(settings::Event::OfferToggled { name })
            }
            Intent::AcceptMachineOffers => {
                self.settings.update(settings::Event::AcceptOffersTapped)
            }
            Intent::DeclineMachineOffers => {
                self.settings.update(settings::Event::DeclineOffersTapped)
            }
            Intent::LinkMachine { target, name } => self
                .settings
                .update(settings::Event::LinkMachineTapped { target, name }),
            Intent::RequestMachineLink { address, name } => self
                .settings
                .update(settings::Event::RequestLinkTapped { address, name }),
            Intent::RenameMachine { name, new_name } => self
                .settings
                .update(settings::Event::RenameMachineTapped { name, new_name }),
            Intent::UnlinkMachine { name } => self
                .settings
                .update(settings::Event::UnlinkMachineTapped { name }),
            Intent::TestSshHost { target } => self
                .settings
                .update(settings::Event::SshTestTapped { target }),
            Intent::SignInSshHost { target } => self
                .settings
                .update(settings::Event::SshLoginTapped { target }),
            Intent::AddSshHost { target, name } => self
                .settings
                .update(settings::Event::SshAddTapped { target, name }),
            Intent::ReconnectSshHost { name } => self
                .settings
                .update(settings::Event::SshReconnectTapped { name }),
            Intent::CancelMachineLink { id } => self
                .settings
                .update(settings::Event::CancelLinkTapped { id }),
            Intent::RevokeDevice { device_id } => match device_id.parse() {
                Ok(device_id) => self
                    .settings
                    .update(settings::Event::RevokeTapped { device_id }),
                Err(_) => Vec::new(),
            },
            Intent::OpenChat { chat_id } => self.open_chat_focused(chat_id, true),
            Intent::OpenChatBeside {
                chat_id,
                parent_chat_id,
            } => self.open_chat_beside(&chat_id, parent_chat_id),
            Intent::OpenParentChat { chat_id } => self.open_parent_chat(chat_id),
            Intent::AddToParentChat { turn_id, text } => self.add_to_parent_chat(turn_id, text),
            Intent::NewThreadIn {
                repository_id,
                project_id,
            } => self.new_thread_in(repository_id.as_deref(), project_id.as_deref()),
            Intent::ReviewChat { chat_id } => {
                let mut effects = self.open_chat_focused(Some(chat_id), true);
                effects.extend(self.conversation_intent(conversation::Event::Changes {
                    chat_id: None,
                    event: crate::chat_changes::Event::Input(
                        crate::chat_changes::ChangesInput::SetOpen { open: true },
                    ),
                }));
                self.remember_thread_pane();
                effects
            }
            Intent::SelectChat { chat_id } => self.open_chat_focused(chat_id, false),
            Intent::RenameChat { chat_id, title } => match chat_id.parse() {
                Ok(chat_id) => self
                    .chat_list
                    .update(chat_list::Event::RenameTapped { chat_id, title }),
                Err(_) => Vec::new(),
            },
            Intent::PinChat { chat_id, pinned } => match chat_id.parse() {
                Ok(chat_id) => self
                    .chat_list
                    .update(chat_list::Event::PinTapped { chat_id, pinned }),
                Err(_) => Vec::new(),
            },
            Intent::UnlinkPullRequest { url } => self
                .open_chat_id()
                .map(|chat_id| vec![Effect::UnlinkPullRequest { chat_id, url }])
                .unwrap_or_default(),
            Intent::DeleteChat { chat_id } => match chat_id.parse() {
                Ok(chat_id) => self.delete_chat(chat_id),
                Err(_) => Vec::new(),
            },
            Intent::UndoDeleteChat => self.chat_list.update(chat_list::Event::UndoTapped),
            Intent::ToggleArchivedChats => self.chat_list.update(chat_list::Event::ArchivedToggled),
            Intent::SetChatTab { tab } => self.chat_list.update(chat_list::Event::TabSelected(tab)),
            Intent::SetChatSort { sort } => {
                self.chat_list.update(chat_list::Event::SortChanged(sort))
            }
            Intent::SetChatTitleFilter { title } => self
                .chat_list
                .update(chat_list::Event::TitleFilterChanged(title)),
            Intent::SetChatProjectFilter { project_id } => {
                match project_id.as_deref().map(str::parse) {
                    None => self
                        .chat_list
                        .update(chat_list::Event::ProjectFilterChanged(None)),
                    Some(Ok(id)) => self
                        .chat_list
                        .update(chat_list::Event::ProjectFilterChanged(Some(id))),
                    Some(Err(_)) => Vec::new(),
                }
            }
            Intent::SetChatGrouping { grouping } => {
                let mut effects = self
                    .chat_list
                    .update(chat_list::Event::GroupingChanged(grouping));
                effects.extend(self.remember_chat_list_view());
                effects
            }
            Intent::SetRowDetail { detail, on } => {
                let mut details = self.composer.row_details();
                details.set(detail, on);
                self.composer.remember_row_details(details)
            }
            Intent::ResetRowDetails => self
                .composer
                .remember_row_details(chat_list::RowDetails::default()),
            Intent::SetThreadDetail { detail, on } => {
                let mut details = self.composer.thread_details();
                details.set(detail, on);
                self.composer.remember_thread_details(details)
            }
            Intent::ResetThreadDetails => self
                .composer
                .remember_thread_details(crate::thread_details::ThreadDetails::default()),
            Intent::ToggleChatProject { project_id } => match project_id.parse() {
                Ok(project_id) => {
                    let mut effects = self
                        .chat_list
                        .update(chat_list::Event::ProjectToggled { project_id });
                    effects.extend(self.remember_chat_list_view());
                    effects
                }
                Err(_) => Vec::new(),
            },
            Intent::ToggleSettledChats => self.chat_list.update(chat_list::Event::SettledToggled),
            Intent::LoadMoreSettledChats => {
                self.chat_list.update(chat_list::Event::LoadMoreSettled)
            }
            Intent::Snooze { input } => self.snooze_intent(input),
            Intent::DropChat { chat_id, target } => match chat_id.parse() {
                Ok(chat_id) => self
                    .chat_list
                    .update(chat_list::Event::ChatDropped { chat_id, target }),
                Err(_) => Vec::new(),
            },
            Intent::DiscardDraft => self.discard_draft(),
            Intent::DismissLinkNotice => {
                self.composer.dismiss_link_notice();
                Vec::new()
            }
            Intent::RemoveLinkPullRequest => {
                self.composer.remove_link_pull();
                Vec::new()
            }
            Intent::PreviewAttachment { attachment_id } => match attachment_id.parse() {
                Ok(id) => self.preview.update(attachment_preview::Event::Open(id)),
                Err(_) => Vec::new(),
            },
            Intent::CloseAttachmentPreview => self.preview.update(attachment_preview::Event::Close),
            Intent::ShowPreviewSource { source } => self
                .preview
                .update(attachment_preview::Event::Source(source)),
            Intent::OpenPreviewedAttachment { reveal } => self
                .preview
                .update(attachment_preview::Event::External { reveal }),
            Intent::StashChatDraft => self.composer.update(composer::Event::StashKey),
            Intent::Markup { input } => {
                // The editor, or the original, takes the preview's place.
                if matches!(
                    input,
                    composer::MarkupInput::Start { .. } | composer::MarkupInput::Revert { .. }
                ) {
                    self.preview.update(attachment_preview::Event::Close);
                }
                self.composer.update(composer::Event::Markup(input))
            }
            Intent::RecallChatPrompt { older } => {
                let source = self.recall_source();
                let mut effects = self
                    .composer
                    .update(composer::Event::Recall { older, source });
                effects.extend(self.load_earlier_for_recall());
                effects
            }
            Intent::CloseChatStashes => self.composer.update(composer::Event::StashesClosed),
            Intent::PickChatStash { stash_id } => match stash_id.parse() {
                Ok(id) => self.composer.update(composer::Event::StashPicked(id)),
                Err(_) => Vec::new(),
            },
            Intent::DeleteChatStash { stash_id } => match stash_id.parse() {
                Ok(id) => self.composer.update(composer::Event::StashDeleted(id)),
                Err(_) => Vec::new(),
            },
            Intent::PlaceChat { chat_id, target_id } => {
                match (chat_id.parse(), target_id.parse()) {
                    (Ok(chat_id), Ok(target_id)) => self
                        .chat_list
                        .update(chat_list::Event::PinPlaced { chat_id, target_id }),
                    _ => Vec::new(),
                }
            }
            Intent::UnarchiveChat { chat_id } => match chat_id.parse() {
                Ok(chat_id) => self
                    .chat_list
                    .update(chat_list::Event::UnarchiveTapped { chat_id }),
                Err(_) => Vec::new(),
            },
            Intent::ChatRowAction { chat_id, action } => match chat_id.parse() {
                Ok(chat_id) if action == chat_list::RowAction::Delete => self.delete_chat(chat_id),
                Ok(chat_id) if action == chat_list::RowAction::AddToContext => {
                    self.open_context_attach(chat_id)
                }
                Ok(chat_id) => self
                    .chat_list
                    .update(chat_list::Event::ActionTapped { chat_id, action }),
                Err(_) => Vec::new(),
            },
            Intent::PickChat { chat_id, mode } => match chat_id.parse() {
                Ok(chat_id) => self
                    .chat_list
                    .update(chat_list::Event::PickTapped { chat_id, mode }),
                Err(_) => Vec::new(),
            },
            Intent::DragChats { input } => self.chat_list.update(chat_list::Event::Range(input)),
            Intent::PickAllChats => self.chat_list.update(chat_list::Event::PickAll),
            Intent::ClearChatPicks => self.chat_list.update(chat_list::Event::PicksCleared),
            Intent::BulkChats { action } => {
                self.chat_list.update(chat_list::Event::BulkTapped(action))
            }
            Intent::BulkMoveChats { group_id } => match group_id.as_deref().map(str::parse) {
                None => self
                    .chat_list
                    .update(chat_list::Event::BulkMoveTapped { group_id: None }),
                Some(Ok(id)) => self
                    .chat_list
                    .update(chat_list::Event::BulkMoveTapped { group_id: Some(id) }),
                Some(Err(_)) => Vec::new(),
            },
            Intent::ConfirmBulkDelete => {
                self.chat_list.update(chat_list::Event::BulkDeleteConfirmed)
            }
            Intent::CancelBulkDelete => {
                self.chat_list.update(chat_list::Event::BulkDeleteCancelled)
            }
            Intent::NeedsYouStep { direction } => {
                self.chat_list
                    .update(chat_list::Event::NeedsYou(needs_you::Event::Step(
                        direction,
                    )))
            }
            Intent::NeedsYouAllow { request_id } => {
                self.chat_list
                    .update(chat_list::Event::NeedsYou(needs_you::Event::Permission {
                        request_id,
                        choice: PermissionChoice::Allow,
                    }))
            }
            Intent::NeedsYouAlwaysAllow { request_id } => {
                self.chat_list
                    .update(chat_list::Event::NeedsYou(needs_you::Event::Permission {
                        request_id,
                        choice: PermissionChoice::AlwaysAllow,
                    }))
            }
            Intent::NeedsYouAlwaysAllowInRepository { request_id } => {
                self.chat_list
                    .update(chat_list::Event::NeedsYou(needs_you::Event::Permission {
                        request_id,
                        choice: PermissionChoice::AlwaysAllowInRepository,
                    }))
            }
            Intent::NeedsYouAllowOnAutomation { request_id } => {
                self.chat_list
                    .update(chat_list::Event::NeedsYou(needs_you::Event::Permission {
                        request_id,
                        choice: PermissionChoice::AllowOnAutomation,
                    }))
            }
            Intent::NeedsYouDeny { request_id } => {
                self.chat_list
                    .update(chat_list::Event::NeedsYou(needs_you::Event::Permission {
                        request_id,
                        choice: PermissionChoice::Deny,
                    }))
            }
            Intent::NeedsYouPick { request_id, index } => {
                self.chat_list
                    .update(chat_list::Event::NeedsYou(needs_you::Event::Pick {
                        request_id,
                        index: index as usize,
                    }))
            }
            Intent::NeedsYouReply { request_id, text } => {
                self.chat_list
                    .update(chat_list::Event::NeedsYou(needs_you::Event::Reply {
                        request_id,
                        text,
                    }))
            }
            Intent::ChatShortcut { key } => match key.chars().next() {
                Some(key) => self.chat_list.update(chat_list::Event::ShortcutPressed {
                    key,
                    selected: self.selected_chat(),
                }),
                None => Vec::new(),
            },
            Intent::SetChatFilter { query } => self
                .chat_list
                .update(chat_list::Event::FilterChanged(query)),
            Intent::CancelRenameChat => self.chat_list.update(chat_list::Event::RenameCancelled),
            Intent::MoveChatToGroup { chat_id, group_id } => {
                let group_id = match group_id.as_deref().map(str::parse) {
                    None => None,
                    Some(Ok(id)) => Some(id),
                    Some(Err(_)) => return Vec::new(),
                };
                match chat_id.parse() {
                    Ok(chat_id) => self
                        .chat_list
                        .update(chat_list::Event::ChatMoveTapped { chat_id, group_id }),
                    Err(_) => Vec::new(),
                }
            }
            Intent::StartNewChatGroup { chat_id } => {
                let chat_id = match chat_id.as_deref().map(str::parse) {
                    None => None,
                    Some(Ok(id)) => Some(id),
                    Some(Err(_)) => return Vec::new(),
                };
                self.chat_list
                    .update(chat_list::Event::NewGroupStarted { chat_id })
            }
            Intent::CancelNewChatGroup => {
                self.chat_list.update(chat_list::Event::NewGroupCancelled)
            }
            Intent::CreateChatGroup { name } => self
                .chat_list
                .update(chat_list::Event::NewGroupSubmitted { name }),
            Intent::ToggleChatGroup { group_id } => match group_id.parse() {
                Ok(group_id) => self
                    .chat_list
                    .update(chat_list::Event::GroupToggled { group_id }),
                Err(_) => Vec::new(),
            },
            Intent::StartRenameChatGroup { group_id } => match group_id.parse() {
                Ok(group_id) => self
                    .chat_list
                    .update(chat_list::Event::GroupRenameStarted { group_id }),
                Err(_) => Vec::new(),
            },
            Intent::CancelRenameChatGroup => self
                .chat_list
                .update(chat_list::Event::GroupRenameCancelled),
            Intent::RenameChatGroup { group_id, name } => match group_id.parse() {
                Ok(group_id) => self
                    .chat_list
                    .update(chat_list::Event::GroupRenameSubmitted { group_id, name }),
                Err(_) => Vec::new(),
            },
            Intent::DeleteChatGroup { group_id } => match group_id.parse() {
                Ok(group_id) => self
                    .chat_list
                    .update(chat_list::Event::GroupDeleteTapped { group_id }),
                Err(_) => Vec::new(),
            },
            Intent::PinChatGroup { group_id } => match group_id.parse() {
                Ok(group_id) => self
                    .chat_list
                    .update(chat_list::Event::GroupPinTapped { group_id }),
                Err(_) => Vec::new(),
            },
            Intent::ChatGroupAction { group_id, action } => match group_id.parse() {
                Ok(group_id) => self
                    .chat_list
                    .update(chat_list::Event::GroupActionTapped { group_id, action }),
                Err(_) => Vec::new(),
            },
            Intent::ConfirmGroupArchive => self
                .chat_list
                .update(chat_list::Event::GroupArchiveConfirmed),
            Intent::CancelGroupArchive => self
                .chat_list
                .update(chat_list::Event::GroupArchiveCancelled),
            Intent::MoveChatGroup {
                group_id,
                target_id,
            } => match (group_id.parse(), target_id.parse()) {
                (Ok(group_id), Ok(target_id)) => {
                    self.chat_list.update(chat_list::Event::GroupMoved {
                        group_id,
                        target_id,
                    })
                }
                _ => Vec::new(),
            },
            Intent::LoadMoreChats => self.chat_list.update(chat_list::Event::LoadMore),
            Intent::SetUtcOffset { seconds } => {
                self.utc_offset_secs = seconds;
                self.settings.set_utc_offset(seconds);
                self.composer.set_utc_offset(seconds);
                if let Some(conversation) = self.conversation.as_mut() {
                    conversation.set_utc_offset(seconds);
                }
                self.chat_list
                    .update(chat_list::Event::SetUtcOffset(seconds))
            }
            Intent::StopChat => self.conversation_intent(conversation::Event::StopTapped),
            Intent::LoadEarlierTurns => self.conversation_intent(conversation::Event::LoadEarlier),
            Intent::SurfaceMessage {
                call_id,
                json,
                dark,
            } => self.conversation_intent(conversation::Event::SurfaceMessage {
                call_id,
                json,
                dark,
            }),
            Intent::EnterAppFullscreen { call_id } => {
                self.conversation_intent(conversation::Event::EnterAppFullscreen { call_id })
            }
            Intent::LeaveAppFullscreen => {
                self.conversation_intent(conversation::Event::LeaveAppFullscreen)
            }
            Intent::AnswerAppAsk {
                call_id,
                ask_id,
                choice,
            } => self.conversation_intent(conversation::Event::AppAskAnswered {
                call_id,
                ask_id,
                choice,
            }),
            Intent::AnswerPermission {
                turn_id,
                request_id,
                choice,
                message,
                scope,
            } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => {
                    self.conversation_intent(conversation::Event::PermissionAnswerTapped {
                        turn_id,
                        request_id,
                        choice,
                        message,
                        scope: scope.and_then(|s| usize::try_from(s).ok()),
                    })
                }
                Err(_) => Vec::new(),
            },
            Intent::RevokeAllowedRule { rule_id } => match rule_id.parse() {
                Ok(rule_id) => {
                    self.conversation_intent(conversation::Event::RevokeRuleTapped { rule_id })
                }
                Err(_) => Vec::new(),
            },
            Intent::AnswerSecret {
                turn_id,
                request_id,
                answer,
            } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => self.conversation_intent(conversation::Event::SecretAnswerTapped {
                    turn_id,
                    request_id,
                    answer,
                }),
                Err(_) => Vec::new(),
            },
            Intent::SetWakeOnPr { on } => {
                self.conversation_intent(conversation::Event::WakeOnPrToggled { on })
            }
            Intent::RemoveSecret { secret_id } => match secret_id.parse() {
                Ok(secret_id) => {
                    self.conversation_intent(conversation::Event::SecretRemoveTapped { secret_id })
                }
                Err(_) => Vec::new(),
            },
            Intent::AnswerChildPermission {
                child_chat_id,
                child_turn_id,
                request_id,
                choice,
            } => match (
                child_chat_id.parse::<ChatId>(),
                child_turn_id.parse::<ChatTurnId>(),
            ) {
                (Ok(child_chat_id), Ok(child_turn_id)) => {
                    self.conversation_intent(conversation::Event::ChildPermissionAnswerTapped {
                        child_chat_id,
                        child_turn_id,
                        request_id,
                        choice,
                    })
                }
                _ => Vec::new(),
            },
            Intent::AnswerQuestion {
                turn_id,
                request_id,
                answers,
            } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => {
                    let declined = answers.is_none();
                    let attachments = if declined {
                        Some(Default::default())
                    } else {
                        self.composer.answer_attachments(turn_id, &request_id)
                    };
                    // A file still uploading, or that failed, would be left out: wait.
                    let Some(attachments) = attachments else {
                        return Vec::new();
                    };
                    let mut effects = if declined {
                        self.composer.discard_answer_files(turn_id, &request_id)
                    } else {
                        Vec::new()
                    };
                    effects.extend(self.conversation_intent(
                        conversation::Event::QuestionAnswerTapped {
                            turn_id,
                            request_id,
                            answers: answers.map(|replies| {
                                replies
                                    .into_iter()
                                    .map(|reply| (reply.question, reply.answer))
                                    .collect()
                            }),
                            attachments,
                        },
                    ));
                    effects
                }
                Err(_) => Vec::new(),
            },
            Intent::AttachAnswerFiles {
                turn_id,
                request_id,
                question,
                files,
            } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => self.composer.update(composer::Event::AnswerFilesAttached {
                    turn_id,
                    request_id,
                    question,
                    files,
                }),
                Err(_) => Vec::new(),
            },
            Intent::RemoveAnswerFile {
                turn_id,
                request_id,
                attachment_id,
            } => match (turn_id.parse::<ChatTurnId>(), attachment_id.parse::<u64>()) {
                (Ok(turn_id), Ok(local)) => {
                    self.composer.update(composer::Event::AnswerFileRemoved {
                        turn_id,
                        request_id,
                        local,
                    })
                }
                _ => Vec::new(),
            },
            Intent::EditQueuedTurn { turn_id, prompt } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => self
                    .conversation_intent(conversation::Event::QueueEditTapped { turn_id, prompt }),
                Err(_) => Vec::new(),
            },
            Intent::RemoveQueuedTurn { turn_id } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => {
                    self.conversation_intent(conversation::Event::QueueRemoveTapped { turn_id })
                }
                Err(_) => Vec::new(),
            },
            Intent::SteerQueuedTurn { turn_id } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => {
                    self.conversation_intent(conversation::Event::QueueSteerTapped { turn_id })
                }
                Err(_) => Vec::new(),
            },
            Intent::SendQueuedTurnNow { turn_id } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => {
                    self.conversation_intent(conversation::Event::QueueSendNowTapped { turn_id })
                }
                Err(_) => Vec::new(),
            },
            Intent::UsageLimit { action } => {
                self.conversation_intent(conversation::Event::UsageLimitTapped(action))
            }
            Intent::RetryTurn { turn_id } => match turn_id.parse::<ChatTurnId>() {
                Ok(turn_id) => {
                    self.conversation_intent(conversation::Event::RetryTapped { turn_id })
                }
                Err(_) => Vec::new(),
            },
            Intent::SetChatDraft { text } => {
                self.composer.update(composer::Event::DraftChanged(text))
            }
            Intent::AttachPastedText {
                text,
                selection_start,
                selection_end,
            } => self.composer.update(composer::Event::TextPasted {
                text,
                selection_start,
                selection_end,
            }),
            Intent::UndoPastedText => self.composer.update(composer::Event::PasteUndone),
            Intent::ComposerKeys { input } => {
                self.composer.update(composer::Event::PastedKeys(input))
            }
            Intent::AddSecret => self.add_secret(),
            Intent::AttachChatFiles {
                files,
                paste_has_text,
            } => self.composer.update(composer::Event::FilesAttached {
                files,
                paste_has_text,
            }),
            Intent::AttachFilesToChat { chat_id, files } => {
                let archived = chat_id.parse::<ChatId>().is_ok_and(|id| {
                    self.chat_list
                        .chat(id)
                        .is_some_and(|item| item.chat.archived_at.is_some())
                });
                if files.is_empty() || !self.online() || archived {
                    return Vec::new();
                }
                let mut effects = self.open_chat_focused(Some(chat_id.clone()), true);
                if chat_id.parse::<ChatId>().is_ok() {
                    effects.extend(
                        self.composer
                            .update(composer::Event::FilesDropped { files }),
                    );
                }
                effects
            }
            Intent::AddTerminalExcerpt { terminal_id, text } => {
                self.add_terminal_excerpt(&terminal_id, &text)
            }
            Intent::CiteReply { turn_id, text } => self.cite_reply(&turn_id, &text),
            Intent::SetQuoteComment {
                attachment_id,
                comment,
            } => match attachment_id.parse::<u64>() {
                Ok(local) => self
                    .composer
                    .update(composer::Event::QuoteCommentChanged { local, comment }),
                Err(_) => Vec::new(),
            },
            Intent::QuoteCommentFocused { attachment_id } => match attachment_id.parse::<u64>() {
                Ok(local) => self
                    .composer
                    .update(composer::Event::QuoteCommentFocused(local)),
                Err(_) => Vec::new(),
            },
            Intent::AttachPageChip { chip } => {
                self.composer.update(composer::Event::PageChipAdded(chip))
            }
            Intent::AttachWindow { window } => self.attach_window(window),
            Intent::RetryChatAttachment { attachment_id } => match attachment_id.parse::<u64>() {
                Ok(local) => self.composer.retry_window(local),
                Err(_) => Vec::new(),
            },
            Intent::RemoveChatAttachment { attachment_id } => match attachment_id.parse::<u64>() {
                Ok(local) => self
                    .composer
                    .update(composer::Event::AttachmentRemoved(local)),
                Err(_) => Vec::new(),
            },
            Intent::SetChatCaret { position } => {
                self.composer.update(composer::Event::CaretMoved(position))
            }
            Intent::MentionKey { key } => self.popover_key(key),
            Intent::PickSlashCommand { index } => self.pick_slash_command(index as usize),
            Intent::PickMention { index } => self
                .composer
                .update(composer::Event::MentionPicked(index as usize)),
            Intent::AttachPastedPullRequest {
                url,
                selection_start,
                selection_end,
            } => self.composer.update(composer::Event::PullRequestPasted {
                url,
                selection_start,
                selection_end,
            }),
            Intent::MentionFolder { path } => {
                self.composer.update(composer::Event::FolderMentioned(path))
            }
            Intent::SetChatDriver { driver } => self
                .composer
                .update(composer::Event::DriverSelected(driver)),
            Intent::SetPlanRunDriver { driver } => {
                self.detail_intent(detail::Event::RunDriverPicked(driver))
            }
            Intent::SetPlanRunModel { model } => {
                self.detail_intent(detail::Event::RunModelPicked(model))
            }
            Intent::SetPlanRunEffort { effort } => {
                self.detail_intent(detail::Event::RunEffortPicked(effort))
            }
            Intent::SetPlanReviewEachTask { on } => {
                self.detail_intent(detail::Event::RunReviewPicked(on))
            }
            Intent::RefreshAgents => self.settings.update(settings::Event::RefreshAgentsTapped),
            Intent::UpdateAgent { driver } => self
                .settings
                .update(settings::Event::UpdateAgentTapped { driver }),
            Intent::SetChatModel { model } => {
                self.composer.update(composer::Event::ModelSelected(model))
            }
            Intent::SetChatEffort { effort } => self
                .composer
                .update(composer::Event::EffortSelected(effort)),
            Intent::OpenModelPicker => self.composer.update(composer::Event::ModelPickerOpened),
            Intent::CloseModelPicker => self.composer.update(composer::Event::ModelPickerClosed),
            Intent::SetModelPickerQuery { text } => self
                .composer
                .update(composer::Event::ModelPickerQueryChanged(text)),
            Intent::BrowseModelPickerAgent { driver } => self
                .composer
                .update(composer::Event::ModelPickerAgentBrowsed(driver)),
            Intent::PickChatModel { driver, model } => self
                .composer
                .update(composer::Event::ModelPicked { driver, model }),
            Intent::StepChatEffort { by } => {
                self.composer.update(composer::Event::EffortStepped(by))
            }
            Intent::SetUseForNewThreads { on } => self
                .composer
                .update(composer::Event::UseForNewThreadsChanged(on)),
            Intent::SetChatAccess { access } => self
                .composer
                .update(composer::Event::AccessSelected(access)),
            Intent::SetChatBrowser { enabled } => self
                .composer
                .update(composer::Event::BrowserToggled(enabled)),
            Intent::SetChatDevices { enabled } => {
                // Letting go is always possible.
                if enabled && self.settings.host_devices().agents_allowed() == Some(false) {
                    return Vec::new();
                }
                self.composer
                    .update(composer::Event::DevicesToggled(enabled))
            }
            Intent::SetChatBrowserProfile { profile_id } => match profile_id
                .map(|id| id.parse::<ot_client::domain::BrowserProfileId>())
                .transpose()
            {
                Ok(profile) => self
                    .composer
                    .update(composer::Event::BrowserProfileSelected(profile)),
                Err(_) => Vec::new(),
            },
            Intent::ToggleChatTarget { checkout_id } => match checkout_id.parse::<CheckoutId>() {
                Ok(id) => self.composer.update(composer::Event::TargetToggled(id)),
                Err(_) => Vec::new(),
            },
            Intent::SetChatPrimaryTarget { checkout_id } => {
                match checkout_id.parse::<CheckoutId>() {
                    Ok(id) => self.composer.update(composer::Event::TargetMadeFirst(id)),
                    Err(_) => Vec::new(),
                }
            }
            Intent::SetChatTargetFilter { text } => self
                .composer
                .update(composer::Event::TargetFilterChanged(text)),
            Intent::ToggleChatTargetGroup { repository_id } => {
                match repository_id
                    .map(|id| id.parse::<RepositoryId>())
                    .transpose()
                {
                    Ok(key) => self
                        .composer
                        .update(composer::Event::TargetGroupToggled(key)),
                    Err(_) => Vec::new(),
                }
            }
            Intent::SetChatRemember { remember } => self
                .composer
                .update(composer::Event::RememberChanged(remember)),
            Intent::SetSuggestPrompts { enabled } => self
                .composer
                .update(composer::Event::SuggestPromptsChanged(enabled)),
            Intent::AcceptSuggestedPrompt => {
                self.composer.update(composer::Event::SuggestionAccepted)
            }
            Intent::DismissSuggestedPrompt => {
                self.composer.update(composer::Event::SuggestionDismissed)
            }
            Intent::SetLiveMarkdown { enabled } => self
                .composer
                .update(composer::Event::LiveMarkdownChanged(enabled)),
            Intent::SendChat => self.send_draft(false),
            Intent::SendDockChat => self.send_dock_draft(false),
            Intent::SendChatOther => self.send_draft(true),
            Intent::SendDockChatOther => self.send_dock_draft(true),
            Intent::SetSteerFollowUps { enabled } => self
                .composer
                .update(composer::Event::FollowUpsChanged(enabled)),
            Intent::ToggleChatDock => self.toggle_dock(),
            Intent::SetChatDockExpanded { expanded } => self.set_dock_expanded(expanded),
            Intent::ClearDockSubject => self.clear_dock_subject(),
            Intent::OpenDockChat => self.open_dock_chat(),
            Intent::RunSessionCommand { command } => self.session_command(command),
            Intent::StartDictation | Intent::ToggleDictation
                if self.composer.dictation_needs_model() =>
            {
                self.open_dictation_settings()
            }
            Intent::OpenDictationSettings => self.open_dictation_settings(),
            Intent::OpenLocalModelsSettings => {
                self.open_settings_section(crate::local_models_settings::ANCHOR)
            }
            Intent::OpenMcpSettings => self.open_settings_page(SettingsPage::Mcp),
            Intent::OpenSettingsPage { page } => self.open_settings_page(page),
            Intent::OpenSettingsRow { page, key } => {
                let effects = self.open_settings_page(page);
                self.settings.reveal_row(&key);
                effects
            }
            Intent::ProjectContext { input } => self.project_context_input(input),
            Intent::PlanContext { input } => match self.detail.as_ref().map(|d| d.plan_id()) {
                Some(plan_id) => self.detail_intent(detail::Event::Context {
                    plan_id,
                    event: plan_context::Event::Input(input),
                }),
                None => Vec::new(),
            },
            Intent::ContextAttach { input } => self.context_attach_input(&input),
            Intent::ProjectFolders { input } => self.project_intent(projects::Event::Folders(
                project_folders::Event::Input(input),
            )),
            Intent::Changes {
                input: crate::chat_changes::ChangesInput::SubmitComment,
            } => {
                let effects = self.submit_review_comment();
                self.remember_thread_pane();
                effects
            }
            Intent::Changes {
                input:
                    input @ (crate::chat_changes::ChangesInput::SubmitFileComment
                    | crate::chat_changes::ChangesInput::QuoteFileSelection),
            } => {
                let comment = matches!(input, crate::chat_changes::ChangesInput::SubmitFileComment);
                let effects = self.add_file_lines(comment);
                self.remember_thread_pane();
                effects
            }
            Intent::BrowserPane { chat_id, input } => self.browser_pane_intent(chat_id, input),
            Intent::DevicesPane { chat_id, input } => {
                self.devices_pane_intent(chat_id.as_deref(), input)
            }
            Intent::AgentTabs {
                slot,
                owner_id,
                input,
            } => self.agent_tabs_intent(slot, &owner_id, input),
            Intent::Changes { input } => {
                // A plan's chat has no changes panel: an edit's diff opens in its thread.
                let mut effects = if self.conversation_plan.is_some()
                    && matches!(input, crate::chat_changes::ChangesInput::RevealPath { .. })
                {
                    self.open_dock_chat()
                } else {
                    Vec::new()
                };
                let more = self.conversation_intent(conversation::Event::Changes {
                    chat_id: None,
                    event: crate::chat_changes::Event::Input(input),
                });
                effects.extend(more);
                self.remember_thread_pane();
                effects
            }
            Intent::AttachVisual { input } => {
                self.conversation_intent(conversation::Event::AttachVisual {
                    chat_id: None,
                    event: crate::attach_visual::Event::Input(input),
                })
            }
            Intent::ContinueOn { input } => {
                self.sync_favorite_machines();
                self.conversation_intent(conversation::Event::ContinueOn {
                    chat_id: None,
                    event: crate::continue_on::Event::Input(input),
                })
            }
            Intent::UndoEdit => self.conversation_intent(conversation::Event::UndoEditTapped),
            Intent::ControlGoal { action } => {
                self.conversation_intent(conversation::Event::GoalControlTapped(action))
            }
            Intent::ToggleGoalDetails => {
                self.conversation_intent(conversation::Event::GoalDetailsToggled)
            }
            Intent::Rewind { input } => {
                // Confirming an edit takes the composer's draft along, to stash it.
                let event = if input == RewindInput::Confirm
                    && self
                        .conversation
                        .as_ref()
                        .is_some_and(ConversationScreen::confirms_edit)
                {
                    crate::rewind::Event::ConfirmEdit {
                        stash: self.composer.begin_edit(),
                    }
                } else {
                    crate::rewind::Event::Input(input)
                };
                self.conversation_intent(conversation::Event::Rewind {
                    chat_id: None,
                    event,
                })
            }
            Intent::ThreadRepositories { input } => {
                self.conversation_intent(conversation::Event::ThreadRepositories {
                    chat_id: None,
                    event: crate::thread_repositories::Event::Input(input),
                })
            }
            Intent::ToggleWorktreeRepository { repository_id } => {
                match repository_id.parse::<RepositoryId>() {
                    Ok(id) => self
                        .composer
                        .update(composer::Event::WorktreeRepositoryToggled(id)),
                    Err(_) => Vec::new(),
                }
            }
            Intent::UseCheckout => self
                .composer
                .update(composer::Event::NewWorktreeChanged(None)),
            Intent::SetWorktreePrimary { repository_id } => {
                match repository_id.parse::<RepositoryId>() {
                    Ok(id) => self
                        .composer
                        .update(composer::Event::WorktreeRepositoryMadeFirst(id)),
                    Err(_) => Vec::new(),
                }
            }
            Intent::OpenWorktreeApproval { repository_id } => {
                if repository_id.parse::<RepositoryId>().is_err() {
                    return Vec::new();
                }
                let mut effects = self.open_settings_page(SettingsPage::Worktrees);
                effects.extend(self.settings.update(settings::Event::Worktrees(
                    worktree_settings::Event::Input(WorktreeInput::ScopeChanged {
                        repository_id: Some(repository_id),
                    }),
                )));
                effects
            }
            Intent::ToggleActivityGroup { group_id } => {
                self.conversation_intent(conversation::Event::ToggleActivityGroup { group_id })
            }
            Intent::ToggleActivityStep { group_id, step_id } => self
                .conversation_intent(conversation::Event::ToggleActivityStep { group_id, step_id }),
            Intent::SetActivityVisibility { visibility } => {
                if let Some(conversation) = &mut self.conversation {
                    conversation.set_visibility(visibility);
                }
                self.composer.remember_activity_visibility(visibility)
            }
            Intent::SetDiffOptions { options } => {
                let mut effects = self.composer.remember_diff_options(options);
                if let Some(conversation) = &mut self.conversation {
                    effects.extend(conversation.set_diff_options(options));
                }
                effects.extend(self.task_panel.set_diff_options(options));
                effects
            }
            Intent::SetShowIgnoredFiles { show } => {
                let mut effects = self.composer.remember_files_show_ignored(show);
                if let Some(conversation) = &mut self.conversation {
                    effects.extend(conversation.set_files_show_ignored(show));
                }
                effects
            }
            Intent::SetStripAgentCredits { on } => self.composer.remember_keep_agent_credits(!on),
            Intent::SetAutoOpenChanges { on } => {
                if let Some(conversation) = &mut self.conversation {
                    conversation.set_auto_open_changes(on);
                }
                self.composer.remember_auto_open_changes(on)
            }
            Intent::OpenFilePath { path } => {
                // A plan's chat has no Files view: the file opens in its thread.
                let mut effects = if self.conversation_plan.is_some() {
                    self.open_dock_chat()
                } else {
                    Vec::new()
                };
                let more = self.conversation_intent(conversation::Event::Changes {
                    chat_id: None,
                    event: crate::chat_changes::Event::Input(
                        crate::chat_changes::ChangesInput::Files {
                            input: crate::chat_files::FilesInput::OpenPath { path },
                        },
                    ),
                });
                effects.extend(more);
                self.remember_thread_pane();
                effects
            }
            Intent::DownloadFilePath { path } => {
                self.conversation_intent(conversation::Event::Changes {
                    chat_id: None,
                    event: crate::chat_changes::Event::Input(
                        crate::chat_changes::ChangesInput::Files {
                            input: crate::chat_files::FilesInput::DownloadPath { path },
                        },
                    ),
                })
            }
            Intent::SetAnnouncementLevel { level } => {
                if let Some(conversation) = &mut self.conversation {
                    conversation.set_announcement_level(level);
                }
                self.composer.remember_announcements(level)
            }
            Intent::OpenThreadFind => {
                self.conversation_intent(conversation::Event::Find(conversation::FindEvent::Open))
            }
            Intent::SetThreadFindQuery { text } => self.conversation_intent(
                conversation::Event::Find(conversation::FindEvent::SetQuery { text }),
            ),
            Intent::NextThreadFindMatch => {
                self.conversation_intent(conversation::Event::Find(conversation::FindEvent::Next))
            }
            Intent::PreviousThreadFindMatch => self
                .conversation_intent(conversation::Event::Find(conversation::FindEvent::Previous)),
            Intent::CloseThreadFind => {
                self.conversation_intent(conversation::Event::Find(conversation::FindEvent::Close))
            }
            Intent::ToggleHiddenSteps { turn_id } => {
                self.conversation_intent(conversation::Event::ToggleHiddenSteps { turn_id })
            }
            Intent::ToggleAllActivityGroups => {
                self.conversation_intent(conversation::Event::ToggleAllActivityGroups)
            }
            Intent::SetActivityFilter { group_id, filter } => self
                .conversation_intent(conversation::Event::SetActivityFilter { group_id, filter }),
            Intent::ShowActivityFailures { group_id } => {
                self.conversation_intent(conversation::Event::ShowActivityFailures { group_id })
            }
            Intent::ToggleResolvedCard { card_id } => {
                self.conversation_intent(conversation::Event::ToggleResolvedCard { card_id })
            }
            Intent::DismissWorktreePrompt { repository_id } => {
                match repository_id.parse::<RepositoryId>() {
                    Ok(repository_id) => {
                        self.conversation_intent(conversation::Event::DismissWorktreePrompt {
                            repository_id,
                        })
                    }
                    Err(_) => Vec::new(),
                }
            }
            Intent::StartDictation => self.composer.update(composer::Event::DictationStart),
            Intent::StopDictation => self.composer.update(composer::Event::DictationStop),
            Intent::CancelDictation => self.composer.update(composer::Event::DictationCancel),
            Intent::ToggleDictation => self.composer.update(composer::Event::DictationToggle),
            Intent::DownloadModel => self.model.download(),
            Intent::CancelModelDownload => self.model.cancel(),
            Intent::SnapShots { input } => self.snap_shot_input(input),
            Intent::TakeSnapShot => self.snap_shots.take(self.composer.snap_shots()),
            Intent::CheckDictationModel => self.dictation_model.check(),
            Intent::InstallDictationModel => {
                let effects = self.dictation_model.install();
                self.share_dictation_model();
                effects
            }
            Intent::OpenCommander => self.commander_event(commander::Event::Opened),
            Intent::CloseCommander => self.commander_event(commander::Event::Closed),
            Intent::ToggleCommander => self.commander_event(if self.commander.is_open() {
                commander::Event::Closed
            } else {
                commander::Event::Opened
            }),
            Intent::SetCommanderQuery { query } => {
                self.commander_event(commander::Event::QueryChanged(query))
            }
            Intent::MoveCommanderSelection { delta } => {
                self.commander_event(commander::Event::MoveSelection(delta))
            }
            Intent::ActivateCommanderRow { row_id } => {
                self.activate_commander_row(Some(&row_id), OpenIn::Here)
            }
            Intent::ActivateCommanderSelection => self.activate_commander_row(None, OpenIn::Here),
            Intent::ActivateCommanderRowInNewTab { row_id } => {
                self.activate_commander_row(Some(&row_id), OpenIn::NewTab)
            }
            Intent::ActivateCommanderSelectionInNewTab => {
                self.activate_commander_row(None, OpenIn::NewTab)
            }
            Intent::ActivateCommanderRowInNewWindow { row_id } => {
                self.activate_commander_row(Some(&row_id), OpenIn::NewWindow)
            }
            Intent::ActivateCommanderSelectionInNewWindow => {
                self.activate_commander_row(None, OpenIn::NewWindow)
            }
            // ⌘I comes from the menu too, on any screen: only a thread on screen has a drawer to
            // toggle, so anywhere else it must not flip the remembered choice behind the user.
            Intent::ToggleChatDrawer
                if !matches!(self.tab.stack.last(), Some(Route::Chats | Route::Chat))
                    || self.conversation.is_none() =>
            {
                Vec::new()
            }
            Intent::ToggleChatDrawer => {
                let open = self.composer.drawer_open(self.width);
                self.composer.set_drawer_open(self.width, !open)
            }
            Intent::ToggleInspector => {
                let open = self.composer.inspector_open(self.inspector_width());
                self.composer
                    .set_inspector_open(self.inspector_width(), !open)
            }
            Intent::SetInspectorOpen { open } => {
                if self.composer.inspector_open(self.inspector_width()) == open {
                    Vec::new()
                } else {
                    self.composer
                        .set_inspector_open(self.inspector_width(), open)
                }
            }
            Intent::ToggleSidebar => {
                self.sidebar_hidden = !self.sidebar_hidden;
                Vec::new()
            }
            Intent::LeaveSettings => {
                if !matches!(self.tab.stack.last(), Some(Route::Settings(_))) {
                    return Vec::new();
                }
                let back = std::mem::take(&mut self.tab.settings_return);
                self.tab.stack = if back.is_empty() {
                    vec![Route::Plans]
                } else {
                    back
                };
                self.enter()
            }
            Intent::SetSidebarHidden { hidden } => {
                self.sidebar_hidden = hidden;
                Vec::new()
            }
            Intent::SetSidebarWidth { width } => {
                self.sidebar_width = width.map(clamp_sidebar_width);
                Vec::new()
            }
            Intent::SetWidthClass { width } => {
                self.width = width;
                self.devices_pane_width();
                Vec::new()
            }
            Intent::SetInspectorFolded { folded } => {
                self.inspector_folded = folded;
                Vec::new()
            }
            Intent::LoopValidation {
                repository_id,
                input,
            } => repository_id
                .parse()
                .map_or_else(|_| Vec::new(), |id| self.loop_validation_input(id, input)),
            Intent::Actions { .. }
            | Intent::RunAction { .. }
            | Intent::RunActionShortcut { .. }
            | Intent::ProjectConfig { .. }
            | Intent::ApproveSharedAction { .. }
            | Intent::DismissSharedAction
            | Intent::ToggleTerminalPanel
            | Intent::NewTerminal
            | Intent::OpenCommandInTerminal { .. }
            | Intent::StepTerminal { .. }
            | Intent::CloseFocusedTerminal
            | Intent::FocusTerminal { .. }
            | Intent::TerminalInput { .. }
            | Intent::ResizeTerminal { .. }
            | Intent::ClaimTerminalSize { .. }
            | Intent::ClearTerminal { .. }
            | Intent::StopTerminal { .. }
            | Intent::RestartTerminal { .. }
            | Intent::DismissTerminal { .. }
            | Intent::ConfirmCloseTerminal { .. }
            | Intent::CancelCloseTerminal { .. }
            | Intent::OpenTerminalSearch
            | Intent::CloseTerminalSearch
            | Intent::SetTerminalSearchQuery { .. }
            | Intent::SetTerminalSearchCaseSensitive { .. }
            | Intent::StepTerminalSearch { .. } => self.actions_intent(intent),
            intent => self.automation_intent(intent),
        }
    }

    /// The current screen's view and the palette's catalogue for it.
    fn screen_and_commands(&self) -> (ScreenView, Vec<Command>) {
        let connection = self.connection_view();
        let (screen, _) = self.screen_view(&connection);
        let commands = self.commands_for(&screen, &connection);
        (screen, commands)
    }

    /// The palette's catalogue over `screen`.
    fn commands_for(&self, screen: &ScreenView, connection: &ConnectionView) -> Vec<Command> {
        let settings = self.settings.view((
            &connection.label,
            connection.tone,
            connection.detail.as_deref(),
        ));
        let pair = if settings.can_pair {
            Ok(())
        } else {
            Err(settings
                .pair_disabled_reason
                .unwrap_or_else(|| "Pairing is not available right now".to_owned()))
        };
        commander::catalogue(&commander::Context {
            screen,
            can_go_back: self.tab.history.can_go_back(),
            can_go_forward: self.tab.history.can_go_forward(),
            online: self.online(),
            terminal: self
                .terminals
                .unavailable()
                .map_or(Ok(()), |reason| Err(reason.to_owned())),
            pair,
            wide: self.width == WidthClass::Wide,
            welcome: self.welcome.enabled(),
            appearance_commands: self.config.appearance_commands,
            snap_shot: self.snap_shots.command(self.composer.snap_shots()),
            sidebar_hidden: self.sidebar_hidden,
            visibility: self.composer.activity_visibility(),
            actions: self.action_commands(),
            pull_requests: self
                .pull_requests
                .commands(&self.pull_request_repository_names()),
            projects: self
                .catalog
                .projects()
                .into_iter()
                .map(|p| commander::ProjectCommand {
                    project_id: p.project.id.to_string(),
                    name: p.project.name.clone(),
                    pinned: p.project.pinned_at.is_some(),
                })
                .collect(),
        })
    }

    fn commander_event(&mut self, event: commander::Event) -> Vec<Effect> {
        let opened = event == commander::Event::Opened;
        let commands = if self.commander.is_open() || opened {
            self.screen_and_commands().1
        } else {
            Vec::new()
        };
        let mut effects = self.commander.update(event, &commands);
        if opened {
            self.theme_picker = false;
            effects.extend(self.shared_actions_reread());
        }
        effects
    }

    /// Activate the commander row `row_id`, or the selected one.
    fn activate_commander_row(&mut self, row_id: Option<&str>, open_in: OpenIn) -> Vec<Effect> {
        let (screen, commands) = self.screen_and_commands();
        let activated = match row_id {
            Some(row_id) => self.commander.activate(row_id, &commands),
            None => self.commander.activate_selection(&commands),
        };
        self.commander_activated(activated, &screen, open_in)
    }

    /// The palette closed on `activated`: send what it stands for, here or in a new tab or
    /// window as `open_in` asks. Here, a result another tab already shows selects that tab, and
    /// one another window shows brings that window forward on it.
    fn commander_activated(
        &mut self,
        activated: Option<Activated>,
        screen: &ScreenView,
        open_in: OpenIn,
    ) -> Vec<Effect> {
        let new_tab = open_in != OpenIn::Here;
        let Some(Activated { row, query }) = activated else {
            return Vec::new();
        };
        let result = commander_result_target(&row.target);
        let mut effects = Vec::new();
        // The row's titles are the freshest known: remembered after the intents, so they win.
        let mut remember: Option<RecentEntity> = None;
        let intents = match row.target {
            RowTarget::Command(id) => {
                effects.extend(self.commander.record_command(&id.0));
                if let Some((repository_id, number)) = commander::pull_request_command(&id.0) {
                    vec![Intent::OpenPullRequest {
                        repository_id,
                        number,
                    }]
                } else if let Some(project_id) = commander::project_command(&id.0) {
                    vec![Intent::OpenProject {
                        project_id: project_id.to_owned(),
                    }]
                } else if let Some(action_id) = commander::run_action_id(&id.0) {
                    vec![Intent::RunAction {
                        action_id: action_id.to_owned(),
                    }]
                } else {
                    commander::Action::parse(&id.0).map_or_else(Vec::new, |action| {
                        commander::intents(action, screen, self.tab.stack == [Route::Plans])
                    })
                }
            }
            RowTarget::Entity {
                kind: EntityKind::Plan,
                id,
                ..
            } => {
                remember = Some(RecentEntity {
                    kind: RecentEntityKind::Plan,
                    id: id.clone(),
                    plan_id: None,
                    title: row.title.clone(),
                    plan_title: None,
                });
                vec![Intent::OpenPlan { plan_id: id }]
            }
            RowTarget::Entity {
                kind: EntityKind::Task,
                id,
                plan_id: Some(plan_id),
                ..
            } => {
                // A search hit's subtitle is its snippet; id matches and recents carry the plan.
                let plan_title = if row.key.starts_with("search:") {
                    None
                } else {
                    row.subtitle.clone()
                };
                remember = Some(RecentEntity {
                    kind: RecentEntityKind::Task,
                    id: id.clone(),
                    plan_id: Some(plan_id.clone()),
                    title: row.title.clone(),
                    plan_title,
                });
                vec![Intent::OpenTask {
                    plan_id,
                    task_id: id,
                }]
            }
            // A chat hit opens the conversation, as the sidebar does.
            RowTarget::Entity {
                kind: EntityKind::Chat,
                id,
                ..
            } => vec![Intent::OpenChat { chat_id: Some(id) }],
            // A context item opens its project, which lists it.
            RowTarget::Entity {
                kind: EntityKind::Context,
                project_id: Some(project_id),
                ..
            } => vec![Intent::OpenProject { project_id }],
            // Notes have no screen (and a task without its plan cannot open): search for them.
            RowTarget::Entity { .. } => commander::search_intents(&query),
            RowTarget::SearchFallback { query } => commander::search_intents(&query),
        };
        let target = match (result, intents.as_slice()) {
            (Some(target), _) => Some(target),
            (None, [only]) if new_tab => only.tab_target(),
            _ => None,
        };
        let open_tab = target.as_ref().and_then(|t| self.tab_showing(t));
        let elsewhere = target.as_ref().and_then(|t| self.window_showing(t));
        let mut shown_elsewhere = None;
        let intent = match (target, open_tab, elsewhere) {
            (Some(target), _, _) if open_in == OpenIn::NewWindow => {
                Some(Intent::OpenInNewWindow { target })
            }
            (Some(target), _, _) if new_tab => Some(Intent::WindowTab {
                input: WindowTabInput::Open {
                    target,
                    background: true,
                },
            }),
            (Some(_), Some((_, id)), _) => Some(Intent::WindowTab {
                input: WindowTabInput::Select { id: id.to_string() },
            }),
            (Some(target), None, Some((window, _))) => {
                shown_elsewhere = Some(Effect::ShowInWindow { window, target });
                None
            }
            _ => None,
        };
        match intent {
            Some(intent) => effects.extend(self.intent(intent)),
            None if shown_elsewhere.is_some() => effects.extend(shown_elsewhere),
            None => {
                for intent in intents {
                    effects.extend(self.intent(intent));
                }
            }
        }
        if let Some(mut entity) = remember {
            if entity.plan_title.is_none() {
                entity.plan_title = self
                    .commander
                    .prefs()
                    .entity(entity.kind, &entity.id)
                    .and_then(|e| e.plan_title.clone());
            }
            effects.extend(self.commander.record_entity(entity));
        }
        effects
    }

    /// A plan's title as the app knows it now: its detail, the list, the cache, a search hit.
    fn known_plan_title(&self, plan_id: PlanId) -> Option<String> {
        self.detail
            .as_ref()
            .filter(|d| d.plan_id() == plan_id)
            .and_then(PlanDetailScreen::plan)
            .map(|p| p.title.as_str())
            .or_else(|| self.plans.plan_title(plan_id))
            .or_else(|| {
                self.cache
                    .details
                    .iter()
                    .find(|s| s.plan.id == plan_id)
                    .map(|s| s.plan.title.as_str())
            })
            .or_else(|| self.search.hit_title(plan_id, None))
            .map(str::to_owned)
    }

    /// A task's title as the app knows it now.
    fn known_task_title(&self, plan_id: PlanId, task_id: TaskId) -> Option<String> {
        let from_detail = self
            .detail
            .as_ref()
            .filter(|d| d.plan_id() == plan_id)
            .and_then(|d| d.tasks().iter().find(|t| t.id == task_id))
            .map(|t| t.title.as_str());
        from_detail
            .or_else(|| {
                self.cache
                    .details
                    .iter()
                    .filter(|s| s.plan.id == plan_id)
                    .find_map(|s| s.tasks.iter().find(|t| t.id == task_id))
                    .map(|t| t.title.as_str())
            })
            .or_else(|| self.search.hit_title(plan_id, Some(task_id)))
            .map(str::to_owned)
    }

    /// Remember an opened plan for the palette's recents.
    fn remember_plan(&mut self, plan_id: PlanId, title: Option<String>) -> Vec<Effect> {
        let id = plan_id.to_string();
        let title = title
            .or_else(|| self.known_plan_title(plan_id))
            .or_else(|| {
                self.commander
                    .prefs()
                    .entity(RecentEntityKind::Plan, &id)
                    .map(|e| e.title.clone())
            })
            .unwrap_or_else(|| "Plan".to_owned());
        self.commander.record_entity(RecentEntity {
            kind: RecentEntityKind::Plan,
            id,
            plan_id: None,
            title,
            plan_title: None,
        })
    }

    /// Remember an opened task for the palette's recents.
    fn remember_task(
        &mut self,
        plan_id: PlanId,
        task_id: TaskId,
        title: Option<String>,
        plan_title: Option<String>,
    ) -> Vec<Effect> {
        let id = task_id.to_string();
        let earlier = self
            .commander
            .prefs()
            .entity(RecentEntityKind::Task, &id)
            .cloned();
        let title = title
            .or_else(|| self.known_task_title(plan_id, task_id))
            .or_else(|| earlier.as_ref().map(|e| e.title.clone()))
            .unwrap_or_else(|| "Task".to_owned());
        let plan_title = plan_title
            .or_else(|| self.known_plan_title(plan_id))
            .or_else(|| earlier.and_then(|e| e.plan_title));
        self.commander.record_entity(RecentEntity {
            kind: RecentEntityKind::Task,
            id,
            plan_id: Some(plan_id.to_string()),
            title,
            plan_title,
        })
    }

    /// The open plan loaded: bring the recents' titles for it and its tasks up to date.
    fn retitle_recents(&mut self) -> Vec<Effect> {
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        let Some(plan) = detail.plan() else {
            return Vec::new();
        };
        let (plan_id, plan_title) = (plan.id.to_string(), plan.title.clone());
        let tasks: Vec<(String, String)> = detail
            .tasks()
            .iter()
            .map(|t| (t.id.to_string(), t.title.clone()))
            .collect();
        self.commander.retitle(&plan_id, &plan_title, &tasks)
    }

    fn conversation_chat_id(&self) -> Option<ChatId> {
        self.conversation
            .as_ref()
            .and_then(ConversationScreen::chat_id)
    }

    /// A key for the composer's open menu. Accept on a session command of the `/` menu runs it on
    /// the conversation, and on a project action runs that; anything else is the composer's.
    fn popover_key(&mut self, key: composer::MentionKey) -> Vec<Effect> {
        if key == composer::MentionKey::Accept {
            // Return on `/goal` typed whole shows the goal, rather than writing it again.
            if self.composer.slash_highlights_goal()
                && self.composer.draft().trim().eq_ignore_ascii_case("/goal")
            {
                return self.send_draft(false);
            }
            if let Some(command) = self.composer.slash_session_command(None) {
                return self.session_command(command);
            }
            if let Some(action_id) = self.composer.slash_action(None) {
                return self.run_slash_action(action_id);
            }
        }
        self.composer.update(composer::Event::MentionKey(key))
    }

    /// `Intent::PickSlashCommand`: run a session command or a project action, or write a skill
    /// into the draft.
    fn pick_slash_command(&mut self, index: usize) -> Vec<Effect> {
        if let Some(command) = self.composer.slash_session_command(Some(index)) {
            return self.session_command(command);
        }
        if let Some(action_id) = self.composer.slash_action(Some(index)) {
            return self.run_slash_action(action_id);
        }
        self.composer.update(composer::Event::SlashPicked(index))
    }

    /// The session commands of the conversation on screen. `/fork` is also off for an agent that
    /// cannot fork.
    fn session_actions(&self) -> Vec<SessionActionView> {
        let mut actions = self
            .conversation
            .as_ref()
            .map_or_else(Vec::new, ConversationScreen::session_actions);
        if let Some(refusal) = self.composer.fork_refusal()
            && let Some(fork) = actions
                .iter_mut()
                .find(|a| a.command == SessionCommand::Fork)
        {
            fork.enabled = false;
            fork.disabled_reason = Some(refusal);
        }
        actions
    }

    /// Run a session command on the conversation on screen. From the `/` menu, or sent as its
    /// `/name`, the draft empties; a command that cannot run now says why in the banner.
    fn session_command(&mut self, command: SessionCommand) -> Vec<Effect> {
        let action = self
            .session_actions()
            .into_iter()
            .find(|a| a.command == command);
        let Some(conversation) = self.conversation.as_mut() else {
            return Vec::new();
        };
        let Some(action) = action else {
            return Vec::new();
        };
        if !action.enabled {
            return conversation.update(conversation::Event::ActionFailed {
                message: action.disabled_reason,
            });
        }
        let mut effects = conversation.update(conversation::Event::SessionCommandTapped(command));
        let draft = self.composer.draft();
        let typed =
            self.composer.slash_offers(command) || SessionCommand::parse(draft) == Some(command);
        if command == SessionCommand::Fork {
            // The draft stays until the fork is made, so a failure loses nothing.
            let (typed, rest) = if typed {
                (
                    draft.to_owned(),
                    SessionCommand::fork_draft(draft).to_owned(),
                )
            } else {
                (String::new(), String::new())
            };
            for effect in &mut effects {
                if let Effect::RunSessionCommand { chat_id, .. } = *effect {
                    *effect = Effect::ForkFromComposer {
                        chat_id,
                        typed: typed.clone(),
                        draft: rest.clone(),
                    };
                }
            }
        } else if typed {
            effects.extend(
                self.composer
                    .update(composer::Event::DraftChanged(String::new())),
            );
        }
        effects
    }

    /// A `/goal` command that sends nothing: the thread's goal shown, paused, resumed or cleared.
    /// The draft stays when it cannot be done.
    fn goal_command(&mut self, command: &GoalCommand<'_>) -> Vec<Effect> {
        let has_goal = self
            .conversation
            .as_ref()
            .is_some_and(ConversationScreen::has_goal);
        let event = match command {
            GoalCommand::Refused(why) => {
                return vec![Effect::Toast(Toast::error("Could not set the goal", why))];
            }
            GoalCommand::Show if has_goal => conversation::Event::GoalShown,
            GoalCommand::Control(action) if has_goal => {
                conversation::Event::GoalControlTapped(*action)
            }
            _ => {
                return vec![Effect::Toast(
                    Toast::info("No goal").with_body(conversation::goal::NO_GOAL),
                )];
            }
        };
        let mut effects = self.conversation_intent(event);
        effects.extend(
            self.composer
                .update(composer::Event::DraftChanged(String::new())),
        );
        effects
    }

    /// The review's line comment becomes a chip on the message being written, with its token at
    /// the caret.
    fn submit_review_comment(&mut self) -> Vec<Effect> {
        // While the composer cannot take it, it stays in its box.
        if !self.composer.can_add_context() {
            return Vec::new();
        }
        let Some(note) = self
            .conversation
            .as_mut()
            .and_then(ConversationScreen::take_review_comment)
        else {
            return Vec::new();
        };
        self.add_to_message(composer::Event::ReviewCommentAdded(note))
    }

    /// The lines picked in the Files view become a chip on the message: a comment on them, or a
    /// quote of them (whose comment box takes the keyboard).
    fn add_file_lines(&mut self, comment: bool) -> Vec<Effect> {
        if !self.composer.can_add_context() {
            return Vec::new();
        }
        let Some(selection) = self
            .conversation
            .as_mut()
            .and_then(|conversation| conversation.take_file_note(comment))
        else {
            return Vec::new();
        };
        if comment {
            return self.add_to_message(composer::Event::ReviewCommentAdded(ReviewNote {
                path: selection.path,
                line: selection.start,
                removed: false,
                repository: selection.repository,
                line_text: selection.text,
                comment: selection.comment,
                commit: None,
                end_line: (selection.end > selection.start).then_some(selection.end),
                in_file: true,
            }));
        }
        let Some(quote) = ReplyQuote::file_lines(
            &selection.path,
            selection.repository.as_deref(),
            selection.start,
            selection.end,
            &selection.text,
        ) else {
            return Vec::new();
        };
        self.composer.update(composer::Event::ReplyQuoted(quote))
    }

    /// Put a chip on the message: the chat comes back with the caret in the composer.
    fn add_to_message(&mut self, event: composer::Event) -> Vec<Effect> {
        self.composer_focus += 1;
        self.composer_focus_epoch = self.conversation_epoch;
        self.composer.update(event)
    }

    /// Whether a thread is on screen whose composer can take a terminal excerpt. A plan's dock
    /// cannot: its compact composer draws no context chips.
    pub(super) fn can_add_to_chat(&self) -> bool {
        let shown = match self.tab.stack.last() {
            Some(Route::Chat) => true,
            Some(Route::Chats) => self.width == WidthClass::Wide,
            _ => false,
        };
        shown && self.conversation.is_some() && self.composer.can_add_context()
    }

    /// `Intent::AddTerminalExcerpt`: a chip with the terminal's name and the selected text.
    fn add_terminal_excerpt(&mut self, terminal_id: &str, text: &str) -> Vec<Effect> {
        if !self.can_add_to_chat() {
            return Vec::new();
        }
        let Some(name) = self
            .terminal_panel_view()
            .tabs
            .into_iter()
            .find(|tab| tab.terminal_id == terminal_id)
            .map(|tab| tab.title)
        else {
            return Vec::new();
        };
        let Some(excerpt) = TerminalExcerpt::new(&name, text) else {
            return Vec::new();
        };
        if let Some(conversation) = self.conversation.as_mut() {
            conversation.show_chat();
        }
        self.add_to_message(composer::Event::TerminalExcerptAdded(excerpt))
    }

    /// `Intent::CiteReply`. Not `add_to_message`: the keyboard goes to the quote's comment, not
    /// the message.
    fn cite_reply(&mut self, turn_id: &str, text: &str) -> Vec<Effect> {
        if !self.can_add_to_chat() {
            return Vec::new();
        }
        let Some(quote) = self
            .conversation
            .as_ref()
            .and_then(|conversation| conversation.turn_prompt(turn_id))
            .and_then(|message| ReplyQuote::new(turn_id, message, text))
        else {
            return Vec::new();
        };
        self.composer.update(composer::Event::ReplyQuoted(quote))
    }

    /// Keep what the thread on show shows (Chat, Changes or the split), for when it opens again.
    fn remember_thread_pane(&mut self) {
        let Some(conversation) = &self.conversation else {
            return;
        };
        if let Some(chat_id) = conversation.chat_id() {
            self.thread_panes
                .insert(chat_id, conversation.changes_pane());
        }
    }

    /// The prompts Up and Down go through in the composer on screen.
    fn recall_source(&self) -> composer::RecallSource {
        match &self.conversation {
            Some(conversation) if conversation.chat_id().is_some() => conversation.recall_source(),
            _ => composer::RecallSource::Recent,
        }
    }

    /// A recall went past the loaded turns: load the ones before them.
    fn load_earlier_for_recall(&mut self) -> Vec<Effect> {
        if self.composer.recall_wants_earlier() {
            self.conversation_intent(conversation::Event::LoadEarlier)
        } else {
            Vec::new()
        }
    }

    /// Follow the machine's readings while thread details shows its Machine section, and only
    /// then: of the linked machine that holds the thread, else this app's daemon's.
    fn host_sync(&mut self) -> Vec<Effect> {
        let shown = self
            .open_chat_id()
            .filter(|_| {
                self.composer.drawer_open(self.width) && self.composer.thread_details().machine
            })
            .map(|chat| {
                let environment = self.environments.environment_of(chat).map(str::to_owned);
                (chat, environment)
            });
        match shown {
            None => {
                if self.host_watch.take().is_some() {
                    vec![Effect::UnsubscribeHost]
                } else {
                    Vec::new()
                }
            }
            Some((chat, environment)) => {
                if self
                    .host_watch
                    .as_ref()
                    .is_some_and(|watch| watch.environment == environment)
                {
                    return Vec::new();
                }
                self.host_watch = Some(crate::host_stats::HostWatch {
                    environment: environment.clone(),
                    stats: None,
                });
                vec![Effect::SubscribeHost { chat, environment }]
            }
        }
    }

    /// Tell the open thread which linked machines this device starred (a linked machine and the
    /// environment of the same name are one), for the order of Continue on another machine…'s
    /// picker.
    fn sync_favorite_machines(&mut self) {
        let prefs = self.settings.environment_prefs();
        let favorites: Vec<String> = self
            .environments
            .linked_names()
            .into_iter()
            .filter(|(id, _)| prefs.is_favorite(id))
            .map(|(_, name)| name)
            .collect();
        if let Some(conversation) = self.conversation.as_mut() {
            conversation.set_favorite_machines(favorites);
        }
    }

    fn conversation_intent(&mut self, event: conversation::Event) -> Vec<Effect> {
        self.conversation
            .as_mut()
            .map_or_else(Vec::new, |c| c.update(event))
    }

    /// The screen on top of the stack came into view: build it if needed and let it refresh.
    fn enter(&mut self) -> Vec<Effect> {
        self.item_picker = None;
        let within_plan = std::mem::take(&mut self.detail_entered);
        match self.tab.stack.last().cloned() {
            Some(Route::Plans) => {
                let mut effects = self.plans.update(plans::Event::Opened);
                effects.extend(self.loops.update(loops::Event::Refresh));
                if self.online() && !self.loops.agents_loaded() {
                    // The chains' Run with choices.
                    effects.push(Effect::LoadAgents);
                }
                effects
            }
            Some(route @ (Route::Detail(_) | Route::Task { .. })) => {
                let (Route::Detail(plan_id) | Route::Task { plan_id, .. }) = route else {
                    return Vec::new();
                };
                if self.detail.as_ref().map(PlanDetailScreen::plan_id) != Some(plan_id) {
                    self.remember();
                    let mut screen = PlanDetailScreen::new(plan_id);
                    if let Some(snapshot) = self.cache.details.iter().find(|s| s.plan.id == plan_id)
                    {
                        screen.restore(snapshot.clone());
                    }
                    screen.set_online(self.online());
                    screen.set_catalog(&self.catalog);
                    screen.set_agents_off(&self.agents_off);
                    if let Some((agents, capabilities)) = &self.agent_setup {
                        screen.set_agent_setup(agents, capabilities);
                    }
                    self.detail = Some(screen);
                }
                // A window tab selected again gets its sub-tab back, loaded or still loading.
                if let Some((id, tab)) = self.tab.plan_tab.take()
                    && id == plan_id
                    && let Some(detail) = self.detail.as_mut()
                {
                    detail.update(detail::Event::TabPicked(tab));
                }
                // A step between the plan and its tasks (J/K, Back) keeps what is loaded: each
                // reload read the plan, every task and the runs, and parsed every description.
                let fresh = within_plan
                    && self.detail.as_ref().is_some_and(|d| {
                        d.plan_id() == plan_id && d.load_state() == detail::LoadState::Ready
                    });
                self.detail_entered = true;
                let mut effects = if fresh {
                    Vec::new()
                } else {
                    self.detail
                        .as_mut()
                        .map_or_else(Vec::new, |d| d.update(detail::Event::Opened))
                };
                effects.extend(self.enter_dock(plan_id));
                if let Route::Task { task_id, .. } = route {
                    self.task_panel
                        .use_diff_options(self.composer.diff_options());
                    effects.extend(self.task_panel.open(plan_id, task_id));
                }
                effects
            }
            Some(Route::Run { plan_id, run_id }) => {
                let same = self
                    .run
                    .as_ref()
                    .is_some_and(|r| r.plan_id() == plan_id && r.requested_run() == run_id);
                if !same {
                    self.remember();
                    let mut screen = RunScreen::new(plan_id, run_id, self.config.poll_interval);
                    screen.set_clock(self.config.clock.clone());
                    if let Some(snapshot) = self.cache.runs.iter().find(|s| {
                        s.plan_id == plan_id
                            && run_id.is_none_or(|id| s.run.as_ref().is_some_and(|r| r.id == id))
                    }) {
                        screen.restore(snapshot.clone());
                    }
                    screen.set_online(self.online());
                    self.run = Some(screen);
                }
                self.run
                    .as_mut()
                    .map_or_else(Vec::new, |r| r.update(run_screen::Event::Refresh))
            }
            Some(Route::Projects | Route::Repositories) => self.load_catalog(),
            Some(Route::Project(id)) => {
                if self.project.as_ref().map(ProjectDetailScreen::project_id) != Some(id) {
                    let mut screen = ProjectDetailScreen::new(id);
                    screen.set_same_host(self.config.same_host);
                    screen.set_online(self.online());
                    self.project = Some(screen);
                }
                let exists = self.catalog.project(id).is_some();
                let mut effects = self.load_catalog();
                effects.extend(
                    self.project
                        .as_mut()
                        .map_or_else(Vec::new, |p| p.update(projects::Event::Opened, exists)),
                );
                effects
            }
            Some(Route::Repository(id)) => {
                if self
                    .repository
                    .as_ref()
                    .map(RepositoryDetailScreen::repository_id)
                    != Some(id)
                {
                    let mut screen = RepositoryDetailScreen::new(id);
                    screen.set_online(self.online());
                    self.repository = Some(screen);
                }
                let mut effects = self.load_catalog();
                if let Some(screen) = self.repository.as_mut() {
                    effects.extend(
                        screen.update(repositories::Event::Opened, self.catalog.repository(id)),
                    );
                }
                // Its MCP servers block reads the same servers Settings does.
                effects.extend(self.settings.mcp_opened_for_repository(id));
                effects.extend(self.skills_opened(id));
                effects
            }
            Some(Route::Skill {
                repository_id: id,
                path,
            }) => {
                let online = self.online();
                if self
                    .repository
                    .as_ref()
                    .map(RepositoryDetailScreen::repository_id)
                    != Some(id)
                {
                    let mut screen = RepositoryDetailScreen::new(id);
                    screen.set_online(online);
                    self.repository = Some(screen);
                }
                let mut effects = self.load_catalog();
                effects.extend(self.settings.mcp_opened_for_repository(id));
                let screen = self.skills_screen(id);
                effects.extend(screen.open_detail(&path, online));
                effects
            }
            Some(Route::ProjectEditor) => {
                // An editor opened before its project was known fills in once it loads.
                let unknown = self
                    .editor
                    .as_ref()
                    .and_then(ProjectEditorScreen::project_id)
                    .is_some_and(|id| self.catalog.project(id).is_none());
                if unknown {
                    self.load_catalog()
                } else {
                    Vec::new()
                }
            }
            Some(Route::Issues) => {
                let mut effects = self.load_catalog();
                effects.extend(self.issues.opened());
                effects
            }
            Some(Route::Issue { repository_id, key }) => {
                let mut effects = self.load_catalog();
                effects.extend(self.issues.show_issue(repository_id, &key));
                effects.extend(
                    self.runs_about
                        .show(RunSubjectName::Issue { repository_id, key }),
                );
                // The "Link to chat" menu offers the chats, by their checkouts' repository.
                effects.extend(self.chat_list.follow());
                effects.extend(self.composer.update(composer::Event::LoadSetup));
                effects
            }
            // The pane subscribes once the UI shows it (`BrowserPaneInput::Show`).
            Some(Route::Search | Route::Browser(_)) => Vec::new(),
            Some(Route::Skills) => {
                self.skill_library.close_page();
                let mut effects = self.skill_library_event(skill_library::Event::Opened);
                effects.extend(self.load_usage_consent());
                effects
            }
            Some(Route::SkillPage(name)) => {
                let mut effects = self.skill_library.open_page(&name, &self.catalog);
                effects.extend(self.load_usage_consent());
                // "Start a thread with it" needs the checkouts.
                if !self.composer.setup_loaded() {
                    effects.extend(self.composer.update(composer::Event::LoadSetup));
                }
                effects
            }
            Some(Route::Usage) => self.read_usage(usage::Event::Opened),
            Some(Route::PullRequest {
                repository_id,
                number,
            }) => {
                let mut effects = self.load_catalog();
                effects.extend(self.pull_request_event(pull_request_detail::Event::Opened {
                    repository_id,
                    number,
                }));
                effects.extend(self.runs_about.show(RunSubjectName::PullRequest {
                    repository_id,
                    number,
                }));
                effects
            }
            Some(Route::PullRequests) => {
                // The rows name their repositories and the threads linked to them.
                let mut effects = self.load_catalog();
                effects.extend(self.chat_list.follow());
                effects.extend(self.pull_requests.update(pull_requests_page::Event::Opened));
                effects
            }
            Some(route @ (Route::Loops | Route::LoopDetail(_))) => {
                match route {
                    Route::LoopDetail(key) => self.loops.show_stack(key),
                    _ => drop(self.loops.close_add_slot()),
                }
                // The plans feed the delegate and new-chain pickers.
                let mut effects = self.plans.update(plans::Event::Opened);
                effects.extend(self.loops.update(loops::Event::Refresh));
                if self.online() && !self.loops.agents_loaded() {
                    // The chains' Run with choices.
                    effects.push(Effect::LoadAgents);
                }
                effects
            }
            Some(Route::Settings(mut page)) => {
                if page == SettingsPage::SnapShots && !self.snap_shots.available() {
                    // Restored, or asked for by name, where nothing can capture.
                    page = SettingsPage::General;
                    self.tab.stack = vec![Route::Settings(page)];
                }
                // Opened on its own it starts at the top; `open_dictation_settings` asks again.
                self.settings.clear_reveal();
                let mut effects = self.settings.update(settings::Event::Opened { page });
                if page == SettingsPage::Dictation {
                    effects.extend(self.dictation_model.check());
                }
                if page == SettingsPage::SnapShots {
                    effects.extend(
                        self.snap_shots
                            .check_permissions(self.composer.snap_shots()),
                    );
                }
                effects
            }
            Some(Route::Chats) => {
                let mut effects = self.restore_parked_chat();
                effects.extend(self.chat_list.update(chat_list::Event::Opened));
                effects.extend(self.composer.update(composer::Event::ReloadSetup));
                effects
            }
            Some(Route::Chat) => {
                let mut effects = self.restore_parked_chat();
                if self.conversation.is_none() {
                    effects.extend(self.show_conversation(None));
                }
                effects
            }
            Some(Route::Automations) => {
                // The footer says when the Mac next wakes for a run.
                let mut effects = self.automations.update(automations::Event::Opened);
                if self.online() {
                    effects.push(Effect::LoadWake);
                }
                effects
            }
            Some(Route::Automation(id)) => {
                // The list is drawn beside the detail on a wide layout, so it is followed too.
                let mut effects = self.automations.update(automations::Event::Opened);
                if self
                    .automation
                    .as_ref()
                    .map(AutomationDetailScreen::automation_id)
                    != Some(id)
                {
                    let mut screen =
                        AutomationDetailScreen::new(id, self.automations.item(id).cloned());
                    screen.set_online(self.online());
                    screen.set_remote(self.settings.is_remote());
                    self.automation = Some(screen);
                }
                effects.extend(self.load_catalog());
                if self.online() {
                    effects.push(Effect::LoadAutomationSetup);
                }
                effects.extend(
                    self.automation
                        .as_mut()
                        .map_or_else(Vec::new, |s| s.update(automation_detail::Event::Opened)),
                );
                effects
            }
            Some(Route::AutomationRun {
                automation_id,
                run_id,
            }) => self.enter_automation_run(automation_id, run_id),
            Some(Route::AutomationRuns(filter)) => self.enter_automation_runs(filter),
            Some(Route::AutomationEditor) => {
                let mut effects = self.load_catalog();
                if self.online() {
                    effects.push(Effect::LoadAutomationSetup);
                }
                if let Some(editor) = self.automation_editor.as_mut() {
                    if let Some(id) = editor.automation_id().filter(|_| editor.needs_automation()) {
                        effects.push(Effect::LoadAutomation { automation_id: id });
                    }
                    effects.extend(editor.refresh());
                }
                effects
            }
            None => Vec::new(),
        }
    }

    fn connection_view(&self) -> ConnectionView {
        let mut view = self
            .link
            .view(self.config.same_host, &self.config.socket_label);
        // Another machine's name tells it apart from this one; this Mac's own is not news.
        if !self.config.same_host {
            view.environment = self.catalog.environment().map(|e| e.name.clone());
        }
        view
    }

    /// The plan on show: its detail, one of its tasks or one of its runs, on top of the stack.
    fn open_plan(&self) -> Option<PlanId> {
        match self.tab.stack.last()? {
            Route::Detail(plan_id) | Route::Task { plan_id, .. } | Route::Run { plan_id, .. } => {
                Some(*plan_id)
            }
            _ => None,
        }
    }

    /// `Intent::Snooze`: everything is the thread list's. Waking names the wake time, for its undo,
    /// from the open thread when the list has not loaded it.
    fn snooze_intent(&mut self, input: crate::snooze::SnoozeInput) -> Vec<Effect> {
        use crate::snooze::SnoozeInput as Input;
        let event = match input {
            Input::Choose { chat_id, preset } => {
                let chat_id = match chat_id.map(|id| id.parse()) {
                    None => None,
                    Some(Ok(id)) => Some(id),
                    Some(Err(_)) => return Vec::new(),
                };
                chat_list::Event::SnoozeChosen { chat_id, preset }
            }
            Input::Wake { chat_id } => {
                let Ok(chat_id) = chat_id.parse() else {
                    return Vec::new();
                };
                let open = self
                    .conversation
                    .as_ref()
                    .and_then(ConversationScreen::chat)
                    .filter(|chat| chat.id == chat_id);
                if let Some(chat) = open {
                    self.chat_list.knows(chat);
                }
                let until = open.and_then(|chat| chat.snoozed_until);
                chat_list::Event::WakeTapped { chat_id, until }
            }
            Input::OpenDialog { chat_id } => match chat_id.parse() {
                Ok(chat_id) => chat_list::Event::SnoozeDialogOpened { chat_id },
                Err(_) => return Vec::new(),
            },
            Input::SetDate { date } => chat_list::Event::SnoozeDateChanged(date),
            Input::SetTime { time } => chat_list::Event::SnoozeTimeChanged(time),
            Input::Save => chat_list::Event::SnoozeSaved,
            Input::CloseDialog => chat_list::Event::SnoozeDialogClosed,
            Input::ToggleSection => chat_list::Event::SnoozedToggled,
            Input::LoadMore => chat_list::Event::LoadMoreSnoozed,
        };
        self.chat_list.update(event)
    }

    fn selected_chat(&self) -> Option<ChatId> {
        self.conversation
            .as_ref()
            .and_then(ConversationScreen::chat_id)
    }

    fn conversation_view(&self) -> Option<ChatView> {
        let conversation = self.conversation.as_ref()?;
        let listed = conversation
            .chat_id()
            .and_then(|id| self.chat_list.chat(id));
        let title = listed.map(|item| item.chat.title.as_str());
        let mut view = conversation.view(title, self.composer_view(conversation.has_open_turn()));
        if conversation.nothing_said() {
            // There is no history for another agent to start from.
            view.composer.switch_notice = None;
        }
        view.side_chat_of = self.side_chat_of(conversation);
        view.add_to_chat = self.add_to_chat_view(conversation);
        // The sidebar's row is the freshest copy of the chat: a pull request a turn opened since
        // the chat loaded is on it.
        if let Some(item) = listed
            && let Some(pr_url) = item.chat.first_pull_request_url()
        {
            view.copy_actions = crate::chat_ref::copy_actions(&item.chat.id, Some(pr_url));
        }
        Some(self.chat_view(view, conversation.home()))
    }

    /// The composer's view, with the chats a pasted chat link can be named after.
    fn composer_view(&self, busy: bool) -> crate::composer::ComposerView {
        let mut view = self.composer.view(busy);
        view.chat_refs = self.chat_list.chat_refs();
        let allowed = self.settings.host_devices().agents_allowed();
        view.devices = self.composer.devices_view(allowed);
        let fork = view
            .slash_commands
            .iter_mut()
            .find(|c| c.command == Some(SessionCommand::Fork));
        if let Some(entry) = fork {
            entry.disabled_reason = self
                .session_actions()
                .into_iter()
                .find(|a| a.command == SessionCommand::Fork)
                .and_then(|a| a.disabled_reason);
        }
        view.worktree = self.composer.worktree_picker(Some(&self.catalog));
        view
    }

    /// A conversation's view with the drawer's open state, and for a chat not started yet the
    /// drawer built from the composer's pickers.
    fn chat_view(&self, mut view: ChatView, home: Option<&str>) -> ChatView {
        if view.is_new {
            view.drawer = self.composer.drawer(home);
        }
        view.drawer_open = self.composer.drawer_open(self.width);
        view.can_cite = self.can_add_to_chat();
        view.session_actions = self.session_actions();
        view.browser = self.browser_pane_view(view.chat_id.as_deref());
        view.devices = self.devices_pane_view(view.chat_id.as_deref());
        view.agent_tabs = self.agent_tabs_thread_view(view.chat_id.as_deref());
        if view.changes.pane.shows_devices() {
            view.devices.floating = None;
        }
        if let (Some(device), Some(tab)) = (&mut view.devices.floating, &view.agent_tabs.floating)
            && device.corner == tab.corner
        {
            device.corner = tab.corner.beside();
        }
        let actions = self.drawer_actions();
        if let Some(drawer) = &mut view.drawer {
            drawer.actions = actions;
        }
        // The conversation on screen is always the newest one, so its epoch is the current one.
        if self.composer_focus_epoch == self.conversation_epoch {
            view.focus_composer = self.composer_focus;
        }
        for prompt in &mut view.worktree_prompts {
            if let Some(repository) = self.catalog.repository_by_text(&prompt.repository_id) {
                prompt.repository_name.clone_from(&repository.name);
            }
        }
        if let Some(conversation) = &self.conversation {
            let listed = conversation
                .chat_id()
                .and_then(|id| self.chat_list.chat(id))
                .map(|item| &item.chat);
            view.thread_repositories = conversation.thread_repositories_view(
                &self.catalog,
                self.composer.checkouts(),
                listed,
            );
        }
        view.missing = self.missing_thread();
        if let Some(chat) = view.chat_id.as_deref().and_then(|id| id.parse().ok()) {
            let turns = view.turns.iter().map(|turn| turn.id.clone()).collect();
            view.agent_feedback = self.settings.agent_feedback_cards(chat, &turns);
        }
        if let Some(missing) = &view.missing {
            // Not "New thread": the crumb says what the screen does.
            view.title.clone_from(&missing.title);
        }
        self.thread_chrome(&mut view);
        self.add_to_chat_menu(&mut view);
        self.question_files(&mut view);
        self.secret_checks(&mut view);
        if view.missing.is_some() {
            // Nothing of a thread to act on: only the crumb, and no drawer.
            view.toolbar = crate::route_toolbar::RouteToolbarView {
                breadcrumb: view.toolbar.breadcrumb.take(),
                ..Default::default()
            };
            view.drawer = None;
            view.drawer_open = false;
        }
        if view.is_new && self.conversation_plan.is_none() {
            let mut page = self.new_thread.view(
                &view.composer,
                self.online(),
                self.chat_list.rows(),
                self.config.clock.now_ms(),
            );
            page.host = self.host_picker_view();
            view.new_thread = Some(page);
        }
        view
    }

    /// How the 1Password references typed on secret cards were checked, by the checks every
    /// credential field shares.
    fn secret_checks(&self, view: &mut ChatView) {
        for item in view.turns.iter_mut().flat_map(|turn| &mut turn.items) {
            if let TurnItemView::SecretPrompt { card, .. } = item {
                card.checks = self.settings.credential_checks();
                card.can_check = self.settings.can_check_references();
            }
        }
    }

    /// Draw the files picked for each open question card's answers on its questions.
    fn question_files(&self, view: &mut ChatView) {
        for turn in &mut view.turns {
            let Ok(turn_id) = turn.id.parse::<ChatTurnId>() else {
                continue;
            };
            for item in &mut turn.items {
                if let TurnItemView::QuestionPrompt {
                    request_id,
                    questions,
                    ..
                } = item
                {
                    for question in questions {
                        (question.files, question.file_error) = self.composer.answer_file_views(
                            turn_id,
                            request_id,
                            &question.question,
                        );
                    }
                }
            }
        }
    }

    /// The thread screen's toolbar, properties column and strip, from what the app knows.
    fn thread_chrome(&self, view: &mut ChatView) {
        let conversation = self.conversation.as_ref();
        let listed = conversation
            .and_then(ConversationScreen::chat_id)
            .and_then(|id| self.chat_list.chat(id));
        let chat = listed
            .map(|item| &item.chat)
            .or_else(|| conversation.and_then(ConversationScreen::chat));
        view.snoozed = chat.and_then(|chat| {
            // Not listed, it may have been woken without the daemon.
            let chat = &self.chat_list.as_queued(chat);
            crate::snooze::bar(chat, self.config.clock.now_ms(), self.chat_list.zone())
        });
        let started = view.chat_id.is_some();
        let worktree_block = if !started {
            Some("Send a message first")
        } else if !self.online() {
            Some(crate::common::OFFLINE_REASON)
        } else if self.thread_targets().is_empty() {
            Some("This thread has no checkout yet")
        } else {
            None
        };
        let running = matches!(
            view.phase,
            crate::conversation::ChatPhase::Thinking
                | crate::conversation::ChatPhase::RunningTool
                | crate::conversation::ChatPhase::Writing
        );
        // The split is the wide layout's: a narrow window shows the changes on their own.
        if self.width != WidthClass::Wide {
            view.changes.can_split = false;
            // A split shows its side pane alone: Changes or Browser.
            view.changes.pane = view.changes.pane.narrow();
        }
        // The open review takes the drawer's side of the window; the drawer returns on close.
        if view.changes.review.is_some() {
            view.drawer_open = false;
        }
        view.strip_visible =
            thread_chrome::strip_visible(&view.thread_repositories, view.linked_issues.len());
        let (can_regenerate_title, regenerating_title) = view
            .chat_id
            .as_deref()
            .and_then(|id| id.parse().ok())
            .map_or((false, false), |id| self.chat_list.title_regeneration(id));
        view.toolbar = thread_chrome::toolbar(&thread_chrome::ToolbarInput {
            title: &view.title,
            chat_id: view.chat_id.as_deref(),
            status: view.status.as_ref(),
            changes: &view.changes,
            pull_requests: chat.map_or(&[][..], |c| c.pull_requests.as_slice()),
            terminals_running: self.terminal_panel_view().running_count,
            stop_visible: running || view.can_stop,
            can_stop: view.can_stop,
            stop_disabled_reason: view.stop_disabled_reason.as_deref(),
            worktree_block,
            session_actions: &view.session_actions,
            repositories: &view.thread_repositories,
            archived: view.archived.is_some(),
            can_regenerate_title,
            regenerating_title,
            can_continue_on: view.can_continue_on,
            visibility: self.composer.activity_visibility(),
        });
        let (Some(drawer), true) = (view.drawer.as_mut(), started) else {
            return;
        };
        drawer.machine = self
            .host_watch
            .as_ref()
            .filter(|_| self.composer.thread_details().machine)
            .and_then(|watch| {
                let stats = watch.stats.as_ref()?;
                Some(crate::host_stats::build(
                    stats,
                    watch.environment.as_deref(),
                ))
            });
        let plan = chat.and_then(|c| c.plan_id).map(|plan_id| PlanLink {
            plan_id: plan_id.to_string(),
            title: self
                .known_plan_title(plan_id)
                .unwrap_or_else(|| "Plan".to_owned()),
            progress: self
                .plans
                .plan_progress(plan_id)
                .filter(|(_, total)| *total > 0),
        });
        let branch = drawer
            .environment
            .as_ref()
            .and_then(|rows| rows.first())
            .and_then(|row| row.branch.clone());
        drawer.properties = Some(thread_chrome::properties(&thread_chrome::PropertiesInput {
            status: view.status.as_ref(),
            project: listed
                .and_then(|item| item.detail.place.as_ref())
                .and_then(|place| place.project.as_deref()),
            session: drawer.session.as_ref(),
            context: drawer.context.as_ref(),
            started_at_ms: chat.map(|c| c.created_at.0),
            branch: branch.as_deref(),
            plan: plan.as_ref(),
            pull_requests: chat.map_or(&[][..], |c| c.pull_requests.as_slice()),
            changes: &view.changes,
            can_stop: view.can_stop,
            allowed: conversation
                .and_then(ConversationScreen::session)
                .map_or(&[][..], |session| session.allowed.as_slice()),
            secrets: conversation
                .and_then(ConversationScreen::session)
                .map_or(&[][..], |session| session.secrets.as_slice()),
            now_ms: self.config.clock.now_ms(),
            dev_servers: self.thread_dev_servers(),
            wake_on_pr: conversation.and_then(ConversationScreen::wake_on_pr),
            shown: self.composer.thread_details(),
        }));
        // An imported chat says where it came from, and why it cannot be resumed when it cannot.
        if let (Some(imported), Some(properties)) = (
            chat.and_then(|c| c.imported.as_ref()),
            drawer.properties.as_mut(),
        ) {
            let name = self
                .composer
                .capabilities()
                .iter()
                .find(|driver| driver.id == imported.driver)
                .map_or(imported.driver.as_str(), |driver| driver.name.as_str());
            let mut rows = vec![crate::properties::PropertyRowView::new(
                "Imported from",
                name,
            )];
            if let Some(reason) = imported.history_reason {
                let mut row = crate::properties::PropertyRowView::new(
                    "Resume",
                    conversation::HistoryOnlyBarView::reason_label(reason),
                );
                row.muted = true;
                rows.push(row);
            }
            let at = properties
                .rows
                .iter()
                .position(|row| row.label == "Agent")
                .map_or(properties.rows.len(), |index| index + 1);
            properties.rows.splice(at..at, rows);
        }
    }

    /// [`Self::open_chat`], and for a new thread (`chat_id` of `None`) ask the UI to focus its
    /// composer, even when that new thread is already the one showing.
    /// Whether the conversation on show is the new thread page's: a thread not started, on the
    /// Threads tab (the plan dock has its own).
    fn on_new_thread(&self) -> bool {
        self.conversation_plan.is_none()
            && matches!(self.tab.stack.last(), Some(Route::Chats | Route::Chat))
            && self
                .conversation
                .as_ref()
                .is_some_and(|c| c.chat_id().is_none())
    }

    /// Read the open issues of the repository the new thread starts in, when it changed.
    fn new_thread_sync(&mut self) -> Vec<Effect> {
        let wanted = if self.on_new_thread() && self.composer.setup_loaded() {
            self.composer.start_repository()
        } else {
            None
        };
        if wanted.is_none() && !self.on_new_thread() {
            // Left the page: the next one starts clean (`switch_conversation` resets too).
            let mut effects = self.new_thread.sync(None, self.online());
            effects.extend(self.new_thread.hosts.sync(None, false));
            return effects;
        }
        let mut effects = self.new_thread.sync(wanted, self.online());
        let linked = !self.environments.is_single() && self.online();
        effects.extend(self.new_thread.hosts.sync(wanted, linked));
        effects
    }

    /// `Intent::SetHostWeight`: keep the new weight in the repository's settings.
    fn set_host_weight(
        &mut self,
        repository_id: &str,
        environment: String,
        weight: u8,
    ) -> Vec<Effect> {
        let Ok(repository_id) = repository_id.parse::<RepositoryId>() else {
            return Vec::new();
        };
        let mut weights = match &self.repository_hosts {
            Some((id, weights)) if *id == repository_id => weights.clone(),
            _ => std::collections::BTreeMap::new(),
        };
        weights.insert(environment, weight.min(ot_client::domain::MAX_HOST_WEIGHT));
        // Shown at once; the daemon's answer replaces it.
        self.repository_hosts = Some((repository_id, weights.clone()));
        self.new_thread.hosts.invalidate();
        vec![Effect::SetHostWeights {
            repository_id,
            weights,
        }]
    }

    /// The Hosts card of `id`'s page, while this window holds more than one environment.
    fn repository_hosts_view(
        &self,
        id: RepositoryId,
    ) -> Option<crate::host_choice::RepositoryHostsView> {
        if self.environments.is_single() {
            return None;
        }
        let empty = std::collections::BTreeMap::new();
        let weights = self
            .repository_hosts
            .as_ref()
            .filter(|(held, _)| *held == id)
            .map_or(&empty, |(_, weights)| weights);
        Some(crate::host_choice::hosts_card(
            id,
            weights,
            self.catalog
                .environment()
                .map_or("This computer", |e| e.name.as_str()),
            &self.environments.linked_status(),
        ))
    }

    /// Read the host weights of the repository whose page opened.
    fn repository_hosts_sync(&mut self) -> Vec<Effect> {
        let Some(Route::Repository(id)) = self.tab.stack.last().cloned() else {
            return Vec::new();
        };
        if self.environments.is_single()
            || !self.online()
            || self
                .repository_hosts
                .as_ref()
                .is_some_and(|(held, _)| *held == id)
        {
            return Vec::new();
        }
        self.repository_hosts = Some((id, std::collections::BTreeMap::new()));
        vec![Effect::LoadHostWeights { repository_id: id }]
    }

    /// What the host picker reads of this window's environments.
    fn with_hosts<T>(
        &self,
        read: impl FnOnce(&crate::host_choice::HostPicker, &crate::host_choice::Environments<'_>) -> T,
    ) -> T {
        let running = self
            .chat_list
            .rows()
            .iter()
            .filter(|row| row.running)
            .count();
        let set = &self.environments;
        let linked = |id: &str| set.load_of(id);
        let env = crate::host_choice::Environments {
            primary_id: &self.config.daemon_key,
            primary_name: self
                .catalog
                .environment()
                .map_or("This computer", |e| e.name.as_str()),
            primary_running: u32::try_from(running).unwrap_or(u32::MAX),
            linked: &linked,
            favorites: self.settings.environment_prefs(),
        };
        read(&self.new_thread.hosts, &env)
    }

    fn host_picker_view(&self) -> Option<crate::host_choice::HostPickerView> {
        self.with_hosts(|picker, env| picker.view(env))
    }

    /// The composer learns which secrets the thread it writes to has.
    fn composer_secrets_sync(&mut self) {
        let chat = self.composer.chat_id();
        let conversation = self.conversation.as_ref();
        let session = conversation
            .filter(|c| chat.is_some() && c.chat_id() == chat)
            .and_then(ConversationScreen::thread_secrets);
        self.composer.set_thread_secrets(session);
        self.composer.set_credential_checks(
            self.settings.credential_checks(),
            self.settings.can_check_references(),
        );
    }

    /// `Intent::AddSecret`: the sheet over the composer on screen, or over a new thread's.
    fn add_secret(&mut self) -> Vec<Effect> {
        let composing = self.dock_on_screen().is_some()
            || match self.tab.stack.last() {
                Some(Route::Chat) => true,
                Some(Route::Chats) => self.width == WidthClass::Wide,
                _ => false,
            } && self.conversation.is_some();
        let mut effects = if composing {
            Vec::new()
        } else {
            self.open_chat_focused(None, self.width == WidthClass::Narrow)
        };
        let open = composer::PastedKeysInput::OpenSheet;
        effects.extend(self.composer.update(composer::Event::PastedKeys(open)));
        effects
    }

    /// A send that creates a thread on the new thread page runs where the host picker says: on a
    /// linked environment, in its primary checkout of the repository (plan 01a2a1cb, R12).
    fn route_new_thread_sends(&mut self, effects: &mut [Effect]) {
        if !self.on_new_thread() {
            return;
        }
        let Some(to) = self.with_hosts(|picker, env| picker.destination(env)) else {
            return;
        };
        for effect in effects {
            // Where the message will go: only one with no attachments leaves this daemon.
            if let Effect::PrepareWorktree {
                worktree: Some(worktree),
                environment,
                ..
            } = effect
            {
                if !self.composer.has_attachments() {
                    worktree.repository_id = to.repository_id;
                    worktree.additional_repositories.clear();
                    *environment = Some(to.environment_id.clone());
                }
                continue;
            }
            let Effect::SendChat {
                token,
                chat_id: None,
                settings,
                attachments,
                environment,
                ..
            } = effect
            else {
                continue;
            };
            // An uploaded image lives on this app's own daemon only: such a send stays here.
            if !attachments.is_empty() {
                continue;
            }
            settings.targets = settings.worktree.is_none().then(|| vec![to.checkout_id]);
            if let Some(worktree) = &mut settings.worktree {
                worktree.repository_id = to.repository_id;
                worktree.additional_repositories.clear();
            }
            // These name things of this app's own daemon.
            settings.plan_id = None;
            settings.subject = None;
            settings.browser_profile_id = None;
            *environment = Some(to.environment_id.clone());
            self.new_thread.sent_remotely(*token);
        }
    }

    /// `Intent::StartThreadFromIssue`.
    fn stage_thread_issue(&mut self, key: &str) -> Vec<Effect> {
        if !self.on_new_thread() {
            return Vec::new();
        }
        let Some(prefill) = self.new_thread.stage(key) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        // The issue's own words only fill an empty field: what is typed is kept.
        if self.composer.draft().trim().is_empty() {
            effects.extend(self.composer.update(composer::Event::DraftChanged(prefill)));
        }
        self.composer_focus += 1;
        self.composer_focus_epoch = self.conversation_epoch;
        effects
    }

    /// Save the thread list's grouping and collapsed projects with the composer's preferences
    /// (this device's, plan 01a29439).
    fn remember_chat_list_view(&mut self) -> Vec<Effect> {
        let (grouping, collapsed) = self.chat_list.view_prefs();
        self.composer.remember_chat_list(grouping.key(), collapsed)
    }

    /// `Intent::NewThreadIn`: open a new thread as `OpenChat { chat_id: None }` does, then seed
    /// its workspace. A project seeds its only active repository; several or none seed nothing.
    fn new_thread_in(
        &mut self,
        repository_id: Option<&str>,
        project_id: Option<&str>,
    ) -> Vec<Effect> {
        let repository = repository_id
            .and_then(|id| id.parse::<RepositoryId>().ok())
            .or_else(|| {
                let project = project_id?.parse::<ProjectId>().ok()?;
                let mut active = self
                    .catalog
                    .project_repositories(project)
                    .into_iter()
                    .filter(|r| r.archived_at.is_none());
                match (active.next(), active.next()) {
                    (Some(only), None) => Some(only.id),
                    _ => None,
                }
            });
        let effects = self.open_chat_focused(None, true);
        self.composer.seed_repository(repository);
        effects
    }

    fn open_chat_focused(&mut self, chat_id: Option<String>, push: bool) -> Vec<Effect> {
        let new = chat_id.is_none();
        if new {
            // ⌘N and the Threads tab keep the unseeded default, even over a seeded new thread.
            self.composer.seed_repository(None);
        }
        let effects = self.open_chat(chat_id, push);
        if new {
            self.composer_focus += 1;
            self.composer_focus_epoch = self.conversation_epoch;
        }
        effects
    }

    /// The count the tab shows, from what the app already holds: the plans not finished or dropped
    /// (the Plans list's "Active"), the chats and automations the lists show by default
    /// (not archived or deleted), the projects, and the repositories not archived (what the
    /// list shows until "show archived" is on). Zero and unknown draw nothing.
    fn tab_count(&self, tab: Tab) -> Option<u32> {
        let count = |n: usize| u32::try_from(n).ok();
        match tab {
            Tab::Plans => Some(self.plans.active_total()),
            Tab::Chats => self.chat_list.count(),
            Tab::Automations => self.automations.count(),
            Tab::Projects => count(self.catalog.projects().len()),
            Tab::Repositories => count(
                self.catalog
                    .repositories()
                    .iter()
                    .filter(|r| r.archived_at.is_none())
                    .count(),
            ),
            Tab::Loops => self.loops.active_count(),
            Tab::Skills
            | Tab::Issues
            | Tab::PullRequests
            | Tab::Search
            | Tab::Usage
            | Tab::Settings => None,
        }
        .filter(|n| *n > 0)
    }

    /// The embedding model's download, for a keyword-only notice: only while `notice` is showing
    /// and the model is missing, downloading or failed.
    fn model_offer(&self, notice: bool) -> Option<model_fetch::ModelDownloadView> {
        let view = self.model.view(self.online());
        (notice && view.offer).then_some(view)
    }

    /// `Intent::Refresh`: read the screen on show again. The effects come after an
    /// `Effect::SettleRefresh`, which the driver answers with `Event::RefreshSettled` once they
    /// have all finished; until then the view says `refreshing`.
    fn refresh(&mut self) -> Vec<Effect> {
        self.refresh_generation += 1;
        self.refreshing = true;
        let mut effects = vec![Effect::SettleRefresh {
            generation: self.refresh_generation,
        }];
        effects.extend(self.refresh_effects());
        effects
    }

    /// What `Intent::Refresh` reads again, by the route on show.
    fn refresh_effects(&mut self) -> Vec<Effect> {
        match self.tab.stack.last().cloned() {
            Some(Route::Skill { .. }) => self.skills_intent(RepositorySkillsInput::Rescan),
            Some(Route::Plans) => self.plans.update(plans::Event::Refresh),
            Some(Route::Detail(_) | Route::Task { .. }) => self
                .detail
                .as_mut()
                .map_or_else(Vec::new, |d| d.update(detail::Event::Refresh)),
            Some(Route::Run { .. }) => self
                .run
                .as_mut()
                .map_or_else(Vec::new, |r| r.update(run_screen::Event::Refresh)),
            Some(Route::Projects | Route::Repositories | Route::ProjectEditor) => {
                self.load_catalog()
            }
            Some(Route::Project(_)) => {
                let mut effects = self.load_catalog();
                effects.extend(self.project_intent(projects::Event::Refresh));
                effects
            }
            Some(Route::Repository(_)) => {
                let mut effects = self.load_catalog();
                effects.extend(self.repository_intent(repositories::Event::Refresh));
                effects.extend(self.loop_validation_refresh());
                effects.extend(self.repository_browser_refresh());
                effects.extend(self.shared_actions_reread());
                effects
            }
            Some(Route::Issues | Route::Issue { .. }) => self
                .issues
                .update(issues::Event::Input(IssuesInput::Refresh)),
            Some(Route::Search) => self.search.update(search::Event::Refresh),
            Some(Route::Skills | Route::SkillPage(_)) => {
                let mut effects = self.skill_library_event(skill_library::Event::Refresh);
                effects.extend(self.load_usage_consent());
                effects
            }
            Some(Route::Usage) => self.read_usage(usage::Event::Refresh),
            Some(Route::PullRequests) => self
                .pull_requests
                .update(pull_requests_page::Event::Input(PullRequestsInput::Refresh)),
            Some(Route::PullRequest { .. }) => {
                self.pull_request_event(pull_request_detail::Event::Refresh)
            }
            Some(Route::Loops | Route::LoopDetail(_)) => {
                let mut effects = self.loops.update(loops::Event::Refresh);
                effects.extend(self.plans.update(plans::Event::Refresh));
                effects
            }
            Some(Route::Settings(_)) => self.settings.update(settings::Event::Refresh),
            Some(Route::Chats) => self.chat_list.update(chat_list::Event::Refresh),
            Some(Route::Automations) => self.automations.update(automations::Event::Refresh),
            Some(Route::Automation(_)) => self
                .automation
                .as_mut()
                .map_or_else(Vec::new, |s| s.update(automation_detail::Event::Refresh)),
            Some(Route::AutomationRun { .. }) => self.refresh_automation_run(),
            Some(Route::AutomationRuns(_)) => self.refresh_run_lists(),
            Some(Route::AutomationEditor) => {
                let mut effects = self.load_catalog();
                if self.online() {
                    effects.push(Effect::LoadAutomationSetup);
                }
                effects
            }
            Some(Route::Chat) => self
                .conversation
                .as_mut()
                .map_or_else(Vec::new, |c| c.update(conversation::Event::Refresh)),
            // The page follows its tabs while it shows; nothing to read again.
            Some(Route::Browser(_)) | None => Vec::new(),
        }
    }

    /// The app as a UI should draw it.
    #[must_use]
    pub fn view(&self) -> AppView {
        let connection = self.connection_view();
        let (screen, title) = self.screen_view(&connection);
        let commander = self.commander.is_open().then(|| {
            let mut view =
                self.commander
                    .view_with_tabs(&self.commands_for(&screen, &connection), |target| {
                        let target = commander_result_target(target)?;
                        if let Some((position, id)) = self.tab_showing(&target) {
                            return Some(commander::CommanderOpenTabView {
                                tab_id: id.to_string(),
                                window: None,
                                label: format!("Tab {position} · switch"),
                            });
                        }
                        let (window, position) = self.window_showing(&target)?;
                        Some(commander::CommanderOpenTabView {
                            tab_id: position.to_string(),
                            window: Some(window),
                            label: "Other window · switch".to_owned(),
                        })
                    });
            view.model_download = self.model_offer(view.search_mode_note.is_some());
            if self.window_group {
                view.hints.push(commander::new_window_hint());
            }
            view
        });
        let tab = self.tab.stack.first().map_or(Tab::Plans, Route::tab);
        let problem = self.screen_problem();
        let open_tabs = self.open_tabs_view();
        let window_title = self.window_title(&open_tabs);
        let (toasts, toast_overflow) = self.toast_views();
        AppView {
            update_available: self.settings.update_available(),
            host_warning: self.host_notices.warning(),
            host_stop: self.host_notices.confirm_view(),
            shared_action: self.shared_action_view(),
            toasts,
            toast_overflow,
            live_plans: self.live_plans.view(self.open_plan()),
            live_threads: self.live_threads.view_merged(
                self.selected_chat(),
                self.environments.shows_primary(),
                &self.environments.listed(),
            ),
            environments: self.environments.switcher(
                self.catalog
                    .environment()
                    .map_or("This computer", |e| e.name.as_str()),
                self.live_threads.len(),
                self.settings.environment_prefs(),
            ),
            loops: {
                let mut view = self.loops.view();
                if matches!(
                    self.tab.stack.last(),
                    Some(Route::Loops | Route::LoopDetail(_))
                ) {
                    let mut plans = self.plans.view();
                    self.loops.decorate(&mut plans);
                    view.plan_choices = LoopsModel::plan_choices(&plans.rows);
                }
                view
            },
            screen,
            title,
            tab,
            sidebar_tab: self.tab.stack.last().map_or(tab, Route::tab),
            tabs: Tab::ORDER
                .into_iter()
                .map(|tab| TabEntry {
                    tab,
                    count: self.tab_count(tab),
                    alert: match tab {
                        Tab::Chats => self.chat_list.needs_you_note(),
                        Tab::Projects => {
                            crate::projects::needs_setup_note(&self.catalog.projects())
                        }
                        Tab::Skills => self.skill_library.badge(),
                        _ => None,
                    },
                })
                .collect(),
            open_tabs,
            can_go_back: self.tab.stack.len() > 1,
            can_go_history_back: self.tab.history.can_go_back(),
            can_go_forward: self.tab.history.can_go_forward(),
            page_scroll: self.page_scroll,
            connection,
            refreshing: self.refreshing,
            problem,
            import_card: self.settings.import_card(),
            welcome: self.welcome_view().map(Box::new),
            commander,
            theme_picker: self.theme_picker,
            sidebar_hidden: self.sidebar_hidden,
            sidebar_width: self.sidebar_width,
            window_title,
            terminal_panel: self.terminal_panel_view(),
            action_chords: self.action_chords(),
            toolbar: self.toolbar_view(),
            context_attach: self
                .context_attach
                .as_ref()
                .map(|dialog| dialog.view(&self.catalog, self.online())),
            feedback: self
                .feedback
                .sheet()
                .map(crate::feedback::FeedbackSheet::view),
            attachment_preview: self.preview.view().map(|mut preview| {
                (preview.can_mark_up, preview.can_revert) = self.composer.markup_offer(&preview.id);
                preview
            }),
            markup: self.composer.markup_view(),
            beside: None,
        }
    }

    /// A repository's page, with what the settings and actions models add.
    fn repository_view(&self, id: RepositoryId) -> RepositoryDetailView {
        let now = self.config.clock.now_ms();
        let mut view = match self.repository.as_ref().filter(|r| r.repository_id() == id) {
            Some(screen) => screen.view(&self.catalog, self.repositories.list(), now),
            None => {
                RepositoryDetailScreen::new(id).view(&self.catalog, self.repositories.list(), now)
            }
        };
        view.mcp = self.settings.mcp_repository_view(id);
        view.properties.issue_tracker = self.settings.issue_tracker_label(id);
        view.refresh_meta();
        view.actions = self.actions_settings_view(id);
        view.loop_validation = self.loop_validation_view(id);
        view.browser_sites = self.repository_browser_view(id);
        view.project_config = self.project_config_view(id);
        view.hosts = self.repository_hosts_view(id);
        self.apply_row_details(&mut view.threads.rows);
        self.fill_skills(&mut view, id);
        view
    }

    /// The skills parts of a repository's page and of a skill's screen.
    fn fill_skills(&self, view: &mut RepositoryDetailView, id: RepositoryId) {
        let Some(screen) = self
            .repo_skills
            .as_ref()
            .filter(|s| s.repository_id() == id)
        else {
            return;
        };
        let visibility = self.settings.skill_visibility();
        let block = self.settings.skills_block();
        let now = self.config.clock.now_ms();
        view.skills = screen.list_view(visibility, block.as_deref(), now);
        view.skills_card = screen.card_view(visibility);
        if let Some(tab) = view
            .tabs
            .iter_mut()
            .find(|t| t.tab == repositories::RepositoryTab::Skills)
        {
            tab.count = screen.count();
        }
        if matches!(self.tab.stack.last(), Some(Route::Skill { repository_id, .. }) if *repository_id == id)
        {
            view.skill = screen.detail_view(visibility, block.as_deref(), &view.name, now);
            if let Some(skill) = &view.skill {
                view.toolbar = skill.toolbar.clone();
            }
        }
    }

    /// [`AppView::toolbar`]: the plan detail's or the run's, while it is on top.
    fn toolbar_view(&self) -> Option<RouteToolbarView> {
        match self.tab.stack.last() {
            Some(Route::Detail(id)) => self
                .detail
                .as_ref()
                .filter(|d| d.plan_id() == *id)
                .map(PlanDetailScreen::toolbar)
                .map(|mut bar| {
                    // Every slot taken: Start loop queues, and says so.
                    if let (Some(tip), Some(primary)) =
                        (self.loops.full_slots_tip(), bar.primary.as_mut())
                        && primary.action.enabled()
                        && primary.action.intent == Intent::StartRun
                        && primary.action.label == crate::plan_layout::primary_label(None)
                    {
                        primary.action.label = "Queue".to_owned();
                        primary.action.tooltip = Some(tip);
                    }
                    bar
                }),
            Some(Route::Run { .. }) => self.run_on_top().map(RunScreen::toolbar),
            Some(Route::Project(id)) => Some(
                match self.project.as_ref().filter(|p| p.project_id() == *id) {
                    Some(screen) => screen.view(
                        &self.catalog,
                        &self.projects_list,
                        self.config.clock.now_ms(),
                    ),
                    None => ProjectDetailScreen::new(*id).view(
                        &self.catalog,
                        &self.projects_list,
                        self.config.clock.now_ms(),
                    ),
                }
                .toolbar,
            ),
            Some(
                Route::Repository(id)
                | Route::Skill {
                    repository_id: id, ..
                },
            ) => Some(self.repository_view(*id).toolbar),
            Some(Route::SkillPage(name)) => Some(self.skill_page_view(name).toolbar),
            Some(Route::Task { plan_id, task_id }) => self
                .detail
                .as_ref()
                .filter(|d| d.plan_id() == *plan_id)
                .map(|d| task::toolbar(d, *task_id)),
            Some(Route::Automation(id)) => Some(self.automation_detail_view(*id).toolbar),
            Some(Route::AutomationRun {
                automation_id,
                run_id,
            }) => Some(self.automation_run_view(*automation_id, *run_id).toolbar),
            Some(Route::AutomationRuns(filter)) => Some(self.automation_runs_view(filter).toolbar),
            _ => None,
        }
    }

    /// [`AppView::problem`]: what the screen on top failed to refresh, with the reason.
    fn screen_problem(&self) -> Option<ScreenProblem> {
        match self.tab.stack.last() {
            Some(Route::Plans) | None => self.plans.error().map(ScreenProblem::refresh_failed),
            _ => None,
        }
    }

    /// [`AppView::window_title`]: the active tab's title (`open_tabs`), the focused chat's state
    /// from the sidebar's rows, which follow the daemon's `chatChanged` stream, and the count of
    /// the other chats that wait on the user.
    fn window_title(&self, open_tabs: &OpenTabsView) -> String {
        let tab_title = open_tabs
            .tabs
            .iter()
            .find(|tab| tab.active)
            .map_or("", |tab| tab.title.as_str());
        let focused = self.open_chat_id();
        let item = focused.and_then(|id| self.chat_list.chat(id));
        let others = self
            .chat_list
            .rows()
            .iter()
            .filter(|row| Some(row.chat.id) != focused && row.attention.is_waiting())
            .count();
        let attention = item.map_or(ChatAttention::Idle, |item| item.attention);
        crate::window_title::window_title(tab_title, attention, others)
    }

    /// The screen on top, and its title.
    fn screen_view(&self, connection: &ConnectionView) -> (ScreenView, String) {
        let route = self.tab.stack.last().cloned().unwrap_or(Route::Plans);
        match &route {
            Route::Plans => (
                ScreenView::Plans {
                    view: {
                        let mut view = self
                            .plans
                            .view_in(&self.catalog, &self.commander.prefs().projects);
                        self.loops.decorate(&mut view);
                        view
                    },
                },
                "Plans".to_owned(),
            ),
            Route::Detail(plan_id) => {
                let mut view = match self.detail.as_ref().filter(|d| d.plan_id() == *plan_id) {
                    Some(screen) => screen.view(),
                    // The split's other pane on a plan that is not loaded.
                    None => {
                        let mut screen = PlanDetailScreen::new(*plan_id);
                        if let Some((_, tab)) = self.tab.plan_tab.filter(|(id, _)| id == plan_id) {
                            screen.update(detail::Event::TabPicked(tab));
                        }
                        screen.view()
                    }
                };
                view.inspector_open = self.composer.inspector_open(self.inspector_width());
                view.dock = self.dock_view(*plan_id, None);
                view.queue_chip = self.plans.row(*plan_id).and_then(|row| {
                    let state = crate::plan_state::plan_state(row);
                    (state.kind == crate::plan_state::PlanStateKind::Queued).then_some(
                        detail::QueueChipView {
                            label: state.note,
                            stack_id: state.queue_stack,
                        },
                    )
                });
                crate::plan_layout::set_chat_count(&mut view.tabs, view.dock.message_count);
                let title = view.title.clone();
                (ScreenView::PlanDetail { view }, title)
            }
            Route::Task { plan_id, task_id } => {
                let mut view = match self.detail.as_ref().filter(|d| d.plan_id() == *plan_id) {
                    Some(screen) => task::view(screen, *task_id, &self.task_panel),
                    None => {
                        task::view(&PlanDetailScreen::new(*plan_id), *task_id, &self.task_panel)
                    }
                };
                view.inspector_open = self.composer.inspector_open(self.inspector_width());
                view.dock = self.dock_view(*plan_id, Some(*task_id));
                let title = view.title.clone();
                (ScreenView::TaskDetail { view }, title)
            }
            Route::Run { plan_id, .. } => {
                let screen = self.run.as_ref().filter(|r| r.plan_id() == *plan_id);
                let mut view = screen.map_or_else(
                    || RunScreen::new(*plan_id, None, self.config.poll_interval).view(),
                    RunScreen::view,
                );
                view.agent_tabs = self.agent_tabs_run_view(view.run_id.as_deref());
                (ScreenView::Run { view }, "Run".to_owned())
            }
            Route::Projects => {
                let mut view = projects::list_view(
                    &self.catalog,
                    &self.projects_list,
                    self.online(),
                    self.config.clock.now_ms(),
                );
                view.add = self.add.view();
                (ScreenView::Projects { view }, "Projects".to_owned())
            }
            Route::Project(id) => {
                let view = match self.project.as_ref().filter(|p| p.project_id() == *id) {
                    Some(screen) => screen.view(
                        &self.catalog,
                        &self.projects_list,
                        self.config.clock.now_ms(),
                    ),
                    None => ProjectDetailScreen::new(*id).view(
                        &self.catalog,
                        &self.projects_list,
                        self.config.clock.now_ms(),
                    ),
                };
                let mut view = view;
                if let Some(threads) = view.threads.as_mut() {
                    self.apply_row_details(&mut threads.rows);
                }
                self.loops.decorate_project(&mut view);
                let title = view.name.clone();
                (ScreenView::ProjectDetail { view }, title)
            }
            Route::ProjectEditor => {
                let (view, title) = match &self.editor {
                    Some(editor) => (editor.view(false), editor.title()),
                    None => (
                        ProjectEditorScreen::create(0).view(false),
                        "New project".to_owned(),
                    ),
                };
                (ScreenView::ProjectEditor { view }, title)
            }
            Route::Repositories => {
                let mut view = self.repositories.view(
                    &self.catalog,
                    self.online(),
                    self.config.clock.now_ms(),
                );
                view.add = self.add.view();
                (ScreenView::Repositories { view }, "Repositories".to_owned())
            }
            Route::Repository(id) => {
                let view = self.repository_view(*id);
                let title = view.name.clone();
                (ScreenView::RepositoryDetail { view }, title)
            }
            Route::Skill { repository_id, .. } => {
                let view = self.repository_view(*repository_id);
                let title = view
                    .skill
                    .as_ref()
                    .map_or_else(|| view.name.clone(), |skill| skill.name.clone());
                (ScreenView::RepositoryDetail { view }, title)
            }
            Route::Skills => {
                let view = self
                    .skill_library
                    .list_view(&self.catalog, self.config.clock.now_ms());
                (ScreenView::Skills { view }, "Skills".to_owned())
            }
            Route::SkillPage(name) => {
                let view = self.skill_page_view(name);
                (ScreenView::SkillPage { view }, name.clone())
            }
            Route::Issues | Route::Issue { .. } => {
                let mut view = self.issues.view();
                self.fill_issue_links(&mut view);
                let title = view
                    .detail
                    .as_ref()
                    .map_or_else(|| "Issues".to_owned(), |d| d.display_key.clone());
                (ScreenView::Issues { view }, title)
            }
            Route::Search => (
                ScreenView::Search {
                    view: {
                        let mut view = self.search.view();
                        view.model_download = self.model_offer(view.lexical_notice.is_some());
                        view
                    },
                },
                "Search".to_owned(),
            ),
            Route::PullRequest {
                repository_id,
                number,
            } => {
                let view = self.pull_request_view(*repository_id, *number);
                let title = format!("{} #{number}", view.repository);
                (ScreenView::PullRequest { view }, title)
            }
            Route::PullRequests => (
                ScreenView::PullRequests {
                    view: self.pull_requests_view(),
                },
                "Pull requests".to_owned(),
            ),
            Route::Usage => (
                ScreenView::Usage {
                    view: self.usage_view(),
                },
                "Usage".to_owned(),
            ),
            Route::Loops => (ScreenView::Loops, "Loops".to_owned()),
            Route::LoopDetail(key) => (
                ScreenView::LoopDetail,
                self.loops
                    .stack_title(*key)
                    .unwrap_or_else(|| "Loop".to_owned()),
            ),
            Route::Settings(_) => {
                let mut view = self.settings.view((
                    &connection.label,
                    connection.tone,
                    connection.detail.as_deref(),
                ));
                view.live_markdown = self.composer.live_markdown();
                view.announcements = self.composer.announcements();
                view.suggest_prompts = self.composer.suggest_prompts();
                view.steer_follow_ups = self.composer.steer_follow_ups();
                view.threads.auto_open_changes = self.composer.auto_open_changes();
                view.threads.strip_agent_credits = !self.composer.keep_agent_credits();
                view.snap_shots = self.snap_shots.view(self.composer.snap_shots());
                view.model = self.model.view(self.online());
                (ScreenView::Settings { view }, "Settings".to_owned())
            }
            Route::Chats => (
                ScreenView::ChatList {
                    view: self.chat_list_view(),
                    selected: self.conversation_view(),
                },
                "Threads".to_owned(),
            ),
            Route::Automations => (
                ScreenView::Automations {
                    view: self.automations_view(),
                },
                "Automations".to_owned(),
            ),
            Route::Automation(id) => {
                let view = self.automation_detail_view(*id);
                let title = view.name.clone();
                let list = self.automations_view();
                (ScreenView::AutomationDetail { view, list }, title)
            }
            Route::AutomationRun {
                automation_id,
                run_id,
            } => {
                let view = self.automation_run_view(*automation_id, *run_id);
                let title = view.name.clone();
                let list = self.automations_view();
                (ScreenView::AutomationDetail { view, list }, title)
            }
            Route::AutomationRuns(filter) => (
                ScreenView::AutomationRuns {
                    view: self.automation_runs_view(filter),
                },
                filter.title(),
            ),
            Route::AutomationEditor => {
                let (view, title) = match &self.automation_editor {
                    Some(editor) => (editor.view(), editor.title()),
                    None => (
                        AutomationEditorScreen::create(
                            self.config.clock.clone(),
                            self.timezone.clone(),
                        )
                        .view(),
                        "New automation".to_owned(),
                    ),
                };
                let below = self
                    .tab
                    .stack
                    .len()
                    .checked_sub(2)
                    .and_then(|i| self.tab.stack.get(i));
                let detail = match below {
                    Some(Route::Automation(id)) => Some(self.automation_detail_view(*id)),
                    _ => None,
                };
                let list = self.automations_view();
                (ScreenView::AutomationEditor { view, list, detail }, title)
            }
            Route::Chat => {
                let view = self.conversation_view().unwrap_or_else(|| {
                    self.chat_view(
                        ConversationScreen::new(None, None).view(None, self.composer_view(false)),
                        self.config.home.as_deref(),
                    )
                });
                let title = view.title.clone();
                // Neither UI draws the list under an open thread (Dioxus reads only `can_write`
                // there), and its rows crossed the FFI on every push: send it without them.
                let mut list = self.chat_list_view();
                list.sections.clear();
                (ScreenView::Chat { view, list }, title)
            }
            Route::Browser(page_id) => {
                let title = self.browser_page_title(*page_id);
                let page_id = page_id.to_string();
                let mut view = self.browser_pane_view(Some(&page_id));
                // Outside any thread: its empty page says so.
                if view.empty_message.is_some() {
                    view.empty_message = Some(BROWSER_PAGE_EMPTY.to_owned());
                }
                (ScreenView::Browser { page_id, view }, title)
            }
        }
    }
}

/// What a Browser page is called with no page to name it after (plan 01a27bad).
pub const BROWSER_PAGE_TITLE: &str = "Browser";

/// What an empty Browser page says.
const BROWSER_PAGE_EMPTY: &str = "Type an address or search above to open a page.";

/// A `u32` index from an intent as a `usize`; one that does not fit can match nothing.
fn index_of(index: u32) -> usize {
    usize::try_from(index).unwrap_or(usize::MAX)
}

fn in_stack(stack: &[Route], pred: impl Fn(&Route) -> bool) -> bool {
    stack.iter().any(pred)
}

/// The route of the repository or project `event` says is gone, if it says so.
fn deleted_route(event: &Event) -> Option<Route> {
    match event {
        Event::RepositoryWritten {
            repository_id,
            outcome: Ok(None),
        } => Some(Route::Repository(*repository_id)),
        Event::ProjectWritten {
            project_id,
            outcome: Ok(None),
        } => Some(Route::Project(*project_id)),
        Event::EntityChanged(changed) => match changed.change {
            Change::RepositoryDeleted(id) => Some(Route::Repository(id)),
            Change::ProjectDeleted(id) => Some(Route::Project(id)),
            _ => None,
        },
        _ => None,
    }
}

/// How many earlier stacks the history keeps.
const HISTORY_CAP: usize = 100;

/// Browser-style navigation history: whole stacks, so going back crosses tabs and lands on the
/// screen that was open there. In memory only; a new launch starts with none.
///
/// A stack that ends in the project editor is never kept (the editor's state is gone once it is
/// left), consecutive equal stacks collapse, and a deleted repository or project takes every
/// stack showing it with it.
#[derive(Debug, Default)]
struct History {
    back: Vec<HistoryEntry>,
    forward: Vec<HistoryEntry>,
    /// The event being applied moved through the history, so its stack change is not recorded.
    moved: bool,
    /// The event being applied went back to a page: where that page was scrolled when it was
    /// left. Going forward restores none, so the page starts at its top.
    restored_scroll: Option<i32>,
}

/// One step of the history: the screens, how far the top one was scrolled when it was left, and
/// the tab a plan on top showed, so each plan tab picked is a step of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HistoryEntry {
    stack: Vec<Route>,
    scroll: i32,
    plan_tab: Option<PlanTab>,
}

/// Where a tab stands, as the history compares it: its screens and the tab of a plan on top.
type Place<'a> = (&'a [Route], Option<PlanTab>);

impl History {
    fn revisitable(stack: &[Route]) -> bool {
        !stack.is_empty() && stack.last() != Some(&Route::ProjectEditor)
    }

    fn push(
        list: &mut Vec<HistoryEntry>,
        stack: Vec<Route>,
        scroll: i32,
        plan_tab: Option<PlanTab>,
    ) {
        if Self::revisitable(&stack)
            && list
                .last()
                .is_none_or(|last| last.stack != stack || last.plan_tab != plan_tab)
        {
            list.push(HistoryEntry {
                stack,
                scroll,
                plan_tab,
            });
            if list.len() > HISTORY_CAP {
                list.remove(0);
            }
        }
    }

    /// The navigation replaces what is on show (another page of Settings): it is no step back,
    /// and what was forward no longer follows from it.
    fn replace_current(&mut self) {
        self.forward.clear();
        self.moved = true;
    }

    /// The stack was `previous` (its plan on `plan_tab`), scrolled to `scroll`, before a
    /// navigation: remember it and forget anything forward.
    fn record(&mut self, previous: Vec<Route>, scroll: i32, plan_tab: Option<PlanTab>) {
        Self::push(&mut self.back, previous, scroll, plan_tab);
        self.forward.clear();
    }

    /// The step to go back to from `current` (scrolled to `scroll`), which becomes the way
    /// forward. Where that step was scrolled is left in `restored_scroll`.
    fn back(&mut self, current: Place<'_>, scroll: i32) -> Option<HistoryEntry> {
        let entry = Self::pop(&mut self.back, current)?;
        Self::push(&mut self.forward, current.0.to_vec(), scroll, current.1);
        self.moved = true;
        self.restored_scroll = Some(entry.scroll);
        Some(entry)
    }

    /// The step to go forward to from `current` (scrolled to `scroll`), which becomes the way
    /// back. The page it lands on starts at its top.
    fn forward(&mut self, current: Place<'_>, scroll: i32) -> Option<HistoryEntry> {
        let entry = Self::pop(&mut self.forward, current)?;
        Self::push(&mut self.back, current.0.to_vec(), scroll, current.1);
        self.moved = true;
        Some(entry)
    }

    /// The newest entry of `list` that is somewhere other than `current`.
    fn pop(list: &mut Vec<HistoryEntry>, current: Place<'_>) -> Option<HistoryEntry> {
        while let Some(entry) = list.pop() {
            if (entry.stack.as_slice(), entry.plan_tab) != current {
                return Some(entry);
            }
        }
        None
    }

    fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// `route` is gone: drop every stack showing it.
    fn forget(&mut self, route: &Route) {
        for list in [&mut self.back, &mut self.forward] {
            list.retain(|entry| !entry.stack.contains(route));
            list.dedup_by(|a, b| a.stack == b.stack && a.plan_tab == b.plan_tab);
        }
    }
}

/// The least sidebar width, in unscaled points: the `--ot-layout-sidebar` token.
pub const SIDEBAR_MIN: u32 = 188;
/// The greatest sidebar width, in unscaled points: the `--ot-layout-sidebar-max` token.
pub const SIDEBAR_MAX: u32 = 420;
/// Dragging the sidebar's edge below this width (unscaled points) hides it, as ⌘B does.
pub const SIDEBAR_HIDE_BELOW: u32 = 120;

/// A width kept within [`SIDEBAR_MIN`] and [`SIDEBAR_MAX`].
fn clamp_sidebar_width(width: u32) -> u32 {
    width.clamp(SIDEBAR_MIN, SIDEBAR_MAX)
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{RunStatus, WorkStatus};

    use ot_client::{ResolvedItem, ResolvedKind};
    use uuid::Uuid;

    use super::*;
    use crate::common::Tone;
    use crate::repositories::RepositoryTab;
    use crate::testing::{plan, run, task};
    use crate::toasts::{RetryTarget, Toast, ToastAction, ToastLink};

    #[test]
    fn bottom_bar_and_overflow_split_the_tab_order() {
        assert_eq!(
            Tab::bar(),
            [Tab::Chats, Tab::Plans, Tab::Loops, Tab::Automations]
        );
        assert_eq!(Tab::bar().len(), Tab::BOTTOM_BAR_SLOTS);
        let joined: Vec<Tab> = Tab::bar().iter().chain(Tab::overflow()).copied().collect();
        assert_eq!(joined, Tab::ORDER);
        assert_eq!(Tab::overflow().first(), Some(&Tab::Projects));
        assert_eq!(Tab::overflow().last(), Some(&Tab::Settings));
    }

    fn app() -> App {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app
    }

    fn screen_name(app: &App) -> &'static str {
        match app.view().screen {
            ScreenView::Plans { .. } => "plans",
            ScreenView::PlanDetail { .. } => "detail",
            ScreenView::TaskDetail { .. } => "task",
            ScreenView::Run { .. } => "run",
            ScreenView::Projects { .. } => "projects",
            ScreenView::ProjectDetail { .. } => "project",
            ScreenView::ProjectEditor { .. } => "project editor",
            ScreenView::Repositories { .. } => "repositories",
            ScreenView::RepositoryDetail { .. } => "repository",
            ScreenView::Issues { view } if view.detail.is_some() => "issue",
            ScreenView::Issues { .. } => "issues",
            ScreenView::Search { .. } => "search",
            ScreenView::PullRequests { .. } => "pull requests",
            ScreenView::PullRequest { .. } => "pull request",
            ScreenView::Usage { .. } => "usage",
            ScreenView::Skills { .. } => "skills",
            ScreenView::SkillPage { .. } => "skill",
            ScreenView::Loops => "loops",
            ScreenView::LoopDetail => "loop",
            ScreenView::Settings { .. } => "settings",
            ScreenView::ChatList { .. } => "chats",
            ScreenView::Chat { .. } => "chat",
            ScreenView::Automations { .. } => "automations",
            ScreenView::AutomationDetail { .. } => "automation",
            ScreenView::AutomationEditor { .. } => "automation-editor",
            ScreenView::AutomationRuns { .. } => "automation-runs",
            ScreenView::Browser { .. } => "browser",
        }
    }

    /// The effects of `intent`, without the palette's recents being written (opening a plan or
    /// task records it; `commander_*` tests below cover that).
    fn intent(app: &mut App, intent: Intent) -> Vec<Effect> {
        let mut effects = app.update(Event::Intent(intent));
        effects.retain(|e| !matches!(e, Effect::SaveCommanderPrefs { .. }));
        effects
    }

    #[test]
    fn review_opens_the_changes_and_a_line_comment_joins_the_draft_with_its_file_and_line() {
        use ot_client::domain::{ChatId, CheckoutId, RepositoryId};
        use ot_client::{
            ChatChanges, DiffHunk, DiffLine, DiffLineKind, FileChangeKind, FileDiff, RepoChanges,
            RepoDiff,
        };

        let mut app = app();
        let chat = ChatId::new_v7();
        intent(
            &mut app,
            Intent::ReviewChat {
                chat_id: chat.to_string(),
            },
        );
        let ScreenView::Chat { view, .. } = app.view().screen else {
            panic!("expected the chat screen");
        };
        assert!(view.changes.open, "Review opens the changes review");

        let file = FileDiff {
            path: "src/lib.rs".to_owned(),
            original_path: None,
            kind: FileChangeKind::Modified,
            binary: false,
            additions: 1,
            deletions: 0,
            hunks: vec![DiffHunk {
                old_start: 40,
                old_lines: 1,
                new_start: 40,
                new_lines: 2,
                header: "@@ -40 +40,2 @@".to_owned(),
                lines: vec![
                    DiffLine {
                        kind: DiffLineKind::Context,
                        text: "fn run() {".to_owned(),
                        no_newline_at_eof: false,
                    },
                    DiffLine {
                        kind: DiffLineKind::Added,
                        text: "    start();".to_owned(),
                        no_newline_at_eof: false,
                    },
                ],
            }],
            submodule: false,
            fingerprint: "fp".to_owned(),
            looked_at: false,
        };
        let group = RepoChanges {
            repository_id: RepositoryId::new_v7(),
            checkout_id: Some(CheckoutId::new_v7()),
            path: "/w".to_owned(),
            name: "apex".to_owned(),
            branch: Some("main".to_owned()),
            upstream: None,
            ahead: 0,
            behind: 0,
            is_submodule: false,
            parent_checkout_id: None,
            diff: RepoDiff {
                base_ref: "abc".to_owned(),
                files: vec![file],
                truncated: false,
                note: None,
            },
            pull_request: None,
            error: None,
        };
        let generation = 1;
        app.update(Event::Conversation(conversation::Event::Changes {
            chat_id: Some(chat),
            event: crate::chat_changes::Event::Loaded {
                generation,
                outcome: Ok(ChatChanges {
                    groups: vec![group],
                    ..Default::default()
                }),
            },
        }));
        let ScreenView::Chat { view, .. } = app.view().screen else {
            panic!("expected the chat screen");
        };
        assert!(
            view.changes.review.is_some() && !view.drawer_open,
            "the open review takes the drawer's side of the window"
        );
        app.update(Event::Composer(composer::Event::DraftChanged(
            "Fix this please".to_owned(),
        )));
        intent(
            &mut app,
            Intent::Changes {
                input: crate::chat_changes::ChangesInput::PickCommentLine { hunk: 0, line: 1 },
            },
        );
        intent(
            &mut app,
            Intent::Changes {
                input: crate::chat_changes::ChangesInput::SetCommentText {
                    text: "Why start here?".to_owned(),
                },
            },
        );
        intent(
            &mut app,
            Intent::Changes {
                input: crate::chat_changes::ChangesInput::SubmitComment,
            },
        );
        // The comment is a chip, its token where the caret was.
        assert_eq!(app.composer.draft(), "Fix this please [Comment 1] ");
        let chips = app.composer.view(false).context_chips;
        assert_eq!(
            chips
                .iter()
                .map(|c| (c.title.as_str(), c.comment.as_deref()))
                .collect::<Vec<_>>(),
            [("lib.rs:41", Some("Why start here?"))]
        );
        // The question is asked in the chat: the thread is back on it, the composer focused.
        let ScreenView::Chat { view, .. } = app.view().screen else {
            panic!("expected the chat screen");
        };
        assert_eq!(view.changes.pane, crate::chat_changes::ThreadPane::Chat);
        assert!(view.changes.review.is_none());
        assert_ne!(view.focus_composer, 0);
    }

    #[test]
    fn an_agents_device_floats_over_its_thread_and_docks_beside_it() {
        use crate::chat_changes::{SidePane, ThreadPane};
        use crate::devices_pane::{DeviceFloatInput, DevicesPaneEvent, DevicesPaneInput};
        use ot_client::domain::ChatId;
        use ot_client::{HostDeviceAgentUse, HostDeviceKind, HostDeviceTab, HostDeviceTabs};

        let chat = |app: &App| match app.view().screen {
            ScreenView::Chat { view, .. } => view,
            _ => panic!("expected the chat screen"),
        };
        let mut app = app();
        let chat_id = ChatId::new_v7();
        let id = chat_id.to_string();
        intent(
            &mut app,
            Intent::OpenChat {
                chat_id: Some(id.clone()),
            },
        );
        let float = |app: &mut App, input| {
            let input = DevicesPaneInput::Float { input };
            let chat_id = Some(id.clone());
            intent(app, Intent::DevicesPane { chat_id, input });
        };
        float(&mut app, DeviceFloatInput::Watch);
        let tabs = HostDeviceTabs {
            chat_id,
            tabs: vec![HostDeviceTab {
                device_id: "ios:A".to_owned(),
                name: "iPhone 17".to_owned(),
                kind: HostDeviceKind::IosSimulator,
                selected: true,
                agent: Some(HostDeviceAgentUse { held: false }),
            }],
        };
        let first = tabs.clone();
        app.update(Event::DevicesPane(DevicesPaneEvent::Tabs(tabs.clone())));
        let view = chat(&app);
        assert_eq!(view.changes.pane, ThreadPane::Chat);
        assert!(view.devices.floating.is_some());

        float(&mut app, DeviceFloatInput::Dock);
        let view = chat(&app);
        assert_eq!(view.changes.pane, SidePane::Devices.split());
        assert_eq!(view.devices.floating, None);

        // Another thread, with the setting on the pane: it opens by itself.
        let second = ChatId::new_v7();
        app.devices_pane_set_float(false);
        intent(
            &mut app,
            Intent::OpenChat {
                chat_id: Some(second.to_string()),
            },
        );
        let input = DevicesPaneInput::Float {
            input: DeviceFloatInput::Watch,
        };
        let watching = Some(second.to_string());
        intent(
            &mut app,
            Intent::DevicesPane {
                chat_id: watching,
                input,
            },
        );
        let tabs = HostDeviceTabs {
            chat_id: second,
            tabs: tabs.tabs,
        };
        app.update(Event::DevicesPane(DevicesPaneEvent::Tabs(tabs)));
        let view = chat(&app);
        assert_eq!(view.changes.pane, SidePane::Devices.split());
        assert_eq!(view.devices.floating, None);
        app.devices_pane_set_float(true);
        intent(
            &mut app,
            Intent::OpenChat {
                chat_id: Some(id.clone()),
            },
        );
        float(&mut app, DeviceFloatInput::Watch);
        app.update(Event::DevicesPane(DevicesPaneEvent::Tabs(first.clone())));

        // On a phone's layout the button takes over, and opens the pane at full width.
        let set_pane = |app: &mut App, pane| {
            let input = crate::chat_changes::ChangesInput::SetPane { pane };
            intent(app, Intent::Changes { input });
        };
        set_pane(&mut app, ThreadPane::Chat);
        assert_eq!(chat(&app).devices.button, None);
        app.update(Event::Intent(Intent::SetWidthClass {
            width: WidthClass::Narrow,
        }));
        assert!(chat(&app).devices.button.is_some());
        float(&mut app, DeviceFloatInput::OpenPane);
        assert_eq!(chat(&app).changes.pane, ThreadPane::Devices);
    }

    #[test]
    fn each_thread_remembers_its_view_and_a_narrow_window_shows_a_split_as_changes() {
        use crate::chat_changes::{ChangesInput, SidePane, ThreadPane};
        use ot_client::domain::ChatId;

        let pane = |app: &App| match app.view().screen {
            ScreenView::Chat { view, .. } => (view.changes.pane, view.changes.can_split),
            _ => panic!("expected the chat screen"),
        };
        let mut app = app();
        let (first, second) = (ChatId::new_v7(), ChatId::new_v7());
        let open = |app: &mut App, chat: ChatId| {
            intent(
                app,
                Intent::OpenChat {
                    chat_id: Some(chat.to_string()),
                },
            );
        };
        open(&mut app, first);
        assert_eq!(pane(&app), (ThreadPane::Chat, true));
        intent(
            &mut app,
            Intent::Changes {
                input: ChangesInput::SetPane {
                    pane: SidePane::Changes.split(),
                },
            },
        );
        open(&mut app, second);
        assert_eq!(
            pane(&app).0,
            ThreadPane::Chat,
            "another thread starts on Chat"
        );
        intent(
            &mut app,
            Intent::Changes {
                input: ChangesInput::SetPane {
                    pane: ThreadPane::Changes,
                },
            },
        );
        open(&mut app, first);
        assert_eq!(pane(&app), (SidePane::Changes.split(), true));
        open(&mut app, second);
        assert_eq!(pane(&app).0, ThreadPane::Changes);

        open(&mut app, first);
        app.update(Event::Intent(Intent::SetWidthClass {
            width: WidthClass::Narrow,
        }));
        assert_eq!(pane(&app), (ThreadPane::Changes, false));

        // A browser split, likewise, shows the browser alone.
        intent(
            &mut app,
            Intent::Changes {
                input: ChangesInput::SetPane {
                    pane: SidePane::Browser.split(),
                },
            },
        );
        assert_eq!(pane(&app), (ThreadPane::Browser, false));
    }

    #[test]
    fn open_url_opens_web_links_only_and_run_intents_off_the_run_screen_do_nothing() {
        let mut app = app();
        let web = "https://example.com/pr/1".to_owned();
        assert_eq!(
            intent(&mut app, Intent::OpenUrl { url: web.clone() }),
            [Effect::OpenUrl { url: web }]
        );
        for url in ["file:///etc/passwd", "javascript:alert(1)"] {
            assert!(
                intent(
                    &mut app,
                    Intent::OpenUrl {
                        url: url.to_owned()
                    }
                )
                .is_empty()
            );
        }
        for stray in [
            Intent::CopyRunOutput,
            Intent::OpenRunWorktree,
            Intent::SetRunFind {
                query: "x".to_owned(),
            },
            Intent::SetRunFollow { follow: false },
        ] {
            assert!(intent(&mut app, stray).is_empty());
        }
    }

    /// The page defaults read, with `browser.openedLinkTarget` set to `target`.
    fn pages_read(app: &mut App, target: ot_client::domain::OpenedLinkTarget) -> Vec<Effect> {
        use ot_client::domain::{SettingKey, SettingsScope};
        let entries = crate::browser_pages::PAGE_KEYS
            .into_iter()
            .map(|key| ot_client::SettingEntry {
                scope: SettingsScope::Global,
                key,
                is_set: key == SettingKey::BrowserOpenedLinkTarget,
                value: if key == SettingKey::BrowserOpenedLinkTarget {
                    serde_json::Value::String(target.as_str().to_owned())
                } else {
                    key.default_value()
                },
            })
            .collect();
        app.update(Event::Settings(settings::Event::Browser(
            crate::browser_settings::Event::PagesLoaded(entries),
        )))
    }

    #[test]
    fn a_link_macos_opened_lands_in_a_browser_page_never_the_system_browser() {
        let mut app = app();
        pages_read(&mut app, ot_client::domain::OpenedLinkTarget::BrowserPage);
        let opened = |app: &mut App, url: &str| {
            intent(
                app,
                Intent::OpenOpenedLink {
                    url: url.to_owned(),
                },
            )
        };
        for url in [
            "https://example.com/",
            "https://github.com/OpenThrottle/apex/pull/245",
        ] {
            assert_eq!(
                opened(&mut app, url),
                [Effect::CreateBrowserPage {
                    url: Some(url.to_owned())
                }],
                "{url}"
            );
        }
        // A thread link opens the thread, in a tab of its own (`thread_links`).
        let chat = "01a2344c-9c46-7d8e-8b63-3a266532109f";
        let effects = opened(&mut app, &format!("openthrottle://chat/{chat}"));
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::LoadConversation { chat_id, .. } if chat_id.to_string() == chat
            )),
            "{effects:?}"
        );
    }

    #[test]
    fn links_opened_before_otd_answers_land_once_it_does_in_order() {
        let mut app = App::new(AppConfig::default(), None, 0);
        for url in ["https://example.com/a", "https://example.com/b"] {
            assert!(
                intent(
                    &mut app,
                    Intent::OpenOpenedLink {
                        url: url.to_owned()
                    }
                )
                .is_empty()
            );
        }
        // Online, they wait for where they land: the page defaults are asked for once.
        let effects = app.update(Event::Connection(ConnectionEvent::Connected));
        assert_eq!(
            effects
                .iter()
                .filter(|effect| matches!(effect, Effect::LoadBrowserPages))
                .count(),
            1
        );
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::CreateBrowserPage { .. }))
        );
        let effects = pages_read(&mut app, ot_client::domain::OpenedLinkTarget::BrowserPage);
        let pages: Vec<_> = effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::CreateBrowserPage { url } => url.as_deref(),
                _ => None,
            })
            .collect();
        assert_eq!(pages, ["https://example.com/a", "https://example.com/b"]);
        // Opened once: a reconnect opens nothing again.
        app.update(Event::Connection(ConnectionEvent::Lost {
            reason: "gone".to_owned(),
        }));
        let again = app.update(Event::Connection(ConnectionEvent::Connected));
        assert!(
            !again
                .iter()
                .any(|effect| matches!(effect, Effect::CreateBrowserPage { .. }))
        );
    }

    #[test]
    fn the_focused_threads_pane_falls_back_to_a_browser_page_with_no_thread_on_screen() {
        let mut app = app();
        pages_read(&mut app, ot_client::domain::OpenedLinkTarget::ThreadPane);
        assert_eq!(
            intent(
                &mut app,
                Intent::OpenOpenedLink {
                    url: "https://example.com/".to_owned()
                }
            ),
            [Effect::CreateBrowserPage {
                url: Some("https://example.com/".to_owned())
            }]
        );
    }

    #[test]
    fn links_wait_for_the_page_defaults_even_when_reading_them_fails() {
        let mut app = app();
        let url = "https://example.com/";
        assert_eq!(
            intent(
                &mut app,
                Intent::OpenOpenedLink {
                    url: url.to_owned()
                }
            ),
            [Effect::LoadBrowserPages]
        );
        let effects = app.update(Event::Settings(settings::Event::Browser(
            crate::browser_settings::Event::PagesLoadFailed(
                crate::client::ClientFailure::unreachable("gone"),
            ),
        )));
        assert!(effects.contains(&Effect::CreateBrowserPage {
            url: Some(url.to_owned())
        }));
    }

    #[test]
    fn a_clicked_link_goes_where_the_link_router_says() {
        let mut app = app();
        let open = |app: &mut App, url: &str| {
            intent(
                app,
                Intent::OpenLink {
                    url: url.to_owned(),
                },
            )
        };
        // No thread on screen: a page, and for now a pull request, open in the system browser.
        for url in [
            "https://example.com/",
            "https://github.com/OpenThrottle/apex/pull/245",
        ] {
            assert_eq!(
                open(&mut app, url),
                [Effect::OpenUrl {
                    url: url.to_owned()
                }],
                "{url}"
            );
        }
        // Never opened: a prompt link opens a draft instead (`app/prompt_links`).
        for url in [
            "openthrottle://prompt?text=hi",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert!(open(&mut app, url).is_empty(), "{url}");
        }
        // A scheme the app does not handle goes to the browser before OpenThrottle.
        assert_eq!(
            open(&mut app, "mailto:someone@example.com"),
            [Effect::OpenInPreviousBrowser {
                url: "mailto:someone@example.com".to_owned()
            }]
        );
        // A thread link opens the thread, as Open does.
        let chat = "01a2344c-9c46-7d8e-8b63-3a266532109f";
        let mut twin = self::app();
        assert_eq!(
            open(&mut app, &format!("openthrottle://chat/{chat}")),
            intent(
                &mut twin,
                Intent::OpenChat {
                    chat_id: Some(chat.to_owned())
                }
            )
        );
    }

    #[test]
    fn open_links_in_moves_clicked_links_and_not_the_ones_macos_hands_over() {
        let mut app = app();
        pages_read(&mut app, ot_client::domain::OpenedLinkTarget::BrowserPage);
        app.config.default_browser = Some(|| DefaultBrowserStatus {
            is_default: true,
            previous: Some(crate::default_browser::PreviousBrowser {
                bundle_id: "com.apple.Safari".to_owned(),
                name: "Safari".to_owned(),
            }),
            ..DefaultBrowserStatus::default()
        });
        let saved = intent(
            &mut app,
            Intent::SetOpenLinksIn {
                open_links_in: OpenLinksIn::SystemBrowser,
            },
        );
        assert!(matches!(
            saved.as_slice(),
            [Effect::SaveLinkPrefs { prefs }]
                if prefs.open_links_in == OpenLinksIn::SystemBrowser
        ));
        let url = "https://example.com/".to_owned();
        assert_eq!(
            intent(&mut app, Intent::OpenLink { url: url.clone() }),
            [Effect::OpenInPreviousBrowser { url: url.clone() }]
        );
        assert_eq!(
            intent(&mut app, Intent::OpenOpenedLink { url: url.clone() }),
            [Effect::CreateBrowserPage { url: Some(url) }]
        );
    }

    #[test]
    fn show_ignored_files_is_saved_with_the_device_prefs() {
        let mut app = app();
        let effects = intent(&mut app, Intent::SetShowIgnoredFiles { show: true });
        assert!(matches!(
            effects.as_slice(),
            [Effect::SaveChatPrefs { prefs }] if prefs.files_show_ignored
        ));
        let effects = intent(&mut app, Intent::SetShowIgnoredFiles { show: false });
        assert!(matches!(
            effects.as_slice(),
            [Effect::SaveChatPrefs { prefs }] if !prefs.files_show_ignored
        ));
        // A path opened with no thread on screen does nothing.
        assert!(
            intent(
                &mut app,
                Intent::OpenFilePath {
                    path: "src/lib.rs".to_owned()
                }
            )
            .is_empty()
        );
    }

    #[test]
    fn plans_loading_has_no_problem_and_a_failed_refresh_is_a_warning_with_a_retry() {
        let mut app = app();
        let generation = |effects: &[Effect]| {
            effects
                .iter()
                .find_map(|e| match e {
                    Effect::LoadPlans { generation, .. } => Some(*generation),
                    _ => None,
                })
                .expect("a plans load")
        };
        // The first load is in flight: loading, and no banner, no staleness.
        let effects = app.update(Event::Intent(Intent::Refresh));
        let loading = generation(&effects);
        let view = app.view();
        assert!(view.problem.is_none() && view.connection.banner.is_none());
        match &view.screen {
            ScreenView::Plans { view } => assert!(view.loading && !view.stale),
            _ => panic!("expected the plans list"),
        }

        // The refresh fails: one warning with the reason and a Retry.
        app.update(Event::Plans(plans::Event::LoadFailed {
            generation: loading,
            more: false,
            failure: ClientFailure::new(FailureKind::Other, "boom"),
        }));
        let problem = app.view().problem.expect("a problem");
        assert_eq!(problem.text, "Couldn't refresh. boom");
        assert_eq!(problem.tone, Tone::Warning);
        assert!(problem.can_retry);

        // Retry is a refresh: it asks again, and the next success clears the problem.
        let effects = app.update(Event::Intent(Intent::Refresh));
        let retry = generation(&effects);
        app.update(Event::Plans(plans::Event::Loaded {
            generation: retry,
            more: false,
            page: ot_client::PlanPage {
                page: ot_client::Page {
                    items: Vec::new(),
                    next: None,
                },
                counts: Vec::new(),
            },
        }));
        assert!(app.view().problem.is_none());
    }

    #[test]
    fn plans_offline_is_the_connection_banner_not_a_problem() {
        let mut app = app();
        app.update(Event::Connection(ConnectionEvent::Lost {
            reason: "gone".to_owned(),
        }));
        let view = app.view();
        assert!(view.problem.is_none(), "the connection banner speaks");
        assert!(view.connection.banner.is_some());
        match &view.screen {
            ScreenView::Plans { view } => assert!(view.stale && !view.loading),
            _ => panic!("expected the plans list"),
        }
    }

    #[test]
    fn the_loops_tab_reads_the_loops_and_the_plans_its_pickers_offer() {
        let mut app = app();
        let effects = app.update(Event::Intent(Intent::OpenTab { tab: Tab::Loops }));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadLoops { .. }))
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadPlans { .. }))
        );
        let view = app.view();
        assert_eq!((view.tab, view.title.as_str()), (Tab::Loops, "Loops"));
        assert!(matches!(view.screen, ScreenView::Loops));
    }

    #[test]
    fn a_stack_opens_on_its_own_route_and_is_left_when_it_is_gone() {
        use ot_client::domain::{
            Chain, ChainId, ChainSettings, ChainState, LoopOrigin, UnixMillis,
        };
        use ot_client::{ChainDetail, LoopsOverview};

        let chain = |name: &str, at| ChainDetail {
            chain: Chain {
                id: ChainId::new_v7(),
                name: name.to_owned(),
                state: ChainState::Idle,
                settings: ChainSettings::default(),
                origin: LoopOrigin::User,
                parent_loop_id: None,
                access_cap: None,
                created_at: UnixMillis(at),
                updated_at: UnixMillis(at),
                stop_requested_at: None,
            },
            entries: Vec::new(),
            delegated: Vec::new(),
        };
        let read = |effects: &[Effect]| {
            effects
                .iter()
                .find_map(|e| match e {
                    Effect::LoadLoops { generation } => Some(*generation),
                    _ => None,
                })
                .expect("a read of the loops")
        };
        let answer = |app: &mut App, generation, chains: &[ChainDetail]| {
            app.update(Event::Loops(loops::Event::Loaded {
                generation,
                overview: LoopsOverview {
                    max_concurrent: 3,
                    chains: chains.to_vec(),
                    ..LoopsOverview::default()
                },
            }))
        };
        let press = |app: &mut App, input| app.update(Event::Intent(Intent::Loops { input }));
        let select = |c: &ChainDetail| LoopsInput::SelectStack {
            stack_id: format!("chain:{}", c.chain.id),
        };
        let chains = [chain("One", 1), chain("Two", 2)];
        let on = |i: usize| Route::LoopDetail(StackKey::Chain(chains[i].chain.id));

        let mut app = app();
        let effects = app.update(Event::Intent(Intent::OpenTab { tab: Tab::Loops }));
        answer(&mut app, read(&effects), &chains);
        assert!(app.view().loops.panel.is_none(), "the list alone");

        let pending = read(&press(&mut app, select(&chains[0])));
        let view = app.view();
        assert!(matches!(view.screen, ScreenView::LoopDetail));
        assert_eq!((view.title.as_str(), view.sidebar_tab), ("One", Tab::Loops));
        assert_eq!(view.loops.panel.map(|p| p.name), Some("One".to_owned()));
        assert!(view.can_go_back);
        // Opening it again is no second step.
        press(&mut app, select(&chains[0]));
        assert_eq!(app.tab.stack, [Route::Loops, on(0)]);

        // J and K swap the stack on show, and leaving returns to the list from either.
        let rows: Vec<String> = app.view().loops.groups[0]
            .rows
            .iter()
            .map(|r| r.stack_id.clone())
            .collect();
        let delta = if rows[0] == format!("chain:{}", chains[0].chain.id) {
            1
        } else {
            -1
        };
        press(&mut app, LoopsInput::StepStack { delta });
        assert_eq!(app.tab.stack, [Route::Loops, on(1)]);
        press(&mut app, LoopsInput::StepStack { delta });
        assert_eq!(app.tab.stack, [Route::Loops, on(1)], "the list's end");
        press(&mut app, LoopsInput::CloseStack);
        assert_eq!(app.tab.stack, [Route::Loops]);
        assert!(app.view().loops.groups[0].rows.iter().any(|r| r.selected));
        // On the list there is none to leave or step.
        press(&mut app, LoopsInput::CloseStack);
        press(&mut app, LoopsInput::StepStack { delta });
        assert_eq!(app.tab.stack, [Route::Loops]);

        // Deleted under the user: back to the list, with no step back to it.
        press(&mut app, select(&chains[1]));
        answer(&mut app, pending, &chains[..1]);
        assert_eq!(app.tab.stack, [Route::Loops]);
        assert!(
            app.tab
                .history
                .back
                .iter()
                .all(|e| !e.stack.contains(&on(1)))
        );
        // One the daemon does not have opens nothing.
        press(&mut app, select(&chains[1]));
        assert_eq!(app.tab.stack, [Route::Loops]);
    }

    #[test]
    fn view_lists_tabs_threads_first() {
        let app = app();
        let tabs: Vec<Tab> = app.view().tabs.iter().map(|entry| entry.tab).collect();
        assert_eq!(
            tabs,
            [
                Tab::Chats,
                Tab::Plans,
                Tab::Loops,
                Tab::Automations,
                Tab::Projects,
                Tab::Repositories,
                Tab::Skills,
                Tab::Issues,
                Tab::PullRequests,
                Tab::Search,
                Tab::Usage,
                Tab::Settings,
            ]
        );
    }

    #[test]
    fn the_no_project_filter_loads_only_plans_without_a_project_and_all_projects_clears_it() {
        let mut app = app();
        app.update(Event::StatusSubscribed);
        let loaded = |effects: &[Effect]| {
            effects.iter().find_map(|e| match e {
                Effect::LoadPlans {
                    project_id,
                    no_project,
                    ..
                } => Some((*project_id, *no_project)),
                _ => None,
            })
        };
        let effects = app.update(Event::Intent(Intent::SetPlanNoProjectFilter {
            no_project: true,
        }));
        assert_eq!(loaded(&effects), Some((None, true)));
        assert!(
            matches!(&app.view().screen, ScreenView::Plans { view } if view.no_project_filter && view.project_filter.is_none())
        );
        let effects = app.update(Event::Intent(Intent::SetPlanProjectFilter {
            project_id: None,
        }));
        assert_eq!(loaded(&effects), Some((None, false)));
    }

    #[test]
    fn picking_a_project_in_the_plans_list_is_remembered_as_recent() {
        let mut app = app();
        let id = ProjectId::new_v7().to_string();
        let effects = app.update(Event::Intent(Intent::SetPlanProjectFilter {
            project_id: Some(id.clone()),
        }));
        assert!(effects.iter().any(
            |e| matches!(e, Effect::SaveCommanderPrefs { prefs } if prefs.projects == [id.clone()])
        ));
        let effects = app.update(Event::Intent(Intent::SetPlanProjectFilter {
            project_id: None,
        }));
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::SaveCommanderPrefs { .. })),
            "All projects is not a recent"
        );
    }

    #[test]
    fn commander_recents_record_plans_and_tasks_opened_anywhere_with_known_titles() {
        let mut app = app();
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let tasks = [
            task(p.id, 1, WorkStatus::Pending),
            task(p.id, 2, WorkStatus::Pending),
        ];
        // Unknown at the time: a placeholder, corrected once the plan loads.
        let effects = app.update(Event::Intent(Intent::OpenTask {
            plan_id: p.id.to_string(),
            task_id: tasks[1].id.to_string(),
        }));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::SaveCommanderPrefs { .. }))
        );
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id: p.id,
            plan: Some(p.clone()),
            tasks: tasks.to_vec(),
            runs: Vec::new(),
        }));
        intent(&mut app, Intent::Back);
        intent(
            &mut app,
            Intent::OpenTask {
                plan_id: p.id.to_string(),
                task_id: tasks[0].id.to_string(),
            },
        );
        intent(&mut app, Intent::Back);
        intent(&mut app, Intent::Back);
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: p.id.to_string(),
            },
        );
        let recents: Vec<(&str, &str, Option<&str>)> = app
            .commander
            .prefs()
            .entities
            .iter()
            .map(|e| (e.id.as_str(), e.title.as_str(), e.plan_title.as_deref()))
            .collect();
        let (plan_id, first, second) = (
            p.id.to_string(),
            tasks[0].id.to_string(),
            tasks[1].id.to_string(),
        );
        assert_eq!(
            recents,
            [
                (plan_id.as_str(), "Spikes", None),
                (first.as_str(), "task 1", Some("Spikes")),
                (second.as_str(), "task 2", Some("Spikes")),
            ]
        );
    }

    #[test]
    fn commander_offline_lists_commands_and_asks_for_no_lookups() {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Lost {
            reason: "gone".to_owned(),
        }));
        assert_eq!(intent(&mut app, Intent::ToggleCommander), []);
        let plan_id = PlanId::new_v7().to_string();
        assert_eq!(
            intent(&mut app, Intent::SetCommanderQuery { query: plan_id }),
            []
        );
        let view = app.view().commander;
        assert!(
            view.as_ref()
                .is_some_and(|v| v.stale && !v.id_lookup_pending)
        );
        assert!(
            view.is_some_and(|v| v.groups.iter().any(|g| g.title == "Search")),
            "the fallback row is there"
        );
        assert_eq!(intent(&mut app, Intent::ToggleCommander), []);
        assert!(app.view().commander.is_none());
    }

    /// The plans list's page as the daemon would send it, answering the load of `generation`.
    fn plans_loaded(
        generation: u64,
        more: bool,
        items: Vec<plans::PlanSnapshot>,
        next: Option<ot_client::Cursor>,
    ) -> Event {
        let mut counts: Vec<(WorkStatus, u32)> = Vec::new();
        for item in &items {
            match counts.iter_mut().find(|(s, _)| *s == item.plan.status) {
                Some((_, n)) => *n += 1,
                None => counts.push((item.plan.status, 1)),
            }
        }
        Event::Plans(plans::Event::Loaded {
            generation,
            more,
            page: ot_client::PlanPage {
                page: ot_client::Page { items, next },
                counts,
            },
        })
    }

    #[test]
    fn load_more_pages_the_list_and_a_finished_run_reloads_its_first_page() {
        let mut app = app();
        let [newer, older] = [2, 1].map(|created| plans::PlanSnapshot {
            plan: plan("p", WorkStatus::Pending, created),
            tasks: Vec::new(),
            task_titles: Vec::new(),
            in_review: Vec::new(),
            queued: None,
            latest_run: None,
        });
        let next = ot_client::Cursor::new(newer.plan.created_at, newer.plan.id);
        app.update(plans_loaded(0, false, vec![newer], Some(next.clone())));
        assert!(matches!(&app.view().screen, ScreenView::Plans { view } if view.can_load_more));
        assert_eq!(
            intent(&mut app, Intent::LoadMorePlans),
            [Effect::LoadPlans {
                filter: PlanFilter::Active,
                project_id: None,
                no_project: false,
                title: String::new(),
                sort: PlanSort::Updated,
                after: Some(next),
                generation: 0,
            }]
        );
        app.update(plans_loaded(0, true, vec![older], None));
        assert!(
            matches!(&app.view().screen, ScreenView::Plans { view } if view.rows.len() == 2 && !view.has_more)
        );
        assert_eq!(intent(&mut app, Intent::LoadMorePlans), []);

        // A screen that asks for the plans to be reloaded gets the list's own first-page load.
        intent(
            &mut app,
            Intent::SetPlanFilter {
                filter: PlanFilter::Blocked,
            },
        );
        let mut effects = vec![Effect::Ping, Effect::ReloadPlans, Effect::ReloadPlans];
        app.resolve_reload_plans(&mut effects);
        assert_eq!(
            effects,
            [
                Effect::Ping,
                Effect::LoadPlans {
                    filter: PlanFilter::Blocked,
                    project_id: None,
                    no_project: false,
                    title: String::new(),
                    sort: PlanSort::Updated,
                    after: None,
                    generation: 2,
                }
            ]
        );
    }

    /// The count each tab shows.
    fn count_of(app: &App, tab: Tab) -> Option<u32> {
        app.view()
            .tabs
            .iter()
            .find(|entry| entry.tab == tab)
            .and_then(|entry| entry.count)
    }

    fn repository(name: &str, archived: bool) -> Repository {
        Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: ot_client::domain::UnixMillis(1),
            updated_at: ot_client::domain::UnixMillis(1),
            archived_at: archived.then_some(ot_client::domain::UnixMillis(2)),
        }
    }

    /// A connected app whose lists are followed, and the generations of the chat and automation
    /// loads that started.
    fn followed_app() -> (App, u64, u64) {
        let mut app = app();
        let effects = app.update(Event::StatusSubscribed);
        let chats = effects
            .iter()
            .find_map(|e| match e {
                Effect::LoadChats { generation, .. } => Some(*generation),
                _ => None,
            })
            .expect("the chat list is followed");
        let automations = effects
            .iter()
            .find_map(|e| match e {
                Effect::LoadAutomations { generation } => Some(*generation),
                _ => None,
            })
            .expect("the automation list is followed");
        (app, chats, automations)
    }

    #[test]
    fn issues_opened_before_the_connection_are_read_once_it_is_up() {
        let mut app = App::new(AppConfig::default(), None, 0);
        let apex = repository("apex", false);
        app.update(Event::Catalog(catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![apex.clone()],
        }));
        let reads = |effects: &[Effect]| {
            effects
                .iter()
                .filter(|e| matches!(e, Effect::LoadIssues { repository_id, .. } if *repository_id == apex.id))
                .count()
        };
        // Offline, the tab shows what is cached and reads nothing.
        let effects = intent(&mut app, Intent::OpenTab { tab: Tab::Issues });
        assert_eq!(reads(&effects), 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        let effects = app.update(Event::StatusSubscribed);
        assert_eq!(
            reads(&effects),
            1,
            "the list is read once the connection is up"
        );
        // A second reload while that read is out does not read again.
        let effects = app.update(Event::StatusSubscribed);
        assert_eq!(reads(&effects), 0);
    }

    #[test]
    fn a_checkout_problem_in_issues_opens_the_repository_not_settings() {
        let mut app = app();
        let apex = repository("apex", false);
        app.update(Event::Catalog(catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![apex.clone()],
        }));
        let effects = intent(&mut app, Intent::OpenTab { tab: Tab::Issues });
        let token = effects.iter().find_map(|e| match e {
            Effect::LoadIssues { token, .. } => Some(*token),
            _ => None,
        });
        app.update(Event::Issues(issues::Event::Listed {
            token: token.expect("the list is read"),
            repository_id: apex.id,
            result: Err(crate::client::ClientFailure::conflict(
                ot_client::Conflict::CheckoutUnusable {
                    repository_id: apex.id,
                    repository_name: "apex".to_owned(),
                    path: Some("/dev/openthrottle".to_owned()),
                    problem: ot_client::CheckoutProblem::NotGit,
                },
            )),
        }));
        let ScreenView::Issues { view } = app.view().screen else {
            panic!("issues");
        };
        let banner = view.unavailable.expect("a banner");
        assert_eq!(banner.action_label, "Open repository");
        // The button sends what the view says, and it opens the repository.
        intent(
            &mut app,
            Intent::Issues {
                input: banner.action,
            },
        );
        assert_eq!(screen_name(&app), "repository");
        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "issues");
    }

    #[test]
    fn issues_open_on_a_repository_push_an_issue_and_reach_their_settings() {
        let mut app = app();
        let apex = repository("apex", false);
        let site = repository("site", false);
        app.update(Event::Catalog(catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![apex.clone(), site.clone()],
        }));
        // The tab shows the first repository.
        let effects = intent(&mut app, Intent::OpenTab { tab: Tab::Issues });
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::LoadIssues { repository_id, .. } if *repository_id == apex.id
        )));
        assert_eq!(
            (screen_name(&app), app.view().title.as_str()),
            ("issues", "Issues")
        );
        assert_eq!(app.view().tab, Tab::Issues);

        // A repository's "Issues" action opens the tab on it.
        intent(
            &mut app,
            Intent::OpenRepository {
                repository_id: site.id.to_string(),
            },
        );
        let effects = intent(
            &mut app,
            Intent::OpenIssues {
                repository_id: Some(site.id.to_string()),
            },
        );
        let token = effects.iter().find_map(|e| match e {
            Effect::LoadIssues {
                token,
                repository_id,
                ..
            } if *repository_id == site.id => Some(*token),
            _ => None,
        });
        let token = token.expect("the repository's issues are read");
        assert!(!app.view().can_go_back);
        let summary = |key: &str| ot_client::domain::IssueSummary {
            tracker: ot_client::domain::IssueTrackerKind::GitHub,
            key: key.to_owned(),
            title: "Crash".to_owned(),
            state: ot_client::domain::IssueState::open(),
            assignees: Vec::new(),
            labels: Vec::new(),
            url: "https://github.com/o/site/issues/7".to_owned(),
            updated_at: None,
            created_at: None,
            opened_by: None,
            priority: None,
            project: None,
            cycle: None,
            estimate: None,
            parent: None,
        };
        app.update(Event::Issues(issues::Event::Listed {
            token,
            repository_id: site.id,
            result: Ok(ot_client::IssueList {
                tracker: ot_client::domain::IssueTrackerKind::GitHub,
                issues: vec![summary("7"), summary("8")],
            }),
        }));

        // Opening an issue pushes it; another one replaces it; Back returns to the list.
        let effects = intent(
            &mut app,
            Intent::Issues {
                input: IssuesInput::OpenIssue {
                    key: "7".to_owned(),
                },
            },
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadIssue { key, .. } if key == "7"))
        );
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::LoadIssueTransitions { .. })),
            "a GitHub issue's moves come with the issue"
        );
        let view = app.view();
        assert_eq!((screen_name(&app), view.title.as_str()), ("issue", "#7"));
        assert!(view.can_go_back);
        intent(
            &mut app,
            Intent::Issues {
                input: IssuesInput::OpenIssue {
                    key: "8".to_owned(),
                },
            },
        );
        assert_eq!(app.view().title, "#8");
        let effects = intent(&mut app, Intent::Back);
        assert_eq!(effects, [Effect::LoadCatalog], "the list is already read");
        assert_eq!(screen_name(&app), "issues");
        // Back returns with the row it opened still focused; J then Enter opens the next one.
        let focused = |app: &App| {
            let ScreenView::Issues { view } = app.view().screen else {
                panic!("issues");
            };
            view.rows()
                .iter()
                .find(|r| r.focused)
                .map(|r| r.key.clone())
        };
        assert_eq!(focused(&app).as_deref(), Some("8"));
        intent(
            &mut app,
            Intent::Issues {
                input: IssuesInput::FocusPrevious,
            },
        );
        assert_eq!(focused(&app).as_deref(), Some("7"));
        intent(
            &mut app,
            Intent::Issues {
                input: IssuesInput::OpenFocused,
            },
        );
        assert_eq!(
            (screen_name(&app), app.view().title.as_str()),
            ("issue", "#7")
        );
        intent(&mut app, Intent::Back);
        assert_eq!(focused(&app).as_deref(), Some("7"));

        // J on the open issue steps to the next one in the listing (wrapping), and Esc returns to
        // the list with the focus on the issue the user ended on.
        intent(
            &mut app,
            Intent::Issues {
                input: IssuesInput::OpenFocused,
            },
        );
        assert_eq!(app.view().title, "#7");
        intent(
            &mut app,
            Intent::Issues {
                input: IssuesInput::StepIssue {
                    direction: crate::StepDirection::Next,
                },
            },
        );
        assert_eq!(app.view().title, "#8");
        intent(
            &mut app,
            Intent::Issues {
                input: IssuesInput::StepIssue {
                    direction: crate::StepDirection::Next,
                },
            },
        );
        assert_eq!(app.view().title, "#7", "J wraps at the end of the listing");
        intent(
            &mut app,
            Intent::Issues {
                input: IssuesInput::StepIssue {
                    direction: crate::StepDirection::Previous,
                },
            },
        );
        assert_eq!(app.view().title, "#8", "K wraps at the start");
        intent(
            &mut app,
            Intent::Issues {
                input: IssuesInput::CloseDetail,
            },
        );
        assert_eq!(screen_name(&app), "issues");
        assert_eq!(focused(&app).as_deref(), Some("8"));
        // Esc on the list itself does nothing.
        assert!(
            intent(
                &mut app,
                Intent::Issues {
                    input: IssuesInput::CloseDetail,
                },
            )
            .is_empty()
        );
        assert_eq!(screen_name(&app), "issues");
        // Put the focus back on 7 for what follows.
        intent(
            &mut app,
            Intent::Issues {
                input: IssuesInput::FocusRow {
                    key: "7".to_owned(),
                },
            },
        );

        // Deleting the open issue drops its row and returns to the list.
        intent(
            &mut app,
            Intent::Issues {
                input: IssuesInput::OpenIssue {
                    key: "7".to_owned(),
                },
            },
        );
        assert_eq!(screen_name(&app), "issue");
        app.update(Event::Issues(issues::Event::Written {
            repository_id: site.id,
            key: "7".to_owned(),
            write: issues::IssueWrite::Delete,
            result: Ok(issues::IssueWritten::Deleted),
        }));
        assert_eq!(screen_name(&app), "issues");
        let ScreenView::Issues { view } = app.view().screen else {
            panic!("issues");
        };
        assert_eq!(view.rows().len(), 1);
        assert_eq!(view.rows()[0].key, "8");

        // The banner's action opens Settings > Issues on that repository.
        let effects = intent(
            &mut app,
            Intent::Issues {
                input: IssuesInput::OpenSettings,
            },
        );
        assert_eq!(
            effects,
            [
                Effect::LoadIssueSettings {
                    scope: ot_client::domain::SettingsScope::Repository(site.id)
                },
                Effect::LoadSettingsOverrides,
                Effect::ConnectSettingsEnvironments,
            ]
        );
        let ScreenView::Settings { view } = app.view().screen else {
            panic!("settings");
        };
        assert_eq!(view.page, SettingsPage::Issues);
        assert_eq!(view.issues.scope_repository_id, Some(site.id.to_string()));
    }

    #[test]
    fn tab_counts_are_empty_until_a_list_is_known_and_never_zero() {
        let (mut app, ..) = followed_app();
        assert!(app.view().tabs.iter().all(|entry| entry.count.is_none()));
        // Loaded and empty is zero: nothing is drawn.
        app.update(plans_loaded(1, false, Vec::new(), None));
        app.update(Event::Catalog(catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: Vec::new(),
        }));
        assert!(app.view().tabs.iter().all(|entry| entry.count.is_none()));
    }

    #[test]
    fn the_projects_row_says_how_many_need_setup_and_follows_the_catalog() {
        let (mut app, ..) = followed_app();
        let alert_of = |app: &App, tab| {
            app.view()
                .tabs
                .into_iter()
                .find(|entry| entry.tab == tab)
                .and_then(|entry| entry.alert)
        };
        let linked = || {
            let mut summary = summary_with_avatar(None);
            summary.repository_ids = vec![RepositoryId::new_v7()];
            summary
        };
        let loaded = |projects| {
            Event::Catalog(catalog::Event::Loaded {
                projects,
                repositories: Vec::new(),
            })
        };
        app.update(loaded(vec![
            summary_with_avatar(None),
            summary_with_avatar(None),
            linked(),
        ]));
        assert_eq!(
            alert_of(&app, Tab::Projects).as_deref(),
            Some("2 need setup")
        );
        assert_eq!(
            count_of(&app, Tab::Projects),
            Some(3),
            "the count is kept for the fallback"
        );
        assert_eq!(alert_of(&app, Tab::Repositories), None);
        // A repository linked: the daemon's change reloads the catalog.
        app.update(loaded(vec![summary_with_avatar(None), linked(), linked()]));
        assert_eq!(
            alert_of(&app, Tab::Projects).as_deref(),
            Some("1 need setup")
        );
        // The last one deleted: the plain count comes back.
        app.update(loaded(vec![linked(), linked()]));
        assert_eq!(alert_of(&app, Tab::Projects), None);
        assert_eq!(count_of(&app, Tab::Projects), Some(2));
    }

    #[test]
    fn tab_counts_match_each_list_and_follow_creates_and_deletes() {
        let (mut app, chats, automations) = followed_app();
        let snapshot = |status, created| plans::PlanSnapshot {
            plan: plan("p", status, created),
            tasks: Vec::new(),
            task_titles: Vec::new(),
            in_review: Vec::new(),
            queued: None,
            latest_run: None,
        };

        // Plans: the active ones (the list's "Active"), not the total.
        app.update(plans_loaded(
            1,
            false,
            vec![
                snapshot(WorkStatus::Pending, 1),
                snapshot(WorkStatus::Completed, 2),
                snapshot(WorkStatus::Canceled, 3),
            ],
            None,
        ));
        assert_eq!(count_of(&app, Tab::Plans), Some(1));

        // Projects and repositories: archived repositories are not listed by default.
        let kept = repository("kept", false);
        app.update(Event::Catalog(catalog::Event::Loaded {
            projects: vec![summary_with_avatar(None), summary_with_avatar(None)],
            repositories: vec![
                kept.clone(),
                repository("old", true),
                repository("b", false),
            ],
        }));
        assert_eq!(count_of(&app, Tab::Projects), Some(2));
        assert_eq!(count_of(&app, Tab::Repositories), Some(2));
        app.update(Event::Catalog(catalog::Event::Loaded {
            projects: vec![summary_with_avatar(None)],
            repositories: vec![kept],
        }));
        assert_eq!(count_of(&app, Tab::Projects), Some(1));
        assert_eq!(count_of(&app, Tab::Repositories), Some(1));

        // Threads: the count is always the daemon's (the unfiltered Active tab, settled threads
        // included), never the loaded rows, and it is asked again as threads come and go.
        let answer = |app: &mut App, effects: &[Effect], total: u32| {
            let token = effects
                .iter()
                .find_map(|e| match e {
                    Effect::CountChats { token } => Some(*token),
                    _ => None,
                })
                .expect("the count is asked for");
            app.update(Event::ChatList(chat_list::Event::Counted { token, total }));
        };
        let first = chat_list::tests::item("one", 1, false, false);
        let second = chat_list::tests::item("two", 2, false, false);
        let effects = app.update(Event::ChatList(chat_list::Event::Loaded {
            generation: chats,
            more: false,
            page: ot_client::Page {
                items: vec![first.clone(), second.clone()],
                next: None,
            },
        }));
        assert_eq!(count_of(&app, Tab::Chats), None, "unknown until answered");
        // Every page is loaded, but a settled thread is not among the rows: it still counts.
        answer(&mut app, &effects, 3);
        assert_eq!(count_of(&app, Tab::Chats), Some(3));
        let third = chat_list::tests::item("three", 3, false, false);
        let changed = |app: &mut App, item| {
            app.update(Event::ChatList(chat_list::Event::Changed {
                generation: 1,
                item,
            }))
        };
        let effects = changed(&mut app, third.clone());
        answer(&mut app, &effects, 4);
        assert_eq!(count_of(&app, Tab::Chats), Some(4));
        let mut deleted = third;
        deleted.chat.deleted_at = Some(ot_client::domain::UnixMillis(9));
        let effects = changed(&mut app, deleted);
        answer(&mut app, &effects, 3);
        assert_eq!(count_of(&app, Tab::Chats), Some(3));
        let mut archived = first;
        archived.chat.archived_at = Some(ot_client::domain::UnixMillis(9));
        let effects = changed(&mut app, archived);
        answer(&mut app, &effects, 2);
        assert_eq!(count_of(&app, Tab::Chats), Some(2));

        // Automations: a deleted automation leaves the count.
        let (one, two) = (
            automations::tests::item("one", 1, true),
            automations::tests::item("two", 2, false),
        );
        app.update(Event::Automations(automations::Event::Loaded {
            generation: automations,
            items: vec![one.clone(), two],
        }));
        assert_eq!(count_of(&app, Tab::Automations), Some(2));
        let mut gone = one;
        gone.automation.deleted_at = Some(ot_client::domain::UnixMillis(9));
        app.update(Event::Automations(automations::Event::Changed {
            generation: automations,
            change: ot_client::AutomationListChanged {
                event_id: 1,
                item: gone,
            },
        }));
        assert_eq!(count_of(&app, Tab::Automations), Some(1));

        // No other tab has one.
        for tab in [Tab::Search, Tab::Usage, Tab::Settings] {
            assert_eq!(count_of(&app, tab), None);
        }
    }

    #[test]
    fn a_toggle_refused_for_a_past_time_is_an_error_toast_with_copy_and_retry() {
        let (mut app, _, automations) = followed_app();
        let once = automations::tests::item("once", 1, false);
        let id = once.automation.id;
        app.update(Event::Automations(automations::Event::Loaded {
            generation: automations,
            items: vec![once],
        }));
        intent(
            &mut app,
            Intent::OpenTab {
                tab: Tab::Automations,
            },
        );
        let switch_on = Intent::SetAutomationEnabled {
            automation_id: id.to_string(),
            enabled: true,
        };
        let sent = intent(&mut app, switch_on.clone());
        assert!(
            matches!(sent.as_slice(), [Effect::WriteAutomation { .. }]),
            "{sent:?}"
        );

        // The daemon refuses with the automation crate's own message (`AutomationError::OnceInPast`).
        app.update(Event::Automations(automations::Event::WriteFailed {
            automation_id: id,
            failure: ClientFailure::new(FailureKind::Other, "that time has already passed"),
        }));
        let view = app.view();
        let ScreenView::Automations { view: list } = &view.screen else {
            panic!("the list stays: {:?}", view.screen);
        };
        assert_eq!(
            list.banner, None,
            "a refused toggle is a toast, not a banner"
        );
        let [toast] = view.toasts.as_slice() else {
            panic!("one toast: {:?}", view.toasts);
        };
        assert_eq!(toast.tone, crate::ToastTone::Error);
        assert_eq!(toast.title, "Could not update the automation");
        assert_eq!(
            toast.copy_text.as_deref(),
            Some("that time has already passed")
        );
        let labels: Vec<_> = toast.actions.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["Retry", "Copy"]);

        // Copy puts the full text on the clipboard.
        let copy = toast
            .actions
            .iter()
            .find(|a| a.label == "Copy")
            .expect("copy");
        let effects = intent(
            &mut app,
            Intent::ToastAction {
                toast_id: toast.id,
                action_id: copy.id,
            },
        );
        assert!(effects.contains(&Effect::CopyText {
            text: "that time has already passed".to_owned()
        }));

        // Retry sends the same toggle again.
        let retry = toast
            .actions
            .iter()
            .find(|a| a.label == "Retry")
            .expect("retry");
        let effects = intent(
            &mut app,
            Intent::ToastAction {
                toast_id: toast.id,
                action_id: retry.id,
            },
        );
        assert!(matches!(
            effects.as_slice(),
            [Effect::WriteAutomation { .. }]
        ));
    }

    #[test]
    fn a_paged_thread_list_takes_its_count_from_the_daemon() {
        let (mut app, chats, _) = followed_app();
        let items: Vec<_> = (1..=3)
            .map(|n| chat_list::tests::item("t", n, false, false))
            .collect();
        let next = ot_client::Cursor::for_chat(false, items[0].chat.updated_at, items[0].chat.id);
        let token = |effects: &[Effect]| {
            effects.iter().find_map(|e| match e {
                Effect::CountChats { token } => Some(*token),
                _ => None,
            })
        };
        // More pages follow: the rows are not the count, so it is asked for.
        let effects = app.update(Event::ChatList(chat_list::Event::Loaded {
            generation: chats,
            more: false,
            page: ot_client::Page {
                items: items.clone(),
                next: Some(next),
            },
        }));
        assert_eq!(count_of(&app, Tab::Chats), None, "unknown until answered");
        let first = token(&effects).expect("the count is asked for");
        app.update(Event::ChatList(chat_list::Event::Counted {
            token: first,
            total: 120,
        }));
        assert_eq!(count_of(&app, Tab::Chats), Some(120));

        // A chat created elsewhere, on a page not loaded: the count is asked for again, and an
        // answer to the earlier ask is dropped.
        let effects = app.update(Event::ChatList(chat_list::Event::Changed {
            generation: 1,
            item: chat_list::tests::item("new", 1, false, false),
        }));
        let second = token(&effects).expect("a chat came: ask again");
        app.update(Event::ChatList(chat_list::Event::Counted {
            token: first,
            total: 7,
        }));
        assert_eq!(count_of(&app, Tab::Chats), Some(120));
        app.update(Event::ChatList(chat_list::Event::Counted {
            token: second,
            total: 121,
        }));
        assert_eq!(count_of(&app, Tab::Chats), Some(121));

        // A chat already listed changing (a turn running) does not change the count.
        let effects = app.update(Event::ChatList(chat_list::Event::Changed {
            generation: 1,
            item: items[1].clone(),
        }));
        assert_eq!(token(&effects), None);
    }

    #[test]
    fn the_sidebars_live_plans_load_and_follow_tasks_from_any_screen() {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app.update(Event::StatusSubscribed);
        app.update(Event::Intent(Intent::OpenTab { tab: Tab::Usage }));
        let mut running = plans::PlanSnapshot {
            plan: plan("live", WorkStatus::InProgress, 1),
            tasks: Vec::new(),
            task_titles: Vec::new(),
            in_review: Vec::new(),
            queued: None,
            latest_run: None,
        };
        let task_id = TaskId::new_v7();
        running.tasks = vec![
            (task_id, WorkStatus::InProgress),
            (TaskId::new_v7(), WorkStatus::Pending),
        ];
        running.task_titles = vec![String::new(); 2];
        let plan_id = running.plan.id;
        app.update(Event::LivePlans(sidebar::Event::Loaded {
            generation: 1,
            page: ot_client::PlanPage {
                page: ot_client::Page {
                    items: vec![running],
                    next: None,
                },
                counts: Vec::new(),
            },
        }));
        let view = app.view();
        assert_eq!(view.tab, Tab::Usage);
        assert_eq!(view.live_plans.len(), 1);
        assert_eq!(view.live_plans[0].note, "0/2");
        assert!(!view.live_plans[0].selected);
        assert_eq!(view.sidebar_tab, Tab::Usage);
        // Opening the plan from the Usage tab keeps Usage's stack, but the sidebar marks the plan
        // and Plans, not Usage.
        app.update(Event::Intent(Intent::OpenPlan {
            plan_id: plan_id.to_string(),
        }));
        let view = app.view();
        assert_eq!((view.tab, view.sidebar_tab), (Tab::Usage, Tab::Plans));
        assert!(view.live_plans[0].selected);
        app.update(Event::Intent(Intent::Back));
        let view = app.view();
        assert_eq!(view.sidebar_tab, Tab::Usage);
        assert!(!view.live_plans[0].selected);
        // A task finishing on the stream updates the row and leaves the read for later.
        let effects = app.update(Event::StatusChanged(TaskStatusChanged {
            event_id: 1,
            plan_id,
            task_id,
            status: WorkStatus::Completed,
            at: ot_client::domain::UnixMillis(0),
        }));
        assert!(!effects.contains(&Effect::LoadLivePlans { generation: 2 }));
        assert!(effects.contains(&Effect::LivePlansDebounce {
            delay: sidebar::LIVE_PLANS_PAUSE,
        }));
        assert_eq!(app.view().live_plans[0].note, "1/2");
        // A loop starting or ending reads it again at once; a plan's runs changing meanwhile (a
        // run went stale) folds into that read.
        let mut changed = |event_id, change| {
            app.update(Event::EntityChanged(EntityChanged {
                event_id,
                change,
                at: ot_client::domain::UnixMillis(0),
            }))
        };
        let loop_id = ot_client::domain::LoopId::new_v7();
        assert!(
            changed(2, Change::LoopChanged(loop_id))
                .contains(&Effect::LoadLivePlans { generation: 2 })
        );
        assert!(
            changed(3, Change::PlanRunsChanged(plan_id))
                .iter()
                .all(|e| *e != Effect::LoadLivePlans { generation: 3 }),
            "folded into the read in flight"
        );
    }

    #[test]
    fn a_task_moving_reads_the_loops_only_while_they_are_on_screen() {
        use ot_client::domain::{
            Loop, LoopId, LoopOrigin, LoopSettings, LoopState, TaskId, UnixMillis,
        };

        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        let loaded = |app: &mut App, effects: Vec<Effect>, plan_id| {
            let generation = effects
                .iter()
                .find_map(|e| match e {
                    Effect::LoadLoops { generation } => Some(*generation),
                    _ => None,
                })
                .expect("a read of the loops");
            app.update(Event::Loops(loops::Event::Loaded {
                generation,
                overview: ot_client::LoopsOverview {
                    max_concurrent: 1,
                    active: vec![ot_client::LoopItem {
                        looped: Loop {
                            id: LoopId::new_v7(),
                            plan_id,
                            state: LoopState::Running,
                            origin: LoopOrigin::User,
                            parent_loop_id: None,
                            depth: 0,
                            access_cap: None,
                            settings: LoopSettings::default(),
                            failure_reason: None,
                            created_at: UnixMillis(0),
                            updated_at: UnixMillis(0),
                            started_at: None,
                            finished_at: None,
                        },
                        title: "p".to_owned(),
                        tasks_done: 0,
                        tasks_total: 1,
                        attempts: 1,
                        run_id: None,
                        run_status: None,
                        chain_id: None,
                        repository_id: None,
                    }],
                    paused: Vec::new(),
                    recent: Vec::new(),
                    chains: Vec::new(),
                },
            }));
        };
        let plan_id = ot_client::domain::PlanId::new_v7();
        let moved = |app: &mut App| {
            app.update(Event::StatusChanged(TaskStatusChanged {
                event_id: 1,
                plan_id,
                task_id: TaskId::new_v7(),
                status: WorkStatus::Completed,
                at: UnixMillis(0),
            }))
        };
        let reads = |effects: &[Effect]| {
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadLoops { .. }))
        };
        let effects = app.update(Event::StatusSubscribed);
        loaded(&mut app, effects, plan_id);
        assert!(!reads(&moved(&mut app)), "Plans is on screen");
        // Opening Loops reads what was skipped.
        let effects = app.update(Event::Intent(Intent::OpenTab { tab: Tab::Loops }));
        loaded(&mut app, effects, plan_id);
        assert!(reads(&moved(&mut app)));
    }

    #[test]
    fn the_sidebars_live_threads_follow_the_thread_feed_and_label_the_threads_row() {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        let effects = app.update(Event::StatusSubscribed);
        assert!(effects.contains(&Effect::LoadLiveThreads { generation: 1 }));
        app.update(Event::Intent(Intent::OpenTab { tab: Tab::Usage }));
        app.update(Event::LiveThreads(sidebar::ThreadEvent::Loaded {
            generation: 1,
            items: Vec::new(),
        }));
        let mut waiting = chat_list::tests::item("Needs an answer", 1, false, true);
        waiting.attention = ot_client::domain::ChatAttention::NeedsApproval;
        let effects = app.update(Event::ChatList(chat_list::Event::Changed {
            generation: 0,
            item: waiting,
        }));
        assert!(effects.contains(&Effect::LoadLiveThreads { generation: 2 }));
        let view = app.view();
        assert_eq!(view.live_threads.len(), 1);
        assert_eq!(view.live_threads[0].note, "Approve");
        let threads = view.tabs.iter().find(|e| e.tab == Tab::Chats);
        assert_eq!(
            threads.and_then(|e| e.alert.as_deref()),
            Some("1 needs you")
        );
    }

    #[test]
    fn connecting_subscribes_from_the_cursor_and_the_stream_triggers_the_reload() {
        let mut app = App::new(AppConfig::default(), None, 0);
        assert_eq!(app.view().connection.status, ConnectionStatus::Connecting);
        assert_eq!(
            app.update(Event::Connection(ConnectionEvent::Connected)),
            [
                Effect::Subscribe { since: None },
                Effect::SubscribeHostNotices,
                Effect::SubscribeThemes,
                Effect::LoadAgentFeedback { generation: 1 },
                Effect::LoadSessionImportScan,
                Effect::LoadAgents,
                Effect::SubscribeUpdates
            ]
        );
        let effects = app.update(Event::StatusSubscribed);
        assert_eq!(
            effects[0],
            Effect::LoadPlans {
                filter: PlanFilter::Active,
                project_id: None,
                no_project: false,
                title: String::new(),
                sort: PlanSort::Updated,
                after: None,
                generation: 1,
            }
        );
        // The sidebar's live plans and the catalog load whatever screen is on top.
        assert!(effects.contains(&Effect::LoadLivePlans { generation: 1 }));
        assert!(effects.contains(&Effect::LoadCatalog));
        // The terminal list is followed from the first connection.
        assert!(effects.contains(&Effect::SubscribeTerminals {
            generation: 1,
            delay: Duration::ZERO,
        }));
        // The Threads and Automations lists are followed unseen too, for their tabs' counts.
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadChats { .. }))
        );
        assert!(effects.contains(&Effect::LoadAutomations { generation: 1 }));
    }

    #[test]
    fn with_notifications_on_the_automation_list_is_followed_from_the_first_connection() {
        let config = AppConfig {
            notifications_available: true,
            ..AppConfig::default()
        };
        let mut app = App::new(config, None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        let effects = app.update(Event::StatusSubscribed);
        assert!(
            effects.contains(&Effect::LoadAutomations { generation: 1 }),
            "{effects:?}"
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::SubscribeAutomationList { .. }))
        );

        // Off, the list is still followed after the next reconnect: the tab's count needs it.
        let saved = intent(&mut app, Intent::SetNotificationsEnabled { enabled: false });
        assert!(matches!(saved.as_slice(), [Effect::SaveNotifyPrefs { prefs }] if !prefs.enabled));
        app.update(Event::Connection(ConnectionEvent::Lost {
            reason: "gone".to_owned(),
        }));
        app.update(Event::Connection(ConnectionEvent::Connected));
        let again = app.update(Event::StatusSubscribed);
        assert!(
            again
                .iter()
                .any(|e| matches!(e, Effect::LoadAutomations { .. })),
            "{again:?}"
        );

        // Turning it on again starts following at once.
        let on = intent(&mut app, Intent::SetNotificationsEnabled { enabled: true });
        assert!(on.contains(&Effect::PrepareNotifications));
        assert!(
            on.iter()
                .any(|e| matches!(e, Effect::LoadAutomations { .. }))
        );
    }

    #[test]
    fn an_automationd_run_settling_while_watching_is_a_toast_and_one_replayed_at_connect_is_not() {
        use crate::automations::tests::{NOW, item, run};
        use ot_client::AutomationListChanged;
        use ot_client::domain::AutomationRunStatus;

        let config = AppConfig {
            notifications_available: true,
            ..AppConfig::default()
        };
        let mut app = App::new(config, None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app.update(Event::StatusSubscribed);
        let row = item("Nightly", NOW, true);
        let chat = ChatId::new_v7();
        let settled = |status| {
            let mut row = row.clone();
            let mut last = run(row.automation.id, status, Some("exit code 2"));
            last.chat_id = Some(chat);
            row.last_run = Some(last);
            row
        };
        // What had settled when the list loaded is not news.
        let old = settled(AutomationRunStatus::Failed);
        app.update(Event::Automations(automations::Event::Loaded {
            generation: 1,
            items: vec![old.clone()],
        }));
        app.update(Event::Automations(automations::Event::Changed {
            generation: 1,
            change: AutomationListChanged {
                event_id: 1,
                item: old,
            },
        }));
        assert!(app.view().toasts.is_empty());

        // A new run settling while watching is.
        let fresh = settled(AutomationRunStatus::Failed);
        app.update(Event::Automations(automations::Event::Changed {
            generation: 1,
            change: AutomationListChanged {
                event_id: 2,
                item: fresh,
            },
        }));
        let toasts = app.view().toasts;
        assert_eq!(toasts.len(), 1);
        assert_eq!(toasts[0].title, "Nightly failed");
        assert_eq!(toasts[0].copy_text.as_deref(), Some("exit code 2"));
        assert!(toasts[0].actions.iter().any(|a| a.label == "Open chat"));
    }

    #[test]
    fn navigation_pushes_pops_and_switches_tabs() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        assert_eq!(screen_name(&app), "plans");
        assert!(!app.view().can_go_back);

        let effects = intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
        assert_eq!(
            effects,
            [
                Effect::LoadPlan { plan_id },
                Effect::LoadAgents,
                Effect::LoadPlanChat { plan_id }
            ],
            "the plan and its chat, for the dock"
        );
        assert_eq!(screen_name(&app), "detail");
        assert!(app.view().can_go_back);

        let effects = intent(
            &mut app,
            Intent::OpenRun {
                plan_id: plan_id.to_string(),
                run_id: None,
            },
        );
        assert_eq!(effects, [Effect::LoadRun { plan_id }]);
        assert_eq!(screen_name(&app), "run");

        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "detail");
        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "plans");
        assert!(
            intent(&mut app, Intent::Back).is_empty(),
            "nothing to pop at the root"
        );

        intent(&mut app, Intent::OpenTab { tab: Tab::Search });
        assert_eq!((screen_name(&app), app.view().tab), ("search", Tab::Search));
        // A plan opened from a search hit keeps the search tab selected, and Back returns to it.
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
        assert_eq!((screen_name(&app), app.view().tab), ("detail", Tab::Search));
        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "search");
        assert_eq!(
            intent(&mut app, Intent::OpenTab { tab: Tab::Settings }),
            [
                Effect::Ping,
                Effect::LoadPermissions,
                Effect::LoadKeepAwake,
                Effect::LoadPower {
                    delay: Duration::ZERO,
                    generation: 1
                },
            ],
            "Settings opens on General: the round trip, the permissions and keep awake"
        );
        assert!(
            intent(
                &mut app,
                Intent::OpenPlan {
                    plan_id: "junk".to_owned()
                }
            )
            .is_empty()
        );
        assert_eq!(
            screen_name(&app),
            "settings",
            "an id that does not parse is ignored"
        );
    }

    #[test]
    fn a_task_opens_from_its_plan_steps_along_it_and_backs_out_to_the_plan() {
        let mut app = app();
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let tasks = [
            task(p.id, 1, WorkStatus::Completed),
            task(p.id, 2, WorkStatus::Pending),
            task(p.id, 3, WorkStatus::Pending),
        ];
        let open_task = |t: &ot_client::domain::Task| Intent::OpenTask {
            plan_id: p.id.to_string(),
            task_id: t.id.to_string(),
        };
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: p.id.to_string(),
            },
        );
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id: p.id,
            plan: Some(p.clone()),
            tasks: tasks.to_vec(),
            runs: Vec::new(),
        }));

        assert_eq!(
            intent(&mut app, open_task(&tasks[0])),
            [Effect::LoadTaskPanel {
                plan_id: p.id,
                task_id: tasks[0].id,
                generation: 1,
            }],
            "the plan on show is loaded and kept fresh by the stream: only the task's panel loads"
        );
        let view = app.view();
        assert_eq!((screen_name(&app), view.tab), ("task", Tab::Plans));
        assert_eq!(view.title, "task 1");
        let ScreenView::TaskDetail { view: shown } = view.screen else {
            panic!("expected the task screen");
        };
        assert_eq!(shown.next_task_id, Some(tasks[1].id.to_string()));

        assert!(
            intent(&mut app, open_task(&tasks[1]))
                .iter()
                .all(|e| matches!(e, Effect::LoadTaskPanel { .. })),
            "the next task of the same plan needs no plan reload, only its own panel"
        );
        assert_eq!(app.view().title, "task 2");
        assert_eq!(
            intent(&mut app, Intent::Refresh),
            [
                Effect::SettleRefresh { generation: 1 },
                Effect::LoadPlan { plan_id: p.id },
                Effect::LoadAgents
            ]
        );
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id: p.id,
            plan: Some(p.clone()),
            tasks: tasks.to_vec(),
            runs: Vec::new(),
        }));
        assert!(
            intent(&mut app, open_task(&tasks[2]))
                .iter()
                .all(|e| matches!(e, Effect::LoadTaskPanel { .. }))
        );
        assert_eq!(app.view().title, "task 3");
        assert_eq!(
            intent(&mut app, Intent::Back),
            [],
            "back on the plan reloads nothing"
        );
        assert_eq!(
            screen_name(&app),
            "detail",
            "stepping replaced, not pushed: one Back from any stepped-to task lands on the plan"
        );

        assert!(
            intent(
                &mut app,
                Intent::OpenTask {
                    plan_id: p.id.to_string(),
                    task_id: "junk".to_owned(),
                }
            )
            .is_empty()
        );
        assert_eq!(
            screen_name(&app),
            "detail",
            "an id that does not parse is ignored"
        );
    }

    #[test]
    fn stepping_walks_every_task_and_wraps_at_both_ends() {
        let mut app = app();
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let tasks: Vec<_> = (1..=4)
            .map(|n| task(p.id, n, WorkStatus::Pending))
            .collect();
        let step = |app: &mut App, direction| intent(app, Intent::StepTask { direction });
        let on = |app: &App| match app.view().screen {
            ScreenView::TaskDetail { view } => view.task_id,
            other => panic!("not a task: {other:?}"),
        };
        assert!(
            step(&mut app, StepDirection::Next).is_empty(),
            "off a task screen it does nothing"
        );
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: p.id.to_string(),
            },
        );
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id: p.id,
            plan: Some(p.clone()),
            tasks: tasks.clone(),
            runs: Vec::new(),
        }));

        // From every position, → reaches the next and ← the previous, wrapping at the ends.
        for (i, from) in tasks.iter().enumerate() {
            open_task(&mut app, p.id, from.id);
            assert!(
                step(&mut app, StepDirection::Next)
                    .iter()
                    .all(|e| matches!(e, Effect::LoadTaskPanel { .. })),
                "stepping needs no plan reload, only the task's panel"
            );
            assert_eq!(on(&app), tasks[(i + 1) % 4].id.to_string());
            intent(&mut app, Intent::Back);
            open_task(&mut app, p.id, from.id);
            step(&mut app, StepDirection::Previous);
            assert_eq!(on(&app), tasks[(i + 3) % 4].id.to_string());
            intent(&mut app, Intent::Back);
        }

        // Holding → from task 1 walks all four and comes back round (the bug stopped at task 2).
        open_task(&mut app, p.id, tasks[0].id);
        let walked: Vec<_> = (0..4)
            .map(|_| {
                step(&mut app, StepDirection::Next);
                on(&app)
            })
            .collect();
        let expected: Vec<_> = [1, 2, 3, 0].map(|i| tasks[i].id.to_string()).to_vec();
        assert_eq!(walked, expected);
        intent(&mut app, Intent::Back);
        assert_eq!(
            screen_name(&app),
            "detail",
            "one Back after any number of steps"
        );

        // A one-task plan does not step.
        let lone = plan("Lone", WorkStatus::InProgress, 1);
        let only = task(lone.id, 1, WorkStatus::Pending);
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: lone.id.to_string(),
            },
        );
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id: lone.id,
            plan: Some(lone.clone()),
            tasks: vec![only.clone()],
            runs: Vec::new(),
        }));
        open_task(&mut app, lone.id, only.id);
        assert!(step(&mut app, StepDirection::Next).is_empty());
        assert!(step(&mut app, StepDirection::Previous).is_empty());
        assert_eq!(on(&app), only.id.to_string());
    }

    #[test]
    fn a_task_opened_away_from_its_plan_loads_the_plan_and_follows_status() {
        let mut app = app();
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let t = task(p.id, 1, WorkStatus::Pending);
        intent(&mut app, Intent::OpenTab { tab: Tab::Search });
        assert_eq!(
            intent(
                &mut app,
                Intent::OpenTask {
                    plan_id: p.id.to_string(),
                    task_id: t.id.to_string(),
                }
            ),
            [
                Effect::LoadPlan { plan_id: p.id },
                Effect::LoadAgents,
                Effect::LoadPlanChat { plan_id: p.id },
                Effect::LoadTaskPanel {
                    plan_id: p.id,
                    task_id: t.id,
                    generation: 1,
                }
            ]
        );
        assert_eq!(app.view().title, "Loading…");
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id: p.id,
            plan: Some(p.clone()),
            tasks: vec![t.clone()],
            runs: Vec::new(),
        }));
        app.update(Event::StatusChanged(TaskStatusChanged {
            event_id: 1,
            task_id: t.id,
            plan_id: p.id,
            status: WorkStatus::InProgress,
            at: ot_client::domain::UnixMillis(0),
        }));
        let view = app.view();
        assert_eq!(view.tab, Tab::Search);
        assert!(matches!(&view.screen, ScreenView::TaskDetail { view } if view.is_active));
        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "search");
    }

    #[test]
    fn losing_the_connection_marks_everything_stale_once_and_reconnects() {
        let mut app = app();
        let lost = || {
            Event::Connection(ConnectionEvent::Lost {
                reason: "gone".to_owned(),
            })
        };
        app.update(Event::Connection(ConnectionEvent::Connected));
        assert_eq!(
            app.update(lost()),
            [Effect::Reconnect, Effect::RetryPace { fast: false }]
        );
        assert_eq!(
            app.update(lost()),
            [],
            "already offline: one reconnect loop is enough"
        );
        let view = app.view();
        assert_eq!(view.connection.status, ConnectionStatus::Offline);
        assert_eq!(view.connection.detail.as_deref(), Some("gone"));
        assert!(matches!(&view.screen, ScreenView::Plans { view } if view.stale));
        // A stream that ends while offline changes nothing.
        assert_eq!(app.update(Event::StatusStreamEnded), []);
    }

    #[test]
    fn a_replaced_daemon_warns_once_and_says_why_it_restarts() {
        let config = AppConfig {
            same_host: true,
            ..AppConfig::default()
        };
        let mut app = App::new(config, None, 0);
        app.update(Event::Connection(ConnectionEvent::Lost {
            reason: "Connection refused".into(),
        }));
        app.update(Event::DaemonReplaced { pid: 20035 });
        app.update(Event::DaemonReplaced { pid: 20035 });
        let view = app.view();
        let [toast] = view.toasts.as_slice() else {
            panic!("expected exactly one toast: {:?}", view.toasts);
        };
        assert_eq!(toast.tone, crate::toasts::ToastTone::Warning);
        assert_eq!(toast.title, "OpenThrottle was restarted");
        let body = toast.body.as_deref().unwrap_or_default();
        assert!(body.contains("process 20035"), "{body}");
        assert!(body.contains("Any run it was doing was stopped."), "{body}");
        let why = "Restarting OpenThrottle, which stopped answering…";
        assert!(
            view.connection
                .banner
                .is_some_and(|b| b.text.starts_with(why))
        );

        // Once the new daemon answers, the next start reads as usual again.
        app.update(Event::Connection(ConnectionEvent::Connected));
        app.update(Event::Connection(ConnectionEvent::Lost {
            reason: "Connection refused".into(),
        }));
        app.update(Event::DaemonLifecycle(DaemonLifecycle::Starting));
        assert!(
            app.view()
                .connection
                .banner
                .is_some_and(|b| b.text.starts_with("Starting OpenThrottle…"))
        );
    }

    #[test]
    fn a_refresh_spins_until_its_own_effects_settle() {
        let mut app = App::new(AppConfig::default(), None, 0);
        assert!(!app.view().refreshing);
        let effects = app.update(Event::Intent(Intent::Refresh));
        let Some(Effect::SettleRefresh { generation }) = effects.first() else {
            panic!("the refresh is not tracked: {effects:?}");
        };
        let first = *generation;
        assert!(app.view().refreshing);

        // A second press before the first settles: the first one's end does not stop the spin.
        let effects = app.update(Event::Intent(Intent::Refresh));
        assert_eq!(
            effects.first(),
            Some(&Effect::SettleRefresh {
                generation: first + 1
            })
        );
        assert_eq!(app.update(Event::RefreshSettled { generation: first }), []);
        assert!(app.view().refreshing);
        app.update(Event::RefreshSettled {
            generation: first + 1,
        });
        assert!(!app.view().refreshing);
    }

    #[test]
    fn a_launch_before_the_daemon_answers_is_starting_and_shows_saved_data() {
        let mut app = App::new(AppConfig::default(), None, 0);
        let lost = || {
            Event::Connection(ConnectionEvent::Lost {
                reason: "Connection refused".to_owned(),
            })
        };
        let effects = app.update(lost());
        let Some(Effect::StartingDeadline { generation, .. }) = effects.get(1) else {
            panic!("no grace period: {effects:?}");
        };
        let generation = *generation;
        assert_eq!(effects[0], Effect::Reconnect);
        assert_eq!(effects[2], Effect::RetryPace { fast: true });
        assert_eq!(app.update(lost()), [], "a failed retry changes nothing");
        let view = app.view();
        assert_eq!(view.connection.status, ConnectionStatus::Starting);
        assert!(view.connection.banner.as_ref().is_some_and(|b| b.busy));
        assert!(matches!(&view.screen, ScreenView::Plans { view } if view.stale));

        // The host says it is replacing the daemon: the words change, the state does not.
        app.update(Event::DaemonLifecycle(DaemonLifecycle::Updating));
        assert!(
            app.view()
                .connection
                .banner
                .is_some_and(|b| b.text.starts_with("Finishing the update…"))
        );
        // That was a new start: the first one's deadline no longer counts, its own does.
        assert_eq!(app.update(Event::StartingDeadline { generation }), []);
        assert_eq!(app.view().connection.status, ConnectionStatus::Starting);
        assert_eq!(
            app.update(Event::StartingDeadline {
                generation: generation + 1
            }),
            [Effect::RetryPace { fast: false }]
        );
        assert_eq!(app.view().connection.status, ConnectionStatus::Offline);

        // "Try again" is a start of its own.
        let effects = app.update(Event::Intent(Intent::RetryConnection));
        assert!(
            effects.contains(&Effect::RetryPace { fast: true }),
            "{effects:?}"
        );
        assert_eq!(app.view().connection.status, ConnectionStatus::Starting);
    }

    #[test]
    fn starting_from_the_detail_opens_the_new_run() {
        let mut app = app();
        let p = plan("Spikes", WorkStatus::Pending, 1);
        let t = task(p.id, 1, WorkStatus::Pending);
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: p.id.to_string(),
            },
        );
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id: p.id,
            plan: Some(p.clone()),
            tasks: vec![t],
            runs: Vec::new(),
        }));
        assert_eq!(
            intent(&mut app, Intent::StartRun),
            [Effect::StartRun { plan_id: p.id }]
        );
        let started = run(p.id, RunStatus::InProgress);
        let effects = app.update(Event::RunStarted {
            plan_id: p.id,
            run: started.clone(),
        });
        assert_eq!(screen_name(&app), "run");
        assert!(effects.contains(&Effect::LoadRun { plan_id: p.id }));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::PollOutput { run_id, .. } if *run_id == started.id))
        );
    }

    #[test]
    fn a_status_event_moves_every_screen_and_the_cursor_only_forward() {
        let mut app = app();
        let p = plan("Spikes", WorkStatus::Pending, 1);
        let t = task(p.id, 1, WorkStatus::Pending);
        app.update(plans_loaded(
            0,
            false,
            vec![plans::PlanSnapshot {
                plan: p.clone(),
                tasks: vec![(t.id, t.status)],
                task_titles: vec![t.title.clone()],
                in_review: Vec::new(),
                queued: None,
                latest_run: None,
            }],
            None,
        ));
        let change = |event_id, status| {
            Event::StatusChanged(TaskStatusChanged {
                event_id,
                task_id: t.id,
                plan_id: p.id,
                status,
                at: ot_client::domain::UnixMillis(0),
            })
        };
        app.update(change(7, WorkStatus::Completed));
        app.update(change(3, WorkStatus::Completed));
        assert_eq!(app.snapshot(1).cursor, Some(7));
        assert!(matches!(&app.view().screen, ScreenView::Plans { view } if view.rows[0].done == 1));
    }

    #[test]
    fn the_cache_round_trips_through_a_new_app_and_a_stale_one_drops_its_cursor() {
        let mut first = app();
        let p = plan("Spikes", WorkStatus::Pending, 1);
        first.update(plans_loaded(
            0,
            false,
            vec![plans::PlanSnapshot {
                plan: p,
                tasks: Vec::new(),
                task_titles: Vec::new(),
                in_review: Vec::new(),
                queued: None,
                latest_run: None,
            }],
            None,
        ));
        first.update(Event::StatusChanged(TaskStatusChanged {
            event_id: 4,
            task_id: ot_client::domain::TaskId::new_v7(),
            plan_id: PlanId::new_v7(),
            status: WorkStatus::Completed,
            at: ot_client::domain::UnixMillis(0),
        }));
        let saved = first.snapshot(1_000);

        let mut second = App::new(AppConfig::default(), Some(saved.clone()), 2_000);
        assert!(
            matches!(&second.view().screen, ScreenView::Plans { view } if view.stale && view.total == 1)
        );
        assert_eq!(
            second.update(Event::Connection(ConnectionEvent::Connected)),
            [
                Effect::Subscribe { since: Some(4) },
                Effect::SubscribeHostNotices,
                Effect::SubscribeThemes,
                Effect::LoadAgentFeedback { generation: 1 },
                Effect::LoadSessionImportScan,
                Effect::LoadAgents,
                Effect::SubscribeUpdates
            ]
        );
        let mut old = App::new(
            AppConfig::default(),
            Some(saved),
            1_000 + cache::CURSOR_MAX_AGE_MS + 1,
        );
        assert_eq!(
            old.update(Event::Connection(ConnectionEvent::Connected)),
            [
                Effect::Subscribe { since: None },
                Effect::SubscribeHostNotices,
                Effect::SubscribeThemes,
                Effect::LoadAgentFeedback { generation: 1 },
                Effect::LoadSessionImportScan,
                Effect::LoadAgents,
                Effect::SubscribeUpdates
            ]
        );
    }

    #[test]
    fn chats_open_beside_the_list_or_pushed_over_it() {
        let mut app = app();
        let effects = intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadChats { .. }))
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::SubscribeChatList { .. }))
        );
        assert!(effects.contains(&Effect::LoadChatSetup));
        assert_eq!(screen_name(&app), "chats");
        assert_eq!(app.view().tab, Tab::Chats);
        assert!(matches!(
            &app.view().screen,
            ScreenView::ChatList { selected: None, .. }
        ));

        // A new chat beside the list: the route stays, the view carries the conversation.
        let effects = intent(&mut app, Intent::SelectChat { chat_id: None });
        assert!(effects.contains(&Effect::UnsubscribeChat));
        assert_eq!(screen_name(&app), "chats");
        assert!(matches!(
            &app.view().screen,
            ScreenView::ChatList { selected: Some(chat), .. } if chat.is_new
        ));

        // The same chat pushed over the list (compact): Back returns to the list, keeping it.
        intent(&mut app, Intent::OpenChat { chat_id: None });
        assert_eq!(screen_name(&app), "chat");
        // A thread not started yet has only its breadcrumb, and no worktree to open.
        let ScreenView::Chat { view, .. } = app.view().screen else {
            panic!("expected the chat screen");
        };
        assert_eq!(
            view.toolbar
                .breadcrumb
                .as_ref()
                .map(|b| b.text())
                .as_deref(),
            Some("Threads / New thread")
        );
        assert!(
            view.toolbar.secondary.is_empty() && view.drawer.is_none_or(|d| d.properties.is_none())
        );
        assert_eq!(intent(&mut app, Intent::OpenThreadWorktree), []);
        assert!(app.view().can_go_back);
        assert_eq!(app.view().title, "New thread");
        assert_eq!(app.view().tab, Tab::Chats);
        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "chats");

        // An id that is not a chat's does nothing.
        assert_eq!(
            intent(
                &mut app,
                Intent::OpenChat {
                    chat_id: Some("nope".to_owned())
                }
            ),
            []
        );
        assert_eq!(screen_name(&app), "chats");

        // Another tab drops the stack; coming back finds the conversation still there.
        intent(&mut app, Intent::OpenTab { tab: Tab::Search });
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        assert!(matches!(
            &app.view().screen,
            ScreenView::ChatList {
                selected: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn opening_a_chat_loads_its_turns_and_a_late_answer_for_another_chat_is_ignored() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let first = ot_client::domain::ChatId::new_v7();
        let second = ot_client::domain::ChatId::new_v7();
        let effects = intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(first.to_string()),
            },
        );
        let Some(Effect::LoadConversation {
            generation: stale, ..
        }) = effects
            .iter()
            .find(|e| matches!(e, Effect::LoadConversation { .. }))
            .cloned()
        else {
            panic!("expected a load, got {effects:?}");
        };
        intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(second.to_string()),
            },
        );
        let page = ot_client::ChatTurnsPage {
            undo_edit: None,
            turns: Vec::new(),
            earlier: None,
            last_event_id: 3,
            agent_sessions: Vec::new(),
            goal: None,
        };
        let effects = app.update(Event::Conversation(conversation::Event::Loaded {
            generation: stale,
            before: None,
            chat: None,
            page,
        }));
        assert_eq!(
            effects,
            [],
            "the first chat's answer does not touch the second's screen"
        );
    }

    /// The Chats tab with two listed chats, the first of them open.
    fn chats_with_open_thread() -> (App, ot_client::domain::Chat, ot_client::domain::Chat) {
        let mut app = app();
        let effects = intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let Some(Effect::LoadChats { generation, .. }) = effects
            .iter()
            .find(|e| matches!(e, Effect::LoadChats { .. }))
            .cloned()
        else {
            panic!("expected the chats to load, got {effects:?}");
        };
        let open = crate::chat_list::tests::chat("Open", 2, false);
        let other = crate::chat_list::tests::chat("Other", 1, false);
        let row = |chat: &ot_client::domain::Chat| ot_client::domain::ChatListItem {
            detail: Default::default(),
            chat: chat.clone(),
            running: false,
            attention: ot_client::domain::ChatAttention::Idle,
        };
        app.update(Event::ChatList(chat_list::Event::Loaded {
            generation,
            more: false,
            page: ot_client::Page {
                items: vec![row(&open), row(&other)],
                next: None,
            },
        }));
        intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(open.id.to_string()),
            },
        );
        assert_eq!(app.selected_chat(), Some(open.id));
        (app, open, other)
    }

    fn delete_by(app: &mut App, chat_id: ChatId, menu: bool) -> Vec<Effect> {
        let chat_id = chat_id.to_string();
        intent(
            app,
            if menu {
                Intent::ChatRowAction {
                    chat_id,
                    action: chat_list::RowAction::Delete,
                }
            } else {
                Intent::DeleteChat { chat_id }
            },
        )
    }

    #[test]
    fn deleting_another_thread_removes_its_row_by_either_path_and_keeps_the_open_one() {
        for menu in [true, false] {
            let (mut app, open, other) = chats_with_open_thread();
            let effects = delete_by(&mut app, other.id, menu);
            assert!(effects.contains(&Effect::DeleteChat { chat_id: other.id }));
            assert!(app.chat_list.chat(other.id).is_none(), "menu: {menu}");
            assert!(app.chat_list.chat(open.id).is_some());
            assert_eq!(app.selected_chat(), Some(open.id));
        }
    }

    #[test]
    fn deleting_the_open_thread_removes_its_row_and_opens_a_new_thread_by_either_path() {
        for menu in [true, false] {
            let (mut app, open, other) = chats_with_open_thread();
            let before = app.tab.stack.clone();
            let effects = delete_by(&mut app, open.id, menu);
            assert!(effects.contains(&Effect::DeleteChat { chat_id: open.id }));
            assert!(app.chat_list.chat(open.id).is_none(), "menu: {menu}");
            assert!(app.chat_list.chat(other.id).is_some());
            assert!(app.conversation.is_some(), "a new thread is showing");
            assert_eq!(app.selected_chat(), None, "menu: {menu}");
            assert_eq!(app.tab.stack, before);
            assert!(
                app.cache.conversations.iter().all(|s| s.chat.id != open.id),
                "the deleted thread is not cached for a later open"
            );
            // Back never lands on the deleted thread: history holds routes, and the panel
            // shows the new thread whatever it returns to.
            app.update(Event::Intent(Intent::HistoryBack));
            assert_eq!(app.selected_chat(), None);
        }
    }

    #[test]
    fn undoing_a_deleted_open_thread_restores_the_row_without_reopening_it() {
        let (mut app, open, _other) = chats_with_open_thread();
        delete_by(&mut app, open.id, true);
        let mut deleted = open.clone();
        deleted.deleted_at = Some(ot_client::domain::UnixMillis(1));
        app.update(Event::ChatList(chat_list::Event::Deleted { chat: deleted }));
        let effects = intent(&mut app, Intent::UndoDeleteChat);
        assert!(effects.contains(&Effect::RestoreChat { chat_id: open.id }));
        app.update(Event::ChatList(chat_list::Event::Restored {
            chat: open.clone(),
        }));
        assert!(app.chat_list.chat(open.id).is_some());
        assert_eq!(
            app.selected_chat(),
            None,
            "the panel stays on the new thread"
        );
    }

    #[test]
    fn a_failed_delete_of_the_open_thread_puts_the_row_back() {
        let (mut app, open, _other) = chats_with_open_thread();
        delete_by(&mut app, open.id, true);
        assert!(app.chat_list.chat(open.id).is_none());
        app.update(Event::ChatList(chat_list::Event::DeleteFailed {
            chat_id: open.id,
            message: Some("daemon said no".to_owned()),
        }));
        assert!(app.chat_list.chat(open.id).is_some());
        assert_eq!(app.view().toasts.len(), 1, "the error is shown");
    }

    #[test]
    fn the_window_title_is_the_active_tabs_with_what_the_focused_chat_needs() {
        use ot_client::domain::ChatAttention;
        let mut app = app();
        assert_eq!(app.view().window_title, "Plans");
        let effects = intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let Some(Effect::LoadChats { generation, .. }) = effects
            .iter()
            .find(|e| matches!(e, Effect::LoadChats { .. }))
            .cloned()
        else {
            panic!("expected the chats to load, got {effects:?}");
        };
        let fix = crate::chat_list::tests::chat("Fix flaky test", 2, false);
        let other = crate::chat_list::tests::chat("Other", 1, false);
        let item = |chat: &ot_client::domain::Chat, attention| ot_client::domain::ChatListItem {
            detail: Default::default(),
            chat: chat.clone(),
            running: true,
            attention,
        };
        app.update(Event::ChatList(chat_list::Event::Loaded {
            generation,
            more: false,
            page: ot_client::Page {
                items: vec![
                    item(&fix, ChatAttention::NeedsApproval),
                    item(&other, ChatAttention::NeedsInput),
                ],
                next: None,
            },
        }));
        assert_eq!(app.view().window_title, "Threads · 2 waiting");
        intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(fix.id.to_string()),
            },
        );
        assert_eq!(
            app.view().window_title,
            "Needs approval · Fix flaky test · 1 waiting"
        );
    }

    #[test]
    fn a_draft_edit_that_changes_nothing_else_is_only_an_echo() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let chat = crate::chat_list::tests::chat("c", 1, false);
        intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(chat.id.to_string()),
            },
        );
        let mut type_text = |text: &str| {
            intent(
                &mut app,
                Intent::SetChatDraft {
                    text: text.to_owned(),
                },
            );
            app.view()
        };
        let he = type_text("he");
        let hel = type_text("hel");
        assert_ne!(he, hel);
        let mut last = he.clone();
        assert!(adopt_echo(&hel, &mut last), "the draft differed");
        assert_eq!(last, hel, "and nothing else did");
        assert!(!adopt_echo(&hel, &mut last), "nothing left to adopt");

        // A draft that opens the `/` menu changes more than the echo.
        let slash = type_text("/cl");
        let mut last = hel;
        assert!(adopt_echo(&slash, &mut last));
        assert_ne!(last, slash);
    }

    #[test]
    fn a_slash_command_in_the_composer_runs_instead_of_sending() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let mut chat = crate::chat_list::tests::chat("c", 1, false);
        chat.resume_session_id = Some("s-1".to_owned());
        let effects = intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(chat.id.to_string()),
            },
        );
        let Some(Effect::LoadConversation { generation, .. }) = effects
            .iter()
            .find(|e| matches!(e, Effect::LoadConversation { .. }))
            .cloned()
        else {
            panic!("expected a load, got {effects:?}");
        };
        let turn = crate::conversation::tests::turn(
            chat.id,
            1,
            ot_client::domain::TurnStatus::Completed,
            "hi",
        );
        app.update(Event::Conversation(conversation::Event::Loaded {
            generation,
            before: None,
            chat: Some(Box::new(ot_client::domain::ChatListItem {
                detail: Default::default(),
                chat: chat.clone(),
                running: false,
                attention: ot_client::domain::ChatAttention::Idle,
            })),
            page: ot_client::ChatTurnsPage {
                undo_edit: None,
                turns: vec![ot_client::ChatTurnEvents {
                    turn,
                    events: Vec::new(),
                }],
                earlier: None,
                last_event_id: 1,
                agent_sessions: Vec::new(),
                goal: None,
            },
        }));
        intent(
            &mut app,
            Intent::SetChatDraft {
                text: "/cl".to_owned(),
            },
        );
        let slash = |app: &App| match app.view().screen {
            ScreenView::ChatList {
                selected: Some(view),
                ..
            } => view
                .composer
                .slash_commands
                .iter()
                .map(|c| c.name.clone())
                .collect::<Vec<_>>(),
            other => panic!("no thread beside the list: {other:?}"),
        };
        assert_eq!(slash(&app), ["/clear"]);
        intent(
            &mut app,
            Intent::SetChatDraft {
                text: "/clear".to_owned(),
            },
        );
        let effects = intent(&mut app, Intent::SendChat);
        assert!(
            effects.iter().any(|e| matches!(
                e,
                Effect::RunSessionCommand { chat_id, command: SessionCommand::Clear } if *chat_id == chat.id
            )),
            "{effects:?}"
        );
        assert!(!effects.iter().any(|e| matches!(e, Effect::SendChat { .. })));
        assert_eq!(app.composer.draft(), "");
        assert!(slash(&app).is_empty());
    }

    #[test]
    fn a_goal_word_with_no_goal_or_a_bad_limit_sends_nothing() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let chat = crate::chat_list::tests::chat("c", 1, false);
        intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(chat.id.to_string()),
            },
        );
        let typed = |app: &mut App, text: &str| {
            intent(
                app,
                Intent::SetChatDraft {
                    text: text.to_owned(),
                },
            );
            intent(app, Intent::SendChat)
        };
        // With no goal there is nothing to show or pause, and nothing is sent.
        for draft in ["/goal", "/goal pause", "/goal --turns 0 x"] {
            let effects = typed(&mut app, draft);
            assert!(
                !effects.iter().any(|e| matches!(e, Effect::SendChat { .. })),
                "{draft}: {effects:?}"
            );
        }
    }

    #[test]
    fn slash_fork_opens_the_fork_with_the_rest_as_its_draft_while_a_turn_runs() {
        use ot_client::ComposerDraftTarget;
        use ot_client::domain::TurnStatus;

        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let mut chat = crate::chat_list::tests::chat("c", 1, false);
        chat.resume_session_id = Some("s-1".to_owned());
        let effects = intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(chat.id.to_string()),
            },
        );
        let Some(Effect::LoadConversation { generation, .. }) = effects
            .iter()
            .find(|e| matches!(e, Effect::LoadConversation { .. }))
            .cloned()
        else {
            panic!("expected a load, got {effects:?}");
        };
        let turns = [(1, TurnStatus::Completed), (2, TurnStatus::Running)]
            .into_iter()
            .map(|(seq, status)| ot_client::ChatTurnEvents {
                turn: crate::conversation::tests::turn(chat.id, seq, status, "hi"),
                events: Vec::new(),
            })
            .collect();
        app.update(Event::Conversation(conversation::Event::Loaded {
            generation,
            before: None,
            chat: Some(Box::new(ot_client::domain::ChatListItem {
                detail: Default::default(),
                chat: chat.clone(),
                running: true,
                attention: ot_client::domain::ChatAttention::Working,
            })),
            page: ot_client::ChatTurnsPage {
                undo_edit: None,
                turns,
                earlier: None,
                last_event_id: 1,
                agent_sessions: Vec::new(),
                goal: None,
            },
        }));
        intent(
            &mut app,
            Intent::SetChatDraft {
                text: "/fork try it with X".to_owned(),
            },
        );

        let effects = intent(&mut app, Intent::SendChat);

        let typed = "/fork try it with X".to_owned();
        assert!(
            effects.contains(&Effect::ForkFromComposer {
                chat_id: chat.id,
                typed: typed.clone(),
                draft: "try it with X".to_owned(),
            }),
            "{effects:?}"
        );
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::SendChat { .. } | Effect::CancelChat { .. }))
        );
        assert_eq!(app.composer.draft(), typed, "kept until the fork is made");

        let mut fork = chat.clone();
        fork.id = ot_client::domain::ChatId::new_v7();
        fork.forked_from_chat_id = Some(chat.id);
        let effects = app.update(Event::ForkedFromComposer {
            chat: Box::new(fork.clone()),
            typed,
            draft: "try it with X".to_owned(),
        });

        assert_eq!(app.conversation_chat_id(), Some(fork.id));
        assert_eq!(app.composer.draft(), "try it with X");
        let target = ComposerDraftTarget::Chat { chat_id: fork.id };
        assert!(
            effects.iter().any(|e| matches!(
                e,
                Effect::SaveDraft { target: saved, text, .. }
                    if *saved == target && text == "try it with X"
            )),
            "{effects:?}"
        );
        assert!(!effects.contains(&Effect::LoadDraft { target }));
        intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(chat.id.to_string()),
            },
        );
        assert_eq!(app.composer.draft(), "", "the command left its thread");
    }

    #[test]
    fn a_turn_completing_on_screen_asks_for_a_next_message_only_when_the_setting_is_on() {
        use ot_client::domain::TurnStatus;

        for (on, away) in [(false, false), (true, false), (true, true)] {
            let mut app = app();
            intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
            intent(&mut app, Intent::SetSuggestPrompts { enabled: on });
            let chat = crate::chat_list::tests::chat("c", 1, false);
            let effects = intent(
                &mut app,
                Intent::SelectChat {
                    chat_id: Some(chat.id.to_string()),
                },
            );
            let Some(Effect::LoadConversation { generation, .. }) = effects
                .iter()
                .find(|e| matches!(e, Effect::LoadConversation { .. }))
                .cloned()
            else {
                panic!("expected a load, got {effects:?}");
            };
            let mut turn = crate::conversation::tests::turn(chat.id, 1, TurnStatus::Running, "hi");
            app.update(Event::Conversation(conversation::Event::Loaded {
                generation,
                before: None,
                chat: None,
                page: ot_client::ChatTurnsPage {
                    undo_edit: None,
                    turns: vec![ot_client::ChatTurnEvents {
                        turn: turn.clone(),
                        events: Vec::new(),
                    }],
                    earlier: None,
                    last_event_id: 1,
                    agent_sessions: Vec::new(),
                    goal: None,
                },
            }));
            if away {
                intent(&mut app, Intent::OpenTab { tab: Tab::Plans });
            }
            turn.status = TurnStatus::Completed;
            let turn_id = turn.id;
            let effects = app.update(Event::Conversation(conversation::Event::TurnChanged {
                turn,
            }));
            assert_eq!(
                effects.contains(&Effect::SuggestNextPrompt { turn_id }),
                on && !away,
                "on {on}, away {away}: {effects:?}"
            );
        }
    }

    #[test]
    fn an_archived_chat_shows_the_archived_bar_and_a_raced_send_is_not_an_error() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let chat = crate::chat_list::tests::chat("c", 1, false);
        intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(chat.id.to_string()),
            },
        );
        let open = |app: &App| match app.view().screen {
            ScreenView::ChatList {
                selected: Some(view),
                ..
            } => view,
            other => panic!("no thread beside the list: {other:?}"),
        };
        assert!(open(&app).archived.is_none());
        // The daemon refuses the send as archived: the bar, not a toast or an error.
        let failure =
            ClientFailure::conflict(ot_client::Conflict::ChatArchived { chat_id: chat.id });
        let effects = app.update(Event::ChatSendFinished {
            token: RETRY_TOKEN,
            result: Err(failure),
        });
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::ToastTimer { .. })),
            "{effects:?}"
        );
        let view = open(&app);
        let bar = view.archived.as_ref().expect("the archived bar");
        assert_eq!(bar.message, "Archived · Unarchive to reply");
        assert_eq!(bar.action_label, "Unarchive");
        assert!(!view.composer.can_send && !view.composer.can_edit);
        assert_eq!(
            view.composer.send_disabled_reason.as_deref(),
            Some("Archived · Unarchive to reply")
        );
        assert!(view.banner.is_none() && view.composer.error.is_none());
        // Whatever is typed, nothing is sent.
        intent(
            &mut app,
            Intent::SetChatDraft {
                text: "hi".to_owned(),
            },
        );
        let effects = intent(&mut app, Intent::SendChat);
        assert!(!effects.iter().any(|e| matches!(e, Effect::SendChat { .. })));
        // Unarchiving, as the bar's button does, brings the composer back.
        let effects = intent(
            &mut app,
            Intent::UnarchiveChat {
                chat_id: chat.id.to_string(),
            },
        );
        assert!(effects.contains(&Effect::UnarchiveChat { chat_id: chat.id }));
        app.update(Event::ChatList(chat_list::Event::Unarchived {
            chat: chat.clone(),
        }));
        assert!(open(&app).archived.is_none());
        // A chat archived elsewhere shows the bar as the list's event arrives.
        let mut archived = chat;
        archived.archived_at = Some(ot_client::domain::UnixMillis(5));
        app.update(Event::ChatList(chat_list::Event::Archived {
            chat: archived,
        }));
        assert!(open(&app).archived.is_some());
    }

    #[test]
    fn a_secret_typed_on_a_card_is_in_no_state_cache_or_queue() -> anyhow::Result<()> {
        const TYPED: &str = "sk_live_hunter2hunter2";
        let (mut app, chat, _) = chats_with_open_thread();
        intent(&mut app, Intent::SelectChat { chat_id: None });
        let effects = intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(chat.id.to_string()),
            },
        );
        let Some(generation) = effects.iter().find_map(|e| match e {
            Effect::LoadConversation { generation, .. } => Some(*generation),
            _ => None,
        }) else {
            panic!("expected a load, got {effects:?}");
        };
        let turn =
            conversation::tests::turn(chat.id, 1, ot_client::domain::TurnStatus::Running, "go");
        let asked = ot_client::domain::ChatEvent {
            id: 1,
            chat_id: chat.id,
            turn_id: Some(turn.id),
            at: ot_client::domain::UnixMillis(1),
            kind: "secretRequested".to_owned(),
            payload: serde_json::json!({"kind": "secretRequested", "requestId": "s1",
                "name": "STRIPE_KEY", "reason": "To test", "destination": {"kind": "file"}}),
        };
        app.update(Event::Conversation(conversation::Event::Loaded {
            generation,
            before: None,
            chat: None,
            page: ot_client::ChatTurnsPage {
                undo_edit: None,
                turns: vec![ot_client::ChatTurnEvents {
                    turn: turn.clone(),
                    events: vec![asked],
                }],
                earlier: None,
                last_event_id: 1,
                agent_sessions: Vec::new(),
                goal: None,
            },
        }));
        let answer = Intent::AnswerSecret {
            turn_id: turn.id.to_string(),
            request_id: "s1".to_owned(),
            answer: ot_client::SecretAnswer::Save {
                value: TYPED.to_owned(),
            },
        };
        assert!(!format!("{answer:?}").contains(TYPED));
        let clean = |app: &mut App, effects: &[Effect]| -> anyhow::Result<()> {
            assert!(!format!("{app:?}{:?}{effects:?}", app.view()).contains(TYPED));
            let cache = serde_json::to_string(&app.snapshot(1_000))?;
            assert!(cache.contains("STRIPE_KEY"), "the thread is in the cache");
            assert!(!cache.contains(TYPED));
            let queued = effects
                .iter()
                .any(|e| matches!(e, Effect::ChangeOfflineQueue(_)));
            assert!(!queued, "{effects:?}");
            Ok(())
        };
        let sent = intent(&mut app, answer.clone());
        assert!(
            matches!(sent.as_slice(), [Effect::AnswerSecret { .. }]),
            "{sent:?}"
        );
        clean(&mut app, &sent)?;

        app.update(Event::Conversation(
            conversation::Event::SecretAnswerFailed {
                turn_id: turn.id,
                request_id: "s1".to_owned(),
                problem: "Not sent".to_owned(),
            },
        ));
        app.update(Event::Connection(ConnectionEvent::Lost {
            reason: "gone".to_owned(),
        }));
        let offline = intent(&mut app, answer);
        assert!(
            !offline
                .iter()
                .any(|e| matches!(e, Effect::AnswerSecret { .. }))
        );
        clean(&mut app, &offline)
    }

    #[test]
    fn cached_chats_and_their_conversations_survive_a_restart_offline() -> anyhow::Result<()> {
        let mut first = app();
        let effects = intent(&mut first, Intent::OpenTab { tab: Tab::Chats });
        let Some(Effect::LoadChats { generation, .. }) = effects
            .iter()
            .find(|e| matches!(e, Effect::LoadChats { .. }))
            .cloned()
        else {
            panic!("expected the chats to load, got {effects:?}");
        };
        let chat = crate::chat_list::tests::chat("Cached", 1, false);
        first.update(Event::ChatList(chat_list::Event::Loaded {
            generation,
            more: false,
            page: ot_client::Page {
                items: vec![ot_client::domain::ChatListItem {
                    detail: Default::default(),
                    chat: chat.clone(),
                    running: true,
                    attention: ot_client::domain::ChatAttention::Working,
                }],
                next: None,
            },
        }));
        let effects = intent(
            &mut first,
            Intent::SelectChat {
                chat_id: Some(chat.id.to_string()),
            },
        );
        let Some(Effect::LoadConversation { generation, .. }) = effects
            .iter()
            .find(|e| matches!(e, Effect::LoadConversation { .. }))
            .cloned()
        else {
            panic!("expected a load, got {effects:?}");
        };
        let turn =
            conversation::tests::turn(chat.id, 1, ot_client::domain::TurnStatus::Completed, "hi");
        first.update(Event::Conversation(conversation::Event::Loaded {
            generation,
            before: None,
            chat: None,
            page: ot_client::ChatTurnsPage {
                undo_edit: None,
                turns: vec![ot_client::ChatTurnEvents {
                    turn,
                    events: Vec::new(),
                }],
                earlier: None,
                last_event_id: 2,
                agent_sessions: Vec::new(),
                goal: None,
            },
        }));
        // A new chat beside the list: the cached one is remembered as it is replaced.
        intent(&mut first, Intent::SelectChat { chat_id: None });
        let saved = first.snapshot(1_000);
        assert_eq!(saved.chats.rows.len(), 1);
        assert_eq!(saved.conversations.len(), 1);
        let saved: CacheData = serde_json::from_slice(&serde_json::to_vec(&saved)?)?;

        // Restarted and never connected.
        let mut second = App::new(AppConfig::default(), Some(saved), 2_000);
        intent(&mut second, Intent::OpenTab { tab: Tab::Chats });
        intent(
            &mut second,
            Intent::OpenChat {
                chat_id: Some(chat.id.to_string()),
            },
        );
        let ScreenView::Chat { view, .. } = second.view().screen else {
            panic!("expected the chat screen");
        };
        assert!(view.stale);
        assert_eq!(view.title, "Cached");
        assert_eq!(view.turns.len(), 1);
        assert_eq!(view.turns[0].prompt, "hi");
        // The thread's own toolbar: breadcrumb, Changes, Terminal and Open worktree (not
        // reachable offline), no Stop without a turn, and the strip hidden for one repository.
        let bar = &view.toolbar;
        assert_eq!(
            bar.breadcrumb.as_ref().map(|b| b.text()).as_deref(),
            Some("Threads / Cached")
        );
        let labels: Vec<&str> = bar.secondary.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["Changes", "Terminal", "Open worktree"]);
        assert_eq!(
            bar.secondary[2].disabled_reason.as_deref(),
            Some(crate::common::OFFLINE_REASON)
        );
        assert!(bar.primary.is_none() && !view.strip_visible);
        assert_eq!(bar.more.last().map(|a| a.label.as_str()), Some("Archive"));
        intent(&mut second, Intent::Back);
        let ScreenView::ChatList { view, .. } = second.view().screen else {
            panic!("expected the chat list");
        };
        assert!(view.stale);
        assert_eq!(view.row_count, 1);
        assert_eq!(view.running_count, 0);
        Ok(())
    }

    #[test]
    fn a_reconnect_reloads_an_open_chat_screen_and_its_stream() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(ot_client::domain::ChatId::new_v7().to_string()),
            },
        );
        app.update(Event::Connection(ConnectionEvent::Lost {
            reason: "gone".to_owned(),
        }));
        app.update(Event::Connection(ConnectionEvent::Connected));
        let effects = app.update(Event::StatusSubscribed);
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadChats { after: None, .. }))
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::SubscribeChatList { .. }))
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadConversation { before: None, .. }))
        );
        assert!(effects.contains(&Effect::LoadChatSetup));
    }

    #[test]
    fn the_activity_choice_is_saved_and_offered_by_the_view_menu_and_the_palette() {
        use crate::conversation::ActivityVisibility;
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        intent(&mut app, Intent::SelectChat { chat_id: None });
        let effects = intent(
            &mut app,
            Intent::SetActivityVisibility {
                visibility: ActivityVisibility::Zen,
            },
        );
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("expected a save, got {effects:?}");
        };
        assert_eq!(prefs.activity_visibility, ActivityVisibility::Zen);
        let commands = app.screen_and_commands().1;
        let command = |id: &str| commands.iter().find(|c| c.id.0 == id).expect("listed");
        assert!(command("activity-zen").enabled.is_err());
        assert!(command("activity-hide-all").enabled.is_ok());
    }

    #[test]
    fn the_machine_is_followed_only_while_thread_details_shows_it() {
        use crate::thread_details::ThreadDetail;
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let chat = ot_client::domain::ChatId::new_v7();
        let effects = intent(
            &mut app,
            Intent::SelectChat {
                chat_id: Some(chat.to_string()),
            },
        );
        let follow = Effect::SubscribeHost {
            chat,
            environment: None,
        };
        assert!(effects.contains(&follow), "{effects:?}");
        // Following already: nothing is asked again.
        let effects = intent(&mut app, Intent::ToggleChatDrawer);
        assert!(effects.contains(&Effect::UnsubscribeHost), "{effects:?}");
        let effects = intent(&mut app, Intent::ToggleChatDrawer);
        assert!(effects.contains(&follow), "{effects:?}");
        let effects = intent(
            &mut app,
            Intent::SetThreadDetail {
                detail: ThreadDetail::Machine,
                on: false,
            },
        );
        assert!(effects.contains(&Effect::UnsubscribeHost), "{effects:?}");
        let effects = intent(
            &mut app,
            Intent::SetThreadDetail {
                detail: ThreadDetail::Machine,
                on: true,
            },
        );
        assert!(effects.contains(&follow), "{effects:?}");
        // A new connection follows again.
        app.update(Event::Connection(ConnectionEvent::Lost {
            reason: "gone".to_owned(),
        }));
        let effects = app.update(Event::Connection(ConnectionEvent::Connected));
        assert!(effects.contains(&follow), "{effects:?}");
        // Leaving the thread stops it.
        let effects = intent(&mut app, Intent::OpenTab { tab: Tab::Usage });
        assert!(effects.contains(&Effect::UnsubscribeHost), "{effects:?}");
    }

    #[test]
    fn the_drawer_opens_by_width_class_and_the_toggle_is_remembered_per_class() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let open = |app: &App| match app.view().screen {
            ScreenView::ChatList {
                selected: Some(chat),
                ..
            } => chat.drawer_open,
            other => panic!("no conversation beside the list: {other:?}"),
        };
        intent(&mut app, Intent::SelectChat { chat_id: None });
        // Never toggled: open on wide (what it assumes until told), closed on narrow.
        assert!(open(&app));
        intent(
            &mut app,
            Intent::SetWidthClass {
                width: WidthClass::Narrow,
            },
        );
        assert!(!open(&app));
        // Toggling narrow saves, and leaves wide as it was.
        let effects = intent(&mut app, Intent::ToggleChatDrawer);
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("expected a save, got {effects:?}");
        };
        assert_eq!((prefs.drawer_narrow, prefs.drawer_wide), (Some(true), None));
        assert!(open(&app));
        intent(
            &mut app,
            Intent::SetWidthClass {
                width: WidthClass::Wide,
            },
        );
        assert!(open(&app));
        let effects = intent(&mut app, Intent::ToggleChatDrawer);
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("expected a save, got {effects:?}");
        };
        assert_eq!(
            (prefs.drawer_narrow, prefs.drawer_wide),
            (Some(true), Some(false))
        );
        assert!(!open(&app));
        // A new app session with those prefs starts the same way.
        let mut next = App::new(
            AppConfig {
                chat_prefs: prefs.clone().for_new_session(),
                ..AppConfig::default()
            },
            None,
            0,
        );
        next.update(Event::Connection(ConnectionEvent::Connected));
        intent(&mut next, Intent::OpenTab { tab: Tab::Chats });
        intent(&mut next, Intent::SelectChat { chat_id: None });
        assert!(!open(&next));
    }

    #[test]
    fn the_session_details_toggle_does_nothing_without_a_thread_on_screen() {
        let mut app = app();
        assert_eq!(intent(&mut app, Intent::ToggleChatDrawer), []);
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        assert_eq!(intent(&mut app, Intent::ToggleChatDrawer), []);
    }

    #[test]
    fn the_theme_picker_and_the_palette_take_turns() {
        let mut app = App::new(
            AppConfig {
                appearance_commands: true,
                ..AppConfig::default()
            },
            None,
            0,
        );
        let activate = |app: &mut App, id: &str| {
            intent(app, Intent::OpenCommander);
            intent(
                app,
                Intent::ActivateCommanderRow {
                    row_id: format!("cmd:{id}"),
                },
            )
        };
        activate(&mut app, "change-theme");
        assert!(app.view().theme_picker && app.view().commander.is_none());
        intent(&mut app, Intent::OpenCommander);
        assert!(!app.view().theme_picker && app.view().commander.is_some());
        // The chord opens it over the palette, and pressed again closes it.
        intent(&mut app, Intent::ToggleThemePicker);
        assert!(app.view().theme_picker && app.view().commander.is_none());
        intent(&mut app, Intent::ToggleThemePicker);
        assert!(!app.view().theme_picker);

        assert!(activate(&mut app, "change-appearance").contains(&Effect::CycleAppearance));
        assert!(activate(&mut app, "broadcast-mode").contains(&Effect::ToggleBroadcastMode));
        intent(
            &mut app,
            Intent::AppearanceCycled {
                scheme: crate::AppearanceScheme::Dark,
            },
        );
    }

    #[test]
    fn an_app_without_the_theme_picker_does_not_open_or_offer_it() {
        let mut app = app();
        intent(&mut app, Intent::ToggleThemePicker);
        assert!(!app.view().theme_picker);
        let ids = app.screen_and_commands().1;
        assert!(
            !ids.iter()
                .any(|c| c.id.0.starts_with("change-") || c.id.0 == "broadcast-mode")
        );
    }

    #[test]
    fn the_palette_offers_session_details_only_beside_a_thread() {
        let mut app = app();
        let row = |app: &App| {
            app.screen_and_commands()
                .1
                .into_iter()
                .find(|c| c.id.0 == "toggle-session-details")
                .map(|c| (c.title, c.shortcut.map(|s| s.0)))
        };
        assert_eq!(row(&app), None);
        intent(&mut app, Intent::SelectChat { chat_id: None });
        assert_eq!(
            row(&app),
            Some(("Hide session details".to_owned(), Some("⌘I".to_owned())))
        );
        intent(&mut app, Intent::ToggleChatDrawer);
        assert_eq!(
            row(&app).map(|(title, _)| title).as_deref(),
            Some("Show session details")
        );
    }

    #[test]
    fn asking_for_a_new_thread_focuses_its_composer_every_time() {
        let mut app = app();
        let focus = |app: &App| match app.view().screen {
            ScreenView::ChatList {
                selected: Some(chat),
                ..
            } => chat.focus_composer,
            other => panic!("no thread beside the list: {other:?}"),
        };
        intent(&mut app, Intent::SelectChat { chat_id: None });
        let first = focus(&app);
        assert_ne!(first, 0);
        // Again while that new thread is showing: nothing to open, but focus is asked for again.
        intent(&mut app, Intent::SelectChat { chat_id: None });
        assert!(focus(&app) > first);
    }

    #[test]
    fn the_sidebar_toggle_flips_and_touches_nothing_else() {
        let mut app = app();
        assert!(!app.view().sidebar_hidden);
        assert_eq!(intent(&mut app, Intent::ToggleSidebar), []);
        assert!(app.view().sidebar_hidden);
        intent(&mut app, Intent::ToggleSidebar);
        assert!(!app.view().sidebar_hidden);
    }

    #[test]
    fn the_sidebar_width_stays_within_its_limits_and_resets() {
        let mut app = app();
        assert_eq!(app.view().sidebar_width, None);
        intent(&mut app, Intent::SetSidebarWidth { width: Some(260) });
        assert_eq!(app.view().sidebar_width, Some(260));
        intent(&mut app, Intent::SetSidebarWidth { width: Some(5) });
        assert_eq!(app.view().sidebar_width, Some(SIDEBAR_MIN));
        intent(&mut app, Intent::SetSidebarWidth { width: Some(9000) });
        assert_eq!(app.view().sidebar_width, Some(SIDEBAR_MAX));
        // Hiding keeps the width, so showing again returns it.
        intent(&mut app, Intent::ToggleSidebar);
        intent(&mut app, Intent::ToggleSidebar);
        assert_eq!(app.view().sidebar_width, Some(SIDEBAR_MAX));
        intent(&mut app, Intent::SetSidebarWidth { width: None });
        assert_eq!(app.view().sidebar_width, None);
    }

    #[test]
    fn setting_the_sidebar_hidden_twice_hides_it_once() {
        let mut app = app();
        // A split view writes its visibility back again before the new view arrives: the
        // repeat must not show the sidebar again, as a second toggle would.
        assert_eq!(
            intent(&mut app, Intent::SetSidebarHidden { hidden: true }),
            []
        );
        intent(&mut app, Intent::SetSidebarHidden { hidden: true });
        assert!(app.view().sidebar_hidden);
        intent(&mut app, Intent::SetSidebarHidden { hidden: false });
        intent(&mut app, Intent::SetSidebarHidden { hidden: false });
        assert!(!app.view().sidebar_hidden);
    }

    #[test]
    fn a_status_is_set_only_for_the_task_on_screen_to_a_status_its_menu_offers() {
        let mut app = app();
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        let t = task(p.id, 1, WorkStatus::Pending);
        open_plan(&mut app, p.id);
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id: p.id,
            plan: Some(p.clone()),
            tasks: vec![t.clone()],
            runs: Vec::new(),
        }));
        open_task(&mut app, p.id, t.id);
        let set = |app: &mut App, task_id: &str, status: &str| {
            intent(
                app,
                Intent::SetTaskStatus {
                    task_id: task_id.to_owned(),
                    status: status.to_owned(),
                },
            )
        };
        assert_eq!(
            set(&mut app, &t.id.to_string(), "COMPLETED"),
            [Effect::SetTaskStatus {
                plan_id: p.id,
                task_id: t.id,
                status: WorkStatus::Completed,
            }]
        );
        assert!(
            set(&mut app, &t.id.to_string(), "PENDING").is_empty(),
            "no change to offer"
        );
        assert!(
            set(&mut app, &t.id.to_string(), "PROMOTED").is_empty(),
            "not in the menu"
        );
        assert!(set(&mut app, &TaskId::new_v7().to_string(), "COMPLETED").is_empty());
        app.update(Event::TaskPanel(task_panel::Event::StatusSet {
            plan_id: p.id,
            task_id: t.id,
            status: WorkStatus::Completed,
        }));
        let ScreenView::TaskDetail { view } = app.view().screen else {
            panic!("expected the task screen");
        };
        assert_eq!(view.status_label, "Done");
    }

    #[test]
    fn the_plan_tab_survives_opening_a_task_and_going_back() {
        let mut app = app();
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        let tab = |app: &App| match app.view().screen {
            ScreenView::PlanDetail { view } => view.tab,
            other => panic!("not a plan: {other:?}"),
        };
        open_plan(&mut app, plan_id);
        assert_eq!(
            tab(&app),
            crate::PlanTab::Brief,
            "a plan opens on its brief"
        );
        assert!(app.view().toolbar.is_some());
        intent(
            &mut app,
            Intent::SetPlanTab {
                tab: crate::PlanTab::Runs,
            },
        );
        open_task(&mut app, plan_id, task_id);
        assert!(
            app.view().toolbar.is_some_and(|t| t.primary.is_none()),
            "the task has its own toolbar, with no Run plan"
        );
        intent(&mut app, Intent::Back);
        assert_eq!(tab(&app), crate::PlanTab::Runs);
    }

    #[test]
    fn each_plan_tab_is_a_step_back_and_forward_walk() {
        use crate::PlanTab::{Brief, Runs, Tasks};
        let mut app = app();
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        let tab = |app: &App| match app.view().screen {
            ScreenView::PlanDetail { view } => view.tab,
            other => panic!("not a plan: {other:?}"),
        };
        open_plan(&mut app, plan_id);
        intent(&mut app, Intent::SetPlanTab { tab: Tasks });
        intent(&mut app, Intent::SetPlanTab { tab: Runs });
        intent(&mut app, Intent::SetPlanTab { tab: Runs });
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(tab(&app), Tasks, "picking the tab on show again is no step");
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(tab(&app), Brief);
        intent(&mut app, Intent::HistoryForward);
        assert_eq!(tab(&app), Tasks);
        intent(&mut app, Intent::HistoryForward);
        assert_eq!(tab(&app), Runs);
        assert!(!app.view().can_go_forward);

        // Leaving the plan and coming back lands on the tab it was left on.
        open_task(&mut app, plan_id, task_id);
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(tab(&app), Runs);
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(tab(&app), Tasks);
    }

    #[test]
    fn the_inspector_opens_by_width_class_and_one_toggle_covers_plan_and_task() {
        let mut app = app();
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        let open = |app: &App| match app.view().screen {
            ScreenView::PlanDetail { view } => view.inspector_open,
            ScreenView::TaskDetail { view } => view.inspector_open,
            other => panic!("not a plan or task: {other:?}"),
        };
        open_plan(&mut app, plan_id);
        // Never toggled: open on wide, closed on narrow.
        assert!(open(&app));
        intent(
            &mut app,
            Intent::SetWidthClass {
                width: WidthClass::Narrow,
            },
        );
        assert!(!open(&app));
        intent(
            &mut app,
            Intent::SetWidthClass {
                width: WidthClass::Wide,
            },
        );

        // Closing it on the task closes it on the plan too, and is saved.
        open_task(&mut app, plan_id, task_id);
        let effects = intent(&mut app, Intent::ToggleInspector);
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("expected a save, got {effects:?}");
        };
        assert_eq!(
            (prefs.inspector_wide, prefs.inspector_narrow),
            (Some(false), None)
        );
        assert!(!open(&app));
        intent(&mut app, Intent::Back);
        assert!(!open(&app));
        intent(
            &mut app,
            Intent::SetWidthClass {
                width: WidthClass::Narrow,
            },
        );
        assert!(!open(&app), "narrow keeps its own default");

        // A new app session with those prefs starts the same way.
        let mut next = App::new(
            AppConfig {
                chat_prefs: prefs.clone().for_new_session(),
                ..AppConfig::default()
            },
            None,
            0,
        );
        next.update(Event::Connection(ConnectionEvent::Connected));
        open_plan(&mut next, plan_id);
        assert!(!open(&next));
    }

    #[test]
    fn a_folded_inspector_keeps_the_narrow_state() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        let open = |app: &App| match app.view().screen {
            ScreenView::PlanDetail { view } => view.inspector_open,
            other => panic!("not a plan: {other:?}"),
        };
        open_plan(&mut app, plan_id);
        assert!(open(&app), "a wide window starts with the column open");

        // Too narrow for the column beside the plan: the sheet starts closed, as on a narrow window.
        assert!(intent(&mut app, Intent::SetInspectorFolded { folded: true }).is_empty());
        assert!(!open(&app));

        // Opening the sheet is the narrow choice; the wide column's stays untouched.
        let effects = intent(&mut app, Intent::ToggleInspector);
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("expected a save, got {effects:?}");
        };
        assert_eq!(
            (prefs.inspector_wide, prefs.inspector_narrow),
            (None, Some(true))
        );
        assert!(open(&app));

        // Room again: the column is back as it was.
        intent(&mut app, Intent::SetInspectorFolded { folded: false });
        intent(&mut app, Intent::ToggleInspector);
        assert!(!open(&app));
        intent(&mut app, Intent::SetInspectorFolded { folded: true });
        assert!(open(&app), "the sheet keeps its own state");
    }

    #[test]
    fn setting_the_inspector_open_saves_only_a_change_per_width_class() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        let open = |app: &App| match app.view().screen {
            ScreenView::PlanDetail { view } => view.inspector_open,
            other => panic!("not a plan: {other:?}"),
        };
        open_plan(&mut app, plan_id);

        // Wide starts open: setting it open again (a binding writing its value back) saves nothing.
        assert!(intent(&mut app, Intent::SetInspectorOpen { open: true }).is_empty());
        assert!(open(&app));

        // A new value saves once; the same value written back saves nothing and stays closed.
        let effects = intent(&mut app, Intent::SetInspectorOpen { open: false });
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("expected one save, got {effects:?}");
        };
        assert_eq!(
            (prefs.inspector_wide, prefs.inspector_narrow),
            (Some(false), None)
        );
        assert!(intent(&mut app, Intent::SetInspectorOpen { open: false }).is_empty());
        assert!(!open(&app));

        // Narrow keeps its own value: closed by default, so closing saves nothing; opening saves.
        intent(
            &mut app,
            Intent::SetWidthClass {
                width: WidthClass::Narrow,
            },
        );
        assert!(intent(&mut app, Intent::SetInspectorOpen { open: false }).is_empty());
        let effects = intent(&mut app, Intent::SetInspectorOpen { open: true });
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("expected one save, got {effects:?}");
        };
        assert_eq!(
            (prefs.inspector_wide, prefs.inspector_narrow),
            (Some(false), Some(true))
        );
    }

    #[test]
    fn a_new_chat_drawer_shows_the_composers_environment_and_session_only() {
        let mut app = App::new(
            AppConfig {
                home: Some("/Users/demo".to_owned()),
                ..AppConfig::default()
            },
            None,
            0,
        );
        app.update(Event::Connection(ConnectionEvent::Connected));
        intent(&mut app, Intent::OpenTab { tab: Tab::Chats });
        let drawer = |app: &App| match app.view().screen {
            ScreenView::ChatList {
                selected: Some(chat),
                ..
            } => chat.drawer,
            other => panic!("no conversation beside the list: {other:?}"),
        };
        intent(&mut app, Intent::SelectChat { chat_id: None });
        assert_eq!(drawer(&app), None, "the capabilities have not loaded");
        let checkouts = ot_app_core_checkouts();
        let first = checkouts[0].clone();
        app.update(Event::Composer(composer::Event::SetupLoaded {
            capabilities: vec![ot_client::domain::DriverCapabilities {
                id: "claude".to_owned(),
                name: "Claude Code".to_owned(),
                models: vec![ot_client::domain::ModelOption {
                    id: "opus".to_owned(),
                    name: "Opus".to_owned(),
                    is_default: true,
                    context_window: None,
                    removed: false,
                }],
                efforts: vec!["high".to_owned()],
                default_effort: "high".to_owned(),
                access_modes: ot_client::domain::ChatAccess::ALL.to_vec(),
                max_targets: 3,
                target_required: true,
                fork: false,
                permission_prompts: false,
                steer: false,
                native_compact: true,
                allowed_commands: false,
                hide_skills: false,
                no_tools: false,
                mcp: true,
                images: false,
                native_subagents: false,
            }],
            checkouts,
            repositories: Vec::new(),
        }));
        intent(
            &mut app,
            Intent::ToggleChatTarget {
                checkout_id: first.id.to_string(),
            },
        );
        let drawer = drawer(&app).expect("drawer");
        let rows = drawer.environment.expect("environment");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, first.display_name);
        assert_eq!(rows[0].path, "~/Development/apex");
        assert!(rows[0].is_working_directory);
        let session = drawer.session.expect("session");
        assert_eq!(session.driver, "Claude Code");
        assert_eq!(session.model, "Opus");
        assert_eq!(session.access, "Supervised");
        assert!(drawer.context.is_none() && drawer.cost.is_none() && drawer.activity.is_none());
    }

    fn ot_app_core_checkouts() -> Vec<ot_client::domain::Checkout> {
        use ot_client::domain::{Checkout, CheckoutId, CheckoutKind, RepositoryId, UnixMillis};
        vec![Checkout {
            id: CheckoutId::new_v7(),
            repository_id: RepositoryId::new_v7(),
            kind: CheckoutKind::Primary,
            path: "/Users/demo/Development/apex".to_owned(),
            branch: Some("main".to_owned()),
            display_name: "apex".to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy: false,
            missing_since: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }]
    }

    fn summary_with_avatar(version: Option<u32>) -> ProjectSummary {
        ProjectSummary {
            project: ot_client::domain::Project {
                id: ProjectId::new_v7(),
                name: "Apex".to_owned(),
                description: None,
                abbreviation: None,
                color: ot_client::domain::project_color_for("x"),
                avatar_version: version,
                title_style: None,
                commit_instructions: None,
                created_at: ot_client::domain::UnixMillis(0),
                updated_at: ot_client::domain::UnixMillis(0),
                pinned_at: None,
                archived_at: None,
            },
            repository_ids: Vec::new(),
            plan_count: 0,
            activity: ot_client::PlanActivity::default(),
        }
    }

    #[test]
    fn a_new_thread_in_a_repository_or_project_preselects_its_workspace_until_a_plain_new_one() {
        use ot_client::domain::{Checkout, CheckoutId, CheckoutKind, UnixMillis};
        let mut app = app();
        let (apex, docs) = (repository("apex", false), repository("docs", false));
        let primary = |repo: &Repository| Checkout {
            id: CheckoutId::new_v7(),
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: format!("/Users/demo/Development/{}", repo.name),
            branch: Some("main".to_owned()),
            display_name: repo.name.clone(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy: false,
            missing_since: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        };
        let (apex_main, docs_main) = (primary(&apex), primary(&docs));
        let project = |repositories: &[&Repository]| {
            let mut p = summary_with_avatar(None);
            p.repository_ids = repositories.iter().map(|r| r.id).collect();
            p
        };
        let (one, several, none) = (project(&[&apex]), project(&[&apex, &docs]), project(&[]));
        app.update(Event::Catalog(catalog::Event::Loaded {
            projects: vec![one.clone(), several.clone(), none.clone()],
            repositories: vec![apex.clone(), docs.clone()],
        }));
        app.update(Event::Composer(composer::Event::SetupLoaded {
            capabilities: vec![ot_client::domain::DriverCapabilities {
                id: "claude".to_owned(),
                name: "Claude Code".to_owned(),
                models: Vec::new(),
                efforts: Vec::new(),
                default_effort: String::new(),
                access_modes: ot_client::domain::ChatAccess::ALL.to_vec(),
                max_targets: 3,
                target_required: true,
                fork: false,
                permission_prompts: false,
                steer: false,
                native_compact: true,
                allowed_commands: false,
                hide_skills: false,
                no_tools: false,
                mcp: true,
                images: false,
                native_subagents: false,
            }],
            checkouts: vec![apex_main.clone(), docs_main.clone()],
            repositories: vec![apex.clone(), docs.clone()],
        }));
        let new_thread_in =
            |app: &mut App, repository: Option<RepositoryId>, project: Option<ProjectId>| {
                intent(
                    app,
                    Intent::NewThreadIn {
                        repository_id: repository.map(|id| id.to_string()),
                        project_id: project.map(|id| id.to_string()),
                    },
                );
                app.composer.targets().to_vec()
            };

        intent(&mut app, Intent::OpenChat { chat_id: None });
        assert!(
            app.composer.targets().is_empty(),
            "two repositories: no default"
        );
        assert_eq!(
            new_thread_in(&mut app, Some(docs.id), None),
            [docs_main.id],
            "the repository's primary checkout"
        );
        assert_eq!(
            app.tab.stack.last(),
            Some(&Route::Chat),
            "the new thread is open"
        );
        let focus = app.composer_focus;
        assert_eq!(
            new_thread_in(&mut app, None, Some(one.project.id)),
            [apex_main.id],
            "a project's only active repository"
        );
        assert!(app.composer_focus > focus, "the composer takes focus");
        assert!(
            new_thread_in(&mut app, None, Some(several.project.id)).is_empty(),
            "several repositories: the user picks"
        );
        assert!(new_thread_in(&mut app, None, Some(none.project.id)).is_empty());

        assert_eq!(new_thread_in(&mut app, Some(apex.id), None), [apex_main.id]);
        intent(&mut app, Intent::OpenChat { chat_id: None });
        assert!(
            app.composer.targets().is_empty(),
            "⌘N after a seeded open starts unseeded"
        );
    }

    #[test]
    fn a_thread_opened_from_the_project_page_goes_back_to_its_threads_tab() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Projects });
        let id = ProjectId::new_v7();
        intent(
            &mut app,
            Intent::OpenProject {
                project_id: id.to_string(),
            },
        );
        intent(
            &mut app,
            Intent::ProjectDetail {
                input: ProjectDetailInput::SetTab {
                    tab: projects::ProjectTab::Threads,
                },
            },
        );
        let chat_id = ChatId::new_v7();
        intent(
            &mut app,
            Intent::OpenChat {
                chat_id: Some(chat_id.to_string()),
            },
        );
        assert_eq!(
            app.tab.stack,
            [Route::Projects, Route::Project(id), Route::Chat],
            "the thread opens over the Project page"
        );
        assert_eq!(screen_name(&app), "chat");
        intent(&mut app, Intent::Back);
        assert_eq!(app.tab.stack, [Route::Projects, Route::Project(id)]);
        assert_eq!(
            app.project.as_ref().map(ProjectDetailScreen::tab),
            Some(projects::ProjectTab::Threads),
            "the page kept its tab"
        );
    }

    #[test]
    fn the_new_tabs_open_their_lists_and_details_and_load_the_catalog() {
        let mut app = app();
        assert_eq!(
            intent(&mut app, Intent::OpenTab { tab: Tab::Projects }),
            [Effect::LoadCatalog]
        );
        assert_eq!(
            (screen_name(&app), app.view().title.as_str()),
            ("projects", "Projects")
        );
        let id = ProjectId::new_v7();
        let effects = intent(
            &mut app,
            Intent::OpenProject {
                project_id: id.to_string(),
            },
        );
        assert_eq!(
            effects,
            [
                Effect::LoadCatalog,
                Effect::LoadProjectPlans { project_id: id },
                Effect::LoadProjectFolders { project_id: id },
                Effect::LoadScopedChats {
                    scope: crate::scoped_chats::ChatScope::Project(id),
                    token: 1,
                    after: None
                },
                Effect::LoadProjectContext {
                    project_id: id,
                    generation: 1
                }
            ]
        );
        assert_eq!(
            (screen_name(&app), app.view().tab),
            ("project", Tab::Projects)
        );
        intent(
            &mut app,
            Intent::OpenProjectEditor {
                project_id: None,
                seed: 1,
            },
        );
        assert_eq!(
            (screen_name(&app), app.view().title.as_str()),
            ("project editor", "New project")
        );
        intent(&mut app, Intent::Back);
        intent(&mut app, Intent::Back);
        let repository = RepositoryId::new_v7();
        assert_eq!(
            intent(
                &mut app,
                Intent::OpenTab {
                    tab: Tab::Repositories
                }
            ),
            [Effect::LoadCatalog]
        );
        assert_eq!(
            intent(
                &mut app,
                Intent::OpenRepository {
                    repository_id: repository.to_string()
                }
            ),
            [
                Effect::LoadCatalog,
                Effect::LoadCheckouts {
                    repository_id: repository
                },
                Effect::LoadScopedChats {
                    scope: crate::scoped_chats::ChatScope::Repository(repository),
                    token: 1,
                    after: None
                },
                Effect::LoadRepositoryPull {
                    repository_id: repository
                },
                Effect::LoadMcpServers,
                Effect::LoadSkills,
                Effect::ScanMcpImport { repository },
                Effect::LoadRepositorySkills {
                    repository_id: repository
                },
                // Its actions editor reads the repository's actions and where they run.
                Effect::LoadActionCheckouts,
                Effect::LoadProjectActions {
                    repository_id: repository
                },
                // Its Shared actions block reads the file they come from.
                Effect::LoadProjectConfig {
                    repository_id: repository
                },
                // Its Loop validation section reads the setting and the file's lists.
                Effect::LoadLoopCommands {
                    repository_id: repository
                },
                Effect::LoadRepositoryBrowser {
                    repository_id: repository
                },
            ]
        );
        assert_eq!(
            (screen_name(&app), app.view().tab),
            ("repository", Tab::Repositories)
        );
        assert!(
            intent(
                &mut app,
                Intent::OpenProject {
                    project_id: "junk".to_owned()
                }
            )
            .is_empty(),
            "an id that does not parse is ignored"
        );
        assert_eq!(screen_name(&app), "repository");
    }

    #[test]
    fn an_mcp_change_refreshes_the_mcp_screens_and_leaves_the_catalog_alone() {
        let mut app = app();
        let change = EntityChanged {
            event_id: 5,
            change: Change::McpServersChanged,
            at: ot_client::domain::UnixMillis(1),
        };
        // Nothing opened an MCP screen yet: only the cache is touched.
        assert_eq!(app.update(Event::EntityChanged(change)), [Effect::Persist]);
        // Settings opened: the servers are read, and the catalog is not.
        let opened = intent(&mut app, Intent::OpenMcpSettings);
        assert!(opened.contains(&Effect::LoadMcpServers));
        assert_eq!(app.view().tab, Tab::Settings);
        let effects = app.update(Event::EntityChanged(EntityChanged {
            event_id: 6,
            ..change
        }));
        assert!(effects.contains(&Effect::LoadMcpServers), "{effects:?}");
        assert!(!effects.contains(&Effect::LoadCatalog), "{effects:?}");
        let ScreenView::Settings { view } = app.view().screen else {
            panic!("settings");
        };
        // A page of its own: no scrolling within it.
        assert_eq!((view.page, view.reveal), (SettingsPage::Mcp, None));
    }

    fn settings_view(app: &App) -> SettingsView {
        let ScreenView::Settings { view } = app.view().screen else {
            panic!("settings, got {}", screen_name(app));
        };
        view
    }

    #[test]
    fn settings_opens_on_general_and_its_sidebar_marks_the_page_on_show() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Settings });
        let view = settings_view(&app);
        assert_eq!(view.page, SettingsPage::General);
        let selected: Vec<_> = view
            .groups
            .iter()
            .flat_map(|g| &g.pages)
            .filter(|e| e.selected)
            .collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].page, SettingsPage::General);

        intent(
            &mut app,
            Intent::OpenSettingsPage {
                page: SettingsPage::Worktrees,
            },
        );
        let view = app.view();
        assert_eq!(view.tab, Tab::Settings);
        assert!(
            !view.can_go_back,
            "a page replaces the route, it is not stacked"
        );
        let view = settings_view(&app);
        assert_eq!(view.page, SettingsPage::Worktrees);
        let selected: Vec<_> = view
            .groups
            .iter()
            .flat_map(|g| &g.pages)
            .filter(|e| e.selected)
            .collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].page, SettingsPage::Worktrees);
    }

    #[test]
    fn leaving_settings_returns_to_the_screen_it_was_opened_from() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Usage });
        intent(&mut app, Intent::OpenTab { tab: Tab::Settings });
        for page in [SettingsPage::Terminal, SettingsPage::PairedDevices] {
            intent(&mut app, Intent::OpenSettingsPage { page });
        }
        intent(&mut app, Intent::LeaveSettings);
        assert_eq!(screen_name(&app), "usage");

        // Outside Settings it does nothing.
        intent(&mut app, Intent::LeaveSettings);
        assert_eq!(screen_name(&app), "usage");

        // Opened straight on a page (a deep link, the palette) it remembers the screen too.
        intent(&mut app, Intent::OpenTab { tab: Tab::Search });
        intent(
            &mut app,
            Intent::OpenSettingsPage {
                page: SettingsPage::Browser,
            },
        );
        intent(&mut app, Intent::LeaveSettings);
        assert_eq!(screen_name(&app), "search");
    }

    #[test]
    fn a_start_refused_for_browser_sites_leads_to_the_repositorys_block() {
        use ot_client::domain::{LoopRefusal, PlanId, RepositoryId};

        let mut app = app();
        let repository_id = RepositoryId::new_v7();
        let failure = ClientFailure::conflict(ot_client::Conflict::Loop(
            LoopRefusal::BrowserSitesRefused {
                plan_id: PlanId::new_v7(),
                repository_id,
                reason: "the sites have not been approved".to_owned(),
            },
        ));
        // What a refused start raises, with or without a Retry: the way to the block instead.
        for effects in [
            Toast::action_failed("Could not start the loop", &failure),
            Toast::action_failed_retry(
                "Could not start the run",
                &failure,
                Intent::StartRun,
                RetryTarget::Plan(PlanId::new_v7()),
            ),
        ] {
            let [Effect::Toast(toast)] = effects.as_slice() else {
                panic!("one toast, got {effects:?}");
            };
            let actions = toast.clone().into_spec().actions;
            assert_eq!(actions[0].label, "Review browser sites");
            assert_eq!(
                actions[0].action,
                ToastAction::Navigate(ToastLink::BrowserSites(repository_id))
            );
            assert!(actions.iter().all(|a| a.label != "Retry"));
        }

        let effects = intent(&mut app, ToastLink::BrowserSites(repository_id).intent());
        assert!(
            effects.contains(&Effect::LoadRepositoryBrowser { repository_id }),
            "{effects:?}"
        );
        let ScreenView::RepositoryDetail { view } = app.view().screen else {
            panic!("the repository page, got {}", screen_name(&app));
        };
        assert_eq!(view.tab, RepositoryTab::AgentSetup);
        assert_eq!(view.browser_sites.reveal, 1);

        // Left and come back to: read again, and not scrolled to again.
        intent(&mut app, Intent::OpenTab { tab: Tab::Usage });
        let effects = intent(
            &mut app,
            Intent::OpenRepository {
                repository_id: repository_id.to_string(),
            },
        );
        assert!(
            effects.contains(&Effect::LoadRepositoryBrowser { repository_id }),
            "{effects:?}"
        );
        let ScreenView::RepositoryDetail { view } = app.view().screen else {
            panic!("the repository page, got {}", screen_name(&app));
        };
        assert_eq!(view.browser_sites.reveal, 0);
    }

    #[test]
    fn leaving_settings_with_nowhere_to_return_opens_plans() {
        let mut app = app();
        app.tab.stack = vec![Route::Settings(SettingsPage::General)];
        intent(&mut app, Intent::LeaveSettings);
        assert_eq!(app.tab.stack, vec![Route::Plans]);
    }

    #[test]
    fn history_back_skips_settings_pages() {
        let mut app = app();
        intent(&mut app, Intent::OpenTab { tab: Tab::Usage });
        intent(&mut app, Intent::OpenTab { tab: Tab::Settings });
        for page in [
            SettingsPage::AgentClis,
            SettingsPage::Mcp,
            SettingsPage::PairedDevices,
        ] {
            intent(&mut app, Intent::OpenSettingsPage { page });
        }
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(screen_name(&app), "usage");
        // Forward returns to the page the user left, not to each one in turn.
        intent(&mut app, Intent::HistoryForward);
        assert_eq!(settings_view(&app).page, SettingsPage::PairedDevices);
        assert!(!app.view().can_go_forward);
    }

    #[test]
    fn opening_a_settings_page_loads_only_that_page() {
        let mut app = app();
        let effects = intent(
            &mut app,
            Intent::OpenSettingsPage {
                page: SettingsPage::AgentClis,
            },
        );
        assert!(effects.contains(&Effect::LoadAgents), "{effects:?}");
        assert!(
            !effects.iter().any(|e| matches!(
                e,
                Effect::Ping
                    | Effect::LoadDevices { .. }
                    | Effect::LoadPhoneAccess
                    | Effect::LoadMcpServers
                    | Effect::LoadWorktreeSettings { .. }
            )),
            "{effects:?}"
        );
        let effects = intent(&mut app, Intent::Refresh);
        assert!(effects.contains(&Effect::LoadAgents), "{effects:?}");
        assert!(!effects.contains(&Effect::LoadMcpServers), "{effects:?}");
    }

    #[test]
    fn the_local_models_deep_link_opens_models_scrolled_to_the_section() {
        let mut app = app();
        intent(&mut app, Intent::OpenLocalModelsSettings);
        let view = settings_view(&app);
        assert_eq!(view.page, SettingsPage::Models);
        assert_eq!(
            view.reveal.as_ref().map(|r| r.anchor.as_str()),
            Some(crate::local_models_settings::ANCHOR)
        );
        assert_eq!(
            view.local_models.anchor,
            crate::local_models_settings::ANCHOR
        );
    }

    #[test]
    fn a_search_hit_opens_its_page_scrolled_to_the_row_and_highlighted() {
        let mut app = app();
        let hit = crate::search_settings("dry run")
            .into_iter()
            .next()
            .expect("a hit");
        let key = hit.key.expect("a row");
        intent(
            &mut app,
            Intent::OpenSettingsRow {
                page: hit.page,
                key: key.clone(),
            },
        );
        let view = settings_view(&app);
        assert_eq!(view.page, SettingsPage::Worktrees);
        let reveal = view.reveal.expect("a scroll request");
        assert_eq!(
            (reveal.anchor.as_str(), reveal.highlight),
            (key.as_str(), true)
        );

        // The same row again scrolls again; a plain deep link does not highlight.
        intent(
            &mut app,
            Intent::OpenSettingsRow {
                page: SettingsPage::Worktrees,
                key,
            },
        );
        assert!(settings_view(&app).reveal.expect("again").token > reveal.token);
        intent(&mut app, Intent::OpenDictationSettings);
        assert!(!settings_view(&app).reveal.expect("dictation").highlight);
    }

    #[test]
    fn the_welcome_page_opens_once_and_can_be_reopened() {
        use crate::welcome::{Event as Loaded, WelcomeInput};
        let config = AppConfig {
            welcome: true,
            ..AppConfig::default()
        };
        let mut app = App::new(config, None, 0);
        let effects = app.update(Event::Connection(ConnectionEvent::Connected));
        assert!(effects.contains(&Effect::LoadWelcome), "{effects:?}");
        let effects = app.update(Event::Welcome(Loaded::Loaded { done: false }));
        assert!(effects.contains(&Effect::LoadAgents), "{effects:?}");
        assert!(app.view().welcome.is_some());

        let close = Intent::Welcome {
            input: WelcomeInput::Close,
        };
        let effects = intent(&mut app, close);
        assert!(effects.contains(&Effect::MarkWelcomeDone), "{effects:?}");
        assert!(app.view().welcome.is_none());

        let open = Intent::Welcome {
            input: WelcomeInput::Open,
        };
        intent(&mut app, open);
        assert!(app.view().welcome.is_some());
    }

    #[test]
    fn the_dictation_deep_link_opens_the_dictation_page() {
        let mut app = app();
        intent(
            &mut app,
            Intent::OpenSettingsPage {
                page: SettingsPage::PairedDevices,
            },
        );
        intent(&mut app, Intent::OpenDictationSettings);
        let view = settings_view(&app);
        assert_eq!(view.page, SettingsPage::Dictation);
        assert_eq!(
            view.reveal.as_ref().map(|r| r.anchor.as_str()),
            Some(dictation_settings::ANCHOR)
        );
    }

    #[test]
    fn leaving_devices_stops_the_pairing_poll() {
        let mut app = app();
        intent(
            &mut app,
            Intent::OpenSettingsPage {
                page: SettingsPage::PairedDevices,
            },
        );
        intent(&mut app, Intent::StartPairing);
        let effects = app.update(Event::Settings(settings::Event::PairingStarted(
            ot_client::PairingInvite {
                payload: "ot-pair://secret".to_owned(),
                expires_at: ot_client::domain::UnixMillis(300_000),
                fingerprint: "ab".repeat(32),
                addresses: vec![],
            },
        )));
        let Some(Effect::LoadDevices { generation, .. }) = effects.first() else {
            panic!("expected a poll, got {effects:?}");
        };
        let generation = *generation;
        let polled = |app: &mut App| {
            app.update(Event::Settings(settings::Event::DevicesLoaded {
                generation,
                devices: vec![],
            }))
            .iter()
            .any(|e| matches!(e, Effect::LoadDevices { .. }))
        };
        assert!(polled(&mut app), "the chain goes on while Devices shows");
        intent(&mut app, Intent::OpenTab { tab: Tab::Plans });
        assert!(!polled(&mut app), "and stops once it is left");
    }

    #[test]
    fn a_worktree_settings_change_refreshes_an_opened_section_and_settings_join_the_cache() {
        use ot_client::domain::SettingsScope;
        let mut app = app();
        let change = |event_id| {
            Event::EntityChanged(EntityChanged {
                event_id,
                change: Change::WorktreeSettingsChanged(SettingsScope::Global),
                at: ot_client::domain::UnixMillis(0),
            })
        };
        let effects = app.update(change(3));
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::LoadWorktreeSettings { .. })),
            "nothing is read for a section nobody opened: {effects:?}"
        );
        intent(
            &mut app,
            Intent::OpenSettingsPage {
                page: SettingsPage::Worktrees,
            },
        );
        let state = ot_client::WorktreeSettingsState::new(
            SettingsScope::Global,
            ot_client::domain::WorktreeOverrides::default(),
            ot_client::domain::resolve_worktree_settings(
                ot_client::domain::WorktreeLayers {
                    repository: None,
                    project: None,
                    global: &ot_client::domain::WorktreeOverrides::default(),
                    file: ot_client::domain::ProjectWorktreeDefaults::default(),
                },
                &ot_client::domain::WorktreeSettings::default(),
            ),
            ot_client::domain::WorktreeSettings::default(),
        );
        app.update(Event::Settings(settings::Event::Worktrees(
            worktree_settings::Event::Loaded {
                state: state.clone(),
            },
        )));
        let effects = app.update(change(4));
        assert!(effects.contains(&Effect::LoadWorktreeSettings {
            scope: SettingsScope::Global
        }));
        assert!(effects.contains(&Effect::Persist));
        assert_eq!(app.snapshot(1).worktree_settings, [state]);
    }

    #[test]
    fn entity_changes_advance_the_shared_cursor_and_reload_what_they_touch() {
        let mut app = app();
        let id = ProjectId::new_v7();
        let effects = app.update(Event::EntityChanged(EntityChanged {
            event_id: 9,
            change: Change::ProjectChanged(id),
            at: ot_client::domain::UnixMillis(0),
        }));
        assert!(effects.contains(&Effect::LoadCatalog));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadPlans { .. })),
            "a project change reloads the plans list: {effects:?}"
        );
        // Status events share the log: the cursor only moves forward across both kinds.
        app.update(Event::StatusChanged(TaskStatusChanged {
            event_id: 4,
            task_id: ot_client::domain::TaskId::new_v7(),
            plan_id: PlanId::new_v7(),
            status: WorkStatus::Completed,
            at: ot_client::domain::UnixMillis(0),
        }));
        assert_eq!(app.snapshot(1).cursor, Some(9));
    }

    #[test]
    fn an_avatar_is_fetched_once_per_version_and_again_after_reconnecting() {
        let mut app = app();
        let with = summary_with_avatar(Some(2));
        let (id, other) = (with.project.id, summary_with_avatar(None));
        let loaded = |app: &mut App, projects: Vec<ProjectSummary>| {
            app.update(Event::Catalog(catalog::Event::Loaded {
                projects,
                repositories: Vec::new(),
            }))
        };
        let ask = Effect::LoadAvatar {
            project_id: id,
            version: 2,
        };
        assert!(loaded(&mut app, vec![with.clone(), other.clone()]).contains(&ask));
        assert!(
            !loaded(&mut app, vec![with.clone()]).contains(&ask),
            "already asked: a second catalog load does not ask again"
        );
        app.update(Event::Avatar(avatars::Event::Failed((id, 2))));
        assert!(!loaded(&mut app, vec![with.clone()]).contains(&ask));
        app.update(Event::Connection(ConnectionEvent::Connected));
        assert!(
            loaded(&mut app, vec![with.clone()]).contains(&ask),
            "a new connection retries"
        );

        app.update(Event::Avatar(avatars::Event::Loaded((id, 2))));
        app.update(Event::Connection(ConnectionEvent::Connected));
        assert!(
            !loaded(&mut app, vec![with]).contains(&ask),
            "a cached (id, version) is never fetched"
        );
        let mut moved = summary_with_avatar(Some(3));
        moved.project.id = id;
        assert!(loaded(&mut app, vec![moved]).contains(&Effect::LoadAvatar {
            project_id: id,
            version: 3
        }));
    }

    #[test]
    fn a_version_that_comes_back_is_fetched_again() {
        let mut app = app();
        let mut project = summary_with_avatar(None);
        let id = project.project.id;
        let icon = ot_client::domain::file_avatar_version(7);
        // The repository's icon, an upload over it, and the upload removed.
        for version in [icon, 1, icon] {
            project.project.avatar_version = Some(version);
            let effects = app.update(Event::Catalog(catalog::Event::Loaded {
                projects: vec![project.clone()],
                repositories: Vec::new(),
            }));
            assert!(
                effects.contains(&Effect::LoadAvatar {
                    project_id: id,
                    version
                }),
                "{version}"
            );
            assert_eq!(
                app.update(Event::Avatar(avatars::Event::Loaded((id, version)))),
                []
            );
        }
        // An image newer than the catalog: the catalog is read again.
        assert_eq!(
            app.update(Event::Avatar(avatars::Event::Loaded((id, 9)))),
            [Effect::LoadCatalog]
        );
    }

    #[test]
    fn the_catalog_is_part_of_the_offline_cache() {
        let mut first = app();
        let repo = ot_client::domain::Repository {
            id: RepositoryId::new_v7(),
            name: "apex".to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: ot_client::domain::UnixMillis(0),
            updated_at: ot_client::domain::UnixMillis(0),
            archived_at: None,
        };
        first.update(Event::Catalog(catalog::Event::Loaded {
            projects: vec![summary_with_avatar(None)],
            repositories: vec![repo],
        }));
        let saved = first.snapshot(1);
        let mut second = App::new(AppConfig::default(), Some(saved), 2);
        intent(&mut second, Intent::OpenTab { tab: Tab::Projects });
        let ScreenView::Projects { view } = second.view().screen else {
            panic!("expected the projects list");
        };
        assert_eq!(view.rows.len(), 1);
        assert!(
            view.stale,
            "restored data is stale until the daemon answers"
        );
    }

    #[test]
    fn the_project_page_steps_along_the_lists_filtered_order() {
        let mut app = app();
        let named = |name: &str| {
            let mut s = summary_with_avatar(None);
            s.project.name = name.to_owned();
            s
        };
        let (a, b, c) = (named("Alpha"), named("Beta"), named("Gamma"));
        let ids = [a.project.id, b.project.id, c.project.id];
        app.update(Event::Catalog(catalog::Event::Loaded {
            projects: vec![a, b, c],
            repositories: Vec::new(),
        }));
        intent(&mut app, Intent::OpenTab { tab: Tab::Projects });
        intent(
            &mut app,
            Intent::Projects {
                input: ProjectsInput::SetFilter {
                    text: "a".to_owned(),
                },
            },
        );
        // All three names contain "a": the filter keeps them, in name order.
        intent(
            &mut app,
            Intent::OpenProject {
                project_id: ids[0].to_string(),
            },
        );
        let detail = |app: &App| match app.view().screen {
            ScreenView::ProjectDetail { view } => view,
            _ => panic!("expected a project page"),
        };
        let view = detail(&app);
        let stepper = view.stepper.as_ref().expect("in the list");
        assert_eq!((stepper.position, stepper.total), (1, 3));
        intent(
            &mut app,
            Intent::ProjectDetail {
                input: ProjectDetailInput::Step {
                    direction: StepDirection::Next,
                },
            },
        );
        assert_eq!(detail(&app).project_id, ids[1].to_string());
        intent(
            &mut app,
            Intent::ProjectDetail {
                input: ProjectDetailInput::Step {
                    direction: StepDirection::Previous,
                },
            },
        );
        intent(
            &mut app,
            Intent::ProjectDetail {
                input: ProjectDetailInput::Step {
                    direction: StepDirection::Previous,
                },
            },
        );
        assert_eq!(detail(&app).project_id, ids[2].to_string(), "wraps");
    }

    #[test]
    fn the_repository_page_steps_along_the_lists_order_and_add_to_a_project_links() {
        let mut app = app();
        let repo = |name: &str| Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: ot_client::domain::UnixMillis(1),
            updated_at: ot_client::domain::UnixMillis(1),
            archived_at: None,
        };
        let (a, b, c) = (repo("alpha"), repo("beta"), repo("gamma"));
        let ids = [a.id, b.id, c.id];
        let project = summary_with_avatar(None);
        let project_id = project.project.id;
        app.update(Event::Catalog(catalog::Event::Loaded {
            projects: vec![project],
            repositories: vec![a, b, c],
        }));
        intent(
            &mut app,
            Intent::OpenTab {
                tab: Tab::Repositories,
            },
        );
        let list = |app: &App| match app.view().screen {
            ScreenView::Repositories { view } => view,
            _ => panic!("expected the repositories list"),
        };
        assert_eq!(list(&app).tabs[0].count, 3);
        intent(
            &mut app,
            Intent::OpenRepository {
                repository_id: ids[0].to_string(),
            },
        );
        let detail = |app: &App| match app.view().screen {
            ScreenView::RepositoryDetail { view } => view,
            _ => panic!("expected a repository page"),
        };
        let step = |app: &mut App, direction| {
            intent(
                app,
                Intent::RepositoryDetail {
                    input: RepositoryDetailInput::Step { direction },
                },
            );
        };
        step(&mut app, StepDirection::Next);
        assert_eq!(detail(&app).repository_id, ids[1].to_string());
        step(&mut app, StepDirection::Previous);
        step(&mut app, StepDirection::Previous);
        assert_eq!(detail(&app).repository_id, ids[2].to_string(), "wraps");
        intent(
            &mut app,
            Intent::RepositoryDetail {
                input: RepositoryDetailInput::SetTab {
                    tab: repositories::RepositoryTab::Checkouts,
                },
            },
        );
        assert_eq!(detail(&app).tab, repositories::RepositoryTab::Checkouts);

        // Offline nothing is written; online, "Add to a project" links the repository.
        intent(&mut app, Intent::Back);
        let add = Intent::Repositories {
            input: RepositoriesInput::AddToProject {
                repository_id: ids[1].to_string(),
                project_id: project_id.to_string(),
            },
        };
        let effects = intent(&mut app, add);
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::WriteProject {
                write: projects::ProjectWrite::Link(id),
                ..
            } if *id == ids[1]
        )));
    }

    #[test]
    fn the_repository_pages_plans_and_threads_tabs_load_and_reload_when_switching_repositories() {
        let mut app = app();
        let repo = |name: &str| Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: ot_client::domain::UnixMillis(1),
            updated_at: ot_client::domain::UnixMillis(1),
            archived_at: None,
        };
        let (a, b) = (repo("alpha"), repo("beta"));
        let (a_id, b_id) = (a.id, b.id);
        app.update(Event::Catalog(catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![a, b],
        }));
        intent(
            &mut app,
            Intent::OpenTab {
                tab: Tab::Repositories,
            },
        );
        intent(
            &mut app,
            Intent::OpenRepository {
                repository_id: a_id.to_string(),
            },
        );
        let set_tab = |app: &mut App, tab| {
            intent(
                app,
                Intent::RepositoryDetail {
                    input: RepositoryDetailInput::SetTab { tab },
                },
            )
        };
        assert_eq!(
            set_tab(&mut app, repositories::RepositoryTab::Plans),
            [Effect::LoadRepositoryPlans {
                repository_id: a_id
            }]
        );
        let effects = intent(
            &mut app,
            Intent::RepositoryDetail {
                input: RepositoryDetailInput::Step {
                    direction: StepDirection::Next,
                },
            },
        );
        assert!(
            effects.contains(&Effect::LoadRepositoryPlans {
                repository_id: b_id
            }),
            "the next repository opens on Plans, read afresh: {effects:?}"
        );
        let detail = |app: &App| match app.view().screen {
            ScreenView::RepositoryDetail { view } => view,
            _ => panic!("expected a repository page"),
        };
        assert_eq!(detail(&app).tab, repositories::RepositoryTab::Plans);

        // The page read b's threads as it opened (for the tab's count): the tab reads nothing.
        let scope = crate::scoped_chats::ChatScope::Repository(b_id);
        assert!(
            effects.contains(&Effect::LoadScopedChats {
                scope,
                token: 1,
                after: None
            }),
            "{effects:?}"
        );
        assert_eq!(set_tab(&mut app, repositories::RepositoryTab::Threads), []);
        let first = crate::chat_list::tests::item("Fix the tabs", 1, false, false);
        let cursor = ot_client::Cursor::for_chat(false, first.chat.updated_at, first.chat.id);
        app.update(scope.route(crate::scoped_chats::Event::Loaded {
            token: 1,
            more: false,
            page: ot_client::Page {
                items: vec![first.clone()],
                next: Some(cursor.clone()),
            },
            counts: None,
        }));
        let view = detail(&app);
        assert_eq!(view.threads.rows.len(), 1);
        assert_eq!(view.threads.rows[0].title, "Fix the tabs");
        // The chat list feed reaches the page: a thread it shows is updated in place.
        let mut renamed = first;
        renamed.chat.title = "Fix the tabs, renamed".to_owned();
        app.update(Event::ChatList(chat_list::Event::Changed {
            generation: 0,
            item: renamed,
        }));
        assert_eq!(detail(&app).threads.rows[0].title, "Fix the tabs, renamed");
        assert_eq!(view.threads.show_more_label.as_deref(), Some("Show more"));
        // Another repository's answer does not land here.
        app.update(crate::scoped_chats::ChatScope::Repository(a_id).route(
            crate::scoped_chats::Event::Loaded {
                token: 1,
                more: false,
                page: ot_client::Page {
                    items: Vec::new(),
                    next: None,
                },
                counts: None,
            },
        ));
        assert_eq!(detail(&app).threads.rows.len(), 1);
        // "Show more" pages on with the cursor.
        assert_eq!(
            intent(
                &mut app,
                Intent::RepositoryDetail {
                    input: RepositoryDetailInput::ShowMoreThreads,
                },
            ),
            [Effect::LoadScopedChats {
                scope,
                token: 1,
                after: Some(cursor)
            }]
        );
    }

    // ----- navigation history -----

    fn open_plan(app: &mut App, plan_id: PlanId) {
        intent(
            app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
    }

    fn open_task(app: &mut App, plan_id: PlanId, task_id: TaskId) {
        intent(
            app,
            Intent::OpenTask {
                plan_id: plan_id.to_string(),
                task_id: task_id.to_string(),
            },
        );
    }

    fn open_tab(app: &mut App, tab: Tab) {
        intent(app, Intent::OpenTab { tab });
    }

    fn history_flags(app: &App) -> (bool, bool, bool) {
        let view = app.view();
        (
            view.can_go_back,
            view.can_go_history_back,
            view.can_go_forward,
        )
    }

    #[test]
    fn a_resolved_reference_opens_its_plan_or_task_and_history_returns() {
        let mut app = app();
        let other = plan("Rebuild", WorkStatus::InProgress, 0);
        let step = task(other.id, 1, WorkStatus::Completed);
        let mut p = plan("Links", WorkStatus::Pending, 1);
        p.description = Some(format!("See {} and {}.", other.id, step.id));
        let resolved = detail::Event::ItemsResolved {
            plan_id: p.id,
            items: vec![
                ResolvedItem {
                    id: other.id.as_uuid(),
                    kind: ResolvedKind::Plan {
                        title: other.title.clone(),
                        status: other.status,
                    },
                },
                ResolvedItem {
                    id: step.id.as_uuid(),
                    kind: ResolvedKind::Task {
                        plan_id: other.id,
                        title: step.title.clone(),
                        status: step.status,
                    },
                },
            ],
        };
        // The plan screen loads, and resolves its references.
        let arrive = |app: &mut App| {
            app.update(Event::Detail(detail::Event::Loaded {
                plan_id: p.id,
                plan: Some(p.clone()),
                tasks: Vec::new(),
                runs: Vec::new(),
            }));
            app.update(Event::Detail(resolved.clone()));
        };
        open_plan(&mut app, p.id);
        let unknown = Uuid::from_u128(9).to_string();
        assert!(
            intent(
                &mut app,
                Intent::OpenReference {
                    id: unknown.clone()
                }
            )
            .is_empty(),
            "nothing is resolved yet"
        );
        arrive(&mut app);
        assert!(
            intent(&mut app, Intent::OpenReference { id: unknown }).is_empty(),
            "an unresolved reference opens nothing"
        );

        intent(
            &mut app,
            Intent::OpenReference {
                id: step.id.to_string(),
            },
        );
        assert_eq!(
            app.tab.stack.last(),
            Some(&Route::Task {
                plan_id: other.id,
                task_id: step.id
            })
        );
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(app.tab.stack.last(), Some(&Route::Detail(p.id)));

        arrive(&mut app);
        intent(
            &mut app,
            Intent::OpenReference {
                id: other.id.to_string(),
            },
        );
        assert_eq!(app.tab.stack.last(), Some(&Route::Detail(other.id)));
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(app.tab.stack.last(), Some(&Route::Detail(p.id)));
    }

    #[test]
    fn history_back_crosses_tabs_to_the_screen_that_was_open_and_forward_returns() {
        let mut app = app();
        assert_eq!(history_flags(&app), (false, false, false));
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        open_plan(&mut app, plan_id);
        open_task(&mut app, plan_id, task_id);
        open_tab(&mut app, Tab::Repositories);
        assert_eq!(
            history_flags(&app),
            (false, true, false),
            "nothing to pop on a tab root, but history goes back"
        );

        intent(&mut app, Intent::HistoryBack);
        assert_eq!((screen_name(&app), app.view().tab), ("task", Tab::Plans));
        assert_eq!(
            app.tab.stack,
            [
                Route::Plans,
                Route::Detail(plan_id),
                Route::Task { plan_id, task_id }
            ]
        );
        assert_eq!(history_flags(&app), (true, true, true));
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(screen_name(&app), "detail");
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(screen_name(&app), "plans");
        assert_eq!(history_flags(&app), (false, false, true));
        assert!(
            intent(&mut app, Intent::HistoryBack).is_empty(),
            "nothing further back"
        );

        intent(&mut app, Intent::HistoryForward);
        intent(&mut app, Intent::HistoryForward);
        assert_eq!(screen_name(&app), "task");
        intent(&mut app, Intent::HistoryForward);
        assert_eq!(
            (screen_name(&app), app.view().tab),
            ("repositories", Tab::Repositories)
        );
        assert_eq!(history_flags(&app), (false, true, false));
        assert!(intent(&mut app, Intent::HistoryForward).is_empty());
    }

    #[test]
    fn history_back_restores_the_scroll_and_every_other_navigation_starts_at_the_top() {
        let scrolled = |app: &mut App, offset: i32| {
            intent(app, Intent::SetPageScroll { offset });
        };
        let mut app = app();
        let start = app.view().page_scroll;
        assert_eq!(start.offset, 0);
        scrolled(&mut app, 420);
        assert_eq!(
            app.view().page_scroll,
            start,
            "a report asks the UI for nothing"
        );

        // A new navigation starts at the top, and asks the UI to go there.
        let plan_id = PlanId::new_v7();
        open_plan(&mut app, plan_id);
        let on_plan = app.view().page_scroll;
        assert_eq!((on_plan.seq, on_plan.offset), (start.seq + 1, 0));
        scrolled(&mut app, 900);
        open_tab(&mut app, Tab::Repositories);
        assert_eq!(app.view().page_scroll.offset, 0);
        scrolled(&mut app, 55);

        // Back puts each page where it was left.
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(screen_name(&app), "detail");
        let back = app.view().page_scroll;
        assert_eq!((back.seq, back.offset), (on_plan.seq + 2, 900));
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(screen_name(&app), "plans");
        assert_eq!(app.view().page_scroll.offset, 420);

        // Forward starts at the top, even on a page that was left scrolled.
        intent(&mut app, Intent::HistoryForward);
        assert_eq!(screen_name(&app), "detail");
        assert_eq!(app.view().page_scroll.offset, 0);
        intent(&mut app, Intent::HistoryForward);
        assert_eq!(screen_name(&app), "repositories");
        let forward = app.view().page_scroll;
        assert_eq!(forward.offset, 0);

        // What Forward passed stays where it was left for the next Back: the plan was left at
        // its top this time, the list at 420 still.
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(app.view().page_scroll.offset, 0);
        scrolled(&mut app, 30);
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(app.view().page_scroll.offset, 420);

        // A history move that goes nowhere asks for nothing.
        let seq = app.view().page_scroll.seq;
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(app.view().page_scroll.seq, seq);
        // The pop of the navigation bar's back button is a new navigation: the top.
        intent(&mut app, Intent::HistoryForward);
        scrolled(&mut app, 77);
        intent(&mut app, Intent::Back);
        assert_eq!(screen_name(&app), "plans");
        assert_eq!(app.view().page_scroll.offset, 0);
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(screen_name(&app), "detail");
        assert_eq!(app.view().page_scroll.offset, 77);
    }

    #[test]
    fn history_counts_back_as_a_step_and_a_new_navigation_clears_forward() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        open_plan(&mut app, plan_id);
        intent(&mut app, Intent::Back);
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(screen_name(&app), "detail", "back undoes the pop");
        assert!(app.view().can_go_forward);

        open_tab(&mut app, Tab::Search);
        assert!(!app.view().can_go_forward, "a new navigation drops forward");
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(screen_name(&app), "detail");
    }

    #[test]
    fn history_collapses_repeats_and_ignores_reselecting_the_same_tab() {
        let mut app = app();
        open_tab(&mut app, Tab::Plans);
        assert!(!app.view().can_go_history_back, "nothing changed");
        open_tab(&mut app, Tab::Search);
        open_tab(&mut app, Tab::Plans);
        open_tab(&mut app, Tab::Search);
        assert_eq!(app.tab.history.back.len(), 3);
        intent(&mut app, Intent::HistoryBack);
        intent(&mut app, Intent::HistoryBack);
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(screen_name(&app), "plans");
        assert!(!app.view().can_go_history_back);
    }

    #[test]
    fn reselecting_plans_from_a_detail_task_or_run_pops_to_the_list_in_one_step() {
        let plan_id = "00000000-0000-7000-8000-000000000002";
        let task_id = "00000000-0000-7000-8000-00000000006c";
        let opens = [
            (
                Intent::OpenPlan {
                    plan_id: plan_id.into(),
                },
                "detail",
            ),
            (
                Intent::OpenTask {
                    plan_id: plan_id.into(),
                    task_id: task_id.into(),
                },
                "task",
            ),
            (
                Intent::OpenRun {
                    plan_id: plan_id.into(),
                    run_id: None,
                },
                "run",
            ),
        ];
        for (open, screen) in opens {
            let mut app = app();
            intent(&mut app, open);
            assert_eq!(screen_name(&app), screen);
            assert_eq!(app.view().tab, Tab::Plans, "{screen} sits under Plans");
            let back = app.tab.history.back.len();

            open_tab(&mut app, Tab::Plans);
            assert_eq!(screen_name(&app), "plans", "from the {screen}");
            assert_eq!(app.tab.history.back.len(), back + 1, "one step for the pop");

            open_tab(&mut app, Tab::Plans);
            assert_eq!(
                app.tab.history.back.len(),
                back + 1,
                "re-clicking Plans on the list adds nothing"
            );

            intent(&mut app, Intent::HistoryBack);
            assert_eq!(screen_name(&app), screen, "back returns to the {screen}");
        }
    }

    #[test]
    fn history_never_returns_to_the_project_editor() {
        let mut app = app();
        open_tab(&mut app, Tab::Projects);
        intent(
            &mut app,
            Intent::OpenProjectEditor {
                project_id: None,
                seed: 1,
            },
        );
        open_tab(&mut app, Tab::Search);
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(screen_name(&app), "projects", "the editor is skipped");

        intent(
            &mut app,
            Intent::OpenProjectEditor {
                project_id: None,
                seed: 1,
            },
        );
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(screen_name(&app), "projects");
        assert!(
            !app.view().can_go_forward,
            "the editor left is not kept as a way forward"
        );
    }

    #[test]
    fn history_drops_a_deleted_repository_or_project() {
        let mut app = app();
        let (gone, kept) = (RepositoryId::new_v7(), RepositoryId::new_v7());
        open_tab(&mut app, Tab::Repositories);
        intent(
            &mut app,
            Intent::OpenRepository {
                repository_id: kept.to_string(),
            },
        );
        intent(&mut app, Intent::Back);
        intent(
            &mut app,
            Intent::OpenRepository {
                repository_id: gone.to_string(),
            },
        );
        app.update(Event::RepositoryWritten {
            repository_id: gone,
            outcome: Ok(None),
        });
        assert_eq!(screen_name(&app), "repositories");
        assert!(
            app.tab
                .history
                .back
                .iter()
                .all(|entry| !entry.stack.contains(&Route::Repository(gone)))
        );
        // The list it fell back to is where it already is: back goes to the kept repository.
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(
            app.tab.stack,
            [Route::Repositories, Route::Repository(kept)]
        );

        // Deleted elsewhere: the event stream says so.
        let project = ProjectId::new_v7();
        open_tab(&mut app, Tab::Projects);
        intent(
            &mut app,
            Intent::OpenProject {
                project_id: project.to_string(),
            },
        );
        open_tab(&mut app, Tab::Search);
        app.update(Event::EntityChanged(EntityChanged {
            event_id: 1,
            change: Change::ProjectDeleted(project),
            at: ot_client::domain::UnixMillis(0),
        }));
        assert!(
            app.tab
                .history
                .back
                .iter()
                .all(|entry| !entry.stack.contains(&Route::Project(project)))
        );
    }

    #[test]
    fn history_is_capped() {
        let mut app = app();
        for n in 0..(HISTORY_CAP + 20) {
            open_tab(&mut app, if n % 2 == 0 { Tab::Search } else { Tab::Plans });
        }
        assert_eq!(app.tab.history.back.len(), HISTORY_CAP);
    }

    #[test]
    fn history_follows_stack_changes_that_are_not_intents() {
        let mut app = app();
        let p = plan("Spikes", WorkStatus::InProgress, 1);
        open_plan(&mut app, p.id);
        app.update(Event::RunStarted {
            plan_id: p.id,
            run: run(p.id, RunStatus::InProgress),
        });
        assert_eq!(screen_name(&app), "run");
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(screen_name(&app), "detail");
    }

    // ----- a toast's Retry acts on the entity that failed -----

    /// The one error toast on screen, and its Retry button's action id.
    fn retry_toast(app: &App) -> (u64, u8) {
        let view = app.view();
        let toast = view
            .toasts
            .iter()
            .find(|t| t.tone == crate::ToastTone::Error)
            .expect("an error toast");
        let retry = toast
            .actions
            .iter()
            .find(|a| a.label == "Retry")
            .expect("a Retry button");
        (toast.id, retry.id)
    }

    fn press_retry(app: &mut App) -> Vec<Effect> {
        let (toast_id, action_id) = retry_toast(app);
        intent(
            app,
            Intent::ToastAction {
                toast_id,
                action_id,
            },
        )
    }

    /// `effects` without the toast timers a refusal's hint starts.
    fn untimed(effects: Vec<Effect>) -> Vec<Effect> {
        effects
            .into_iter()
            .filter(|e| !matches!(e, Effect::ToastTimer { .. }))
            .collect()
    }

    fn load_detail(app: &mut App, p: &ot_client::domain::Plan) {
        open_plan(app, p.id);
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id: p.id,
            plan: Some(p.clone()),
            tasks: vec![task(p.id, 1, WorkStatus::Pending)],
            runs: Vec::new(),
        }));
    }

    fn fail_start(app: &mut App) {
        assert!(matches!(
            intent(app, Intent::StartRun).as_slice(),
            [Effect::StartRun { .. }]
        ));
        app.update(Event::Detail(detail::Event::StartFailed {
            failure: ClientFailure::new(FailureKind::Other, "daemon refused"),
        }));
    }

    #[test]
    fn resume_opens_the_plan_and_starts_it_once_loaded() {
        let mut app = app();
        let a = plan("A", WorkStatus::InProgress, 1);
        // Nothing starts before the plan has loaded.
        let effects = intent(
            &mut app,
            Intent::ResumePlan {
                plan_id: a.id.to_string(),
            },
        );
        assert!(!effects.iter().any(|e| matches!(e, Effect::StartRun { .. })));
        let effects = app.update(Event::Detail(detail::Event::Loaded {
            plan_id: a.id,
            plan: Some(a.clone()),
            tasks: vec![task(a.id, 1, WorkStatus::Pending)],
            runs: Vec::new(),
        }));
        assert!(effects.contains(&Effect::StartRun { plan_id: a.id }));
        // Only once.
        let effects = app.update(Event::Detail(detail::Event::Refresh));
        assert!(!effects.iter().any(|e| matches!(e, Effect::StartRun { .. })));
    }

    #[test]
    fn resume_on_a_plan_with_nothing_to_run_stays_on_the_plan_without_starting() {
        let mut app = app();
        let a = plan("A", WorkStatus::InProgress, 1);
        intent(
            &mut app,
            Intent::ResumePlan {
                plan_id: a.id.to_string(),
            },
        );
        let effects = app.update(Event::Detail(detail::Event::Loaded {
            plan_id: a.id,
            plan: Some(a.clone()),
            tasks: Vec::new(),
            runs: Vec::new(),
        }));
        assert!(!effects.iter().any(|e| matches!(e, Effect::StartRun { .. })));
        assert!(matches!(app.view().screen, ScreenView::PlanDetail { .. }));
    }

    #[test]
    fn leaving_before_the_plan_loads_drops_a_resume() {
        let mut app = app();
        let a = plan("A", WorkStatus::InProgress, 1);
        intent(
            &mut app,
            Intent::ResumePlan {
                plan_id: a.id.to_string(),
            },
        );
        intent(&mut app, Intent::Back);
        load_detail(&mut app, &a);
        let effects = app.update(Event::Detail(detail::Event::Refresh));
        assert!(!effects.iter().any(|e| matches!(e, Effect::StartRun { .. })));
    }

    #[test]
    fn grouping_is_a_preference_that_loads_nothing() {
        let mut app = app();
        assert!(app.plans.view().grouped);
        let effects = intent(&mut app, Intent::SetPlansGrouped { grouped: false });
        assert!(
            effects
                .iter()
                .all(|e| !matches!(e, Effect::LoadPlans { .. }))
        );
        let view = app.plans.view();
        assert!(!view.grouped && view.groups.is_empty());
    }

    #[test]
    fn a_start_run_retry_after_opening_another_plan_starts_nothing() {
        let mut app = app();
        let a = plan("A", WorkStatus::Pending, 1);
        let b = plan("B", WorkStatus::Pending, 2);
        load_detail(&mut app, &a);
        fail_start(&mut app);
        let (toast_id, _) = retry_toast(&app);

        intent(&mut app, Intent::Back);
        load_detail(&mut app, &b);
        let effects = press_retry(&mut app);
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::StartRun { .. })),
            "plan B must not start: {effects:?}"
        );
        // The refusal leaves the failed toast up, with a hint beside it.
        let view = app.view();
        assert!(view.toasts.iter().any(|t| t.id == toast_id));
        assert!(
            view.toasts
                .iter()
                .any(|t| t.title == "Open the plan to retry")
        );
    }

    #[test]
    fn a_start_run_retry_on_the_same_plan_runs_and_dismisses() {
        let mut app = app();
        let a = plan("A", WorkStatus::Pending, 1);
        let b = plan("B", WorkStatus::Pending, 2);
        load_detail(&mut app, &a);
        fail_start(&mut app);
        let (toast_id, _) = retry_toast(&app);

        // Away and back to the same plan.
        intent(&mut app, Intent::Back);
        load_detail(&mut app, &b);
        intent(&mut app, Intent::Back);
        load_detail(&mut app, &a);
        let effects = press_retry(&mut app);
        assert_eq!(effects, [Effect::StartRun { plan_id: a.id }]);
        assert!(app.view().toasts.iter().all(|t| t.id != toast_id));
    }

    #[test]
    fn a_repository_retry_after_switching_repositories_does_nothing() {
        let mut app = app();
        let apex = repository("apex", false);
        let site = repository("site", false);
        app.update(Event::Catalog(catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![apex.clone(), site.clone()],
        }));
        let open = |app: &mut App, r: &Repository| {
            intent(
                app,
                Intent::OpenRepository {
                    repository_id: r.id.to_string(),
                },
            );
        };
        open(&mut app, &apex);
        assert!(matches!(
            intent(
                &mut app,
                Intent::RenameRepository {
                    name: "rocket".to_owned()
                }
            )
            .as_slice(),
            [Effect::WriteRepository { .. }]
        ));
        app.update(Event::Repository(repositories::Event::WriteFailed {
            failure: ClientFailure::new(FailureKind::Other, "nope"),
        }));
        let (toast_id, _) = retry_toast(&app);

        intent(&mut app, Intent::Back);
        open(&mut app, &site);
        assert_eq!(untimed(press_retry(&mut app)), []);
        assert!(app.view().toasts.iter().any(|t| t.id == toast_id));

        // Back on the failed repository the same Retry resends the rename.
        intent(&mut app, Intent::Back);
        open(&mut app, &apex);
        let effects = press_retry(&mut app);
        assert!(
            matches!(effects.as_slice(), [Effect::WriteRepository { repository_id, .. }] if *repository_id == apex.id),
            "{effects:?}"
        );
        assert!(app.view().toasts.iter().all(|t| t.id != toast_id));
    }

    #[test]
    fn a_run_now_retry_after_switching_automations_does_nothing() {
        let mut app = app();
        let one = automations::tests::item("one", 1, true);
        let two = automations::tests::item("two", 2, true);
        let open = |app: &mut App, item: &AutomationListItem| {
            let id = item.automation.id;
            intent(
                app,
                Intent::OpenAutomation {
                    automation_id: id.to_string(),
                },
            );
            app.update(Event::AutomationLoaded {
                automation_id: id,
                outcome: Ok(Some(item.clone())),
            });
        };
        open(&mut app, &one);
        assert!(matches!(
            intent(&mut app, Intent::RunAutomationNow).as_slice(),
            [Effect::WriteAutomation { .. }]
        ));
        app.update(Event::AutomationDetail(
            automation_detail::Event::WriteFailed {
                failure: ClientFailure::new(FailureKind::Other, "no"),
            },
        ));
        let (toast_id, _) = retry_toast(&app);

        intent(&mut app, Intent::Back);
        open(&mut app, &two);
        assert_eq!(untimed(press_retry(&mut app)), []);
        assert!(app.view().toasts.iter().any(|t| t.id == toast_id));
    }

    #[test]
    fn an_automation_worktrees_open_in_terminal_opens_a_shell_in_its_folder() {
        let mut app = app();
        let one = automations::tests::item("one", 1, true);
        let id = one.automation.id;
        intent(
            &mut app,
            Intent::OpenAutomation {
                automation_id: id.to_string(),
            },
        );
        let checkout_id = ot_client::domain::CheckoutId::new_v7();
        app.update(Event::AutomationDetail(
            automation_detail::Event::Worktrees {
                automation_id: id,
                event: crate::automation_worktrees::Event::Loaded {
                    token: 1,
                    rows: vec![ot_client::AutomationWorktree {
                        checkout_id,
                        path: "/w/one-1".to_owned(),
                        branch: Some("automation/one/1".to_owned()),
                        repository_id: ot_client::domain::RepositoryId::new_v7(),
                        repository_name: "apex".to_owned(),
                        automation_id: id,
                        automation_name: Some("one".to_owned()),
                        run_id: ot_client::domain::AutomationRunId::new_v7(),
                        run_status: ot_client::domain::AutomationRunStatus::Completed,
                        run_at: ot_client::domain::UnixMillis(1),
                        chat_id: None,
                        state: ot_client::AutomationWorktreeState::Clean,
                        dirty: false,
                        unpushed: false,
                        in_use: false,
                        thread_checkout_ids: Vec::new(),
                    }],
                },
            },
        ));
        let effects = intent(
            &mut app,
            Intent::AutomationDetail {
                input: automation_detail::AutomationDetailInput::OpenWorktreeTerminal {
                    checkout_id: checkout_id.to_string(),
                },
            },
        );
        assert!(
            effects.iter().any(|e| matches!(
                e,
                Effect::OpenTerminal { checkout_id: Some(c), .. } if *c == checkout_id
            )),
            "{effects:?}"
        );
    }
}
