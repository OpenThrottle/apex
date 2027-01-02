//! UI-framework-free screen models: typed events to state plus effects, tested headless.
//!
//! # How a UI consumes the app model
//!
//! Every screen is a plain state machine: `update(event)` returns the [`Effect`]s to perform, and
//! `view()` flattens the state into a view struct that a UI renders without deciding anything. The
//! screens are tied together by one [`App`] (navigation, connection, status-event cursor, offline
//! cache), and the [`driver`] runs it. A UI never touches an `App` directly:
//!
//! 1. Start it: [`driver::spawn`] with a [`driver::Source`] (`Daemon { socket }` or `Demo(..)`),
//!    [`driver::Options`] (a `cache_dir` for the offline cache) and a [`driver::ViewSink`]. Over
//!    UniFFI that is `AppHandle.daemon(..)` / `AppHandle.demo(..)` and an `AppViewListener`.
//! 2. Render: the sink gets an [`AppView`] whenever something changed, at most once per 16 ms
//!    frame, on a driver thread. Hop to the UI thread and replace the previous view; never
//!    mutate it. `AppView::screen` is one of [`ScreenView`]'s screens, `title`, `tab` and
//!    `can_go_back` drive the chrome, and `connection` is the indicator.
//! 3. Act: send an [`Intent`] (`Controller::intent`, or `AppHandle.send`). Intents carry the string
//!    ids the views carry; the model decides what they mean and whether they are allowed. A button
//!    is enabled by the view's `can_*` flag and, when it is not, the sibling `*_disabled_reason`
//!    says why: show it.
//!
//! The ⌘K palette (plan e563d222) is an overlay: [`AppView::commander`] is `Some` while it is open, drawn
//! over `screen`. Its intents are `ToggleCommander` (⌘K, Ctrl+K off Apple platforms), `OpenCommander`,
//! `CloseCommander`, `SetCommanderQuery { query }`, `MoveCommanderSelection { delta }`,
//! `ActivateCommanderRow { row_id }` and `ActivateCommanderSelection` (Return). Activating a row
//! closes it and sends the intents above; the command catalogue is built here from the current
//! screen's view (`commander::catalogue`), ranked by `ot-commander`.
//!
//! Views never need a client-side cache of their own: while the daemon is unreachable every view
//! has `stale: true`, keeps showing the last loaded data, and write intents are disabled with
//! [`OFFLINE_REASON`] (ADR-16). The screen models are:
//!
//! | Screen | Model | View |
//! | --- | --- | --- |
//! | plans list | [`plans::PlansScreen`] | [`PlansView`] |
//! | plan detail | [`detail::PlanDetailScreen`] | [`PlanDetailView`] |
//! | task detail | read from the plan's [`detail::PlanDetailScreen`] by [`task::view`] | [`TaskDetailView`] |
//! | live run | [`run_screen::RunScreen`] | [`RunView`] |
//! | search | [`search::SearchScreen`] | [`SearchView`] |
//! | projects list / detail / editor | [`projects`], [`project_editor::ProjectEditorScreen`] | [`ProjectsView`], [`ProjectDetailView`], [`ProjectEditorView`] |
//! | repositories list / detail | [`repositories`] | [`RepositoriesView`], [`RepositoryDetailView`] |
//! | usage (agent cost and tokens) | [`usage::UsageScreen`] | [`UsageScreenView`] |
//! | skills list / page | [`skill_library::SkillLibraryScreen`] | [`SkillLibraryView`], [`SkillPageView`] |
//! | settings (phone access, devices, pairing a phone, worktrees) | [`settings::SettingsScreen`] | [`SettingsView`] |
//! | pairing this phone (iOS) | [`pairing::PairScreen`] | [`PairView`] |
//! | automation runs: list / detail / editor | [`automations::AutomationsScreen`], [`automation_detail::AutomationDetailScreen`], [`automation_editor::AutomationEditorScreen`] | [`AutomationsView`], [`AutomationDetailView`], [`AutomationEditorView`] |
//! | chat sidebar | [`chat_list::ChatListScreen`] | [`ChatListView`] |
//! | one conversation | [`conversation::ConversationScreen`] | [`ChatView`] |
//! | its composer | [`composer::ComposerScreen`] | [`ComposerView`] (inside [`ChatView`]) |
//! | dictation into the composer | [`dictation::DictationScreen`], inside the composer, run by a [`DictationEngine`] | [`DictationView`] (`ComposerView::dictation`) |
//! | the engine's speech model | [`dictation_model::DictationModel`], in the app, shared with the composer and settings | [`DictationModelView`] (`DictationView::model`) |
//! | Settings › Dictation | built by [`dictation_settings::view`] | [`DictationSettingsView`] (`SettingsView::dictation`) |
//! | SnapShots (capture a window into a draft) | [`snap_shot::SnapShots`], in the app, run by a [`SnapShotEngine`] | [`SnapShotsView`] (`SettingsView::snap_shots`) |
//! | the embedding model's download | [`model_fetch::ModelFetch`], in the app | [`ModelDownloadView`] (`SettingsView::model`, and `model_download` on the palette's and Search's keyword-only notice) |
//! | the ⌘K palette, over any screen | [`commander::CommanderScreen`] | [`CommanderView`] (`AppView::commander`) |
//!
//! Chat (ADR-24) has one tab: [`ScreenView::ChatList`] is the Threads page, and a thread opens as
//! its own screen over it (`Intent::OpenChat`, [`ScreenView::Chat`]) in every layout (plan
//! 76fc0bb7). `Intent::SelectChat` still selects a conversation beside the list without pushing it,
//! which no UI draws any more. Both views carry the sidebar. The sidebar groups by age against a [`Clock`] and the
//! UI's time zone (`Intent::SetUtcOffset`).
//!
//! Projects and repositories (ADR-25) live in one shared [`catalog::Catalog`], so a project's
//! [`ProjectBadge`] (avatar or abbreviation on its color, text color already chosen) is the same on
//! every screen. A badge's avatar is an [`AvatarRef`]: ask `Controller::avatar` for its bytes,
//! which come from the avatar cache ([`avatars`]) keyed by (project id, version) and kept beside
//! the offline cache; draw the abbreviation until they arrive.
//!
//! Everything about the daemon goes through [`client::AppClient`], which the real client and
//! [`memory::MemoryDaemon`] (the demo source, and the fake for tests) implement.

pub mod actions;
pub mod add_repository;
pub mod add_to_chat;
pub mod agent_clients_settings;
pub mod agent_feedback;
pub mod agent_models_settings;
pub mod agent_preview;
pub mod agent_switch_settings;
pub mod agents;
pub mod app;
pub mod appearance;
pub mod appearance_preview;
pub mod attach_visual;
pub mod attachment_preview;
pub mod attachments;
pub mod avatars;
pub mod badge;
mod branch_examples;
pub mod broadcast;
pub mod browser_engine;
pub mod browser_pages;
pub mod browser_pane;
pub mod browser_settings;
pub mod browser_viewport;
pub mod cache;
pub mod catalog;
pub mod changes_find;
pub mod chat_changes;
pub mod chat_files;
pub mod chat_list;
pub mod chat_prefs;
pub mod chat_ref;
pub mod client;
pub mod commander;
pub mod commander_prefs;
pub mod common;
pub mod composer;
pub mod composer_editor;
pub mod composer_popover;
pub mod connection;
pub mod context_chips;
pub mod context_media;
pub mod continue_on;
pub mod control_tip;
pub mod conversation;
pub mod default_browser;
pub mod detail;
pub mod dev_servers;
pub mod devices_pane;
pub mod devices_settings;
pub mod diagnostics;
pub mod dictation;
pub mod dictation_model;
pub mod dictation_settings;
pub mod dictation_usage;
pub mod diff_options;
pub mod dock;
pub mod downloads;
pub mod drawer;
pub mod driver;
pub mod effect;
mod effects;
pub mod environment_prefs;
pub mod environment_set;
pub mod environments;
pub mod feedback;
pub mod file_download;
pub mod file_icon;
pub mod forge_picker;
pub mod host_choice;
mod host_notices;
pub mod host_stats;
pub mod power_settings;
pub mod subscription_limits;
pub mod usage_consent;
pub mod usage_prices;
pub mod usage_sources;
pub use host_notices::HostStopConfirmView;
pub use power_settings::{PowerInput, PowerProfileView, PowerSettingsView, TurnsAwakeView};
pub mod automation_detail;
pub mod automation_editor;
pub mod automation_item_picker;
pub mod automation_limit;
pub mod automation_runs;
pub mod automation_worktrees;
pub mod automations;
pub mod issue_settings;
pub mod issues;
pub mod issues_prefs;
pub mod licenses;
pub mod link_prefs;
pub mod link_router;
pub mod local_models_settings;
pub mod loop_validation;
pub mod loops;
pub mod mcp_import;
pub mod mcp_merge;
pub mod mcp_settings;
pub mod memory;
pub mod missing_thread;
pub mod model_fetch;
pub mod model_picker;
pub mod needs_you;
pub mod new_thread;
pub mod notifications;
pub mod offline_queue;
pub mod pairing;
pub mod permission_settings;
pub mod picker;
pub mod plan_context;
pub mod plan_layout;
pub mod plan_rail;
pub mod plan_state;
pub mod plans;
pub mod popover_list;
pub mod popover_placement;
pub mod port_forwards;
mod probe;
pub mod problem;
pub mod project_context;
pub mod project_editor;
pub mod project_folders;
pub mod project_picker;
pub mod projects;
pub mod prompt_link_resolve;
pub mod properties;
pub mod publish;
pub mod published_themes;
pub mod pull_request_detail;
pub mod pull_request_files;
pub mod pull_request_offline;
pub mod pull_request_route;
pub mod pull_requests_page;
pub mod race_view;
pub mod rail;
mod remote;
pub mod repositories;
pub mod repository_browser;
pub mod repository_pull;
pub mod repository_skills;
pub mod rewind;
pub mod route_toolbar;
pub mod run_config;
pub mod run_layout;
pub mod run_output;
pub mod run_question;
pub mod run_screen;
pub mod sandbox;
pub mod scoped_chats;
pub mod script;
pub mod search;
pub mod secrets_settings;
pub mod session_commands;
pub mod session_import;
pub mod setting_inspector;
pub mod settings;
pub mod settings_environments;
mod settings_scope;
pub mod settings_search;
pub mod side_chat;
pub mod sidebar;
pub mod sign_in_import;
pub mod skill_library;
pub mod skills_settings;
pub mod slash_commands;
pub mod snap_shot;
pub mod snooze;
pub mod source;
pub mod source_control;
mod step_diff;
pub mod stepper;
pub mod storage;
pub mod target_picker;
pub mod task;
pub mod task_changes;
pub mod task_panel;
pub mod terminal;
pub mod terminal_appearance;
pub mod terminal_settings;
pub mod terminal_themes;
#[cfg(test)]
mod testing;
pub mod text_menu;
pub mod text_scale;
pub mod textgen_settings;
pub mod theme_catalogue;
pub mod theme_editor;
pub mod theme_image;
pub mod theme_import;
pub mod theme_library;
pub mod theme_picker;
pub mod thread_chrome;
pub mod thread_details;
pub mod thread_repositories;
pub mod thread_settings;
pub mod toasts;
pub mod tool_name;
pub mod tooltip;
pub mod update_everything;
pub mod updates;
pub mod usage;
pub mod usage_limit;
pub mod welcome;
pub mod window_group;
pub mod window_tabs_file;
pub mod window_title;
pub mod worktree_settings;

pub use actions::{
    ActionFormView, ActionRunRowView, ActionRunState, ActionSettingsRowView,
    ActionSuggestionRowView, ActionSuggestionsView, ActionsInput, ActionsLabelsView,
    ActionsSettingsView, ProjectConfigInput, ProjectConfigSettingView, ProjectConfigView,
    SharedActionDialogView, SharedActionRowView,
};
pub use add_repository::{
    AddAction, AddActionView, AddFolderView, AddRepositoryInput, AddRepositoryView,
    AlreadyClonedView, CloneProgressView, CloneView, FolderBrowserView, FolderEntryView,
    InitialiseView, NewProjectView, RemoteRepositoryRowView,
};
pub use add_to_chat::AddToChatView;
pub use agent_clients_settings::{
    AgentChoiceView, AgentClientRowView, AgentClientsInput, AgentClientsSettingsView,
    AgentSetupView, AgentTestView, IssuedTokenView,
};
pub use agent_feedback::{
    AgentFeedbackCardView, AgentFeedbackInput, AgentFeedbackModeView, AgentFeedbackPanelView,
    AgentFeedbackThreadCard,
};
pub use agent_models_settings::{
    AgentModelRowView, AgentModelsChoiceView, AgentModelsInput, AgentModelsSettingsView,
};
pub use agents::{AgentInstallView, AgentPathNoteView, AgentRowView, DriverChoiceView};
pub use app::{
    App, AppConfig, AppView, BesidePaneView, CommandPage, Event, Intent, OpenTabKind, OpenTabState,
    OpenTabView, OpenTabsView, PageScrollView, SIDEBAR_HIDE_BELOW, SIDEBAR_MAX, SIDEBAR_MIN,
    ScreenView, SplitView, Tab, TabEntry, TabTarget, WindowTabInput,
};
pub use appearance::{
    AppearancePageView, AppearancePrefs, AppearanceScheme, AppearanceView, FontChoice,
    FontChoiceView, FontDesign, FontRowView, PANEL_MS_MAX, PaletteSwatchView, SchemeChoiceView,
    ThemeSideView,
};
pub use appearance_preview::{AppearancePreviewView, PreviewLanguage, PreviewLanguageChoiceView};
pub use attach_visual::{AttachPlanGroupView, AttachPlanView, AttachVisualInput, AttachVisualView};
pub use attachment_preview::AttachmentPreviewView;
pub use attachments::{
    AttachmentImage, AttachmentImages, AttachmentKind, AttachmentState, ComposerAttachmentView,
    FileInput, TurnAttachmentView,
};
pub use automation_detail::{
    AutomationDeliveriesTabView, AutomationDeliveryDetailView, AutomationDeliveryHeaderView,
    AutomationDeliveryRowView,
};
pub use automation_detail::{
    AutomationDetailInput, AutomationDetailScreen, AutomationDetailTab, AutomationDetailView,
    AutomationDetailWorktreeRowView, AutomationInspectorSectionView, AutomationMentionedFileView,
    AutomationPromptView, AutomationRunsEmptyView, AutomationRunsWarningView,
    AutomationSavedKeyView, AutomationSavedStateConfirmView, AutomationSavedStateView,
    AutomationWorktreeConfirmView, AutomationWorktreesTabView, SavedStateInput,
};
pub use automation_detail::{
    CommandRunInput, CommandRunNoticeView, CommandRunThreadView, CommandRunView, CommandStepView,
};
pub use automation_editor::{
    AllowedCommandNoteView, AutomationAccessChoiceView, AutomationActionChoiceView,
    AutomationActionKind, AutomationAdditionalRepositoryView, AutomationAuthorsChoiceView,
    AutomationAuthorsKind, AutomationCheckOutView, AutomationCommandInput, AutomationCommandView,
    AutomationDestinationChoiceView, AutomationEditorScreen, AutomationEditorView,
    AutomationExample, AutomationInterruptedChoiceView, AutomationItemsInput, AutomationItemsView,
    AutomationNameList, AutomationNamesView, AutomationOverlapChoiceView, AutomationOverlapKind,
    AutomationTimeoutUnit, AutomationTimeoutUnitChoiceView, AutomationTriggerKind,
    AutomationTriggerKindChoiceView, AutomationWhenBusyChoiceView, AutomationWorkspaceChoiceView,
    IntervalUnitChoiceView, MisfireChoiceView, PreviewFireView, WeekdayChipView, device_timezone,
};
pub use automation_editor::{
    WebhookConditionView, WebhookEditorView, WebhookInput, WebhookRevealView,
    WebhookRotateConfirmView, WebhookRotation, WebhookSenderNoticeView, WebhookTestView,
};
pub use automation_item_picker::{
    AutomationItemInput, AutomationItemKind, AutomationItemPickerView, AutomationItemRowView,
};
pub use automation_limit::{AutomationLimitInput, AutomationLimitView};
pub use automation_runs::{
    AutomationRunLinkView, AutomationRunRowView, AutomationRunsAboutView, AutomationRunsFilter,
    AutomationRunsInput, AutomationRunsSubject, AutomationRunsTagView, AutomationRunsView,
};
pub use automation_worktrees::{
    AutomationWorktreeGroupView, AutomationWorktreeInput, AutomationWorktreeRowView,
    AutomationWorktreesView, format_bytes,
};
pub use automations::{
    AutomationDeleteConfirmView, AutomationExampleView, AutomationGroupView,
    AutomationHistoryCellView, AutomationNoteView, AutomationRowView, AutomationsEmptyKind,
    AutomationsEmptyView, AutomationsFilterChoiceView, AutomationsFilterKind,
    AutomationsFilterView, AutomationsGroup, AutomationsGroupBy, AutomationsGroupChoiceView,
    AutomationsInput, AutomationsScreen, AutomationsSort, AutomationsSortChoiceView,
    AutomationsTab, AutomationsView, HISTORY_CELLS, LastRunView,
};
pub use avatars::{AvatarCache, AvatarImage};
pub use badge::{AvatarRef, ProjectBadge, ProjectRefView};
pub use branch_examples::WorktreeBranchExampleView;
pub use browser_engine::{BrowserEngine, EngineHost};
pub use browser_settings::{
    BrowserChoiceRowView, BrowserChoiceView, BrowserConfirmView, BrowserCustomSearchView,
    BrowserInput, BrowserPageRow, BrowserPagesView, BrowserProfileRowView, BrowserProfilesView,
    BrowserSettingsView, BrowserSitesView,
};
pub use changes_find::FindSpan;
pub use chat_changes::{
    ChangeGroupView, ChangedFileView, ChangesBaseChoice, ChangesBaseOptionView, ChangesInput,
    ChangesReviewView, ChangesView, CommitRowView, CommitsView, DiffHunkView, DiffLineKindView,
    DiffLineView, GroupResultView, HunkGuideView, LineCommentView, PickedCommitView,
    PullRequestLinkView, PushConfirmView, ReviewCommentView, ReviewDirView, ReviewFileView,
    ReviewProgressView, ReviewRepositoryView, ReviewSelectedView, ReviewTabView, SidePane,
    ThreadPane,
};
pub use chat_files::{
    FileBodyView, FileLineView, FileRowView, FileSpanView, FilesInput, FilesView, OpenFileView,
    looks_like_path,
};
pub use chat_list::{
    BulkAction, ChatBulkConfirmView, ChatBulkView, ChatDropTarget, ChatGrouping,
    ChatGroupingOptionView, ChatInlineAction, ChatInlineActionView, ChatListView, ChatRangeInput,
    ChatRangeView, ChatRestore, ChatRowState, ChatRowView, ChatSectionKind, ChatSectionView,
    ChatSortOptionView, ChatTab, GroupActionsView, GroupBulkAction, GroupTargetKind,
    GroupTargetView, NewGroupView, PickMode, PullRequestView, RestoreStep, RowAction,
    RowActionView, RowDetail, RowDetailOptionView, RowDetails, RowDetailsView, RowQuickActionView,
    UndoView, row_state,
};
pub use chat_prefs::{ChatPrefs, WidthClass};
pub use chat_ref::{ChatRefView, CopyActionView};
pub use commander::{
    CommanderGroupView, CommanderHintView, CommanderOpenTabView, CommanderRowKind,
    CommanderRowView, CommanderScreen, CommanderView, HighlightRange,
};
pub use commander_prefs::CommanderPrefs;
pub use common::{Clock, OFFLINE_REASON, Tone, conflict_message};
pub use composer::{
    AccessChoiceView, AccessShieldView, BrowserProfileChoiceView, BrowserProfilePickerView,
    BrowserToggleView, ChoiceView, ComposerStyle, ComposerView, DevicesToggleView, FileMentionKind,
    FileMentionView, LimitsCardView, LinkPullTone, LinkPullView, LinkedThreads, MarkColorView,
    MarkPointer, MarkTextView, MarkTool, MarkupInput, MarkupView, MentionKey, MentionSection,
    MentionThread, ModelChipView, PastedKeyView, PastedKeysInput, PastedKeysView, PromptLengthView,
    RecallSource, RecalledPromptView, SecretSheetFieldsView, SecretSheetView, SkillInsertView,
    StashRowView, TargetChoiceView, TargetGroupView, WorktreePickerView, WorktreeRepositoryView,
    secret_sheet_fields,
};
pub use composer_editor::{
    EditorEdit, EditorKey, EditorRun, EditorStyle, KeyOutcome, MentionToken, PasteAction,
    PasteAllows, PastedKey, PromptSegment, prompt_segments,
};
pub use connection::{
    BannerAction, ConnectionAction, ConnectionBanner, ConnectionEvent, ConnectionStatus,
    ConnectionView, DaemonLifecycle, STARTING_GRACE, STARTING_RETRY,
};
pub use context_chips::{
    ContextChip, ContextChipKind, ContextChipView, PageChipInput, PageContext, PageRect,
    ReplyQuote, ReviewNote, TerminalExcerpt, WindowContext,
};
pub use continue_on::{ContinueOnInput, ContinueOnView, ContinueTargetView, ContinuedBarView};
pub use control_tip::{Control, shortcut_text};
pub use conversation::{
    AUTOMATION_KEY, ActionRunNoteView, ActivityCountView, ActivityDetailView, ActivityFailureView,
    ActivityFilter, ActivityFilterView, ActivityGroupView, ActivityKind, ActivityLiveView,
    ActivityState, ActivityStepView, ActivityVisibility, AlwaysInRepositoryView, AnnouncementLevel,
    AnswerRowView, AppAskView, AppDecidedView, AppSurfaceView, ArchivedBarView,
    AutomationChoiceView, AutomationGrantedView, AutomationScopeView, CardDiffLine, ChatPhase,
    ChatView, EditUndoView, FindHighlightView, FindLocationView, FindRangeView, GoalView,
    HiddenView, HistoryOnlyBarView, LinkedIssueChipView, McpSkippedLineView, McpSkippedServerView,
    NativeSubagentBarView, OpenLinkView, PermissionCardView, PermissionOutcome, QuestionCardView,
    QuestionOptionView, QuestionOutcome, QuestionReply, QuestionView, QueueHeaderView,
    QueuedTurnView, REMOVED_CAPTURE_LABEL, REPOSITORY_KEY, RuleScopeView, SecretCardOutcome,
    SecretCardView, StatusStripView, SteeredView, StepFileView, StripState, ThreadFindView,
    ToolCallView, ToolCategory, TurnChangesLinkView, TurnItemView, TurnView, UsageView,
    WorktreePromptView, app_ask_card, permission_card,
};
pub use detail::{
    PlanDetailView, PlanIssueView, PlanProjectEditView, PlanTaskRowView, ProjectChoiceView,
    QueueChipView, ReferenceKind, ReferenceView, RunConfigView, RunRowView, StartProblemView,
    TaskDetailRowView, TaskGroupView,
};
pub use diagnostics::{
    DiagnosticsExportView, DiagnosticsFailureRow, DiagnosticsInput, DiagnosticsLevel,
    DiagnosticsLogRow, DiagnosticsProcessRow, DiagnosticsRange, DiagnosticsSpanRow,
    DiagnosticsStopConfirm, DiagnosticsTraceRow, DiagnosticsView,
};
pub use dictation::{DictationEngine, DictationPhase, DictationSink, DictationView};
pub use dictation_model::{
    DictationModelStatus, DictationModelView, ModelAvailability, ModelEvent, ModelSink,
};
pub use dictation_settings::DictationSettingsView;
pub use dictation_usage::{DictationOutcome, DictationRecord, DictationUsage};
pub use diff_options::{DiffLayout, DiffOptions, DiffPalette, SplitRow, split_rows};
pub use dock::DockView;
pub use drawer::{
    ActivityView, ChildAgentRowView, ContextView, CostView, DrawerView, EnvironmentRow,
    InFlightView, SessionView, TokenRow,
};
pub use effect::Effect;
pub use environment_set::{EnvironmentChoiceView, EnvironmentSwitcherView};
pub use file_icon::{FileIconKind, file_icon, mention_label};
pub use forge_picker::{ForgeTabView, OwnerChoiceView};
pub use host_choice::{HostChoiceView, HostPickerView, HostWeightRowView, RepositoryHostsView};
pub use issue_settings::{
    IssueCredentialInput, IssueCredentialView, IssuePickerOptionView, IssuePickerView,
    IssueSettingsInput, IssueSettingsView, IssueTrackerChoiceView, IssueTrackerPickerView,
    JiraSettingsView, LinearSettingsView, demo_tracker_intents,
};
pub use issues::{
    AssignYourselfView, DuplicatePromptView, HideReasonChoiceView, IssueAction, IssueActionView,
    IssueActivityKind, IssueActivityRowView, IssueActivityTab, IssueActivityView,
    IssueAssigneeMode, IssueBranchView, IssueCandidateKind, IssueCandidates, IssueChoicePickerView,
    IssueCommentView, IssueControlView, IssueDeleteView, IssueDetailView, IssueDockMode,
    IssueDockModeView, IssueDockView, IssueEditView, IssueFilterButtonView, IssueFilterKind,
    IssueGroupBy, IssueGroupChoiceView, IssueGroupView, IssueKeyHintView, IssueLabelView,
    IssueMenuView, IssueMilestoneView, IssuePickerKind, IssuePlanView, IssuePriorityView,
    IssuePullRequestView, IssueRowView, IssueSortChoiceView, IssueStateIcon, IssueStatusMenuView,
    IssueStatusRowView, IssueTab, IssueThreadView, IssueTransitionView, IssueTypeView,
    IssueUserView, IssueWorkView, IssuesInput, IssuesSnapshot, IssuesUnavailableView, IssuesView,
    LINK_CHAT_CHOICES_MAX, LinkChatChoiceView, LinkedChat, LinkedWorkView, NewIssueSheetView,
    parse_filter,
};
pub use issues_prefs::IssuesPrefs;
pub use licenses::{LicenseDetailView, LicenseFileView, LicenseRow, LicensesInput, LicensesView};
pub use link_prefs::{LinkPrefs, OpenLinksIn};
pub use local_models_settings::{
    LocalChoiceView, LocalModelsInput, LocalModelsSettingsView, LocalModelsTestView,
};
pub use loop_validation::{
    LoopActionOptionView, LoopFileView, LoopListView, LoopSettingRowView, LoopSettingView,
    LoopValidationInput, LoopValidationLabelsView, LoopValidationView, LoopVerifyView,
};
pub use loops::{
    ChainCardState, ChainCardView, ChainInput, ChainPanelView, ChainPhase, ChainRowView,
    ChainSegmentView, ChainSettingsView, ChainWrite, LoopActionView, LoopNodeView,
    LoopPlanChoiceView, LoopRowView, LoopStateView, LoopStopConfirmView, LoopsFilterView,
    LoopsInput, LoopsModel, LoopsScopeGroupView, LoopsView, LoopsWrite, PlanSelectionView,
    StackAction, StackActionView, StackAddSlotView, StackCountsView, StackFilterState, StackGroup,
    StackGroupView, StackNodeKind, StackNodeState, StackNodeView, StackPanelView, StackRestart,
    StackRowView, StackStatView, StackTreeItemView, StackTreeRowView,
};
pub use mcp_import::{
    McpImportEvent, McpImportInput, McpImportRenameView, McpImportRowView, McpImportView,
};
pub use mcp_merge::{McpMergeEvent, McpMergeInput, McpMergeSetView, McpMergeView};
pub use mcp_settings::{
    McpAddByUrlView, McpBadgeView, McpChoiceView, McpConnectForm, McpConnectView, McpEntryForm,
    McpInput, McpManageView, McpOAuthClientEntry, McpOAuthView, McpOpenUrlView, McpOverrideRowView,
    McpPresetView, McpRepositoryView, McpScopeOptionView, McpSecretEntry, McpSecretFieldView,
    McpSecretRowView, McpServerRowView, McpSettingsView, McpToolsView, McpTransportKind,
    McpTransportOverrideView, OAUTH_REDIRECT_URL, name_problem as mcp_name_problem,
};
pub use model_fetch::{ModelDownloadState, ModelDownloadView};
pub use model_picker::{
    EffortSliderView, EffortStopView, ModelGroupView, ModelPickerAgentView, ModelPickerView,
    ModelRowView,
};
pub use needs_you::{
    NEXT_KEY as NEEDS_YOU_NEXT_KEY, NeedsYouAutomationView, NeedsYouOptionView,
    NeedsYouPermissionView, NeedsYouQuestionView, NeedsYouReplyView, NeedsYouRequestView,
    NeedsYouRunView, NeedsYouView,
};
pub use new_thread::{
    ISSUES_MAX as NEW_THREAD_ISSUES_MAX, NewThreadIssueView, NewThreadIssuesView, NewThreadView,
    RECENT_MAX as NEW_THREAD_RECENT_MAX, RecentThreadView, RecentThreadsView, SetupCell,
    SetupCellView, StagedIssueView,
};
pub use notifications::{LogNotifier, Notification, Notifier, NotifyPrefs, NotifyScope};
pub use ot_charts as charts;
pub use ot_client::domain;
pub use ot_client::domain::GoalAction;
pub use ot_client::domain::{ContextKind, ContextSourceKind};
/// The answer to a secret request: it never prints its value.
pub use ot_client::{SecretAnswer, SecretText};
pub use ot_markdown as markdown;
pub use ot_preview as preview;
/// The theme file format, for the theme editor.
pub use ot_themes as themes;
pub use pairing::{Credentials, PairScreen, PairView, WaitingView};
pub use permission_settings::{
    PermissionModeOptionView, PermissionSettingsInput, PermissionSettingsView, RepositoryRuleView,
};
pub use picker::{ChipColorView, Picker, PickerItem, PickerRowView, PickerView};
pub use plan_context::{PlanContextInput, PlanContextRowView, PlanContextView};
pub use plan_layout::{
    PlanTab, RunBannerView, SegmentView, ToolbarInput, plan_toolbar, primary_label, progress_label,
    resume_position, run_banner, run_summary, segment, set_chat_count, tab_views,
};
pub use plan_rail::{RailTask, plan_task_rail, rail_of};
pub use plan_state::{
    PlanGroup, PlanRowActionKind, PlanRowActionView, PlanState, PlanStateKind, plan_state,
    row_action,
};
pub use plans::{
    FilterChipView, PlanFilter, PlanGroupView, PlanRowView, PlansSnapshot, PlansView,
    SortOptionView, group_rows,
};
/// The Markdown tree the views carry (`description_doc`), and `is_safe_link` for opening links.
pub use popover_list::{
    PopoverGroupView, PopoverItem, PopoverList, PopoverListView, PopoverRowView,
};
pub use port_forwards::{ForwardRowView, ForwardsView};
pub use probe::mark_first_frame;
pub use problem::ScreenProblem;
pub use project_context::{
    ContextAttachInput, ContextAttachProjectView, ContextAttachView, ContextBadgeView,
    ContextChatChoiceView, ContextDeleteConfirmView, ContextGroupView, ContextInput,
    ContextRowView, ContextSheetView, ContextSourceChoiceView, ProjectContextView,
};
pub use project_editor::{AvatarState, ProjectEditorView, SwatchView};
pub use project_folders::{
    FolderInput, FolderRefusalView, FolderRemoveConfirmView, FolderResultView, FolderRowView,
    ProjectFoldersView,
};
pub use project_picker::{
    ALL_PROJECTS_ID, NO_PROJECT_FOOTER, NO_PROJECT_LABEL, PINNED_GROUP, ProjectChoice,
    project_choices, project_items,
};
pub use projects::{
    ProjectArchiveConfirmView, ProjectColumnsView, ProjectCompactRowView, ProjectDeleteConfirmView,
    ProjectDetailInput, ProjectDetailView, ProjectGroupView, ProjectKeyHintView,
    ProjectMissingFolderView, ProjectOpenWorkView, ProjectPlanGroupView, ProjectPlanProgressView,
    ProjectPlanRowView, ProjectRepositoryRowView, ProjectRowView, ProjectSettingView,
    ProjectSettingsView, ProjectSetupStepKind, ProjectSetupStepView, ProjectSetupView, ProjectTab,
    ProjectsGroupBy, ProjectsGroupChoiceView, ProjectsInput, ProjectsSort, ProjectsSortChoiceView,
    ProjectsTab, ProjectsTabView, ProjectsView, RepositoryChoiceView,
};
pub use properties::{PropertyPickerView, PropertyRowView};
pub use publish::{PublishIncompleteView, PublishInput, PublishView};
pub use pull_request_detail::{
    OutdatedDraftView, PullRequestActionView, PullRequestCheckView, PullRequestChecksView,
    PullRequestCiJobView, PullRequestCiLogView, PullRequestCiStageView, PullRequestCiView,
    PullRequestCommentView, PullRequestCommitView, PullRequestConversationView,
    PullRequestDetailView, PullRequestDiffMissingView, PullRequestFactView, PullRequestFilesView,
    PullRequestGuideStepView, PullRequestGuideView, PullRequestInput, PullRequestMergeChoiceView,
    PullRequestMergeView, PullRequestNewCommentView, PullRequestOverviewView, PullRequestPage,
    PullRequestPhase, PullRequestReplyView, PullRequestReviewBarView, PullRequestReviewChoiceView,
    PullRequestReviewKind, PullRequestReviewerView, PullRequestStackLayerView,
    PullRequestStackView, PullRequestTab, PullRequestThreadItemView,
};
pub use pull_request_files::{PullRequestFileNoteView, PullRequestMoreFilesView};
pub use pull_requests_page::{
    LinkedThread, PullRequestBadgeView, PullRequestFailureView, PullRequestFailuresView,
    PullRequestMenuOption, PullRequestMenuView, PullRequestNameFormView, PullRequestRowView,
    PullRequestSaveView, PullRequestThreadView, PullRequestsAsk, PullRequestsInput,
    PullRequestsPage, PullRequestsPart, PullRequestsPhase, PullRequestsView, RepositoryName,
};
pub use race_view::{DriverStatView, RaceCandidateView, RaceView, RacesView};
pub use rail::{RailGroupView, RailRowView, RailView};
pub use repositories::{
    CheckoutRowView, RepositoriesGroupBy, RepositoriesGroupChoiceView, RepositoriesInput,
    RepositoriesSort, RepositoriesSortChoiceView, RepositoriesTab, RepositoriesTabView,
    RepositoriesView, RepositoryAddToProjectView, RepositoryColumnsView, RepositoryCompactRowView,
    RepositoryDeleteConfirmView, RepositoryDetailInput, RepositoryDetailLabelsView,
    RepositoryDetailView, RepositoryGroupView, RepositoryKeyHintView, RepositoryMetaItemView,
    RepositoryOpenWorkView, RepositoryProjectChoiceView, RepositoryPropertiesView,
    RepositoryRowView, RepositoryTab, RepositoryTabView,
};
pub use repository_browser::{
    RepositoryBrowserInput, RepositoryBrowserListView, RepositoryBrowserSiteView,
    RepositoryBrowserView,
};
pub use repository_pull::RepositoryPullView;
pub use repository_skills::{
    RepositorySkillDetailView, RepositorySkillsInput, RepositorySkillsView, SkillChoiceBlockView,
    SkillContentKind, SkillContentView, SkillFieldView, SkillFileRowView, SkillGroupKind,
    SkillGroupView, SkillModeChoiceView, SkillReaderView, SkillRowView, SkillSourceLineView,
    SkillSourceView, SkillsCardView, SkillsSummaryView, choice_intent,
};
pub use rewind::{
    RewindEditView, RewindInput, RewindRepoView, RewindResultView, RewindScopeView, RewindStage,
    RewindUndoRowView, RewindView, RewoundRepoView,
};
pub use route_toolbar::{
    BreadcrumbView, CrumbView, PrimaryActionView, RouteToolbarView, ToolbarActionView,
    ToolbarLinkView, ToolbarMenuView, ToolbarStatView, ToolbarStatusDetailsView, ToolbarStatusView,
    ToolbarStepperView, UnderlineTabView, step_tab,
};
pub use run_layout::{CopyFactView, FactView};
pub use run_output::{
    BlockNoticeView, LineSegmentView, OutputBlockView, OutputLine, OutputLineView,
};
pub use run_question::CommandQuestionView;
pub use run_screen::{CloseOutView, LOG_WINDOW, RecoverView, RunView, TaskRowView, TaskSnapshot};
pub use scoped_chats::ScopedChatsView;
pub use search::{SearchGroupView, SearchHitView, SearchView, SourceKind};
pub use session_commands::{
    SessionActionView, SessionCommand, SessionDividerKind, SessionDividerView,
};
pub use session_import::{
    SessionImportCardView, SessionImportInput, SessionImportProgressView, SessionImportRowView,
    SessionImportSourceView, SessionImportView,
};
pub use settings::{
    AccessRequestView, ConnectionTestView, DeviceRowView, EnvironmentView, ExtraPathView,
    KeepAwakeView, LinkStatus, MachineOfferView, MachineRowView, MachinesView, NotificationsView,
    PairingView, PendingLinkView, PermissionRowView, PermissionsView, PhoneAccessView, RelayView,
    SettingsGroup, SettingsGroupEntry, SettingsPage, SettingsPageEntry, SettingsReveal,
    SettingsView, SshCheckView, SshStepView, WakeView, WebhookRelayView,
};
pub use settings_search::{SettingsSearchHit, no_settings_match, search_settings, setting_key};
pub use side_chat::SideChatOfView;
pub use sidebar::{LIVE_PLANS_SHOWN, LIVE_THREADS_SHOWN, LivePlanView, LiveThreadView};
pub use sign_in_import::{
    BrowserAccessView, BrowserImportSiteView, BrowserImportSourceView, BrowserImportView,
};
pub use skill_library::{
    SkillActivityView, SkillAgentBadgeView, SkillAgentCountView, SkillAgentUsageView,
    SkillAttentionView, SkillCallRowView, SkillCallsTabView, SkillCallsView, SkillChartView,
    SkillChip, SkillChipChoiceView, SkillChipView, SkillCompareView, SkillComparedFileView,
    SkillCopyDifferenceView, SkillCountView, SkillDayBarView, SkillDaySegmentView, SkillFileView,
    SkillFlagView, SkillLegendView, SkillLibraryGroupBy, SkillLibraryGroupChoiceView,
    SkillLibraryGroupView, SkillLibraryInput, SkillLibraryInspectorView, SkillLibraryRowView,
    SkillLibrarySort, SkillLibrarySortChoiceView, SkillLibraryTab, SkillLibraryTabView,
    SkillLibraryView, SkillLocationView, SkillOutcomeRowView, SkillPageInspectorView,
    SkillPageMetaView, SkillPageTab, SkillPageTabView, SkillPageView, SkillRange,
    SkillRangeChoiceView, SkillRepositoriesView, SkillRepositoryRowView, SkillTileView,
};
pub use skills_settings::{
    HiddenSkillRowView, SkillChoiceView, SkillOverrideRowView, SkillsInput, SkillsRepositoryView,
    SkillsView, skill_name_problem,
};
pub use slash_commands::SlashCommandView;
pub use snap_shot::{SnapShotEngine, SnapShotInput, SnapShotPrefs, SnapShotSink, SnapShotsView};
pub use snooze::{
    SnoozeDialogView, SnoozeInput, SnoozePickerView, SnoozePreset, SnoozePresetView, SnoozedBarView,
};
pub use source::{
    SOURCE_DAEMON, SOURCE_REMOTE, SourceError, TokenStore, can_use_this_mac, default_source,
    saved_source, set_saved_source, source_from_env, source_from_env_with,
};
pub use source_control::{
    ForgeChoiceView, ForgeCredentialView, ForgeKindView, ForgeRowView, HostMappingView,
    HostMappingsView, SourceControlCredential, SourceControlInput, SourceControlRowInfo,
    SourceControlSourceKind, SourceControlTextView, SourceControlToggleView, SourceControlView,
    VcsRowView,
};
pub use stepper::{StepDirection, StepperView};
pub use storage::{
    RetentionConfirmView, RetentionKind, RetentionRowView, StorageRowView, StorageView,
};
pub use target_picker::{CutPartView, CutTextView};
pub use task::{TaskDetailView, TaskRefView};
pub use task_changes::{TaskChangesInput, TaskChangesView, TaskCommitView, TaskReviewBarView};
pub use task_panel::{
    PanelNoticeView, TaskMessageView, TaskPanelView, TaskScreenshotView, TaskTab,
};
pub use terminal::{
    ChordAction, ChordKey, TerminalBytes, TerminalChord, TerminalCloseConfirmView,
    TerminalPanelView, TerminalSearchHit, TerminalSearchView, TerminalTabView, TerminalView,
};
pub use terminal_appearance::{
    TERMINAL_FONT_SIZE_MAX, TERMINAL_FONT_SIZE_MIN, TERMINAL_THEME_FOLLOW_APP,
    TerminalAppearanceView, TerminalFont, TerminalThemeSwatchView,
};
pub use terminal_settings::{
    TerminalAppearancePageView, TerminalPagesRowView, TerminalSettingsInput, TerminalSettingsView,
    TerminalShellRowView,
};
pub use text_scale::{TEXT_SCALE_STEPS, TextScale};
pub use textgen_settings::{
    TextGenChoiceView, TextGenInput, TextGenRowView, TextGenSettingsView, TextGenTestView,
};
pub use theme_catalogue::{CatalogueTheme, ThemeCatalogue, ThemeImageLook, ThemeSide};
pub use theme_image::{MAX_THEME_IMAGE_BYTES, ThemeImage};
pub use thread_chrome::{
    AllowedRuleView, BranchRowView, CHANGED_FILES_SHOWN, ChangedFileRowView, PlanLink,
    SecretFileRowView, ThreadPropertiesView, ThreadStatus, ThreadStatusView,
};
pub use thread_details::{
    ThreadDetail, ThreadDetailOptionView, ThreadDetails, ThreadDetailsMenuView,
};
pub use thread_repositories::{
    ThreadRepositoriesInput, ThreadRepositoriesView, ThreadRepositoryChipView,
    ThreadRepositoryChoiceView, ThreadRepositoryPickerView,
};
pub use toasts::{
    Platform, RetryTarget, SaveFuture, Toast, ToastAction, ToastActionView, ToastLink, ToastTone,
    ToastView,
};
pub use tooltip::{Tip, TipClock};
pub use updates::{TrackView, UpdateCardView, UpdateRowView, UpdatesPrefs, UpdatesView};
pub use usage::{
    UsageBreakdown, UsageBreakdownChoiceView, UsageBreakdownRowView, UsageChartTooltipView,
    UsageCostLegendView, UsageCostTooltipView, UsageHoverStep, UsageMachineChoiceView,
    UsageMachinesView, UsageMetric, UsageMetricChoiceView, UsageProviderRowView,
    UsageRangeChoiceView, UsageScreenView, UsageTileView, UsageTooltipRowView,
    UsageUnpricedModelView,
};
pub use usage_limit::{UsageLimitAction, UsageLimitView};
pub use welcome::{
    CliTools, CliToolsOutcome, WelcomeInput, WelcomeStep, WelcomeStepView, WelcomeToolsView,
    WelcomeView,
};
pub use worktree_settings::{
    WorktreeAdvancedView, WorktreeChoiceOptionView, WorktreeChoiceView, WorktreeCleanNowView,
    WorktreeCleanupLogRowView, WorktreeCleanupLogView, WorktreeCommandRowView,
    WorktreeCommandsView, WorktreeField, WorktreeFieldInfo, WorktreeGroup, WorktreeInactiveView,
    WorktreeInput, WorktreePreviewRowView, WorktreePreviewView, WorktreeScopeGroupView,
    WorktreeScopeOptionView, WorktreeSettingsView, WorktreeSourceKind, WorktreeTextView,
    WorktreeToggleView,
};
