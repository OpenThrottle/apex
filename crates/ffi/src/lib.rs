//! UniFFI bindings over `app-core` and `client`, consumed by the Swift apps.
//!
//! The generated Swift lives in `native/generated/` and is drift-gated by `cargo xtask codegen
//! --check`. Swift gets the same app the Dioxus views render: an [`AppHandle`] runs the app-core
//! driver on a Rust runtime, pushes each [`AppView`] to a Swift [`AppViewListener`], and takes the
//! user's [`Intent`]s. The view types are app-core's own, exposed as remote records and enums, so
//! there are no Swift-side copies to keep in step (see `ot_app_core` for how a UI consumes them).

// UniFFI's scaffolding macros expand to `unsafe` FFI glue.
#![allow(unsafe_code)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use ot_app_core::Control;
use ot_app_core::HostStopConfirmView;
use ot_app_core::OpenLinksIn;
use ot_app_core::agent_preview::{
    AgentPreviewView, AgentTabChoice, AgentTabsInput, AgentTabsSlot, AgentTabsView, PreviewCorner,
};
use ot_app_core::agent_switch_settings::{AgentSwitchInput, AgentSwitchRowView, AgentSwitchesView};
use ot_app_core::browser_pane::{
    BotCheckView, BrowserAnnotationNoteView, BrowserAnnotatorView, BrowserDeviceView,
    BrowserFindView, BrowserFrame, BrowserNativeAction, BrowserNativeRequest, BrowserPaneInput,
    BrowserPaneView, BrowserPickerView, BrowserRecorderView, BrowserTabView, BrowserViewPoint,
    BrowserViewRect, BrowserViewportChoice, BrowserViewportOption, BrowserViewportView,
};
use ot_app_core::charts::{
    BarSegment, ChartPoint, HoverPoint, PathCommand, ProportionBar, SeriesPath, Tick,
    TimeSeriesChart, TooltipSide, XLabel,
};
use ot_app_core::context_media::ContextPreviewView;
use ot_app_core::conversation::WakeOnPrView;
use ot_app_core::dev_servers::DevServerRowView;
use ot_app_core::devices_pane::{
    DeviceAgentView, DeviceButtonView, DeviceChoiceView, DeviceConfirmView, DeviceControlGroupView,
    DeviceControlView, DeviceDrawerInput, DeviceDrawerView, DeviceElementView, DeviceFloatInput,
    DeviceGroupView, DeviceInspectView, DeviceLocationView, DeviceNoticeView, DeviceOptionView,
    DeviceOutlineView, DevicePermissionView, DevicePermissionsView, DevicePickerView,
    DevicePushView, DeviceScreenView, DeviceStageView, DeviceTabView, DeviceTiltView, DeviceTool,
    DeviceToolView, DevicesArea, DevicesPaneInput, DevicesPaneView, FloatingDeviceView,
    HostDeviceAccess, HostDeviceModifiers, HostDeviceSetting, HostDeviceTouch,
};
use ot_app_core::devices_settings::{
    DeviceHelperVersionView, DeviceKindRowView, DeviceMachineVersionsView, DeviceSourceCheckView,
    DeviceSourceRowView, DeviceSourceTestView, DeviceSourcesInput, DeviceSourcesView,
    DeviceToolVersionView, DeviceVersionsInput, DeviceVersionsView, DevicesSettingsInput,
    DevicesSettingsView, DevicesSetupView,
};
use ot_app_core::domain::{
    ChatAccess, ChatSort, Destination, DevicePreset, FeedbackKind, FindPieceKind, HideReason,
    IfInterrupted, IntervalUnit, IssuePriorityRank, IssueSort, IssueStateFilter, MisfirePolicy,
    PermissionChoice, PlanSort, PullRequestChecksState, PullRequestSort, PullRequestSortOrder,
    PullRequestStateFilter, UsageConsentKind, UsageRange, WebhookOperator, WebhookPreset,
    WebhookSource, Weekday, WhenBusy,
};
use ot_app_core::driver::{self, Controller, Demo, Options, Source, ViewSink};
use ot_app_core::feedback::{FeedbackInput, FeedbackSheetView};
use ot_app_core::host_stats::{MachineStatDiskView, MachineStatRowView, MachineStatsView};
use ot_app_core::markdown::CodeClass;
use ot_app_core::markdown::{
    Block, ColumnAlignment, Document, Inline, ListItem, TableCell, TableRow,
};
use ot_app_core::missing_thread::MissingThreadView;
use ot_app_core::pairing::{self, PairScreen};
use ot_app_core::plan_context::PlanContextActionView;
use ot_app_core::secrets_settings::{
    CredentialCheckView, CredentialFieldView, SecretsInput, SecretsModeView, SecretsSettingsView,
    SecretsStatusRowView, SecretsTextView, SecretsTokenView, SecretsUseView,
};
use ot_app_core::setting_inspector::{
    SettingInspectorConfirmView, SettingInspectorInput, SettingInspectorView, SettingLayerView,
    SettingMachinesView, SettingOverrideView,
};
use ot_app_core::settings_environments::{SettingsEnvironmentOptionView, SettingsEnvironmentsView};
use ot_app_core::snap_shot::{
    Capture, SnapShotInput, SnapShotPermission, SnapShotPermissionAction, SnapShotPermissionStatus,
    SnapShotStatusView, SnapShotSupport, SnapShotTestView, SnapShotsView,
};
use ot_app_core::subscription_limits::{
    LimitWindowView, LimitsAccountView, LimitsGroupView, LimitsNoteView, LimitsQuestionView,
    SubscriptionLimitsInput, SubscriptionLimitsView,
};
use ot_app_core::thread_settings::{ThreadOptionView, ThreadSettingsInput, ThreadSettingsView};
use ot_app_core::usage_consent::{
    UsageConsentCardView, UsageConsentInput, UsageConsentRowView, UsageConsentSettingsView,
};
use ot_app_core::usage_prices::{
    UsageModelRef, UsagePriceEditorView, UsagePriceGroupView, UsagePriceRowView, UsagePricesInput,
    UsagePricesView, UsageRate, UsageRateFieldView,
};
use ot_app_core::usage_sources::{
    UsageSourceRowView, UsageSourceSheetView, UsageSourceTestView, UsageSourcesInput,
    UsageSourcesView,
};
use ot_app_core::{
    AccessChoiceView, AccessRequestView, AccessShieldView, ActionFormView, ActionRunNoteView,
    ActionRunRowView, ActionRunState, ActionSettingsRowView, ActionSuggestionRowView,
    ActionSuggestionsView, ActionsInput, ActionsLabelsView, ActionsSettingsView, ActivityCountView,
    ActivityDetailView, ActivityFailureView, ActivityFilter, ActivityFilterView, ActivityGroupView,
    ActivityKind, ActivityLiveView, ActivityState, ActivityStepView, ActivityView,
    ActivityVisibility, AddAction, AddActionView, AddFolderView, AddRepositoryInput,
    AddRepositoryView, AddToChatView, AgentChoiceView, AgentClientRowView, AgentClientsInput,
    AgentClientsSettingsView, AgentInstallView, AgentModelRowView, AgentModelsChoiceView,
    AgentModelsInput, AgentModelsSettingsView, AgentPathNoteView, AgentRowView, AgentSetupView,
    AgentTestView, AllowedCommandNoteView, AlreadyClonedView, AlwaysInRepositoryView,
    AnnouncementLevel, AnswerRowView, AppAskView, AppDecidedView, AppSurfaceView, AppView,
    ArchivedBarView, AttachmentImage, AttachmentKind, AttachmentPreviewView, AttachmentState,
    AutomationAccessChoiceView, AutomationActionChoiceView, AutomationActionKind,
    AutomationAdditionalRepositoryView, AutomationAuthorsChoiceView, AutomationAuthorsKind,
    AutomationCheckOutView, AutomationChoiceView, AutomationCommandInput, AutomationCommandView,
    AutomationDeleteConfirmView, AutomationDeliveriesTabView, AutomationDeliveryDetailView,
    AutomationDeliveryHeaderView, AutomationDeliveryRowView, AutomationDestinationChoiceView,
    AutomationDetailInput, AutomationDetailTab, AutomationDetailView,
    AutomationDetailWorktreeRowView, AutomationEditorView, AutomationExample,
    AutomationExampleView, AutomationGrantedView, AutomationGroupView, AutomationHistoryCellView,
    AutomationInspectorSectionView, AutomationInterruptedChoiceView, AutomationItemInput,
    AutomationItemPickerView, AutomationItemRowView, AutomationItemsInput, AutomationItemsView,
    AutomationLimitInput, AutomationLimitView, AutomationMentionedFileView, AutomationNameList,
    AutomationNamesView, AutomationNoteView, AutomationOverlapChoiceView, AutomationOverlapKind,
    AutomationPromptView, AutomationRowView, AutomationRunLinkView, AutomationRunRowView,
    AutomationRunsAboutView, AutomationRunsEmptyView, AutomationRunsFilter, AutomationRunsInput,
    AutomationRunsSubject, AutomationRunsTagView, AutomationRunsView, AutomationRunsWarningView,
    AutomationSavedKeyView, AutomationSavedStateConfirmView, AutomationSavedStateView,
    AutomationScopeView, AutomationTimeoutUnit, AutomationTimeoutUnitChoiceView,
    AutomationTriggerKind, AutomationTriggerKindChoiceView, AutomationWhenBusyChoiceView,
    AutomationWorkspaceChoiceView, AutomationWorktreeConfirmView, AutomationWorktreeGroupView,
    AutomationWorktreeInput, AutomationWorktreeRowView, AutomationWorktreesTabView,
    AutomationWorktreesView, AutomationsEmptyKind, AutomationsEmptyView,
    AutomationsFilterChoiceView, AutomationsFilterKind, AutomationsFilterView, AutomationsGroup,
    AutomationsGroupBy, AutomationsGroupChoiceView, AutomationsInput, AutomationsSort,
    AutomationsSortChoiceView, AutomationsTab, AutomationsView, AvatarImage, AvatarRef,
    AvatarState, BannerAction, BreadcrumbView, BrowserAccessView, BrowserChoiceRowView,
    BrowserChoiceView, BrowserConfirmView, BrowserCustomSearchView, BrowserImportSiteView,
    BrowserImportSourceView, BrowserImportView, BrowserInput, BrowserPageRow, BrowserPagesView,
    BrowserProfileChoiceView, BrowserProfilePickerView, BrowserProfileRowView, BrowserProfilesView,
    BrowserSettingsView, BrowserSitesView, BrowserToggleView, BulkAction, CardDiffLine,
    ChainCardState, ChainCardView, ChainInput, ChainPanelView, ChainPhase, ChainRowView,
    ChainSegmentView, ChainSettingsView, ChatBulkConfirmView, ChatBulkView, ChatDropTarget,
    ChatGrouping, ChatGroupingOptionView, ChatInlineAction, ChatInlineActionView, ChatListView,
    ChatPhase, ChatRowState, ChatRowView, ChatSectionKind, ChatSectionView, ChatSortOptionView,
    ChatTab, ChatView, CheckoutRowView, ChildAgentRowView, ChoiceView, CloneProgressView,
    CloneView, CloseOutView, CommanderGroupView, CommanderHintView, CommanderOpenTabView,
    CommanderRowKind, CommanderRowView, CommanderView, ComposerAttachmentView, ComposerView,
    ConnectionAction, ConnectionBanner, ConnectionStatus, ConnectionTestView, ConnectionView,
    ContextChipKind, ContextChipView, ContextView, CostView, Credentials, CrumbView,
    DaemonLifecycle, DeviceRowView, DevicesToggleView, DictationModelStatus, DictationModelView,
    DictationPhase, DictationSettingsView, DictationView, DrawerView, DriverChoiceView,
    EffortSliderView, EffortStopView, EnvironmentChoiceView, EnvironmentRow,
    EnvironmentSwitcherView, EnvironmentView, ExtraPathView, FileInput, FileMentionKind,
    FileMentionView, FilterChipView, FolderBrowserView, FolderEntryView, ForgeTabView,
    ForwardRowView, ForwardsView, GroupActionsView, GroupBulkAction, GroupTargetKind,
    GroupTargetView, HiddenView, HighlightRange, HostChoiceView, HostPickerView, HostWeightRowView,
    InFlightView, InitialiseView, Intent, IntervalUnitChoiceView, IssuedTokenView, KeepAwakeView,
    LastRunView, LinkPullTone, LinkPullView, LinkStatus, LivePlanView, LiveThreadView,
    LocalChoiceView, LocalModelsInput, LocalModelsSettingsView, LocalModelsTestView,
    LoopActionOptionView, LoopActionView, LoopFileView, LoopListView, LoopNodeView,
    LoopPlanChoiceView, LoopRowView, LoopSettingRowView, LoopSettingView, LoopStateView,
    LoopStopConfirmView, LoopValidationInput, LoopValidationLabelsView, LoopValidationView,
    LoopVerifyView, LoopsFilterView, LoopsInput, LoopsScopeGroupView, LoopsView, MachineOfferView,
    MachineRowView, MachinesView, McpAddByUrlView, MentionKey, MentionSection, MisfireChoiceView,
    ModelChipView, ModelDownloadState, ModelDownloadView, ModelGroupView, ModelPickerAgentView,
    ModelPickerView, ModelRowView, NativeSubagentBarView, NeedsYouAutomationView,
    NeedsYouOptionView, NeedsYouPermissionView, NeedsYouQuestionView, NeedsYouReplyView,
    NeedsYouRequestView, NeedsYouView, NewGroupView, NewProjectView, NewThreadIssueView,
    NewThreadIssuesView, NewThreadView, OpenLinkView, OwnerChoiceView, PageChipInput, PageContext,
    PageRect, PairView, PairingView, PanelNoticeView, PendingLinkView, PermissionCardView,
    PermissionOutcome, PermissionRowView, PermissionsView, PhoneAccessView, PickMode,
    PlanDetailView, PlanFilter, PlanGroup, PlanGroupView, PlanIssueView, PlanProjectEditView,
    PlanRowActionKind, PlanRowActionView, PlanRowView, PlanSelectionView, PlanState, PlanStateKind,
    PlanTab, PlanTaskRowView, PlansView, PowerInput, PowerProfileView, PowerSettingsView,
    PreviewFireView, PrimaryActionView, ProjectArchiveConfirmView, ProjectBadge, ProjectChoice,
    ProjectChoiceView, ProjectColumnsView, ProjectCompactRowView, ProjectConfigInput,
    ProjectConfigSettingView, ProjectConfigView, ProjectDeleteConfirmView, ProjectDetailInput,
    ProjectDetailView, ProjectEditorView, ProjectGroupView, ProjectKeyHintView,
    ProjectMissingFolderView, ProjectOpenWorkView, ProjectPlanGroupView, ProjectPlanProgressView,
    ProjectPlanRowView, ProjectRefView, ProjectRepositoryRowView, ProjectRowView,
    ProjectSettingView, ProjectSettingsView, ProjectSetupStepKind, ProjectSetupStepView,
    ProjectSetupView, ProjectTab, ProjectsGroupBy, ProjectsGroupChoiceView, ProjectsInput,
    ProjectsSort, ProjectsSortChoiceView, ProjectsTab, ProjectsTabView, ProjectsView,
    PromptLengthView, PropertyRowView, PublishIncompleteView, PublishInput, PublishView,
    PullRequestView, QuestionCardView, QuestionOptionView, QuestionOutcome, QuestionReply,
    QuestionView, QueueChipView, QueueHeaderView, QueuedTurnView, RecalledPromptView,
    RecentThreadView, RecentThreadsView, RecoverView, ReferenceKind, ReferenceView, RelayView,
    RemoteRepositoryRowView, RepositoriesGroupBy, RepositoriesGroupChoiceView, RepositoriesInput,
    RepositoriesSort, RepositoriesSortChoiceView, RepositoriesTab, RepositoriesTabView,
    RepositoriesView, RepositoryAddToProjectView, RepositoryBrowserInput,
    RepositoryBrowserListView, RepositoryBrowserSiteView, RepositoryBrowserView,
    RepositoryChoiceView, RepositoryColumnsView, RepositoryCompactRowView,
    RepositoryDeleteConfirmView, RepositoryDetailInput, RepositoryDetailLabelsView,
    RepositoryDetailView, RepositoryGroupView, RepositoryHostsView, RepositoryKeyHintView,
    RepositoryMetaItemView, RepositoryOpenWorkView, RepositoryProjectChoiceView,
    RepositoryPropertiesView, RepositoryPullView, RepositoryRowView, RepositorySkillDetailView,
    RepositorySkillsInput, RepositorySkillsView, RepositoryTab, RepositoryTabView,
    RetentionConfirmView, RetentionKind, RetentionRowView, RouteToolbarView, RowAction,
    RowActionView, RowDetail, RowDetailOptionView, RowDetailsView, RuleScopeView, RunBannerView,
    RunConfigView, RunRowView, RunView, SavedStateInput, ScopedChatsView, ScreenProblem,
    ScreenView, SearchGroupView, SearchHitView, SearchView, SegmentView, SessionActionView,
    SessionCommand, SessionDividerKind, SessionDividerView, SessionView, SettingsGroup,
    SettingsGroupEntry, SettingsPage, SettingsPageEntry, SettingsReveal, SettingsView, SetupCell,
    SetupCellView, SharedActionDialogView, SharedActionRowView, SideChatOfView, SkillActivityView,
    SkillAgentBadgeView, SkillAgentCountView, SkillAgentUsageView, SkillAttentionView,
    SkillCallRowView, SkillCallsTabView, SkillCallsView, SkillChartView, SkillChip,
    SkillChipChoiceView, SkillChipView, SkillChoiceBlockView, SkillCompareView,
    SkillComparedFileView, SkillContentKind, SkillContentView, SkillCopyDifferenceView,
    SkillCountView, SkillDayBarView, SkillDaySegmentView, SkillFieldView, SkillFileRowView,
    SkillFileView, SkillFlagView, SkillGroupKind, SkillGroupView, SkillInsertView, SkillLegendView,
    SkillLibraryGroupBy, SkillLibraryGroupChoiceView, SkillLibraryGroupView, SkillLibraryInput,
    SkillLibraryInspectorView, SkillLibraryRowView, SkillLibrarySort, SkillLibrarySortChoiceView,
    SkillLibraryTab, SkillLibraryTabView, SkillLibraryView, SkillLocationView, SkillModeChoiceView,
    SkillOutcomeRowView, SkillPageInspectorView, SkillPageMetaView, SkillPageTab, SkillPageTabView,
    SkillPageView, SkillRange, SkillRangeChoiceView, SkillReaderView, SkillRepositoriesView,
    SkillRepositoryRowView, SkillRowView, SkillSourceLineView, SkillSourceView, SkillTileView,
    SkillsCardView, SkillsSummaryView, SlashCommandView, SortOptionView, SourceKind, SshCheckView,
    SshStepView, StackAction, StackActionView, StackAddSlotView, StackCountsView, StackFilterState,
    StackGroup, StackGroupView, StackNodeKind, StackNodeState, StackNodeView, StackPanelView,
    StackRowView, StackStatView, StackTreeItemView, StackTreeRowView, StagedIssueView,
    StartProblemView, StashRowView, StatusStripView, SteeredView, StepFileView, StepperView,
    StorageRowView, StorageView, StripState, SwatchView, Tab, TabEntry, TabTarget,
    TargetChoiceView, TargetGroupView, TaskChangesInput, TaskChangesView, TaskCommitView,
    TaskDetailRowView, TaskDetailView, TaskGroupView, TaskMessageView, TaskPanelView, TaskRefView,
    TaskReviewBarView, TaskRowView, TaskScreenshotView, TaskTab, TerminalBytes,
    TerminalCloseConfirmView, TerminalPanelView, TerminalSearchHit, TerminalSearchView,
    TerminalTabView, TerminalView, TextGenChoiceView, TextGenInput, TextGenRowView,
    TextGenSettingsView, TextGenTestView, TextScale, ThreadFindView, ToastActionView, ToastTone,
    ToastView, TokenRow, Tone, ToolCallView, ToolCategory, ToolbarActionView, ToolbarMenuView,
    ToolbarStepperView, TrackView, TurnAttachmentView, TurnChangesLinkView, TurnItemView, TurnView,
    TurnsAwakeView, UnderlineTabView, UndoView, UpdateCardView, UpdateRowView, UpdatesView,
    UsageBreakdown, UsageBreakdownChoiceView, UsageBreakdownRowView, UsageChartTooltipView,
    UsageCostLegendView, UsageCostTooltipView, UsageHoverStep, UsageMachineChoiceView,
    UsageMachinesView, UsageMetric, UsageMetricChoiceView, UsageProviderRowView,
    UsageRangeChoiceView, UsageScreenView, UsageTileView, UsageTooltipRowView,
    UsageUnpricedModelView, UsageView, WaitingView, WakeView, WebhookConditionView,
    WebhookEditorView, WebhookInput, WebhookRelayView, WebhookRevealView, WebhookRotateConfirmView,
    WebhookRotation, WebhookSenderNoticeView, WebhookTestView, WeekdayChipView, WelcomeInput,
    WelcomeStep, WelcomeStepView, WelcomeToolsView, WelcomeView, WidthClass, WindowTabInput,
    WorktreeAdvancedView, WorktreeBranchExampleView, WorktreeChoiceOptionView, WorktreeChoiceView,
    WorktreeCleanNowView, WorktreeCleanupLogRowView, WorktreeCleanupLogView, WorktreeField,
    WorktreeFieldInfo, WorktreeGroup, WorktreeInactiveView, WorktreeInput, WorktreePreviewRowView,
    WorktreePreviewView, WorktreeScopeGroupView, WorktreeScopeOptionView, WorktreeSettingsView,
    WorktreeSourceKind, WorktreeTextView, WorktreeToggleView,
};
use ot_app_core::{
    AgentFeedbackCardView, AgentFeedbackInput, AgentFeedbackModeView, AgentFeedbackPanelView,
    AgentFeedbackThreadCard,
};
use ot_app_core::{
    AllowedRuleView, BranchRowView, ChangedFileRowView, SecretFileRowView, ThreadPropertiesView,
    ThreadStatusView, ToolbarLinkView, ToolbarStatView, ToolbarStatusDetailsView,
    ToolbarStatusView,
};
use ot_app_core::{
    AppearancePageView, AppearancePrefs, AppearancePreviewView, AppearanceScheme, AppearanceView,
    ChordAction, ChordKey, DockView, FontChoice, FontChoiceView, FontDesign, FontRowView,
    PageScrollView, PaletteSwatchView, PreviewLanguage, PreviewLanguageChoiceView,
    SchemeChoiceView, StepDirection, TerminalAppearancePageView, TerminalAppearanceView,
    TerminalFont, TerminalPagesRowView, TerminalSettingsInput, TerminalSettingsView,
    TerminalShellRowView, TerminalThemeSwatchView, ThemeCatalogue, ThemeSideView,
};
use ot_app_core::{
    AssignYourselfView, ChipColorView, DuplicatePromptView, HideReasonChoiceView, IssueAction,
    IssueActionView, IssueAssigneeMode, IssueChoicePickerView, IssueCommentView, IssueControlView,
    IssueCredentialInput, IssueCredentialView, IssueDeleteView, IssueDetailView, IssueEditView,
    IssueFilterButtonView, IssueFilterKind, IssueGroupBy, IssueGroupChoiceView, IssueGroupView,
    IssueKeyHintView, IssueLabelView, IssueMenuView, IssueMilestoneView, IssuePickerKind,
    IssuePickerOptionView, IssuePickerView, IssuePriorityView, IssueRowView, IssueSettingsInput,
    IssueSettingsView, IssueSortChoiceView, IssueStateIcon, IssueTab, IssueTrackerChoiceView,
    IssueTrackerPickerView, IssueTransitionView, IssueTypeView, IssueUserView, IssuesInput,
    IssuesUnavailableView, IssuesView, JiraSettingsView, LinearSettingsView, LinkedWorkView,
    NewIssueSheetView, PermissionModeOptionView, PermissionSettingsInput, PermissionSettingsView,
    UsageLimitAction, UsageLimitView,
};
use ot_app_core::{AttachPlanGroupView, AttachPlanView, AttachVisualInput, AttachVisualView};
use ot_app_core::{
    BesidePaneView, OpenTabKind, OpenTabState, OpenTabView, OpenTabsView, SplitView,
};
use ot_app_core::{
    BlockNoticeView, CopyFactView, DriverStatView, FactView, LineSegmentView, OutputBlockView,
    OutputLineView, RaceCandidateView, RaceView, RacesView, RailGroupView, RailRowView, RailView,
};
use ot_app_core::{
    ChangeGroupView, ChangedFileView, ChangesBaseChoice, ChangesBaseOptionView, ChangesInput,
    ChangesReviewView, ChangesView, CommitRowView, CommitsView, DiffHunkView, DiffLayout,
    DiffLineKindView, DiffLineView, DiffOptions, DiffPalette, EditUndoView, FindHighlightView,
    FindLocationView, FindRangeView, FindSpan, FolderInput, FolderRefusalView,
    FolderRemoveConfirmView, FolderResultView, FolderRowView, GoalView, GroupResultView,
    HunkGuideView, LineCommentView, McpSkippedLineView, McpSkippedServerView, PickedCommitView,
    ProjectFoldersView, PullRequestLinkView, PushConfirmView, ReviewCommentView, ReviewDirView,
    ReviewFileView, ReviewProgressView, ReviewRepositoryView, ReviewSelectedView, ReviewTabView,
    RewindEditView, RewindInput, RewindRepoView, RewindResultView, RewindScopeView, RewindStage,
    RewindUndoRowView, RewindView, RewoundRepoView, SidePane, ThreadPane, ThreadRepositoriesInput,
    ThreadRepositoriesView, ThreadRepositoryChipView, ThreadRepositoryChoiceView,
    ThreadRepositoryPickerView, WorktreeCommandRowView, WorktreeCommandsView, WorktreePickerView,
    WorktreePromptView, WorktreeRepositoryView,
};
use ot_app_core::{
    ChatRangeInput, ChatRangeView, RowQuickActionView, SnoozeDialogView, SnoozeInput,
    SnoozePickerView, SnoozePreset, SnoozePresetView, SnoozedBarView,
};
use ot_app_core::{
    ChatRefView, CopyActionView, EditorEdit, EditorKey, EditorRun, EditorStyle, KeyOutcome,
    LinkChatChoiceView, LinkedIssueChipView,
};
use ot_app_core::{
    CommandQuestionView, CommandRunInput, CommandRunNoticeView, CommandRunThreadView,
    CommandRunView, CommandStepView, NeedsYouRunView,
};
use ot_app_core::{
    ContextAttachInput, ContextAttachProjectView, ContextAttachView, ContextBadgeView,
    ContextChatChoiceView, ContextDeleteConfirmView, ContextGroupView, ContextInput, ContextKind,
    ContextRowView, ContextSheetView, ContextSourceChoiceView, ContextSourceKind,
    ProjectContextView,
};
use ot_app_core::{ContinueOnInput, ContinueOnView, ContinueTargetView, ContinuedBarView};
use ot_app_core::{CutPartView, CutTextView, PickerRowView, PickerView, RepositoryRuleView};
use ot_app_core::{
    DiagnosticsExportView, DiagnosticsFailureRow, DiagnosticsInput, DiagnosticsLevel,
    DiagnosticsLogRow, DiagnosticsProcessRow, DiagnosticsRange, DiagnosticsSpanRow,
    DiagnosticsStopConfirm, DiagnosticsTraceRow, DiagnosticsView, LicenseDetailView,
    LicenseFileView, LicenseRow, LicensesInput, LicensesView,
};
use ot_app_core::{
    DictationEngine as CoreDictationEngine, DictationSink as CoreDictationSink,
    ModelAvailability as CoreModelAvailability, ModelSink as CoreModelSink,
};
use ot_app_core::{
    FileBodyView, FileLineView, FileRowView, FileSpanView, FilesInput, FilesView, OpenFileView,
};
use ot_app_core::{FileIconKind, PromptSegment};
use ot_app_core::{
    ForgeChoiceView, ForgeCredentialView, ForgeKindView, ForgeRowView, HostMappingView,
    HostMappingsView, SourceControlCredential, SourceControlInput, SourceControlRowInfo,
    SourceControlSourceKind, SourceControlTextView, SourceControlToggleView, SourceControlView,
    VcsRowView,
};
use ot_app_core::{
    HiddenSkillRowView, SkillChoiceView, SkillOverrideRowView, SkillsInput, SkillsRepositoryView,
    SkillsView, skill_name_problem as core_skill_name_problem,
};
use ot_app_core::{
    HistoryOnlyBarView, SessionImportCardView, SessionImportInput, SessionImportProgressView,
    SessionImportRowView, SessionImportSourceView, SessionImportView,
};
use ot_app_core::{
    IssueActivityKind, IssueActivityRowView, IssueActivityTab, IssueActivityView, IssueBranchView,
    IssueDockMode, IssueDockModeView, IssueDockView, IssuePlanView, IssuePullRequestView,
    IssueStatusMenuView, IssueStatusRowView, IssueThreadView, IssueWorkView, PropertyPickerView,
};
use ot_app_core::{
    LimitsCardView, PastedKey, PastedKeyView, PastedKeysInput, PastedKeysView, SecretSheetView,
    SecretText,
};
use ot_app_core::{MarkColorView, MarkPointer, MarkTextView, MarkTool, MarkupInput, MarkupView};
use ot_app_core::{
    McpBadgeView, McpChoiceView, McpConnectForm, McpConnectView, McpEntryForm, McpInput,
    McpManageView, McpOAuthClientEntry, McpOAuthView, McpOpenUrlView, McpOverrideRowView,
    McpPresetView, McpRepositoryView, McpScopeOptionView, McpSecretEntry, McpSecretFieldView,
    McpSecretRowView, McpServerRowView, McpSettingsView, McpToolsView, McpTransportKind,
    McpTransportOverrideView, mcp_name_problem as core_mcp_name_problem,
};
use ot_app_core::{McpImportInput, McpImportRenameView, McpImportRowView, McpImportView};
use ot_app_core::{McpMergeInput, McpMergeSetView, McpMergeView};
use ot_app_core::{
    Notification as CoreNotification, NotificationsView, Notifier as CoreNotifier,
    Platform as CorePlatform,
};
use ot_app_core::{
    OutdatedDraftView, PullRequestActionView, PullRequestCheckView, PullRequestChecksView,
    PullRequestCiJobView, PullRequestCiLogView, PullRequestCiStageView, PullRequestCiView,
    PullRequestCommentView, PullRequestCommitView, PullRequestConversationView,
    PullRequestDetailView, PullRequestDiffMissingView, PullRequestFactView,
    PullRequestFileNoteView, PullRequestFilesView, PullRequestGuideStepView, PullRequestGuideView,
    PullRequestInput, PullRequestMergeChoiceView, PullRequestMergeView, PullRequestMoreFilesView,
    PullRequestNewCommentView, PullRequestOverviewView, PullRequestPhase, PullRequestReplyView,
    PullRequestReviewBarView, PullRequestReviewChoiceView, PullRequestReviewKind,
    PullRequestReviewerView, PullRequestStackLayerView, PullRequestStackView, PullRequestTab,
    PullRequestThreadItemView,
};
use ot_app_core::{PlanContextInput, PlanContextRowView, PlanContextView};
use ot_app_core::{
    PopoverGroupView, PopoverItem, PopoverList, PopoverListView, PopoverRowView, step_tab,
};
use ot_app_core::{
    PullRequestBadgeView, PullRequestFailureView, PullRequestFailuresView, PullRequestMenuOption,
    PullRequestMenuView, PullRequestNameFormView, PullRequestRowView, PullRequestSaveView,
    PullRequestThreadView, PullRequestsInput, PullRequestsPhase, PullRequestsView,
};
use ot_app_core::{SecretCardOutcome, SecretCardView};
use ot_app_core::{ThreadDetail, ThreadDetailOptionView, ThreadDetailsMenuView};
use ot_client::MarkColor;
use ot_client::SecretAnswer;
use ot_client::domain::GoalAction;
use ot_client::{
    BrowserColorScheme, BrowserInput as BrowserPageInput, BrowserKeyKind, BrowserMouseButton,
    BrowserMouseKind, BrowserViewport,
};

uniffi::setup_scaffolding!();

// Placeholder edge: Swift reaches the daemon through app-core's driver, not ot-client directly.
use ot_client as _;

/// The core library's version, so a Swift caller can prove the bindings link and run.
#[uniffi::export]
pub fn core_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

// The app-core view types, exposed as they are: no Swift-side copies to keep in step. Each
// declaration repeats the type's fields, so a change in app-core fails to compile here until the
// declaration follows it.

#[uniffi::remote(Enum)]
pub enum Tone {
    Neutral,
    Active,
    Success,
    Warning,
    Danger,
}

// The ot-markdown tree (ADR-23). It is recursive through `Vec` (a quote holds blocks, a span holds
// inlines), which needs no boxing: a Swift array is already indirect, and ot-markdown caps the
// nesting depth, so lowering and rendering it can never recurse without bound. Index-based children
// were the alternative; they would make every renderer resolve indices for no gain.

#[uniffi::remote(Record)]
pub struct Document {
    pub blocks: Vec<Block>,
    pub math_source: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum Block {
    Heading {
        level: u8,
        content: Vec<Inline>,
    },
    Paragraph {
        content: Vec<Inline>,
    },
    List {
        start: Option<u64>,
        tight: bool,
        items: Vec<ListItem>,
    },
    Quote {
        blocks: Vec<Block>,
    },
    Code {
        language: Option<String>,
        text: String,
    },
    Table {
        alignments: Vec<ColumnAlignment>,
        header: TableRow,
        rows: Vec<TableRow>,
    },
    Collapsible {
        summary: Vec<Inline>,
        children: Vec<Block>,
    },
    Math {
        tex: String,
        source: String,
    },
    Rule,
}

#[uniffi::remote(Record)]
pub struct ListItem {
    pub checked: Option<bool>,
    pub blocks: Vec<Block>,
}

#[uniffi::remote(Record)]
pub struct TableRow {
    pub cells: Vec<TableCell>,
}

#[uniffi::remote(Record)]
pub struct TableCell {
    pub content: Vec<Inline>,
}

#[uniffi::remote(Enum)]
pub enum ColumnAlignment {
    None,
    Left,
    Center,
    Right,
}

#[uniffi::remote(Enum)]
pub enum Inline {
    Text {
        text: String,
    },
    Emphasis {
        content: Vec<Inline>,
    },
    Strong {
        content: Vec<Inline>,
    },
    Strikethrough {
        content: Vec<Inline>,
    },
    Code {
        text: String,
    },
    Link {
        url: String,
        title: Option<String>,
        content: Vec<Inline>,
    },
    Reference {
        id: String,
        text: String,
        code: bool,
    },
    Math {
        tex: String,
        source: String,
    },
    SoftBreak,
    HardBreak,
}

// The live Markdown composer's editing model (`ot_app_core::composer_editor`): both UIs style the
// draft with the same runs and give Enter, Tab and Shift-Tab the same rules.

#[uniffi::remote(Record)]
pub struct EditorStyle {
    pub heading: u8,
    pub strong: bool,
    pub emphasis: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub code_block: bool,
    pub link: bool,
    pub quote: bool,
    pub list_marker: bool,
    pub syntax: bool,
    pub chip: bool,
    pub mention: Option<FileIconKind>,
    pub mention_at: bool,
}

#[uniffi::remote(Record)]
pub struct EditorRun {
    pub text: String,
    pub start: u32,
    pub end: u32,
    pub style: EditorStyle,
}

#[uniffi::remote(Enum)]
pub enum EditorKey {
    Enter,
    Tab,
    ShiftTab,
    Backspace,
    Delete,
}

#[uniffi::remote(Record)]
pub struct EditorEdit {
    pub text: String,
    pub selection_start: u32,
    pub selection_end: u32,
}

#[uniffi::remote(Enum)]
pub enum KeyOutcome {
    Send,
    Edit(EditorEdit),
    Ignore,
}

#[uniffi::remote(Record)]
pub struct ChatRefView {
    pub id: String,
    pub title: String,
}

#[uniffi::remote(Record)]
pub struct CopyActionView {
    pub label: String,
    pub text: String,
    pub toast_label: String,
}

/// What pasting `pasted` over the selection does: a chat link becomes a chip titled from `chats`
/// (the composer view's `chat_refs`). `None` pastes as usual.
#[uniffi::export]
pub fn composer_paste(
    text: String,
    selection_start: u32,
    selection_end: u32,
    pasted: String,
    chats: Vec<ChatRefView>,
) -> Option<EditorEdit> {
    ot_app_core::composer_editor::paste(&text, selection_start, selection_end, &pasted, &chats)
}

/// The core's paste actions, less attaching a long paste as a file: the frozen SwiftUI app does
/// not do that.
#[derive(Debug, uniffi::Enum)]
pub enum PasteAction {
    Edit(EditorEdit),
    LinkIssue { url: String },
    Insert,
}

/// What pasting `pasted` over the selection does: an issue URL links the issue when
/// `can_link_issues` (the composer view's `can_link_pasted_issues`; send `LinkPastedIssue` with
/// the URL), a chat link becomes a chip titled from `chats`, anything else is inserted as usual.
#[uniffi::export]
pub fn composer_paste_action(
    text: String,
    selection_start: u32,
    selection_end: u32,
    pasted: String,
    chats: Vec<ChatRefView>,
    can_link_issues: bool,
) -> PasteAction {
    use ot_app_core::PasteAction as Core;
    let action = ot_app_core::composer_editor::paste_action(
        &text,
        selection_start,
        selection_end,
        &pasted,
        &chats,
        // Nothing is chipped or attached from here.
        ot_app_core::composer_editor::PasteAllows {
            link_issues: can_link_issues,
            ..Default::default()
        },
    );
    match action {
        Core::Edit(edit) => PasteAction::Edit(edit),
        Core::LinkIssue { url } => PasteAction::LinkIssue { url },
        // Never offered: nothing can be attached or secured from here.
        Core::Insert | Core::AttachText(_) | Core::PullRequest { .. } | Core::Keys { .. } => {
            PasteAction::Insert
        }
    }
}

/// The composer draft cut into styled runs (UTF-16 ranges), for drawing it while it is typed.
#[uniffi::export]
pub fn composer_highlight(text: String) -> Vec<EditorRun> {
    ot_app_core::composer_editor::highlight(&text)
}

/// What Enter, Tab or Shift-Tab does to the draft with the selection at `selection_start..
/// selection_end` (UTF-16 code units).
#[uniffi::export]
pub fn composer_handle_key(
    text: String,
    selection_start: u32,
    selection_end: u32,
    key: EditorKey,
) -> KeyOutcome {
    ot_app_core::composer_editor::handle_key(&text, selection_start, selection_end, key)
}

/// Parses Markdown into the tree the views carry, for previews and the Swift smoke test. Views get
/// their descriptions already parsed; never parse in a view.
#[uniffi::export]
pub fn markdown_parse(markdown: String) -> Document {
    ot_app_core::markdown::parse(&markdown)
}

/// Whether a Markdown link may be opened (`http`, `https`, `mailto`). The SwiftUI renderer calls
/// this so it agrees with the Dioxus one on what is clickable.
#[uniffi::export]
pub fn markdown_is_safe_link(url: String) -> bool {
    ot_app_core::markdown::is_safe_link(&url)
}

/// What the host is doing about the daemon, in app-core's words, for a log line
/// (`DaemonLifecycle::name`; the diagnostics' "Daemon:" line uses the same).
#[uniffi::export]
pub fn daemon_lifecycle_name(lifecycle: DaemonLifecycle) -> String {
    lifecycle.name().to_owned()
}

/// The connection's status line, as `ConnectionView::label` gives it, for a host that has only
/// the status (the macOS menu bar).
#[uniffi::export]
pub fn connection_status_label(status: ConnectionStatus) -> String {
    status.label().to_owned()
}

/// The approval card of a request a sandboxed surface makes ("Allow {action}?", who asks as the
/// one line on why it waits, and the Allow and Deny keys): the item `TurnItemView::AppAsk` carries
/// no card of its own.
#[uniffi::export]
pub fn app_ask_card(action: String, asker: String) -> PermissionCardView {
    ot_app_core::app_ask_card(&action, &asker)
}

/// The page a sandboxed HTML surface's `WKWebView` loads (plan 01a2344c): `content` (an agent's
/// visual or an MCP App) in a sandboxed frame, themed at `text_scale`, with the relay to the `ot`
/// message handler. The Dioxus app builds the same frame from the same document.
#[uniffi::export]
pub fn sandbox_host_page(content: String, text_scale: f32) -> String {
    ot_app_core::sandbox::host_page(&ot_app_core::sandbox::document(&content, text_scale))
}

/// The height a sandboxed frame reported in `message` (the JSON text the relay hands the `ot`
/// handler), in points; `None` when the message is not a size report.
#[uniffi::export]
pub fn sandbox_reported_height(message: String) -> Option<f64> {
    ot_app_core::sandbox::reported_height(&message)
}

/// One tab to list, in display order: see `ot_app_core::TabEntry`.
#[uniffi::remote(Record)]
pub struct TabEntry {
    pub tab: Tab,
    pub count: Option<u32>,
    pub alert: Option<String>,
}

/// What an open tab is on: see `ot_app_core::OpenTabKind`.
#[uniffi::remote(Enum)]
pub enum OpenTabKind {
    Thread,
    Plan,
    Loop,
    Automation,
    Browser,
    Section { section: Tab },
}

/// An open tab's state dot: see `ot_app_core::OpenTabState`.
#[uniffi::remote(Enum)]
pub enum OpenTabState {
    None,
    Running,
    NeedsYou,
    Finished,
    Failed,
}

/// One open tab of the window: see `ot_app_core::OpenTabView`.
#[uniffi::remote(Record)]
pub struct OpenTabView {
    pub id: String,
    pub kind: OpenTabKind,
    pub title: String,
    pub state: OpenTabState,
    pub active: bool,
    pub pinned: bool,
    pub selected: bool,
}

/// The window's open tabs: see `ot_app_core::OpenTabsView`.
#[uniffi::remote(Record)]
pub struct OpenTabsView {
    pub tabs: Vec<OpenTabView>,
    pub count: u32,
    pub needs_you: bool,
    pub split: Option<SplitView>,
}

/// Two tabs side by side: see `ot_app_core::SplitView`.
#[uniffi::remote(Record)]
pub struct SplitView {
    pub first: String,
    pub second: String,
    pub focused: String,
    pub maximized: bool,
}

/// One live plan under Plans in the sidebar: see `ot_app_core::LivePlanView`.
#[uniffi::remote(Record)]
pub struct LivePlanView {
    pub id: String,
    pub title: String,
    pub tone: Tone,
    pub note: String,
    pub detail: String,
    pub status: String,
    pub done: u32,
    pub total: u32,
    pub progress: f64,
    pub needs_you: bool,
    pub opens_run: bool,
    pub selected: bool,
}

/// One live thread under Threads in the sidebar: see `ot_app_core::LiveThreadView`.
#[uniffi::remote(Record)]
pub struct LiveThreadView {
    pub id: String,
    pub title: String,
    pub tone: Tone,
    pub note: String,
    pub detail: String,
    pub needs_you: bool,
    pub selected: bool,
    pub environment: Option<String>,
    pub offline: Option<String>,
}

/// One choice of the sidebar's environment switcher: see `ot_app_core::EnvironmentChoiceView`.
#[uniffi::remote(Record)]
pub struct EnvironmentChoiceView {
    pub id: String,
    pub name: String,
    pub status: String,
    pub online: bool,
    pub favorite: bool,
    pub selected: bool,
    pub threads: u32,
}

/// The sidebar's environment switcher: see `ot_app_core::EnvironmentSwitcherView`.
#[uniffi::remote(Record)]
pub struct EnvironmentSwitcherView {
    pub all_selected: bool,
    pub choices: Vec<EnvironmentChoiceView>,
}

#[uniffi::remote(Enum)]
pub enum Tab {
    Plans,
    Loops,
    Chats,
    Automations,
    Projects,
    Repositories,
    Skills,
    Issues,
    PullRequests,
    Search,
    Usage,
    Settings,
}

/// How much a chat's agent may do without asking (ADR-24).
#[uniffi::remote(Enum)]
pub enum ChatAccess {
    Supervised,
    AutoAcceptEdits,
    Auto,
    FullAccess,
}

/// What the user picks on a permission prompt.
#[uniffi::remote(Enum)]
pub enum PermissionChoice {
    Allow,
    AlwaysAllow,
    Deny,
    AllowOnAutomation,
    AlwaysAllowInRepository,
}

#[uniffi::remote(Enum)]
pub enum PlanFilter {
    Active,
    All,
    InProgress,
    Pending,
    Blocked,
    Completed,
    Closed,
}

#[uniffi::remote(Enum)]
pub enum SourceKind {
    Plan,
    Task,
    Note,
    Chat,
    Context,
}

#[uniffi::remote(Enum)]
pub enum ConnectionStatus {
    Connecting,
    Starting,
    Online,
    Offline,
}

#[uniffi::remote(Enum)]
pub enum ConnectionAction {
    TryAgain,
    OpenLoginItems,
    CopyDiagnostics,
}

#[uniffi::remote(Enum)]
pub enum DaemonLifecycle {
    Registering,
    Updating,
    Starting,
    NeedsApproval,
    Failed { reason: String },
    Running,
}

#[uniffi::remote(Enum)]
pub enum FolderInput {
    AddFolder,
    FolderChosen { path: String },
    ImportWorkspace,
    WorkspaceChosen { path: String },
    PanelCancelled,
    RemoveFolder { folder_id: String },
    ConfirmRemoveFolder,
    CancelRemoveFolder,
    Rescan,
    DismissResult,
}

#[uniffi::remote(Record)]
pub struct FolderRowView {
    pub id: String,
    pub path: String,
    pub kind_label: String,
    pub is_root: bool,
    pub repository_count: Option<u32>,
    pub repositories_label: Option<String>,
    pub missing: bool,
    pub missing_label: Option<String>,
    pub can_remove: bool,
    pub remove_disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct FolderRefusalView {
    pub path: String,
    pub reason: String,
}

#[uniffi::remote(Record)]
pub struct FolderResultView {
    pub title: String,
    pub summary: String,
    pub refused: Vec<FolderRefusalView>,
    pub warnings: Vec<String>,
}

#[uniffi::remote(Record)]
pub struct FolderRemoveConfirmView {
    pub folder_id: String,
    pub path: String,
    pub repository_count: Option<u32>,
    pub message: String,
    pub confirm_label: String,
}

#[uniffi::remote(Record)]
pub struct ProjectFoldersView {
    pub folders: Vec<FolderRowView>,
    pub folders_label: String,
    pub empty_message: Option<String>,
    pub loading: bool,
    pub uses_panel: bool,
    pub add_panel_request: u64,
    pub import_panel_request: u64,
    pub can_add: bool,
    pub add_disabled_reason: Option<String>,
    pub can_import: bool,
    pub can_rescan: bool,
    pub rescan_disabled_reason: Option<String>,
    pub working: Option<String>,
    pub remove_confirm: Option<FolderRemoveConfirmView>,
    pub result: Option<FolderResultView>,
    pub error: Option<String>,
    pub stale: bool,
}

#[uniffi::remote(Enum)]
pub enum ChangesInput {
    Refresh,
    OpenFind,
    SetFindQuery {
        text: String,
    },
    FindNext,
    FindPrevious,
    CloseFind,
    SetBase {
        base: ChangesBaseChoice,
    },
    ToggleGroup {
        key: String,
    },
    ToggleFile {
        key: String,
        path: String,
    },
    SetOpen {
        open: bool,
    },
    SetPane {
        pane: ThreadPane,
    },
    Reveal {
        key: String,
        path: String,
    },
    RevealPath {
        path: String,
        turn_id: Option<String>,
    },
    SelectFile {
        key: String,
        path: String,
    },
    StepFile {
        direction: StepDirection,
    },
    PickCommit {
        sha: String,
    },
    CloseCommit,
    StepCommit {
        direction: StepDirection,
    },
    SetCommitMessage {
        key: String,
        text: String,
    },
    Commit {
        key: String,
    },
    Push {
        key: String,
    },
    OpenPullRequest {
        key: String,
    },
    SetDraft {
        draft: bool,
    },
    ShipAll,
    ConfirmPush,
    CancelPush,
    DismissResult {
        key: String,
    },
    ToggleLookedAt {
        key: String,
        path: String,
    },
    ToggleSelectedLookedAt,
    PickCommentLine {
        hunk: u32,
        line: u32,
    },
    SetCommentText {
        text: String,
    },
    SubmitComment,
    SubmitFileComment,
    QuoteFileSelection,
    Files {
        input: FilesInput,
    },
    OpenFile {
        key: String,
        path: String,
    },
    OpenFileDiff,
}

#[uniffi::remote(Enum)]
pub enum FilesInput {
    ToggleDir { checkout: String, path: String },
    OpenFile { checkout: String, path: String },
    OpenPath { path: String },
    SetFilter { text: String },
    SetShowIgnored { show: bool },
    Refresh,
    CloseFile,
    StartEdit,
    StopEdit,
    SetText { text: String },
    Save,
    Reload,
    Overwrite,
    CopyMine,
    ConfirmDiscard,
    KeepEditing,
    Preview,
    SelectLine { line: u32, extend: bool },
    ClearSelection,
    SetNote { text: String },
    SaveCopy,
    DownloadPath { path: String },
}

#[uniffi::remote(Enum)]
pub enum CodeClass {
    Plain,
    Comment,
    Text,
    Number,
    Keyword,
}

#[uniffi::remote(Record)]
pub struct FileSpanView {
    pub text: String,
    pub class: CodeClass,
}

#[uniffi::remote(Record)]
pub struct FileLineView {
    pub number: u32,
    pub spans: Vec<FileSpanView>,
}

#[uniffi::remote(Record)]
pub struct FileRowView {
    pub checkout: String,
    pub path: String,
    pub name: String,
    pub depth: u32,
    pub is_dir: bool,
    pub heading: bool,
    pub expanded: bool,
    pub loading: bool,
    pub ignored: bool,
    pub selected: bool,
}

#[uniffi::remote(Enum)]
pub enum FileBodyView {
    Loading,
    Failed(String),
    Text { lines: Vec<FileLineView>, more: u32 },
    Editor { text: String, lines: u32 },
    Image { size_label: String },
    NoPreview { size_label: String, note: String },
}

#[uniffi::remote(Record)]
pub struct OpenFileView {
    pub checkout: String,
    pub path: String,
    pub name: String,
    pub repository_name: String,
    pub body: FileBodyView,
    pub editing: bool,
    pub dirty: bool,
    pub saving: bool,
    pub can_edit: bool,
    pub save_disabled_reason: Option<String>,
    pub conflict: bool,
    pub error: Option<String>,
    pub changed: bool,
    pub focus_line: Option<u32>,
    pub selection_start: Option<u32>,
    pub selection_end: Option<u32>,
    pub note: String,
}

#[uniffi::remote(Record)]
pub struct FilesView {
    pub rows: Vec<FileRowView>,
    pub filter: String,
    pub show_ignored: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub empty_message: Option<String>,
    pub file: Option<OpenFileView>,
    pub discard_prompt: bool,
    pub stale: bool,
}

#[uniffi::remote(Enum)]
pub enum ThreadPane {
    Chat,
    Changes,
    Browser,
    Files,
    Devices,
    Split { side: SidePane },
}

#[uniffi::remote(Enum)]
pub enum SidePane {
    Changes,
    Browser,
    Files,
    Devices,
}

#[uniffi::remote(Enum)]
pub enum ChangesBaseChoice {
    MergeBase,
    Head,
    Turn { turn_id: String },
    Commits,
}

#[uniffi::remote(Record)]
pub struct ChangesBaseOptionView {
    pub base: ChangesBaseChoice,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct PushConfirmView {
    pub title: String,
    pub lines: Vec<String>,
    pub note: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

#[uniffi::remote(Record)]
pub struct ChangesView {
    pub visible: bool,
    pub loading: bool,
    pub stale: bool,
    pub error: Option<String>,
    pub base: ChangesBaseChoice,
    pub base_options: Vec<ChangesBaseOptionView>,
    pub groups: Vec<ChangeGroupView>,
    pub summary: String,
    pub files_changed: u32,
    pub additions: u32,
    pub deletions: u32,
    pub empty_message: Option<String>,
    pub draft: bool,
    pub can_ship_all: bool,
    pub ship_all_disabled_reason: Option<String>,
    pub shipping: bool,
    pub ship_all_label: String,
    pub push_confirmation: Option<PushConfirmView>,
    pub open: bool,
    pub pane: ThreadPane,
    pub can_split: bool,
    pub review: Option<ChangesReviewView>,
    pub progress: ReviewProgressView,
    pub read_only: bool,
    pub files: FilesView,
}

#[uniffi::remote(Record)]
pub struct ReviewProgressView {
    pub looked: u32,
    pub total: u32,
    pub label: String,
    pub count_label: String,
    pub percent: u32,
}

#[uniffi::remote(Record)]
pub struct ReviewCommentView {
    pub target: Option<String>,
    pub line_text: Option<String>,
    pub text: String,
    pub placeholder: String,
    pub submit_label: String,
    pub can_submit: bool,
    pub submit_disabled_reason: Option<String>,
    pub editing: bool,
}

#[uniffi::remote(Record)]
pub struct ChangesReviewView {
    pub tabs: Vec<ReviewTabView>,
    pub turn_picks: Vec<ChangesBaseOptionView>,
    pub repositories: Vec<ReviewRepositoryView>,
    pub selected: Option<ReviewSelectedView>,
    pub progress: ReviewProgressView,
    pub commits: Option<CommitsView>,
    pub options: DiffOptions,
    pub find: Option<BrowserFindView>,
}

#[uniffi::remote(Record)]
pub struct FindSpan {
    pub start: u32,
    pub end: u32,
    pub current: bool,
}

#[uniffi::remote(Record)]
pub struct DiffOptions {
    pub layout: DiffLayout,
    pub palette: DiffPalette,
    pub hide_whitespace: bool,
    pub collapsed: bool,
}

#[uniffi::remote(Enum)]
pub enum DiffLayout {
    Unified,
    Split,
}

#[uniffi::remote(Enum)]
pub enum DiffPalette {
    Standard,
    Colourblind,
}

#[uniffi::remote(Record)]
pub struct CommitRowView {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
    pub committed_at_ms: i64,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct PickedCommitView {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
    pub committed_at_ms: i64,
    pub position_label: String,
    pub can_previous: bool,
    pub can_next: bool,
    pub loading: bool,
}

#[uniffi::remote(Record)]
pub struct CommitsView {
    pub heading: String,
    pub repository_name: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub rows: Vec<CommitRowView>,
    pub empty_message: Option<String>,
    pub picked: Option<PickedCommitView>,
}

#[uniffi::remote(Record)]
pub struct ReviewTabView {
    pub label: String,
    pub base: ChangesBaseChoice,
    pub count: Option<u32>,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct ReviewRepositoryView {
    pub key: String,
    pub name: String,
    pub branch_label: String,
    pub files_label: String,
    pub additions: u32,
    pub deletions: u32,
    pub show_heading: bool,
    pub dirs: Vec<ReviewDirView>,
}

#[uniffi::remote(Record)]
pub struct ReviewDirView {
    pub label: String,
    pub files: Vec<ReviewFileView>,
}

#[uniffi::remote(Record)]
pub struct ReviewFileView {
    pub key: String,
    pub path: String,
    pub name: String,
    pub kind_label: String,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    pub selected: bool,
    pub looked_at: bool,
    pub check_label: String,
    pub can_mark: bool,
}

#[uniffi::remote(Record)]
pub struct ReviewSelectedView {
    pub key: String,
    pub path: String,
    pub original_path: Option<String>,
    pub repository_name: String,
    pub kind_label: String,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    pub submodule: bool,
    pub hunks: Vec<DiffHunkView>,
    pub position_label: String,
    pub can_previous: bool,
    pub can_next: bool,
    pub looked_at: bool,
    pub mark_label: String,
    pub mark_shortcut: String,
    pub can_mark: bool,
    pub comment: ReviewCommentView,
    pub path_find: Vec<FindSpan>,
    pub find_opened: bool,
}

#[uniffi::remote(Record)]
pub struct ChangeGroupView {
    pub key: String,
    pub repository_id: String,
    pub checkout_id: Option<String>,
    pub name: String,
    pub path: String,
    pub is_submodule: bool,
    pub branch: Option<String>,
    pub branch_label: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub sync_label: Option<String>,
    pub expanded: bool,
    pub files: Vec<ChangedFileView>,
    pub additions: u32,
    pub deletions: u32,
    pub files_label: String,
    pub truncated: bool,
    pub truncated_label: Option<String>,
    pub note: Option<String>,
    pub error: Option<String>,
    pub commit_message: String,
    pub commit_placeholder: String,
    pub commit_label: String,
    pub can_commit: bool,
    pub commit_disabled_reason: Option<String>,
    pub can_push: bool,
    pub push_disabled_reason: Option<String>,
    pub can_open_pull_request: bool,
    pub pull_request_disabled_reason: Option<String>,
    pub busy: Option<String>,
    pub pull_request: Option<PullRequestLinkView>,
    pub result: Option<GroupResultView>,
}

#[uniffi::remote(Record)]
pub struct ChangedFileView {
    pub path: String,
    pub original_path: Option<String>,
    pub kind_label: String,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    pub submodule: bool,
    pub expanded: bool,
    pub has_hunks: bool,
    pub hunks: Vec<DiffHunkView>,
    pub looked_at: bool,
    pub can_mark: bool,
}

#[uniffi::remote(Record)]
pub struct DiffHunkView {
    pub header: String,
    pub lines: Vec<DiffLineView>,
    pub guide: Option<HunkGuideView>,
}

#[uniffi::remote(Record)]
pub struct HunkGuideView {
    pub step_label: String,
    pub why: String,
    pub look_closely: Option<String>,
    pub current: bool,
}

#[uniffi::remote(Record)]
pub struct PullRequestGuideStepView {
    pub label: String,
    pub why: String,
    pub look_closely: Option<String>,
    pub current: bool,
}

#[uniffi::remote(Record)]
pub struct PullRequestGuideView {
    pub summary: Option<String>,
    pub status: String,
    pub stale: bool,
    pub writing: bool,
    pub error: Option<String>,
    pub generate_label: String,
    pub can_generate: bool,
    pub generate_disabled: Option<String>,
    pub can_follow: bool,
    pub following: bool,
    pub step_label: String,
    pub can_previous: bool,
    pub can_next: bool,
    pub steps: Vec<PullRequestGuideStepView>,
    pub header_label: String,
}

#[uniffi::remote(Record)]
pub struct DiffLineView {
    pub kind: DiffLineKindView,
    pub text: String,
    pub no_newline_at_eof: bool,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub picked: bool,
    pub comments: Vec<LineCommentView>,
    pub find: Vec<FindSpan>,
}

#[uniffi::remote(Record)]
pub struct LineCommentView {
    pub id: String,
    pub body: String,
    pub can_edit: bool,
    pub editing: bool,
}

#[uniffi::remote(Enum)]
pub enum DiffLineKindView {
    Context,
    Added,
    Removed,
}

#[uniffi::remote(Record)]
pub struct PullRequestLinkView {
    pub url: String,
    pub label: String,
    pub number: Option<i64>,
    pub open: Intent,
}

#[uniffi::remote(Record)]
pub struct GroupResultView {
    pub lines: Vec<String>,
    pub error: Option<String>,
    pub failed_step: Option<String>,
    pub warnings: Vec<String>,
}

#[uniffi::remote(Enum)]
pub enum AttachVisualInput {
    Open { call_id: String },
    Pick { plan_id: String },
    Cancel,
}

#[uniffi::remote(Record)]
pub struct AttachVisualView {
    pub call_id: String,
    pub title: String,
    pub intro: String,
    pub groups: Vec<AttachPlanGroupView>,
    pub loading: bool,
    pub busy: bool,
    pub empty: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AttachPlanGroupView {
    pub label: String,
    pub plans: Vec<AttachPlanView>,
}

#[uniffi::remote(Record)]
pub struct AttachPlanView {
    pub id: String,
    pub title: String,
    pub status: String,
    pub attaching: bool,
}

#[uniffi::remote(Enum)]
pub enum ContinueOnInput {
    Open,
    Pick { machine: String },
    Cancel,
}

#[uniffi::remote(Record)]
pub struct ContinueOnView {
    pub title: String,
    pub intro: String,
    pub targets: Vec<ContinueTargetView>,
    pub loading: bool,
    pub moving: Option<String>,
    pub empty: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ContinueTargetView {
    pub machine: String,
    pub name: String,
    pub detail: String,
    pub enabled: bool,
    pub favorite: bool,
    pub moving: bool,
}

#[uniffi::remote(Record)]
pub struct ContinuedBarView {
    pub message: String,
    pub link_label: String,
    pub url: String,
}

#[uniffi::remote(Enum)]
pub enum RewindInput {
    Start { turn_id: String },
    StartEdit { turn_id: String },
    SetRestoreFiles { value: bool },
    SetDropPushed { value: bool },
    SetPrimaryCheckouts { value: bool },
    Confirm,
    Cancel,
}

#[uniffi::remote(Enum)]
pub enum RewindStage {
    Loading,
    Confirm,
    Working,
    Done,
}

#[uniffi::remote(Record)]
pub struct RewindEditView {
    pub restore_files: bool,
    pub restore_label: String,
}

#[uniffi::remote(Record)]
pub struct EditUndoView {
    pub label: String,
    pub action_label: String,
    pub enabled: bool,
}

#[uniffi::remote(Record)]
pub struct RewindView {
    pub turn_id: String,
    pub stage: RewindStage,
    pub title: String,
    pub intro: String,
    pub scopes_label: String,
    pub scopes: Vec<RewindScopeView>,
    pub undo_heading: String,
    pub undo: Vec<RewindUndoRowView>,
    pub confirm_label: String,
    pub cancel_label: String,
    pub repos: Vec<RewindRepoView>,
    pub blocked: Option<String>,
    pub note: Option<String>,
    pub requires_drop_pushed: bool,
    pub drop_pushed: bool,
    pub drop_pushed_label: String,
    pub requires_primary_checkouts: bool,
    pub primary_checkouts: bool,
    pub primary_checkouts_label: String,
    pub can_confirm: bool,
    pub confirm_disabled_reason: Option<String>,
    pub error: Option<String>,
    pub result: Option<RewindResultView>,
    pub edit: Option<RewindEditView>,
}

#[uniffi::remote(Record)]
pub struct RewindRepoView {
    pub name: String,
    pub path: String,
    pub files_changed: u32,
    pub files_label: String,
    pub commits_dropped: u32,
    pub commits_label: String,
    pub is_primary_checkout: bool,
    pub remote_has_dropped_commits: bool,
    pub warnings: Vec<String>,
    pub outside_changes: Vec<String>,
    pub problem: Option<String>,
    pub summary: String,
    pub nothing_to_undo: bool,
}

#[uniffi::remote(Record)]
pub struct RewindScopeView {
    pub id: String,
    pub label: String,
    pub consequence: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct RewindUndoRowView {
    pub name: String,
    pub path: String,
    pub mono: bool,
    pub summary: String,
    pub tag: String,
    pub nothing_to_undo: bool,
    pub warnings: Vec<String>,
    pub outside_changes: Vec<String>,
    pub problem: Option<String>,
}

#[uniffi::remote(Record)]
pub struct RewindResultView {
    pub repos: Vec<RewoundRepoView>,
    pub applied: bool,
    pub undo_failed: bool,
    pub headline: String,
    pub message: Option<String>,
    pub stays: bool,
}

#[uniffi::remote(Record)]
pub struct RewoundRepoView {
    pub path: String,
    pub name: String,
    pub restored: bool,
    pub status_label: String,
    pub error: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum ThreadRepositoriesInput {
    OpenPicker,
    ClosePicker,
    Toggle { repository_id: String },
    SetBase { base: String },
    Confirm,
    RemovePending { repository_id: String },
}

#[uniffi::remote(Record)]
pub struct ThreadRepositoriesView {
    pub visible: bool,
    pub in_thread: Vec<ThreadRepositoryChipView>,
    pub pending: Vec<ThreadRepositoryChipView>,
    pub pending_note: Option<String>,
    pub add_label: String,
    pub can_add: bool,
    pub add_disabled_reason: Option<String>,
    pub picker: Option<ThreadRepositoryPickerView>,
    pub stale: bool,
}

#[uniffi::remote(Record)]
pub struct ThreadRepositoryChipView {
    pub repository_id: String,
    pub name: String,
    pub branch: Option<String>,
    pub pending: bool,
    pub status_label: Option<String>,
    pub can_remove: bool,
    pub remove_disabled_reason: Option<String>,
    pub removing: bool,
}

#[uniffi::remote(Record)]
pub struct ThreadRepositoryChoiceView {
    pub id: String,
    pub name: String,
    pub remote_label: Option<String>,
    pub selected: bool,
    pub in_project: bool,
}

#[uniffi::remote(Record)]
pub struct ThreadRepositoryPickerView {
    pub options: Vec<ThreadRepositoryChoiceView>,
    pub base: String,
    pub base_placeholder: String,
    pub confirm_label: String,
    pub can_confirm: bool,
    pub confirm_disabled_reason: Option<String>,
    pub working: bool,
    pub empty_message: Option<String>,
}

#[uniffi::remote(Record)]
pub struct WorktreePickerView {
    pub visible: bool,
    pub can_edit: bool,
    pub disabled_reason: Option<String>,
    pub summary: String,
    pub selected: Vec<WorktreeRepositoryView>,
    pub options: Vec<WorktreeRepositoryView>,
    pub note: Option<String>,
    pub clear_label: Option<String>,
}

#[uniffi::remote(Record)]
pub struct WorktreeRepositoryView {
    pub id: String,
    pub name: String,
    pub remote_label: Option<String>,
    pub selected: bool,
    pub is_primary: bool,
    pub in_project: bool,
    pub role_label: Option<String>,
}

#[uniffi::remote(Record)]
pub struct McpSkippedLineView {
    pub text: String,
    pub servers: Vec<McpSkippedServerView>,
}

#[uniffi::remote(Record)]
pub struct McpSkippedServerView {
    pub name: String,
    pub repository_id: String,
}

#[uniffi::remote(Record)]
pub struct WorktreePromptView {
    pub repository_id: String,
    pub repository_name: String,
    pub message: String,
    pub action_label: String,
    pub dismiss_label: String,
}

#[uniffi::remote(Record)]
pub struct WorktreeCommandsView {
    pub heading: String,
    pub description: String,
    pub rows: Vec<WorktreeCommandRowView>,
    pub warnings: Vec<String>,
    pub empty_message: Option<String>,
    pub loaded: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct WorktreeCommandRowView {
    pub kind: String,
    pub label: String,
    pub description: String,
    pub command: String,
    pub timeout_label: Option<String>,
    pub approved: bool,
    pub status_label: String,
    pub tone: Tone,
    pub can_approve: bool,
    pub can_revoke: bool,
    pub disabled_reason: Option<String>,
    pub busy: bool,
}

#[uniffi::remote(Enum)]
pub enum Intent {
    AgentFeedback {
        input: AgentFeedbackInput,
    },
    Licenses {
        input: LicensesInput,
    },
    Diagnostics {
        input: DiagnosticsInput,
    },
    Automations {
        input: AutomationsInput,
    },
    Projects {
        input: ProjectsInput,
    },
    ProjectDetail {
        input: ProjectDetailInput,
    },
    ProjectFolders {
        input: FolderInput,
    },
    ProjectContext {
        input: ContextInput,
    },
    PlanContext {
        input: PlanContextInput,
    },
    ContextAttach {
        input: ContextAttachInput,
    },
    Changes {
        input: ChangesInput,
    },
    UndoEdit,
    ControlGoal {
        action: GoalAction,
    },
    ToggleGoalDetails,
    Rewind {
        input: RewindInput,
    },
    ThreadRepositories {
        input: ThreadRepositoriesInput,
    },
    ToggleWorktreeRepository {
        repository_id: String,
    },
    UseCheckout,
    SetWorktreePrimary {
        repository_id: String,
    },
    OpenWorktreeApproval {
        repository_id: String,
    },
    DismissWorktreePrompt {
        repository_id: String,
    },
    ToggleActivityGroup {
        group_id: String,
    },
    ToggleActivityStep {
        group_id: String,
        step_id: String,
    },
    ToggleAllActivityGroups,
    SetActivityVisibility {
        visibility: ActivityVisibility,
    },
    SetDiffOptions {
        options: DiffOptions,
    },
    SetShowIgnoredFiles {
        show: bool,
    },
    SetAutoOpenChanges {
        on: bool,
    },
    SetStripAgentCredits {
        on: bool,
    },
    OpenFilePath {
        path: String,
    },
    DownloadFilePath {
        path: String,
    },
    SetAnnouncementLevel {
        level: AnnouncementLevel,
    },
    OpenThreadFind,
    SetThreadFindQuery {
        text: String,
    },
    NextThreadFindMatch,
    PreviousThreadFindMatch,
    CloseThreadFind,
    ToggleHiddenSteps {
        turn_id: String,
    },
    SetActivityFilter {
        group_id: String,
        filter: ActivityFilter,
    },
    ShowActivityFailures {
        group_id: String,
    },
    OpenCommandInTerminal {
        command: String,
    },
    ToggleResolvedCard {
        card_id: String,
    },
    OpenTab {
        tab: Tab,
    },
    OpenIssues {
        repository_id: Option<String>,
    },
    /// See `ot_app_core::WelcomeInput`.
    Welcome {
        input: WelcomeInput,
    },
    Feedback {
        input: FeedbackInput,
    },
    Issues {
        input: IssuesInput,
    },
    PullRequests {
        input: PullRequestsInput,
    },
    IssueSettings {
        input: IssueSettingsInput,
    },
    PermissionSettings {
        input: PermissionSettingsInput,
    },
    SessionImport {
        input: SessionImportInput,
    },
    DevicesSettings {
        input: DevicesSettingsInput,
    },
    UsageConsent {
        input: UsageConsentInput,
    },
    UsageSources {
        input: UsageSourcesInput,
    },
    SubscriptionLimits {
        input: SubscriptionLimitsInput,
    },
    UsagePrices {
        input: UsagePricesInput,
    },
    Secrets {
        input: SecretsInput,
    },
    AgentSwitches {
        input: AgentSwitchInput,
    },
    ThreadSettings {
        input: ThreadSettingsInput,
    },
    SettingInspector {
        input: SettingInspectorInput,
    },
    LinkPastedIssue {
        url: String,
    },
    StartThreadFromIssue {
        key: String,
    },
    ClearThreadIssue,
    UnlinkChatIssue {
        repository_id: String,
        key: String,
    },
    OpenLinkedIssue {
        repository_id: String,
        key: String,
    },
    OpenPullRequest {
        repository_id: String,
        number: u64,
    },
    WorkOnPullRequest {
        repository_id: String,
        number: u64,
    },
    WorkOnPullRequestUrl {
        url: String,
    },
    OpenPullRequestUrl {
        url: String,
    },
    PullRequest {
        input: PullRequestInput,
    },
    OpenPlan {
        plan_id: String,
    },
    OpenTask {
        plan_id: String,
        task_id: String,
    },
    StepTask {
        direction: StepDirection,
    },
    OpenReference {
        id: String,
    },
    OpenRun {
        plan_id: String,
        run_id: Option<String>,
    },
    Back,
    HistoryBack,
    HistoryForward,
    WindowTab {
        input: WindowTabInput,
    },
    OpenInNewWindow {
        target: TabTarget,
    },
    SetPageScroll {
        offset: i32,
    },
    Refresh,
    RetryConnection,
    TestConnection,
    ForwardPort {
        port: String,
        chat_id: Option<String>,
    },
    StopForward {
        local_port: u16,
    },
    SetPlanFilter {
        filter: PlanFilter,
    },
    SetPlanProjectFilter {
        project_id: Option<String>,
    },
    SetPlanNoProjectFilter {
        no_project: bool,
    },
    SetPlanTitleFilter {
        title: String,
    },
    SetPlanSort {
        sort: PlanSort,
    },
    SetPlansGrouped {
        grouped: bool,
    },
    ResumePlan {
        plan_id: String,
    },
    OpenProject {
        project_id: String,
    },
    ToggleProjectPin {
        project_id: String,
    },
    ChooseSettingsEnvironment {
        key: String,
    },
    ChooseSettingsScope {
        key: String,
    },
    OpenProjectSettings {
        project_id: String,
    },
    OpenProjectEditor {
        project_id: Option<String>,
        seed: u64,
    },
    OpenRepository {
        repository_id: String,
    },
    OpenRepositoryAgentSetup {
        repository_id: String,
    },
    SetUsageRange {
        range: UsageRange,
    },
    SetUsageProvider {
        provider: Option<String>,
    },
    SetUsageMetric {
        metric: UsageMetric,
    },
    SetUsageBreakdown {
        breakdown: UsageBreakdown,
    },
    SetUsageMachine {
        key: String,
    },
    RefreshUsage,
    HoverUsageChart {
        index: Option<u32>,
    },
    StepUsageChartHover {
        step: UsageHoverStep,
    },
    HoverUsageCostSegment {
        index: Option<u32>,
    },
    Repositories {
        input: RepositoriesInput,
    },
    RepositoryDetail {
        input: RepositoryDetailInput,
    },
    RepositorySkills {
        input: RepositorySkillsInput,
    },
    SkillLibrary {
        input: SkillLibraryInput,
    },
    RenameRepository {
        name: String,
    },
    ArchiveRepository,
    UnarchiveRepository,
    DeleteRepository,
    MakeCheckoutPrimary {
        checkout_id: String,
    },
    LinkRepository {
        repository_id: String,
    },
    UnlinkRepository {
        repository_id: String,
    },
    AddRepository {
        input: AddRepositoryInput,
    },
    Publish {
        input: PublishInput,
    },
    DeleteProject,
    SetProjectName {
        name: String,
    },
    SetProjectDescription {
        description: String,
    },
    SetProjectAbbreviation {
        abbreviation: String,
    },
    SetProjectCommitInstructions {
        text: String,
    },
    SetProjectTitleStyle {
        style: String,
    },
    SetProjectColor {
        hex: String,
    },
    ShuffleProjectColor {
        seed: u64,
    },
    SetProjectAvatar {
        mime: String,
        bytes: Vec<u8>,
    },
    RemoveProjectAvatar,
    SaveProject,
    SetPlanTab {
        tab: PlanTab,
    },
    ChangePlanProject,
    PickPlanProject {
        project_id: Option<String>,
    },
    PickPlanRepository {
        repository_id: Option<String>,
    },
    SavePlanProject,
    CancelPlanProject,
    LoadMorePlans,
    Loops {
        input: LoopsInput,
    },
    SetPlanRunDriver {
        driver: String,
    },
    SetPlanRunModel {
        model: Option<String>,
    },
    SetPlanRunEffort {
        effort: Option<String>,
    },
    SetPlanReviewEachTask {
        on: bool,
    },
    RefreshAgents,
    UpdateAgent {
        driver: String,
    },
    DownloadModel,
    CancelModelDownload,
    AddExtraPath {
        folder: String,
    },
    RemoveExtraPath {
        folder: String,
    },
    StartRun,
    CancelRun,
    CloseOutRun,
    CloseOutRunAs {
        status: String,
    },
    CancelCloseOutRun,
    MarkRunRecovered,
    SetRecoverPrNumber {
        text: String,
    },
    ConfirmMarkRunRecovered,
    CancelMarkRunRecovered,
    SetQuery {
        query: String,
    },
    SubmitQuery,
    SetSearchIncludeArchived {
        include: bool,
    },
    StartPairing,
    DismissPairing,
    RenameEnvironment {
        name: String,
    },
    RenameDevice {
        device_id: String,
        name: String,
    },
    ToggleFavoriteEnvironment,
    SelectEnvironment {
        id: Option<String>,
    },
    FavoriteEnvironment {
        id: String,
    },
    PickHost {
        id: Option<String>,
    },
    SetHostWeight {
        repository_id: String,
        environment: String,
        weight: u8,
    },
    SetPairingAccess {
        preset: DevicePreset,
    },
    SetDeviceAccess {
        device_id: String,
        preset: DevicePreset,
    },
    RevokeDevice {
        device_id: String,
    },
    ApproveAccessRequest {
        request_id: String,
        preset: DevicePreset,
    },
    DenyAccessRequest {
        request_id: String,
    },
    ToggleMachineOffer {
        name: String,
    },
    AcceptMachineOffers,
    DeclineMachineOffers,
    LinkMachine {
        target: String,
        name: String,
    },
    RequestMachineLink {
        address: String,
        name: String,
    },
    RenameMachine {
        name: String,
        new_name: String,
    },
    UnlinkMachine {
        name: String,
    },
    TestSshHost {
        target: String,
    },
    SignInSshHost {
        target: String,
    },
    AddSshHost {
        target: String,
        name: String,
    },
    ReconnectSshHost {
        name: String,
    },
    CancelMachineLink {
        id: String,
    },
    SetWakeForAutomations {
        enabled: bool,
    },
    AutomationLimit {
        input: AutomationLimitInput,
    },
    SetKeepAwake {
        enabled: bool,
    },
    PowerSettings {
        input: PowerInput,
    },
    AskForScreenRecording,
    CheckPermissions,
    SetNotificationsEnabled {
        enabled: bool,
    },
    SetOpenLinksIn {
        open_links_in: OpenLinksIn,
    },
    SetNotifyEveryRun {
        every_run: bool,
    },
    SetPhoneAccess {
        enabled: bool,
    },
    SetRelay {
        enabled: bool,
    },
    SetRelayUrl {
        url: String,
    },
    SetPhoneAddresses {
        bind: String,
        advertise: String,
    },
    SourceControl {
        input: SourceControlInput,
    },
    Worktrees {
        input: WorktreeInput,
    },
    RefreshStorage,
    ReclaimStorage,
    SetRetention {
        kind: RetentionKind,
        days: Option<u32>,
    },
    ConfirmRetention,
    CancelRetention,
    AskStopHeaviest {
        pid: u32,
    },
    ConfirmStopHeaviest,
    CancelStopHeaviest,
    ReclaimFromNotice,
    CheckUpdates,
    SetUpdateTrack {
        track: String,
    },
    SetCheckUpdatesAutomatically {
        on: bool,
    },
    InstallUpdate,
    UpdateEverything,
    RetryUpdate {
        key: String,
    },
    CopyUpdateCommand,
    AutomationWorktrees {
        input: AutomationWorktreeInput,
    },
    TerminalSettings {
        input: TerminalSettingsInput,
    },
    TextGen {
        input: TextGenInput,
    },
    AgentModels {
        input: AgentModelsInput,
    },
    LocalModels {
        input: LocalModelsInput,
    },
    Browser {
        input: BrowserInput,
    },
    BrowserPane {
        chat_id: Option<String>,
        input: BrowserPaneInput,
    },
    DevicesPane {
        chat_id: Option<String>,
        input: DevicesPaneInput,
    },
    AgentTabs {
        slot: AgentTabsSlot,
        owner_id: String,
        input: AgentTabsInput,
    },
    AgentClients {
        input: AgentClientsInput,
    },
    Mcp {
        input: McpInput,
    },
    Actions {
        repository_id: String,
        input: ActionsInput,
    },
    RepositoryBrowser {
        repository_id: String,
        input: RepositoryBrowserInput,
    },
    OpenBrowserSites {
        repository_id: String,
    },
    LoopValidation {
        repository_id: String,
        input: LoopValidationInput,
    },
    ProjectConfig {
        repository_id: String,
        input: ProjectConfigInput,
    },
    ApproveSharedAction {
        hash: String,
    },
    DismissSharedAction,
    RunAction {
        action_id: String,
    },
    RunActionShortcut {
        chord: String,
    },
    ToggleTerminalPanel,
    NewTerminal,
    StepTerminal {
        direction: StepDirection,
    },
    CloseFocusedTerminal,
    FocusTerminal {
        terminal_id: String,
    },
    TerminalInput {
        terminal_id: String,
        data: Vec<u8>,
    },
    ResizeTerminal {
        terminal_id: String,
        rows: u16,
        cols: u16,
    },
    ClaimTerminalSize {
        terminal_id: String,
        rows: u16,
        cols: u16,
    },
    ClearTerminal {
        terminal_id: String,
    },
    StopTerminal {
        terminal_id: String,
    },
    RestartTerminal {
        terminal_id: String,
    },
    DismissTerminal {
        terminal_id: String,
    },
    ConfirmCloseTerminal {
        terminal_id: String,
    },
    CancelCloseTerminal {
        terminal_id: String,
    },
    OpenTerminalSearch,
    CloseTerminalSearch,
    SetTerminalSearchQuery {
        query: String,
    },
    SetTerminalSearchCaseSensitive {
        case_sensitive: bool,
    },
    StepTerminalSearch {
        direction: StepDirection,
    },
    OpenChat {
        chat_id: Option<String>,
    },
    OpenChatBeside {
        chat_id: String,
        parent_chat_id: Option<String>,
    },
    OpenParentChat {
        chat_id: String,
    },
    AddToParentChat {
        turn_id: Option<String>,
        text: Option<String>,
    },
    NewThreadIn {
        repository_id: Option<String>,
        project_id: Option<String>,
    },
    ReviewChat {
        chat_id: String,
    },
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
    UnlinkPullRequest {
        url: String,
    },
    DeleteChat {
        chat_id: String,
    },
    UndoDeleteChat,
    LoadMoreChats,
    ToggleArchivedChats,
    SetChatTab {
        tab: ChatTab,
    },
    SetChatSort {
        sort: ChatSort,
    },
    SetChatTitleFilter {
        title: String,
    },
    SetChatProjectFilter {
        project_id: Option<String>,
    },
    SetChatGrouping {
        grouping: ChatGrouping,
    },
    ToggleSettledChats,
    LoadMoreSettledChats,
    Snooze {
        input: SnoozeInput,
    },
    DropChat {
        chat_id: String,
        target: ChatDropTarget,
    },
    PlaceChat {
        chat_id: String,
        target_id: String,
    },
    DiscardDraft,
    DismissLinkNotice,
    RemoveLinkPullRequest,
    AttachPastedText {
        text: String,
        selection_start: u32,
        selection_end: u32,
    },
    UndoPastedText,
    ComposerKeys {
        input: PastedKeysInput,
    },
    AddSecret,
    StashChatDraft,
    Markup {
        input: MarkupInput,
    },
    PreviewAttachment {
        attachment_id: String,
    },
    CloseAttachmentPreview,
    ShowPreviewSource {
        source: bool,
    },
    OpenPreviewedAttachment {
        reveal: bool,
    },
    RecallChatPrompt {
        older: bool,
    },
    CloseChatStashes,
    PickChatStash {
        stash_id: String,
    },
    DeleteChatStash {
        stash_id: String,
    },
    UnarchiveChat {
        chat_id: String,
    },
    ChatRowAction {
        chat_id: String,
        action: RowAction,
    },
    PickChat {
        chat_id: String,
        mode: PickMode,
    },
    DragChats {
        input: ChatRangeInput,
    },
    PickAllChats,
    ClearChatPicks,
    BulkChats {
        action: BulkAction,
    },
    BulkMoveChats {
        group_id: Option<String>,
    },
    ConfirmBulkDelete,
    CancelBulkDelete,
    NeedsYouStep {
        direction: StepDirection,
    },
    NeedsYouAllow {
        request_id: String,
    },
    NeedsYouAlwaysAllow {
        request_id: String,
    },
    NeedsYouAllowOnAutomation {
        request_id: String,
    },
    NeedsYouAlwaysAllowInRepository {
        request_id: String,
    },
    NeedsYouDeny {
        request_id: String,
    },
    NeedsYouPick {
        request_id: String,
        index: u32,
    },
    NeedsYouReply {
        request_id: String,
        text: String,
    },
    ChatShortcut {
        key: String,
    },
    SetChatFilter {
        query: String,
    },
    CancelRenameChat,
    MoveChatToGroup {
        chat_id: String,
        group_id: Option<String>,
    },
    StartNewChatGroup {
        chat_id: Option<String>,
    },
    CancelNewChatGroup,
    CreateChatGroup {
        name: String,
    },
    ToggleChatProject {
        project_id: String,
    },
    SetRowDetail {
        detail: RowDetail,
        on: bool,
    },
    ResetRowDetails,
    SetThreadDetail {
        detail: ThreadDetail,
        on: bool,
    },
    ResetThreadDetails,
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
    DeleteChatGroup {
        group_id: String,
    },
    PinChatGroup {
        group_id: String,
    },
    ChatGroupAction {
        group_id: String,
        action: GroupBulkAction,
    },
    ConfirmGroupArchive,
    CancelGroupArchive,
    MoveChatGroup {
        group_id: String,
        target_id: String,
    },
    StopChat,
    LoadEarlierTurns,
    SurfaceMessage {
        call_id: String,
        json: String,
        dark: bool,
    },
    EnterAppFullscreen {
        call_id: String,
    },
    LeaveAppFullscreen,
    AttachVisual {
        input: AttachVisualInput,
    },
    ContinueOn {
        input: ContinueOnInput,
    },
    AnswerAppAsk {
        call_id: String,
        ask_id: u64,
        choice: PermissionChoice,
    },
    AnswerPermission {
        turn_id: String,
        request_id: String,
        choice: PermissionChoice,
        message: Option<String>,
        scope: Option<u32>,
    },
    RevokeAllowedRule {
        rule_id: String,
    },
    AnswerSecret {
        turn_id: String,
        request_id: String,
        answer: SecretAnswer,
    },
    SetWakeOnPr {
        on: bool,
    },
    RemoveSecret {
        secret_id: String,
    },
    AnswerChildPermission {
        child_chat_id: String,
        child_turn_id: String,
        request_id: String,
        choice: PermissionChoice,
    },
    AttachAnswerFiles {
        turn_id: String,
        request_id: String,
        question: String,
        files: Vec<FileInput>,
    },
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
    EditQueuedTurn {
        turn_id: String,
        prompt: String,
    },
    RemoveQueuedTurn {
        turn_id: String,
    },
    SteerQueuedTurn {
        turn_id: String,
    },
    SendQueuedTurnNow {
        turn_id: String,
    },
    UsageLimit {
        action: UsageLimitAction,
    },
    RetryTurn {
        turn_id: String,
    },
    SetChatDraft {
        text: String,
    },
    AttachChatFiles {
        files: Vec<FileInput>,
        paste_has_text: bool,
    },
    AttachFilesToChat {
        chat_id: String,
        files: Vec<FileInput>,
    },
    AttachPageChip {
        chip: PageChipInput,
    },
    AttachWindow {
        window: Capture,
    },
    AddTerminalExcerpt {
        terminal_id: String,
        text: String,
    },
    CiteReply {
        turn_id: String,
        text: String,
    },
    SetQuoteComment {
        attachment_id: String,
        comment: String,
    },
    QuoteCommentFocused {
        attachment_id: String,
    },
    RetryChatAttachment {
        attachment_id: String,
    },
    RemoveChatAttachment {
        attachment_id: String,
    },
    SetChatCaret {
        position: u32,
    },
    MentionKey {
        key: MentionKey,
    },
    PickMention {
        index: u32,
    },
    MentionFolder {
        path: String,
    },
    AttachPastedPullRequest {
        url: String,
        selection_start: u32,
        selection_end: u32,
    },
    PickSlashCommand {
        index: u32,
    },
    SetChatDriver {
        driver: String,
    },
    SetChatModel {
        model: String,
    },
    SetChatEffort {
        effort: String,
    },
    OpenModelPicker,
    CloseModelPicker,
    SetModelPickerQuery {
        text: String,
    },
    BrowseModelPickerAgent {
        driver: String,
    },
    PickChatModel {
        driver: String,
        model: String,
    },
    StepChatEffort {
        by: i32,
    },
    SetUseForNewThreads {
        on: bool,
    },
    SetChatAccess {
        access: ChatAccess,
    },
    SetChatBrowser {
        enabled: bool,
    },
    SetChatDevices {
        enabled: bool,
    },
    SetChatBrowserProfile {
        profile_id: Option<String>,
    },
    ToggleChatTarget {
        checkout_id: String,
    },
    SetChatPrimaryTarget {
        checkout_id: String,
    },
    SetChatTargetFilter {
        text: String,
    },
    ToggleChatTargetGroup {
        repository_id: Option<String>,
    },
    SetChatRemember {
        remember: bool,
    },
    SetLiveMarkdown {
        enabled: bool,
    },
    SetSteerFollowUps {
        enabled: bool,
    },
    SetSuggestPrompts {
        enabled: bool,
    },
    AcceptSuggestedPrompt,
    DismissSuggestedPrompt,
    SendChat,
    RunSessionCommand {
        command: SessionCommand,
    },
    StartDictation,
    StopDictation,
    CancelDictation,
    ToggleDictation,
    CheckDictationModel,
    InstallDictationModel,
    SnapShots {
        input: SnapShotInput,
    },
    TakeSnapShot,
    OpenDictationSettings,
    OpenLocalModelsSettings,
    OpenMcpSettings,
    OpenSettingsPage {
        page: SettingsPage,
    },
    OpenSettingsRow {
        page: SettingsPage,
        key: String,
    },
    ToggleChatDrawer,
    ToggleInspector,
    SetInspectorOpen {
        open: bool,
    },
    SetInspectorFolded {
        folded: bool,
    },
    ToggleChatDock,
    SetChatDockExpanded {
        expanded: bool,
    },
    SendDockChat,
    SendChatOther,
    SendDockChatOther,
    ClearDockSubject,
    OpenDockChat,
    ToggleSidebar,
    LeaveSettings,
    SetSidebarHidden {
        hidden: bool,
    },
    SetSidebarWidth {
        width: Option<u32>,
    },
    SetWidthClass {
        width: WidthClass,
    },
    SetUtcOffset {
        seconds: i32,
    },
    OpenCommander,
    CloseCommander,
    ToggleCommander,
    SetCommanderQuery {
        query: String,
    },
    MoveCommanderSelection {
        delta: i32,
    },
    ActivateCommanderRow {
        row_id: String,
    },
    ActivateCommanderSelection,
    ActivateCommanderRowInNewTab {
        row_id: String,
    },
    ActivateCommanderSelectionInNewTab,
    ActivateCommanderRowInNewWindow {
        row_id: String,
    },
    ActivateCommanderSelectionInNewWindow,
    ToastAction {
        toast_id: u64,
        action_id: u8,
    },
    DismissToast {
        toast_id: u64,
    },
    SetToastHovered {
        toast_id: u64,
        hovered: bool,
    },
    CopyText {
        text: String,
        label: String,
    },
    SaveTextFile {
        name: String,
        text: String,
    },
    CopyImage {
        png: Vec<u8>,
    },
    ImageCopied {
        error: Option<String>,
    },
    ToggleThemePicker,
    CloseThemePicker,
    CycleAppearance,
    AppearanceCycled {
        scheme: AppearanceScheme,
    },
    ToggleBroadcastMode,
    BroadcastModeChanged {
        on: bool,
    },
    SelectRunTask {
        task_id: String,
    },
    SetRunTaskOnly {
        task_only: bool,
    },
    SetRunFind {
        query: String,
    },
    SetRunFollow {
        follow: bool,
    },
    SetRunRailOpen {
        open: bool,
    },
    SetTaskRailOpen {
        open: bool,
    },
    SetTaskTab {
        tab: TaskTab,
    },
    TaskChanges {
        input: TaskChangesInput,
    },
    SetTaskStatus {
        task_id: String,
        status: String,
    },
    CopyRunOutput,
    OpenRunWorktree,
    OpenThreadWorktree,
    OpenUrl {
        url: String,
    },
    OpenInBrowserPane {
        url: String,
    },
    NewBrowserPage {
        url: Option<String>,
    },
    OpenLink {
        url: String,
    },
    OpenOpenedLink {
        url: String,
    },
    ShowSampleToasts,
    LinkNotOpened {
        reason: String,
    },
    OpenAutomation {
        automation_id: String,
    },
    OpenAutomationRun {
        automation_id: String,
        run_id: String,
    },
    CommandRun {
        input: CommandRunInput,
    },
    AnswerRunQuestion {
        run_id: String,
        name: String,
        choice: String,
        note: Option<String>,
    },
    OpenAutomationEditor {
        automation_id: Option<String>,
    },
    OpenAutomationExample {
        example: AutomationExample,
    },
    SetAutomationEnabled {
        automation_id: String,
        enabled: bool,
    },
    ApproveAutomation,
    RunAutomationNow,
    AutomationItem {
        input: AutomationItemInput,
    },
    OpenAutomationRuns {
        filter: AutomationRunsFilter,
    },
    AutomationRuns {
        input: AutomationRunsInput,
    },
    DuplicateAutomation,
    DeleteAutomation,
    ConfirmDeleteAutomation,
    CancelDeleteAutomation,
    LoadMoreAutomationRuns,
    AutomationDetail {
        input: AutomationDetailInput,
    },
    SetDeviceTimezone {
        timezone: String,
    },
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
    SetAutomationProject {
        project_id: Option<String>,
    },
    SetAutomationRepository {
        repository_id: String,
    },
    ToggleAutomationAdditionalRepository {
        repository_id: String,
    },
    SetAutomationWorkspace {
        checkout_id: Option<String>,
    },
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
    AutomationWebhook {
        input: WebhookInput,
    },
    AutomationCommand {
        input: AutomationCommandInput,
    },
    AutomationItems {
        input: AutomationItemsInput,
    },
    SetWebhookRelayUrl {
        url: String,
    },
    DismissWebhookGap,
    SetAutomationTime {
        time: String,
    },
    ToggleAutomationWeekday {
        weekday: Weekday,
    },
    SetAutomationOnceDate {
        date: String,
    },
    SetAutomationOnceTime {
        time: String,
    },
    SetAutomationInterval {
        every: String,
    },
    SetAutomationIntervalUnit {
        unit: IntervalUnit,
    },
    SetAutomationCron {
        expression: String,
    },
    SetAutomationTimezone {
        timezone: String,
    },
    SetAutomationMisfire {
        policy: MisfirePolicy,
    },
    SetAutomationTimeout {
        minutes: String,
    },
    SetAutomationNotifyOnSuccess {
        enabled: bool,
    },
    SetAutomationCompactBetweenRuns {
        enabled: bool,
    },
    SetAutomationAllowedCommands {
        text: String,
    },
    SetAutomationKeepWorktrees {
        text: String,
    },
    SetAutomationKeepDays {
        text: String,
    },
    SetAutomationDraftEnabled {
        enabled: bool,
    },
    SaveAutomation,
}

/// When an automation run fires with nobody watching (plan 9be2c046): see `Weekday`, `IntervalUnit`,
/// `Destination` and `MisfirePolicy` below.
#[uniffi::remote(Enum)]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

#[uniffi::remote(Enum)]
pub enum IntervalUnit {
    Minutes,
    Hours,
    Days,
}

#[uniffi::remote(Enum)]
pub enum Destination {
    NewChat,
    Chat,
}

#[uniffi::remote(Enum)]
pub enum WhenBusy {
    Queue,
    Steer,
}

#[uniffi::remote(Enum)]
pub enum IfInterrupted {
    Fail,
    Resume,
}

#[uniffi::remote(Enum)]
pub enum AutomationActionKind {
    Prompt,
    Command,
}

#[uniffi::remote(Enum)]
pub enum AutomationOverlapKind {
    Skip,
    Queue,
    Parallel,
}

#[uniffi::remote(Enum)]
pub enum AutomationTimeoutUnit {
    Minutes,
    Hours,
}

#[uniffi::remote(Enum)]
pub enum AutomationCommandInput {
    ActionSelected(AutomationActionKind),
    CommandChanged(String),
    TimeoutUnitSelected(AutomationTimeoutUnit),
    OverlapSelected(AutomationOverlapKind),
    OverlapLimitChanged(String),
    IfInterruptedSelected(IfInterrupted),
    AgentAccessSelected(ChatAccess),
}

#[uniffi::remote(Enum)]
pub enum AutomationAuthorsKind {
    Me,
    MeAnd,
    Anyone,
}

#[uniffi::remote(Enum)]
pub enum AutomationNameList {
    Authors,
    Labels,
    Tags,
}

#[uniffi::remote(Enum)]
pub enum AutomationItemsInput {
    AuthorsSelected(AutomationAuthorsKind),
    NameTyped {
        list: AutomationNameList,
        text: String,
    },
    NameEntered {
        list: AutomationNameList,
    },
    NamePicked {
        list: AutomationNameList,
        name: String,
    },
    NameRemoved {
        list: AutomationNameList,
        name: String,
    },
    CheckOutChanged(bool),
    FromForksChanged(bool),
    CheckAgainTapped,
}

#[uniffi::remote(Enum)]
pub enum MisfirePolicy {
    RunOnce,
    Skip,
}

#[uniffi::remote(Enum)]
pub enum AutomationExample {
    MorningBriefing,
    DependencyCheck,
    NightlyTests,
}

#[uniffi::remote(Enum)]
pub enum AutomationTriggerKind {
    AtTime,
    Once,
    Interval,
    Cron,
    Webhook,
    IssueOpened,
    PullRequestOpened,
}

#[uniffi::remote(Record)]
pub struct LastRunView {
    pub status_label: String,
    pub tone: Tone,
    pub when_label: String,
    pub reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationRowView {
    pub check_note: Option<AutomationNoteView>,
    pub id: String,
    pub name: String,
    pub trigger_label: String,
    pub next_run_label: String,
    pub next_run_ms: Option<i64>,
    pub last_run: Option<LastRunView>,
    pub enabled: bool,
    pub can_toggle: bool,
    pub toggle_disabled_reason: Option<String>,
    pub toggling: bool,
    pub imported_cron: Option<String>,
    pub approval_pending: bool,
    pub toggle_locked: bool,
    pub made_by_agent: bool,
    pub group: AutomationsGroup,
    pub dot_tone: Tone,
    pub meta_label: String,
    pub repository_label: String,
    pub agent_label: String,
    pub wait_note: Option<String>,
    pub last_run_note: AutomationNoteView,
    pub history: Vec<AutomationHistoryCellView>,
    pub menu: Vec<ToolbarActionView>,
    pub toggle_key: Option<Intent>,
    pub run_now_key: Option<Intent>,
    pub duplicate_key: Option<Intent>,
}

#[uniffi::remote(Enum)]
pub enum AutomationsTab {
    All,
    NeedsYou,
    Enabled,
    Paused,
}

#[uniffi::remote(Enum)]
pub enum AutomationsGroup {
    NeedsYou,
    Running,
    UpNext,
    Paused,
}

#[uniffi::remote(Enum)]
pub enum AutomationsGroupBy {
    Status,
    None,
}

#[uniffi::remote(Enum)]
pub enum AutomationsSort {
    NextRun,
    Name,
    LastRun,
}

#[uniffi::remote(Enum)]
pub enum AutomationsInput {
    SetTab { tab: AutomationsTab },
    SetFilter { text: String },
    SetGroupBy { group_by: AutomationsGroupBy },
    SetSort { sort: AutomationsSort },
    SetRepository { repository_id: Option<String> },
    SetAgent { driver: Option<String> },
    SetMadeByAgent { on: bool },
    ClearFilters,
    RunNow { automation_id: String },
    Duplicate { automation_id: String },
    Delete { automation_id: String },
    ConfirmDelete,
    CancelDelete,
}

#[uniffi::remote(Record)]
pub struct AutomationNoteView {
    pub text: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct AutomationHistoryCellView {
    pub label: String,
    pub tone: Option<Tone>,
}

#[uniffi::remote(Record)]
pub struct AutomationGroupView {
    pub group: Option<AutomationsGroup>,
    pub label: String,
    pub show_header: bool,
    pub tone: Tone,
    pub count: u32,
    pub rows: Vec<AutomationRowView>,
}

#[uniffi::remote(Record)]
pub struct AutomationsGroupChoiceView {
    pub group_by: AutomationsGroupBy,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AutomationsSortChoiceView {
    pub sort: AutomationsSort,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Enum)]
pub enum AutomationsFilterKind {
    Repository,
    Agent,
    MadeByAgent,
}

#[uniffi::remote(Record)]
pub struct AutomationsFilterChoiceView {
    pub label: String,
    pub selected: bool,
    pub input: AutomationsInput,
}

#[uniffi::remote(Record)]
pub struct AutomationsFilterView {
    pub kind: AutomationsFilterKind,
    pub label: String,
    pub value: Option<String>,
    pub active: bool,
    pub toggle: Option<AutomationsInput>,
    pub choices: Vec<AutomationsFilterChoiceView>,
}

#[uniffi::remote(Record)]
pub struct AutomationDeleteConfirmView {
    pub automation_id: String,
    pub title: String,
    pub message: String,
    pub confirm_label: String,
}

#[uniffi::remote(Enum)]
pub enum AutomationsEmptyKind {
    FirstRun,
    NoMatch,
    EmptyTab,
    Loading,
    Offline,
}

#[uniffi::remote(Record)]
pub struct AutomationExampleView {
    pub title: String,
    pub timing_label: String,
    pub summary: String,
    pub action: ToolbarActionView,
}

#[uniffi::remote(Record)]
pub struct AutomationsEmptyView {
    pub kind: AutomationsEmptyKind,
    pub title: String,
    pub message: String,
    pub actions: Vec<ToolbarActionView>,
    pub examples_title: String,
    pub examples: Vec<AutomationExampleView>,
}

#[uniffi::remote(Record)]
pub struct AutomationsView {
    pub item_picker: Option<AutomationItemPickerView>,
    pub runs_link: AutomationRunLinkView,
    pub rows: Vec<AutomationRowView>,
    pub groups: Vec<AutomationGroupView>,
    pub toolbar: RouteToolbarView,
    pub tabs: Vec<UnderlineTabView>,
    pub tab: AutomationsTab,
    pub filter: String,
    pub filter_placeholder: String,
    pub group_by: AutomationsGroupBy,
    pub sort: AutomationsSort,
    pub group_choices: Vec<AutomationsGroupChoiceView>,
    pub sort_choices: Vec<AutomationsSortChoiceView>,
    pub filters: Vec<AutomationsFilterView>,
    pub can_clear_filters: bool,
    pub delete_confirm: Option<AutomationDeleteConfirmView>,
    pub key_hints: Vec<ProjectKeyHintView>,
    pub footer_note: String,
    pub footer_link: ToolbarActionView,
    pub enabled_count: u32,
    pub loading: bool,
    pub can_create: bool,
    pub create_disabled_reason: Option<String>,
    pub empty_message: Option<String>,
    pub empty: Option<AutomationsEmptyView>,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

#[uniffi::remote(Enum)]
pub enum AutomationDetailTab {
    Runs,
    Prompt,
    Worktrees,
    Deliveries,
    SavedState,
}

#[uniffi::remote(Enum)]
pub enum AutomationDetailInput {
    SetTab { tab: AutomationDetailTab },
    Worktrees { input: AutomationWorktreeInput },
    OpenWorktreeTerminal { checkout_id: String },
    RevealWorktree { checkout_id: String },
    SelectDelivery { id: String },
    SavedState { input: SavedStateInput },
}

#[uniffi::remote(Enum)]
pub enum SavedStateInput {
    Toggle { key: String },
    Delete { key: String },
    Clear,
    ConfirmClear,
    CancelClear,
}

#[uniffi::remote(Record)]
pub struct AutomationSavedStateView {
    pub summary: String,
    pub note: String,
    pub rows: Vec<AutomationSavedKeyView>,
    pub clear: Option<ToolbarActionView>,
    pub confirm: Option<AutomationSavedStateConfirmView>,
}

#[uniffi::remote(Record)]
pub struct AutomationSavedKeyView {
    pub key: String,
    pub size_label: String,
    pub changed_label: String,
    pub open: bool,
    pub value: Option<String>,
    pub value_note: Option<String>,
    pub delete: Option<ToolbarActionView>,
}

#[uniffi::remote(Record)]
pub struct AutomationSavedStateConfirmView {
    pub title: String,
    pub message: String,
    pub confirm: ToolbarActionView,
    pub cancel: ToolbarActionView,
}

#[uniffi::remote(Record)]
pub struct AutomationWorktreesTabView {
    pub keep_rule: String,
    pub summary: Option<String>,
    pub remove_all: ToolbarActionView,
    pub empty_message: Option<String>,
    pub loading: bool,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub rows: Vec<AutomationDetailWorktreeRowView>,
    pub confirm: Option<AutomationWorktreeConfirmView>,
}

#[uniffi::remote(Record)]
pub struct AutomationDetailWorktreeRowView {
    pub worktree: AutomationWorktreeRowView,
    pub run_when_label: String,
    pub flagged: bool,
    pub removal_label: String,
    pub removal_tone: Tone,
    pub menu: Vec<ToolbarActionView>,
}

#[uniffi::remote(Record)]
pub struct AutomationWorktreeConfirmView {
    pub checkout_id: String,
    pub title: String,
    pub message: String,
    pub confirm: ToolbarActionView,
    pub cancel: ToolbarActionView,
}

#[uniffi::remote(Record)]
pub struct AutomationRunsWarningView {
    pub title: String,
    pub message: String,
    pub tone: Tone,
    pub command: Option<String>,
    pub rows: Vec<PropertyRowView>,
    pub note: Option<String>,
    pub actions: Vec<ToolbarActionView>,
}

#[uniffi::remote(Record)]
pub struct AutomationRunsEmptyView {
    pub title: String,
    pub message: String,
    pub action: Option<ToolbarActionView>,
}

#[uniffi::remote(Record)]
pub struct AutomationPromptView {
    pub title: String,
    pub command: Option<String>,
    pub segments: Vec<PromptSegment>,
    pub empty_message: Option<String>,
    pub copy: ToolbarActionView,
    pub edit: ToolbarActionView,
    pub files_title: String,
    pub files: Vec<AutomationMentionedFileView>,
}

#[uniffi::remote(Record)]
pub struct AutomationMentionedFileView {
    pub path: String,
    pub icon: FileIconKind,
}

#[uniffi::remote(Record)]
pub struct AutomationInspectorSectionView {
    pub title: String,
    pub rows: Vec<PropertyRowView>,
}

#[uniffi::remote(Enum)]
pub enum AutomationItemInput {
    SetQuery { text: String },
    Pick { key: String },
    Cancel,
}

#[uniffi::remote(Record)]
pub struct AutomationItemRowView {
    pub key: String,
    pub title: String,
    pub detail: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationItemPickerView {
    pub title: String,
    pub intro: String,
    pub placeholder: String,
    pub rows: Vec<AutomationItemRowView>,
    pub loading: bool,
    pub empty_message: Option<String>,
    pub error: Option<String>,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum AutomationRunsSubject {
    Issue {
        repository_id: String,
        key: String,
        label: String,
    },
    PullRequest {
        repository_id: String,
        number: u64,
        label: String,
    },
    Thread {
        chat_id: String,
        label: String,
    },
    Text {
        text: String,
    },
}

#[uniffi::remote(Record)]
pub struct AutomationRunsFilter {
    pub subject: Option<AutomationRunsSubject>,
    pub tag: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum AutomationRunsInput {
    SetTag { tag: Option<String> },
    SetSubject { text: String },
    ClearFilters,
    LoadMore,
}

#[uniffi::remote(Record)]
pub struct AutomationRunLinkView {
    pub label: String,
    pub intent: Intent,
}

#[uniffi::remote(Record)]
pub struct AutomationRunsTagView {
    pub label: String,
    pub selected: bool,
    pub input: AutomationRunsInput,
}

#[uniffi::remote(Record)]
pub struct AutomationRunsView {
    pub toolbar: RouteToolbarView,
    pub subject_text: String,
    pub subject_placeholder: String,
    pub subject_label: Option<String>,
    pub tag: Option<String>,
    pub tags: Vec<AutomationRunsTagView>,
    pub can_clear_filters: bool,
    pub runs: Vec<AutomationRunRowView>,
    pub empty_message: Option<String>,
    pub loading: bool,
    pub has_more: bool,
    pub can_load_more: bool,
    pub stale: bool,
    pub banner: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationRunsAboutView {
    pub title: String,
    pub runs: Vec<AutomationRunRowView>,
    pub all: Option<AutomationRunLinkView>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationRunRowView {
    pub automation_id: String,
    pub automation_name: Option<String>,
    pub subject: Option<AutomationRunLinkView>,
    pub tags: Vec<AutomationRunLinkView>,
    pub id: String,
    pub status_label: String,
    pub tone: Tone,
    pub open: bool,
    pub trigger_label: String,
    pub trigger_tone: Tone,
    pub when_label: String,
    pub when_ms: i64,
    pub duration_label: Option<String>,
    pub cost_label: Option<String>,
    pub reason: Option<String>,
    pub checkout_path: Option<String>,
    pub chat_id: Option<String>,
    pub can_open_chat: bool,
    pub can_open_run: bool,
}

#[uniffi::remote(Enum)]
pub enum CommandRunInput {
    Cancel,
    Resume,
    StartOver,
    ToggleStep { name: String },
    LoadEarlierLog,
}

#[uniffi::remote(Record)]
pub struct CommandQuestionView {
    pub run_id: String,
    pub name: String,
    pub heading: String,
    pub question: String,
    pub waiting_label: String,
    pub deadline_label: Option<String>,
    pub options: Vec<NeedsYouOptionView>,
    pub key_hint: String,
    pub open: bool,
    pub can_answer: bool,
    pub disabled_reason: Option<String>,
    pub note_label: String,
    pub note_placeholder: String,
    pub outcome: Option<String>,
    pub answer_note: Option<String>,
}

#[uniffi::remote(Record)]
pub struct CommandStepView {
    pub name: String,
    pub state_label: String,
    pub tone: Tone,
    pub running: bool,
    pub command: Option<String>,
    pub when_label: String,
    pub can_open: bool,
    pub open: bool,
    pub output: Option<String>,
    pub output_note: Option<String>,
}

#[uniffi::remote(Record)]
pub struct CommandRunThreadView {
    pub chat_id: String,
    pub title: String,
    pub state_label: String,
    pub tone: Tone,
    pub when_label: String,
}

#[uniffi::remote(Record)]
pub struct CommandRunNoticeView {
    pub title: String,
    pub message: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct CommandRunView {
    pub automation_id: String,
    pub run_id: String,
    pub automation_name: String,
    pub toolbar: RouteToolbarView,
    pub status_label: String,
    pub tone: Tone,
    pub open: bool,
    pub trigger_label: String,
    pub trigger_tone: Tone,
    pub when_label: String,
    pub duration_label: Option<String>,
    pub exit_label: Option<String>,
    pub command: String,
    pub checkout_path: Option<String>,
    pub notice: Option<CommandRunNoticeView>,
    pub blocked_note: Option<String>,
    pub questions: Vec<CommandQuestionView>,
    pub steps: Vec<CommandStepView>,
    pub steps_note: Option<String>,
    pub log: String,
    pub log_live: bool,
    pub log_note: Option<String>,
    pub can_load_earlier_log: bool,
    pub threads: Vec<CommandRunThreadView>,
    pub event: Option<String>,
    pub event_note: Option<String>,
    pub loading: bool,
    pub not_found: bool,
    pub banner: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationDetailView {
    pub watch_warning: Option<AutomationRunsWarningView>,
    pub waiting_note: Option<String>,
    pub item_picker: Option<AutomationItemPickerView>,
    pub automation_id: String,
    pub run: Option<CommandRunView>,
    pub toolbar: RouteToolbarView,
    pub name: String,
    pub next_run_pill: AutomationNoteView,
    pub meta: Vec<String>,
    pub tabs: Vec<UnderlineTabView>,
    pub tab: AutomationDetailTab,
    pub runs_warning: Option<AutomationRunsWarningView>,
    pub read_only_note: Option<String>,
    pub prompt_tab: AutomationPromptView,
    pub worktrees_tab: AutomationWorktreesTabView,
    pub deliveries_tab: Option<AutomationDeliveriesTabView>,
    pub saved_state_tab: Option<AutomationSavedStateView>,
    pub inspector: Vec<AutomationInspectorSectionView>,
    pub inspector_open: bool,
    pub enabled: bool,
    pub description: String,
    pub timezone: String,
    pub next_run_label: String,
    pub next_run_ms: Option<i64>,
    pub last_run_label: Option<String>,
    pub prompt: String,
    pub destination_label: String,
    pub chat_id: Option<String>,
    pub repository_name: String,
    pub workspace_label: String,
    pub workspace_detail: Option<String>,
    pub driver_name: String,
    pub model_label: String,
    pub effort_label: String,
    pub access_label: String,
    pub misfire_label: String,
    pub timeout_label: String,
    pub allowed_commands: Vec<String>,
    pub runs_on: String,
    pub imported_cron: Option<String>,
    pub imported_note: Option<String>,
    pub created_by_label: Option<String>,
    pub approval_pending: bool,
    pub approval_note: Option<String>,
    pub approval_banner: Option<AutomationRunsWarningView>,
    pub can_approve: bool,
    pub approve_disabled_reason: Option<String>,
    pub runs: Vec<AutomationRunRowView>,
    pub runs_loading: bool,
    pub has_more_runs: bool,
    pub can_load_more_runs: bool,
    pub runs_empty_message: Option<String>,
    pub runs_empty: Option<AutomationRunsEmptyView>,
    pub can_run_now: bool,
    pub run_now_disabled_reason: Option<String>,
    pub can_edit: bool,
    pub edit_disabled_reason: Option<String>,
    pub can_toggle: bool,
    pub toggle_disabled_reason: Option<String>,
    pub can_duplicate: bool,
    pub duplicate_disabled_reason: Option<String>,
    pub can_delete: bool,
    pub delete_disabled_reason: Option<String>,
    pub confirming_delete: bool,
    pub delete_confirm_message: String,
    pub working: bool,
    pub loading: bool,
    pub not_found: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

#[uniffi::remote(Record)]
pub struct AutomationDestinationChoiceView {
    pub destination: Destination,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AutomationWhenBusyChoiceView {
    pub when_busy: WhenBusy,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AutomationTriggerKindChoiceView {
    pub kind: AutomationTriggerKind,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct WeekdayChipView {
    pub weekday: Weekday,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct IntervalUnitChoiceView {
    pub unit: IntervalUnit,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct MisfireChoiceView {
    pub policy: MisfirePolicy,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AutomationAdditionalRepositoryView {
    pub id: String,
    pub name: String,
    pub selected: bool,
    pub missing: bool,
}

#[uniffi::remote(Record)]
pub struct AutomationWorkspaceChoiceView {
    pub checkout_id: Option<String>,
    pub label: String,
    pub detail: String,
    pub selected: bool,
    pub can_select: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationAccessChoiceView {
    pub access: ChatAccess,
    pub label: String,
    pub description: String,
    pub selected: bool,
    pub can_select: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AllowedCommandNoteView {
    pub command: String,
    pub note: String,
    pub refused: bool,
}

#[uniffi::remote(Record)]
pub struct PreviewFireView {
    pub at_ms: i64,
    pub relative_label: String,
}

#[uniffi::remote(Record)]
pub struct AutomationActionChoiceView {
    pub action: AutomationActionKind,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AutomationOverlapChoiceView {
    pub overlap: AutomationOverlapKind,
    pub label: String,
    pub description: String,
    pub selected: bool,
    pub can_select: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationInterruptedChoiceView {
    pub if_interrupted: IfInterrupted,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AutomationTimeoutUnitChoiceView {
    pub unit: AutomationTimeoutUnit,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AutomationCommandView {
    pub command: String,
    pub command_error: Option<String>,
    pub permissions_note: String,
    pub event_note: String,
    pub event_example: String,
    pub timeout_units: Vec<AutomationTimeoutUnitChoiceView>,
    pub if_interrupted_choices: Vec<AutomationInterruptedChoiceView>,
    pub agent_access_choices: Vec<AutomationAccessChoiceView>,
    pub agent_access_note: String,
    pub agent_access_error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationAuthorsChoiceView {
    pub authors: AutomationAuthorsKind,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AutomationNamesView {
    pub list: AutomationNameList,
    pub names: Vec<String>,
    pub text: String,
    pub placeholder: String,
    pub options: Option<Vec<String>>,
    pub note: String,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationCheckOutView {
    pub on: bool,
    pub note: String,
    pub disabled_reason: Option<String>,
    pub from_forks: bool,
    pub from_forks_warning: String,
}

#[uniffi::remote(Record)]
pub struct AutomationItemsView {
    pub note: String,
    pub loading: bool,
    pub problem: Option<String>,
    pub authors_choices: Vec<AutomationAuthorsChoiceView>,
    pub authors_warning: Option<String>,
    pub authors: Option<AutomationNamesView>,
    pub labels: AutomationNamesView,
    pub check_out: Option<AutomationCheckOutView>,
    pub placeholders: Vec<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationEditorView {
    pub automation_id: Option<String>,
    pub is_new: bool,
    pub name: String,
    pub name_error: Option<String>,
    pub action_choices: Vec<AutomationActionChoiceView>,
    pub action_note: Option<String>,
    pub command: Option<AutomationCommandView>,
    pub read_only_reason: Option<String>,
    pub prompt: String,
    pub prompt_revision: u32,
    pub prompt_error: Option<String>,
    pub destination_choices: Vec<AutomationDestinationChoiceView>,
    pub destination_error: Option<String>,
    pub when_busy_choices: Vec<AutomationWhenBusyChoiceView>,
    pub compact_between_runs: Option<bool>,
    pub projects: Vec<ProjectChoiceView>,
    pub no_project_selected: bool,
    pub repositories: Vec<RepositoryChoiceView>,
    pub selected_repository_id: Option<String>,
    pub additional_repositories: Vec<AutomationAdditionalRepositoryView>,
    pub workspaces: Vec<AutomationWorkspaceChoiceView>,
    pub workspace_error: Option<String>,
    pub show_base_branch: bool,
    pub base_branch: String,
    pub base_branch_placeholder: String,
    pub base_branch_error: Option<String>,
    pub drivers: Vec<ChoiceView>,
    pub driver_error: Option<String>,
    pub models: Vec<ChoiceView>,
    pub model_error: Option<String>,
    pub efforts: Vec<ChoiceView>,
    pub effort_error: Option<String>,
    pub access_modes: Vec<AutomationAccessChoiceView>,
    pub access_error: Option<String>,
    pub access_warning: Option<String>,
    pub kinds: Vec<AutomationTriggerKindChoiceView>,
    pub kind: AutomationTriggerKind,
    pub webhook: Option<WebhookEditorView>,
    pub items: Option<AutomationItemsView>,
    pub time: String,
    pub weekdays: Vec<WeekdayChipView>,
    pub once_date: String,
    pub once_time: String,
    pub every: String,
    pub unit_choices: Vec<IntervalUnitChoiceView>,
    pub cron: String,
    pub cron_hint: String,
    pub spec_error: Option<String>,
    pub timezone: String,
    pub timezone_error: Option<String>,
    pub preview: Vec<PreviewFireView>,
    pub preview_description: Option<String>,
    pub preview_loading: bool,
    pub misfire_choices: Vec<MisfireChoiceView>,
    pub overlap_choices: Vec<AutomationOverlapChoiceView>,
    pub overlap_limit: Option<String>,
    pub overlap_error: Option<String>,
    pub timeout: String,
    pub timeout_error: Option<String>,
    pub notify_on_success: bool,
    pub notify_on_success_description: String,
    pub tags: AutomationNamesView,
    pub keep_worktrees: String,
    pub keep_worktrees_error: Option<String>,
    pub keep_days: String,
    pub keep_days_error: Option<String>,
    pub keep_applies: bool,
    pub keep_description: String,
    pub keep_days_description: String,
    pub allowed_commands: String,
    pub allowed_commands_supported: bool,
    pub allowed_commands_description: String,
    pub allowed_commands_error: Option<String>,
    pub allowed_command_notes: Vec<AllowedCommandNoteView>,
    pub enabled: bool,
    pub enabled_locked_reason: Option<String>,
    pub runs_on: String,
    pub ready: bool,
    pub can_save: bool,
    pub save_disabled_reason: Option<String>,
    pub saving: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

#[uniffi::remote(Enum)]
pub enum ChatSectionKind {
    Pinned,
    Group,
    Project,
    NoProject,
    Active,
    Today,
    Previous7Days,
    Older,
    Settled,
    Snoozed,
    Matches,
    NeedsYou,
    Working,
    ToReview,
    Idle,
    Archived,
}

#[uniffi::remote(Enum)]
pub enum ChatRowState {
    NeedsYou,
    Working,
    ToReview,
    Idle,
    Archived,
}

#[uniffi::remote(Enum)]
pub enum ChatTab {
    Active,
    NeedsYou,
    Working,
    ToReview,
    Idle,
    Archived,
}

#[uniffi::remote(Enum)]
pub enum RowDetail {
    Project,
    Plan,
    Automation,
    Status,
    LastActivity,
    Branch,
    Agent,
    PullRequest,
    Activity,
}

#[uniffi::remote(Record)]
pub struct RowDetailOptionView {
    pub detail: RowDetail,
    pub label: String,
    pub on: bool,
}

#[uniffi::remote(Record)]
pub struct PullRequestView {
    pub label: String,
    pub merged: bool,
    pub url: String,
}

#[uniffi::remote(Record)]
pub struct RowDetailsView {
    pub branch: Option<String>,
    pub agent: Option<String>,
    pub pull_request: Option<PullRequestView>,
    pub activity: Option<String>,
    pub show_status: bool,
    pub show_time: bool,
}

#[uniffi::remote(Enum)]
pub enum ChatGrouping {
    Status,
    YourGroups,
    Project,
}

#[uniffi::remote(Enum)]
pub enum ChatSort {
    Updated,
    Created,
    Title,
}

#[uniffi::remote(Enum)]
pub enum ChatInlineAction {
    Reply,
    Approve,
    Review,
}

#[uniffi::remote(Record)]
pub struct ChatInlineActionView {
    pub action: ChatInlineAction,
    pub label: String,
    pub chat_id: String,
}

#[uniffi::remote(Record)]
pub struct ChatSortOptionView {
    pub sort: ChatSort,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct ChatGroupingOptionView {
    pub grouping: ChatGrouping,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Enum)]
pub enum ChatDropTarget {
    Pinned,
    Group { group_id: String },
    Active,
    Settled,
    Snoozed,
}

#[uniffi::remote(Record)]
pub struct ArchivedBarView {
    pub message: String,
    pub action_label: String,
}

#[uniffi::remote(Record)]
pub struct HistoryOnlyBarView {
    pub message: String,
}

#[uniffi::remote(Record)]
pub struct NativeSubagentBarView {
    pub message: String,
    pub action_label: String,
    pub parent_chat_id: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum PickMode {
    Toggle,
    Range,
}

#[uniffi::remote(Enum)]
pub enum BulkAction {
    Archive,
    Settle,
    Wake,
    MarkRead,
    Delete,
}

#[uniffi::remote(Enum)]
pub enum GroupBulkAction {
    MarkRead,
    Settle,
    Archive,
}

#[uniffi::remote(Record)]
pub struct GroupActionsView {
    pub note: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ChatBulkConfirmView {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
}

#[uniffi::remote(Record)]
pub struct ChatBulkView {
    pub count: u32,
    pub label: String,
    pub select_all_label: Option<String>,
    pub busy: bool,
    pub can_act: bool,
    pub can_rest: bool,
    pub disabled_reason: Option<String>,
    pub can_archive: bool,
    pub can_settle: bool,
    pub can_move: bool,
    pub can_snooze: bool,
    pub snooze_presets: Vec<SnoozePresetView>,
    pub can_wake: bool,
    pub group_targets: Vec<GroupTargetView>,
    pub confirm_delete: Option<ChatBulkConfirmView>,
}

#[uniffi::remote(Record)]
pub struct RowQuickActionView {
    pub action: RowAction,
    pub label: String,
    pub enabled: bool,
}

#[uniffi::remote(Record)]
pub struct ChatRangeView {
    pub label: String,
    pub count: u32,
}

#[uniffi::remote(Enum)]
pub enum ChatRangeInput {
    Start { chat_id: String },
    Over { chat_id: String },
    Leave,
    Release,
    Cancel,
}

#[uniffi::remote(Enum)]
pub enum RowAction {
    Pin,
    Unpin,
    MoveToGroup,
    MarkUnread,
    MarkRead,
    Rename,
    RegenerateTitle,
    Fork,
    AddToContext,
    Settle,
    Reactivate,
    Snooze,
    Wake,
    AutoSettle,
    Archive,
    Unarchive,
    Delete,
}

#[uniffi::remote(Record)]
pub struct RowActionView {
    pub id: RowAction,
    pub label: String,
    pub shortcut: String,
    pub destructive: bool,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub group_targets: Vec<GroupTargetView>,
    pub snooze_presets: Vec<SnoozePresetView>,
}

#[uniffi::remote(Enum)]
pub enum SnoozePreset {
    InOneHour,
    InThreeHours,
    Tomorrow,
    NextMonday,
    PickTime,
    UntilWoken,
}

#[uniffi::remote(Record)]
pub struct SnoozePresetView {
    pub preset: SnoozePreset,
    pub label: String,
    pub time_label: String,
}

#[uniffi::remote(Record)]
pub struct SnoozePickerView {
    pub date: String,
    pub time: String,
    pub min_date: String,
    pub result_label: Option<String>,
    pub error: Option<String>,
    pub can_save: bool,
    pub save_label: String,
}

#[uniffi::remote(Record)]
pub struct SnoozeDialogView {
    pub title: String,
    pub chat_id: Option<String>,
    pub presets: Vec<SnoozePresetView>,
    pub picker: Option<SnoozePickerView>,
}

#[uniffi::remote(Record)]
pub struct SnoozedBarView {
    pub message: String,
    pub action_label: String,
}

#[uniffi::remote(Enum)]
pub enum SnoozeInput {
    Choose {
        chat_id: Option<String>,
        preset: SnoozePreset,
    },
    Wake {
        chat_id: String,
    },
    OpenDialog {
        chat_id: String,
    },
    SetDate {
        date: String,
    },
    SetTime {
        time: String,
    },
    Save,
    CloseDialog,
    ToggleSection,
    LoadMore,
}

#[uniffi::remote(Enum)]
pub enum GroupTargetKind {
    Group,
    NewGroup,
    RemoveFromGroup,
}

#[uniffi::remote(Record)]
pub struct GroupTargetView {
    pub kind: GroupTargetKind,
    pub group_id: Option<String>,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct NewGroupView {
    pub chat_id: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ChatRowView {
    pub id: String,
    pub title: String,
    pub pinned: bool,
    pub running: bool,
    pub updated_at_ms: i64,
    pub last_activity: String,
    pub state: ChatRowState,
    pub tone: Tone,
    pub status: String,
    pub lead: String,
    pub line: String,
    pub project: Option<String>,
    pub branch: Option<String>,
    pub driver: String,
    pub model: Option<String>,
    pub pull_request: Option<PullRequestView>,
    pub details: RowDetailsView,
    pub inline_action: Option<ChatInlineActionView>,
    pub unread: bool,
    pub from_automation: bool,
    pub automation_id: Option<String>,
    pub automation_name: Option<String>,
    pub imported_driver: Option<String>,
    pub imported_label: Option<String>,
    pub plan_id: Option<String>,
    pub plan_title: Option<String>,
    pub snippet: Option<String>,
    pub settled: bool,
    pub snoozed: bool,
    pub caption: Option<String>,
    pub sync_label: Option<String>,
    pub selected: bool,
    pub picked: bool,
    pub quick_action: Option<RowQuickActionView>,
    pub in_range: bool,
    pub actions: Vec<RowActionView>,
    pub copy_actions: Vec<CopyActionView>,
    pub can_rename: bool,
    pub can_pin: bool,
    pub can_delete: bool,
    pub delete_disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ChatSectionView {
    pub kind: ChatSectionKind,
    pub title: String,
    pub rows: Vec<ChatRowView>,
    pub total: Option<u32>,
    pub group_id: Option<String>,
    pub project_id: Option<String>,
    pub badge: Option<ProjectBadge>,
    pub pinned: bool,
    pub actions: Option<GroupActionsView>,
    pub collapsed: bool,
    pub has_more: bool,
    pub can_load_more: bool,
    pub loading: bool,
    pub loading_more: bool,
}

#[uniffi::remote(Record)]
pub struct UndoView {
    pub chat_id: String,
    pub message: String,
    pub seconds: u32,
    pub restoring: bool,
}

#[uniffi::remote(Record)]
pub struct ChatListView {
    pub sections: Vec<ChatSectionView>,
    pub row_count: u32,
    pub running_count: u32,
    pub loading: bool,
    pub has_more: bool,
    pub can_load_more: bool,
    pub loading_more: bool,
    pub can_write: bool,
    pub can_rest: bool,
    pub write_disabled_reason: Option<String>,
    pub undo: Option<UndoView>,
    pub selected_id: Option<String>,
    pub stale: bool,
    pub empty_message: Option<String>,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub archived: bool,
    pub filter: String,
    pub can_filter: bool,
    pub filter_searching: bool,
    pub filter_note: Option<String>,
    pub renaming_id: Option<String>,
    pub renaming_group_id: Option<String>,
    pub new_group: Option<NewGroupView>,
    pub tabs: Vec<UnderlineTabView>,
    pub tab: ChatTab,
    pub sort: ChatSort,
    pub sort_options: Vec<ChatSortOptionView>,
    pub sort_active: bool,
    pub title_filter: String,
    pub project_filter: Option<String>,
    pub project_filter_name: Option<String>,
    pub project_choices: Vec<ProjectChoice>,
    pub grouping: ChatGrouping,
    pub grouping_options: Vec<ChatGroupingOptionView>,
    pub grouping_active: bool,
    pub row_details: Vec<RowDetailOptionView>,
    pub row_details_active: bool,
    pub needs_you: Option<NeedsYouView>,
    pub bulk: Option<ChatBulkView>,
    pub snooze: Option<SnoozeDialogView>,
    pub range: Option<ChatRangeView>,
    pub group_confirm: Option<ChatBulkConfirmView>,
}

#[uniffi::remote(Record)]
pub struct NeedsYouView {
    pub title: String,
    pub count: u32,
    pub position: String,
    pub can_step: bool,
    pub previous_label: String,
    pub next_label: String,
    pub next_key: String,
    pub badge_label: String,
    pub chat_id: String,
    pub parent_chat_id: Option<String>,
    pub run: Option<NeedsYouRunView>,
    pub thread_title: String,
    pub project: Option<String>,
    pub agent: String,
    pub branch: Option<String>,
    pub request: NeedsYouRequestView,
    pub before: Option<String>,
    pub reply: Option<NeedsYouReplyView>,
    pub open_label: String,
}

#[uniffi::remote(Record)]
pub struct NeedsYouRunView {
    pub automation_id: String,
    pub run_id: String,
}

#[uniffi::remote(Enum)]
pub enum NeedsYouRequestView {
    Loading,
    Question { view: NeedsYouQuestionView },
    Permission { view: NeedsYouPermissionView },
    RunQuestion { view: CommandQuestionView },
    OpenToAnswer { text: String, reason: String },
}

#[uniffi::remote(Record)]
pub struct NeedsYouQuestionView {
    pub request_id: String,
    pub title: String,
    pub waiting_label: String,
    pub key_hint: String,
    pub header: Option<String>,
    pub question: String,
    pub options: Vec<NeedsYouOptionView>,
    pub in_flight: bool,
    pub can_answer: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct NeedsYouOptionView {
    pub index: u32,
    pub label: String,
    pub description: Option<String>,
    pub key_hint: Option<String>,
}

#[uniffi::remote(Record)]
pub struct NeedsYouPermissionView {
    pub request_id: String,
    pub title: String,
    pub tool_name: String,
    pub command: String,
    pub why: String,
    pub push_hooks: String,
    pub waiting_label: String,
    pub allow_label: String,
    pub allow_key: String,
    pub always_label: String,
    pub always_key: String,
    pub deny_label: String,
    pub deny_key: String,
    pub automation: Option<NeedsYouAutomationView>,
    pub repository_label: String,
    pub repository_key: String,
    pub in_flight: bool,
    pub can_answer: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct NeedsYouAutomationView {
    pub label: String,
    pub entry: String,
    pub widened: Option<String>,
    pub key: String,
    pub can_choose: bool,
    pub disabled_reason: Option<String>,
    pub refused_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct NeedsYouReplyView {
    pub request_id: String,
    pub label: String,
    pub placeholder: String,
    pub send_label: String,
    pub can_send: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum StripState {
    Connecting,
    Working,
    Waiting,
    Stopping,
    Idle,
}

#[uniffi::remote(Record)]
pub struct StatusStripView {
    pub state: StripState,
    pub label: String,
    pub tone: Tone,
    pub active: bool,
    pub doing: Option<String>,
    pub elapsed_label: Option<String>,
    pub stop_visible: bool,
    pub can_stop: bool,
    pub stop_title: String,
    pub stop_key: String,
    pub announcement: String,
}

#[uniffi::remote(Enum)]
pub enum ChatPhase {
    Connecting,
    Thinking,
    RunningTool,
    Writing,
    Idle,
}

#[uniffi::remote(Enum)]
pub enum ToolCategory {
    Command,
    Edit,
    Read,
    Search,
    Web,
    Other,
}

#[uniffi::remote(Record)]
pub struct ToolCallView {
    pub id: String,
    pub name: String,
    pub category: ToolCategory,
    pub summary: String,
    pub input: String,
    pub output: Option<String>,
    pub is_error: bool,
    pub pending: bool,
}

#[uniffi::remote(Enum)]
pub enum ActivityKind {
    Thought,
    Read,
    Search,
    Edit,
    Command,
    Web,
    Other,
}

#[uniffi::remote(Enum)]
pub enum ActivityFilter {
    All,
    Edits,
    Commands,
    Failed,
}

#[uniffi::remote(Record)]
pub struct ActivityFilterView {
    pub filter: ActivityFilter,
    pub label: String,
    pub count: u32,
    pub selected: bool,
}

#[uniffi::remote(Enum)]
pub enum ActivityState {
    Done,
    Failed,
    Running,
    Waiting,
}

#[uniffi::remote(Record)]
pub struct ActivityCountView {
    pub kind: ActivityKind,
    pub count: u32,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct ActivityFailureView {
    pub failed: u32,
    pub fixed: u32,
    pub note: String,
    pub badge: String,
}

#[uniffi::remote(Record)]
pub struct ActivityLiveView {
    pub verb: String,
    pub target: String,
    pub step_number: u32,
    pub step_count: u32,
    pub elapsed_ms: i64,
    pub elapsed_label: String,
    pub line: String,
}

#[uniffi::remote(Enum)]
pub enum ActivityDetailView {
    Thought { text: String },
    Tool { call: ToolCallView },
}

#[uniffi::remote(Record)]
pub struct ActivityStepView {
    pub id: String,
    pub kind: ActivityKind,
    pub kind_label: String,
    pub tool_name: Option<String>,
    pub tool_server: Option<String>,
    pub target: String,
    pub result_note: Option<String>,
    pub duration_ms: Option<i64>,
    pub duration_label: Option<String>,
    pub tone: Tone,
    pub open: bool,
    pub detail: ActivityDetailView,
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub output_note: Option<String>,
    pub files: Vec<StepFileView>,
}

#[uniffi::remote(Record)]
pub struct StepFileView {
    pub path: String,
    pub label: String,
    pub accessible_label: String,
    pub turn_id: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ActivityGroupView {
    pub id: String,
    pub verb: String,
    pub state: ActivityState,
    pub step_count: u32,
    pub elapsed_ms: Option<i64>,
    pub elapsed_label: Option<String>,
    pub counts: Vec<ActivityCountView>,
    pub failure: Option<ActivityFailureView>,
    pub line: String,
    pub waiting_label: Option<String>,
    pub cost_label: Option<String>,
    pub summary: String,
    pub tone: Tone,
    pub running: bool,
    pub live: Option<ActivityLiveView>,
    pub open: bool,
    pub filters: Vec<ActivityFilterView>,
    pub steps: Vec<ActivityStepView>,
}

#[uniffi::remote(Record)]
pub struct UsageView {
    pub cost_label: Option<String>,
    pub cost_usd: Option<f64>,
    pub agent_turns: Option<u32>,
    pub label: String,
}

#[uniffi::remote(Enum)]
pub enum TurnItemView {
    Text {
        doc: Document,
    },
    Activity {
        group: ActivityGroupView,
    },
    PermissionDenied {
        tool: String,
        tool_label: String,
        message: String,
    },
    Warning {
        message: String,
    },
    McpSkipped {
        summary: String,
        lines: Vec<McpSkippedLineView>,
    },
    Visual {
        id: String,
        title: Option<String>,
        label: String,
        html: String,
        fullscreen: bool,
    },
    App {
        id: String,
        label: String,
        state: AppSurfaceView,
        outbox: Vec<String>,
        fullscreen: bool,
    },
    AppAsk {
        call_id: String,
        ask: AppAskView,
        can_respond: bool,
    },
    AppAskDecided {
        decided: AppDecidedView,
    },
    PermissionPrompt {
        request_id: String,
        tool: String,
        summary: String,
        input: String,
        reason: Option<String>,
        blocked_path: Option<String>,
        in_flight: bool,
        can_respond: bool,
        card: PermissionCardView,
    },
    PermissionResolved {
        id: String,
        tool: String,
        tool_label: String,
        summary: String,
        outcome: PermissionOutcome,
        message: Option<String>,
        line: String,
        open: bool,
        automation: Option<AutomationGrantedView>,
    },
    QuestionPrompt {
        request_id: String,
        questions: Vec<QuestionView>,
        in_flight: bool,
        can_respond: bool,
        card: QuestionCardView,
    },
    SecretPrompt {
        request_id: String,
        in_flight: bool,
        can_respond: bool,
        card: SecretCardView,
    },
    SecretResolved {
        id: String,
        line: String,
        outcome: SecretCardOutcome,
        file_note: String,
        secret_id: Option<String>,
        can_remove: bool,
    },
    QuestionResolved {
        id: String,
        replies: Vec<QuestionReply>,
        outcome: QuestionOutcome,
        line: String,
        open: bool,
    },
    Child {
        chat_id: String,
        title: String,
        detail: String,
    },
    Subagent {
        chat_id: String,
        title: String,
        detail: String,
    },
    ChildAsk {
        child_chat_id: String,
        child_title: String,
        child_turn_id: String,
        request_id: String,
        label: String,
        tool_name: String,
        summary: String,
        is_question: bool,
        outcome: Option<String>,
        in_flight: bool,
        can_respond: bool,
    },
}

#[uniffi::remote(Enum)]
pub enum PermissionOutcome {
    Allowed,
    AllowedByRule,
    AllowedByAutomation,
    AllowedByRepositoryRule,
    Denied,
    Cancelled,
    Interrupted,
    Unanswered,
}

#[uniffi::remote(Record)]
pub struct QuestionOptionView {
    pub label: String,
    pub description: Option<String>,
    pub key_hint: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AnswerRowView {
    pub choice: PermissionChoice,
    pub label: String,
    pub detail: String,
    pub key: String,
}

#[uniffi::remote(Record)]
pub struct RuleScopeView {
    pub label: String,
    pub pattern: String,
    pub subject: String,
}

#[uniffi::remote(Record)]
pub struct CardDiffLine {
    pub sign: String,
    pub text: String,
}

#[uniffi::remote(Record)]
pub struct PermissionCardView {
    pub title: String,
    pub kind: String,
    pub tool_name: String,
    pub target: String,
    pub body: String,
    pub diff: Vec<CardDiffLine>,
    pub diff_stat: String,
    pub diff_more: bool,
    pub answers: Vec<AnswerRowView>,
    pub scopes: Vec<RuleScopeView>,
    pub default_scope: u32,
    pub why: String,
    pub push_hooks: String,
    pub waiting_label: String,
    pub allow_label: String,
    pub allow_key: String,
    pub always_label: String,
    pub always_key: String,
    pub deny_label: String,
    pub deny_key: String,
    pub automation: Option<AutomationChoiceView>,
    pub repository: Option<AlwaysInRepositoryView>,
}

#[uniffi::remote(Record)]
pub struct AlwaysInRepositoryView {
    pub label: String,
    pub detail: String,
    pub key: String,
    pub scopes: Vec<RuleScopeView>,
    pub default_scope: u32,
}

#[uniffi::remote(Record)]
pub struct AutomationChoiceView {
    pub automation_id: String,
    pub label: String,
    pub detail: String,
    pub key: String,
    pub scopes: Vec<AutomationScopeView>,
    pub default_scope: u32,
    pub can_choose: bool,
    pub disabled_reason: Option<String>,
    pub refused_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationScopeView {
    pub label: String,
    pub pattern: String,
    pub entry: String,
    pub widened: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationGrantedView {
    pub automation_id: String,
    pub automation_name: String,
    pub entry: String,
    pub link_label: String,
}

/// See `ot_client::SecretAnswer`.
#[uniffi::remote(Enum)]
pub enum SecretAnswer {
    Save { value: String },
    Decline { note: Option<String> },
}

#[uniffi::remote(Enum)]
pub enum SecretCardOutcome {
    Saved,
    Declined,
    Expired,
}

#[uniffi::remote(Record)]
pub struct SecretCardView {
    pub title: String,
    pub name: String,
    pub reason_label: String,
    pub reason: String,
    pub destination: String,
    pub limit: String,
    pub waiting_label: String,
    pub field_label: String,
    pub placeholder: String,
    pub save_label: String,
    pub decline_label: String,
    pub key_hint: String,
    pub problem: Option<String>,
    pub checks: Vec<CredentialCheckView>,
    pub can_check: bool,
    pub can_save_unchecked: bool,
}

#[uniffi::remote(Record)]
pub struct QuestionCardView {
    pub title: String,
    pub waiting_label: String,
    pub key_hint: String,
}

#[uniffi::remote(Record)]
pub struct QueueHeaderView {
    pub title: String,
    pub count: String,
    pub summary: String,
}

#[uniffi::remote(Record)]
pub struct QuestionView {
    pub question: String,
    #[uniffi(default = [])]
    pub files: Vec<ComposerAttachmentView>,
    #[uniffi(default = None)]
    pub file_error: Option<String>,
    pub header: Option<String>,
    pub options: Vec<QuestionOptionView>,
    pub multi_select: bool,
}

#[uniffi::remote(Record)]
pub struct QuestionReply {
    pub question: String,
    pub answer: String,
    #[uniffi(default = [])]
    pub files: Vec<TurnAttachmentView>,
}

#[uniffi::remote(Enum)]
pub enum QuestionOutcome {
    Answered,
    Declined,
    Cancelled,
    Interrupted,
    Unanswered,
}

#[uniffi::remote(Record)]
pub struct TurnView {
    pub is_rewind_marker: bool,
    pub goal_label: Option<String>,
    pub time_label: String,
    pub rewind_label: String,
    pub edit_label: String,
    pub rewind_hint: String,
    pub can_rewind: bool,
    pub rewind_disabled_reason: Option<String>,
    pub copy_label: String,
    pub id: String,
    pub seq: i64,
    pub prompt: String,
    pub prompt_segments: Vec<PromptSegment>,
    pub status_label: String,
    pub tone: Tone,
    pub is_running: bool,
    pub items: Vec<TurnItemView>,
    pub streaming: Option<Document>,
    pub usage: Option<UsageView>,
    pub failure: Option<String>,
    pub usage_limit: Option<UsageLimitView>,
    pub can_retry: bool,
    pub retry_disabled_reason: Option<String>,
    pub created_at_ms: i64,
    pub billed_account: Option<String>,
    pub divider: Option<SessionDividerView>,
    pub attachments: Vec<TurnAttachmentView>,
    pub hidden: Option<HiddenView>,
    pub steered: Vec<SteeredView>,
    pub changes_link: Option<TurnChangesLinkView>,
}

#[uniffi::remote(Record)]
pub struct TurnChangesLinkView {
    pub label: String,
    pub base: ChangesBaseChoice,
}

#[uniffi::remote(Record)]
pub struct SteeredView {
    pub before: u32,
    pub prompt: String,
    pub prompt_segments: Vec<PromptSegment>,
    pub attachments: Vec<TurnAttachmentView>,
}

#[uniffi::remote(Enum)]
pub enum ActivityVisibility {
    ShowAll,
    HideSuccessful,
    HideAll,
    Zen,
}

#[uniffi::remote(Enum)]
pub enum AnnouncementLevel {
    StatusOnly,
    Messages,
    Everything,
}

#[uniffi::remote(Enum)]
pub enum FindPieceKind {
    Prompt,
    Reply,
    Thought,
    ToolName,
    ToolInput,
    ToolOutput,
    Card,
}

#[uniffi::remote(Record)]
pub struct FindRangeView {
    pub start: u32,
    pub end: u32,
}

#[uniffi::remote(Record)]
pub struct FindHighlightView {
    pub turn_id: String,
    pub piece: u32,
    pub kind: FindPieceKind,
    pub owner: Option<String>,
    pub ranges: Vec<FindRangeView>,
    pub current: Option<u32>,
}

#[uniffi::remote(Record)]
pub struct FindLocationView {
    pub turn_id: String,
    pub piece: u32,
    pub kind: FindPieceKind,
    pub owner: Option<String>,
    pub range: u32,
    pub hidden_before: u32,
}

#[uniffi::remote(Record)]
pub struct ThreadFindView {
    pub query: String,
    pub label: String,
    pub can_step: bool,
    pub focus: u64,
    pub loading: bool,
    pub current: Option<FindLocationView>,
    pub highlights: Vec<FindHighlightView>,
    pub placeholder: String,
    pub next_label: String,
    pub previous_label: String,
    pub close_label: String,
}

#[uniffi::remote(Record)]
pub struct HiddenView {
    pub label: String,
    pub open: bool,
    pub at: u32,
}

#[uniffi::remote(Enum)]
pub enum GoalAction {
    Pause,
    Resume,
    Clear,
}

#[uniffi::remote(Record)]
pub struct GoalView {
    pub title: String,
    pub criteria: String,
    pub reason: Option<String>,
    pub open: bool,
    pub tone: Tone,
    pub toggle: Option<GoalAction>,
    pub toggle_label: String,
    pub clear_label: String,
    pub enabled: bool,
}

#[uniffi::remote(Enum)]
pub enum SessionCommand {
    Clear,
    Compact,
    Restart,
    Fork,
}

#[uniffi::remote(Enum)]
pub enum MentionKey {
    Up,
    Down,
    Accept,
    Dismiss,
}

#[uniffi::remote(Enum)]
pub enum MentionSection {
    Files,
    Threads,
    Models,
    Folder,
    PullRequests,
}

#[uniffi::remote(Enum)]
pub enum FileIconKind {
    Folder,
    Rust,
    TypeScript,
    JavaScript,
    Swift,
    Markdown,
    Json,
    Config,
    Css,
    Html,
    Sql,
    Shell,
    Image,
    Lock,
    File,
}

#[uniffi::remote(Enum)]
pub enum PromptSegment {
    Text {
        text: String,
    },
    Link {
        url: String,
    },
    FileMention {
        path: String,
        label: String,
        icon: FileIconKind,
    },
}

/// The icon a path draws with (`ot_app_core::file_icon`).
#[uniffi::export]
pub fn file_icon(path: String) -> FileIconKind {
    ot_app_core::file_icon(&path)
}

#[uniffi::remote(Enum)]
pub enum FileMentionKind {
    File,
    Dir,
}

#[uniffi::remote(Record)]
pub struct FileMentionView {
    pub section: MentionSection,
    pub heading: Option<String>,
    pub label: String,
    pub detail: String,
    pub kind: FileMentionKind,
    pub icon: FileIconKind,
    pub highlights: Vec<HighlightRange>,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct ActionRunNoteView {
    pub after_turn_id: Option<String>,
    pub label: String,
    pub command: String,
    pub time_label: String,
}

#[uniffi::remote(Record)]
pub struct SlashCommandView {
    pub command: Option<SessionCommand>,
    pub action_id: Option<String>,
    pub heading: Option<String>,
    pub name: String,
    pub description: String,
    pub highlights: Vec<HighlightRange>,
    pub selected: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SessionActionView {
    pub command: SessionCommand,
    pub label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum SessionDividerKind {
    Cleared,
    Restarted,
    Compacted,
    Switched,
    Forked,
    ForkedWithHistory,
    ContextFull,
    Rewound,
}

#[uniffi::remote(Record)]
pub struct SessionDividerView {
    pub kind: SessionDividerKind,
    pub label: String,
    pub summary: Option<String>,
}

#[uniffi::remote(Record)]
pub struct QueuedTurnView {
    pub id: String,
    pub number: u32,
    pub prompt: String,
    pub sends_label: String,
    pub can_edit: bool,
    pub can_remove: bool,
    pub can_send_now: bool,
    pub can_steer: bool,
    pub steer_label: String,
    pub steer_hint: String,
    pub disabled_reason: Option<String>,
    pub edit_label: String,
    pub remove_label: String,
    pub send_now_label: String,
    pub edit_hint: String,
    pub remove_hint: String,
    pub send_now_hint: String,
}

#[uniffi::remote(Record)]
pub struct ChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AccessChoiceView {
    pub access: ChatAccess,
    pub label: String,
    pub description: String,
    pub selected: bool,
    pub elevated: bool,
}

#[uniffi::remote(Record)]
pub struct BrowserToggleView {
    pub label: String,
    pub description: String,
    pub enabled: bool,
    pub can_toggle: bool,
    pub disabled_reason: Option<String>,
    pub hint: Option<String>,
}

#[uniffi::remote(Record)]
pub struct DevicesToggleView {
    pub label: String,
    pub description: String,
    pub enabled: bool,
    pub can_toggle: bool,
    pub disabled_reason: Option<String>,
    pub hint: Option<String>,
}

#[uniffi::remote(Record)]
pub struct BrowserProfilePickerView {
    pub visible: bool,
    pub label: String,
    pub description: String,
    pub options: Vec<BrowserProfileChoiceView>,
    pub can_change: bool,
}

#[uniffi::remote(Record)]
pub struct BrowserProfileChoiceView {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct TargetChoiceView {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub branch: Option<String>,
    pub kind: String,
    pub path_label: String,
    pub path: String,
    pub is_primary_checkout: bool,
    pub selected: bool,
    pub position: Option<u32>,
    pub can_toggle: bool,
    pub disabled_reason: Option<String>,
    pub name: CutTextView,
    pub line: Option<CutTextView>,
    pub missing: bool,
}

#[uniffi::remote(Record)]
pub struct CutTextView {
    pub text: String,
    pub parts: Vec<CutPartView>,
}

#[uniffi::remote(Record)]
pub struct CutPartView {
    pub text: String,
    pub matched: bool,
    pub shrinks: bool,
}

#[uniffi::remote(Record)]
pub struct TargetGroupView {
    pub repository_id: Option<String>,
    pub name: String,
    pub remote_label: Option<String>,
    pub choices: Vec<TargetChoiceView>,
    pub selected_count: u32,
    pub expanded: bool,
}

#[uniffi::remote(Record)]
pub struct DriverChoiceView {
    pub id: String,
    pub name: String,
    pub label: String,
    pub selected: bool,
    pub can_select: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AgentPathNoteView {
    pub summary: String,
    pub shell_error: Option<String>,
    pub hint: String,
    pub retry: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ExtraPathView {
    pub title: String,
    pub explanation: String,
    pub folders: Vec<String>,
    pub empty_label: String,
    pub effective: String,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AgentRowView {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub version: Option<String>,
    pub path: Option<String>,
    pub status_label: String,
    pub tone: Tone,
    pub account: Option<String>,
    pub plan: Option<String>,
    pub email: Option<String>,
    pub account_note: Option<String>,
    pub fix: Option<String>,
    pub install: Option<AgentInstallView>,
    pub subagents_note: Option<String>,
    pub install_method: Option<String>,
    pub latest_version: Option<String>,
    pub update_line: Option<String>,
    pub update_command: Option<String>,
    pub update_note: Option<String>,
    pub can_update: bool,
    pub update_enabled: bool,
    pub update_disabled_reason: Option<String>,
    pub updating: bool,
}

#[uniffi::remote(Record)]
pub struct AgentInstallView {
    pub link_label: String,
    pub url: String,
    pub copy_label: String,
    pub commands: Vec<String>,
    pub refresh_hint: String,
}

#[uniffi::remote(Record)]
pub struct RunConfigView {
    pub loaded: bool,
    pub driver_id: String,
    pub drivers: Vec<DriverChoiceView>,
    pub models: Vec<ChoiceView>,
    pub efforts: Vec<ChoiceView>,
    pub review_each_task: bool,
    pub can_edit: bool,
    pub disabled_reason: Option<String>,
    pub saving: bool,
    pub driver_warning: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ModelChipView {
    pub label: String,
    pub title: String,
    pub effort_level: u32,
    pub effort_steps: u32,
    pub warn: bool,
}

#[uniffi::remote(Record)]
pub struct ModelPickerAgentView {
    pub id: String,
    pub name: String,
    pub browsing: bool,
    pub selected: bool,
    pub set_up: bool,
    pub note: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ModelRowView {
    pub driver: String,
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub selected: bool,
    pub can_pick: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ModelGroupView {
    pub label: String,
    pub models: Vec<ModelRowView>,
}

#[uniffi::remote(Record)]
pub struct EffortStopView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct EffortSliderView {
    pub stops: Vec<EffortStopView>,
    pub selected: Option<u32>,
    pub label: String,
    pub can_change: bool,
}

#[uniffi::remote(Record)]
pub struct ModelPickerView {
    pub open: bool,
    pub query: String,
    pub agents: Vec<ModelPickerAgentView>,
    pub not_set_up_label: Option<String>,
    pub groups: Vec<ModelGroupView>,
    pub count_label: String,
    pub empty_label: Option<String>,
    pub effort: Option<EffortSliderView>,
    pub use_for_new_threads: bool,
    pub can_use_for_new_threads: bool,
}

#[uniffi::remote(Record)]
pub struct AccessShieldView {
    pub label: String,
    pub title: String,
    pub accessible_name: String,
    pub risky: bool,
    pub place: String,
    pub place_kind: Option<String>,
    pub can_offer_move: bool,
    pub move_repository_id: Option<String>,
    pub move_disabled_reason: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum LinkPullTone {
    Loading,
    Ready,
    Warning,
}

#[uniffi::remote(Record)]
pub struct LinkPullView {
    pub label: String,
    pub tone: LinkPullTone,
    pub remove_label: String,
}

#[uniffi::remote(Record)]
pub struct SkillInsertView {
    pub revision: u64,
    pub start: u32,
    pub end: u32,
    pub replaces: String,
    pub text: String,
}

#[uniffi::remote(Record)]
pub struct ComposerView {
    pub worktree: WorktreePickerView,
    pub driver_name: String,
    pub driver_id: String,
    pub drivers: Vec<DriverChoiceView>,
    pub can_pick_driver: bool,
    pub driver_disabled_reason: Option<String>,
    pub switch_notice: Option<String>,
    pub agent_note: Option<String>,
    pub agent_fallback: Option<String>,
    pub access_pick_needed: bool,
    pub new_thread: bool,
    pub driver_warning: Option<String>,
    pub agent_off_action: Option<String>,
    pub draft: String,
    pub models: Vec<ChoiceView>,
    pub efforts: Vec<ChoiceView>,
    pub access_modes: Vec<AccessChoiceView>,
    pub browser: BrowserToggleView,
    pub devices: DevicesToggleView,
    pub browser_profile: BrowserProfilePickerView,
    pub picked_targets: Vec<TargetChoiceView>,
    pub target_count_label: String,
    pub target_note: Option<String>,
    pub target_empty: Option<String>,
    pub target_groups: Vec<TargetGroupView>,
    pub target_filter: String,
    pub target_summary: String,
    pub max_targets: u32,
    pub target_required: bool,
    pub target_fixed: bool,
    pub remember_access: bool,
    pub can_remember_access: bool,
    pub access_note: Option<String>,
    pub image_note: Option<String>,
    pub warning: Option<String>,
    pub ready: bool,
    pub setup_error: Option<String>,
    pub can_edit: bool,
    pub can_send: bool,
    pub can_discard_draft: bool,
    pub send_disabled_reason: Option<String>,
    pub send_label: String,
    pub send_hint: String,
    pub will_queue: bool,
    pub will_steer: bool,
    pub steer_refusal: Option<String>,
    pub placeholder: String,
    pub agent_summary: String,
    pub model_chip: ModelChipView,
    pub model_picker: ModelPickerView,
    pub access_shield: AccessShieldView,
    pub sending: bool,
    pub error: Option<String>,
    pub dictation: DictationView,
    pub slash_commands: Vec<SlashCommandView>,
    pub file_mentions: Vec<FileMentionView>,
    pub mention_indexing: bool,
    pub mention_hint: Option<String>,
    pub folder_request: u64,
    pub mention_note: Option<String>,
    pub popover_anchor: Option<u32>,
    pub draft_revision: u64,
    pub link_notice: Vec<String>,
    pub link_pull: Option<LinkPullView>,
    pub targets_open: u64,
    pub skill_insert: Option<SkillInsertView>,
    pub draft_caret: u32,
    pub chat_refs: Vec<ChatRefView>,
    pub live_markdown: bool,
    pub can_link_pasted_issues: bool,
    pub can_chip_pasted_pull_requests: bool,
    pub attachments: Vec<ComposerAttachmentView>,
    pub context_chips: Vec<ContextChipView>,
    pub stashes: Option<Vec<StashRowView>>,
    pub recalled: Option<RecalledPromptView>,
    pub suggestion: Option<String>,
    pub prompt_length: Option<PromptLengthView>,
    pub pasted_file: Option<String>,
    pub pasted_keys: PastedKeysView,
    pub secret_sheet: Option<SecretSheetView>,
    pub limits_card: Option<LimitsCardView>,
    pub can_secure_keys: bool,
    pub attach_visible: bool,
    pub can_attach: bool,
    pub attach_disabled_reason: Option<String>,
    pub attachment_error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ChatView {
    pub agent_feedback: Vec<AgentFeedbackThreadCard>,
    pub edit_undo: Option<EditUndoView>,
    pub archived: Option<ArchivedBarView>,
    pub native_subagent: Option<NativeSubagentBarView>,
    pub history_only: Option<HistoryOnlyBarView>,
    pub snoozed: Option<SnoozedBarView>,
    pub changes: ChangesView,
    pub browser: BrowserPaneView,
    pub devices: DevicesPaneView,
    pub agent_tabs: AgentTabsView,
    pub rewind: Option<RewindView>,
    pub attach_visual: Option<AttachVisualView>,
    pub continue_on: Option<ContinueOnView>,
    pub continued: Option<ContinuedBarView>,
    pub can_continue_on: bool,
    pub thread_repositories: ThreadRepositoriesView,
    pub worktree_prompts: Vec<WorktreePromptView>,
    pub chat_id: Option<String>,
    pub title: String,
    pub is_new: bool,
    pub turns: Vec<TurnView>,
    pub queued: Vec<QueuedTurnView>,
    pub queue_note: Option<String>,
    pub queue_header: Option<QueueHeaderView>,
    pub phase: ChatPhase,
    pub phase_label: String,
    pub loading: bool,
    pub can_load_earlier: bool,
    pub loading_earlier: bool,
    pub can_stop: bool,
    pub stop_disabled_reason: Option<String>,
    pub status_strip: StatusStripView,
    pub stale: bool,
    pub empty_message: Option<String>,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub composer: ComposerView,
    pub copy_actions: Vec<CopyActionView>,
    pub drawer: Option<DrawerView>,
    pub drawer_open: bool,
    pub focus_composer: u64,
    pub can_cite: bool,
    pub trailing_divider: Option<SessionDividerView>,
    pub action_runs: Vec<ActionRunNoteView>,
    pub session_actions: Vec<SessionActionView>,
    pub open_link: Option<OpenLinkView>,
    pub linked_issues: Vec<LinkedIssueChipView>,
    pub linked_issues_hint: Option<String>,
    pub removed_captures: Vec<String>,
    pub status: Option<ThreadStatusView>,
    pub toolbar: RouteToolbarView,
    pub strip_visible: bool,
    pub new_thread: Option<NewThreadView>,
    pub goal: Option<GoalView>,
    pub missing: Option<MissingThreadView>,
    pub side_chat_of: Option<SideChatOfView>,
    pub add_to_chat: Option<AddToChatView>,
    pub find: Option<ThreadFindView>,
}

#[uniffi::remote(Record)]
pub struct AddToChatView {
    pub label: String,
    pub tooltip: String,
    pub disabled_reason: Option<String>,
    pub turn_ids: Vec<String>,
}

#[uniffi::remote(Record)]
pub struct SideChatOfView {
    pub label: String,
    pub parent_title: String,
    pub parent_chat_id: String,
}

#[uniffi::remote(Record)]
pub struct MissingThreadView {
    pub title: String,
    pub message: String,
    pub copy: Option<CopyActionView>,
}

#[uniffi::remote(Enum)]
pub enum SetupCell {
    WorksIn,
    Worktree,
    Agent,
    Access,
    Browser,
}

#[uniffi::remote(Record)]
pub struct SetupCellView {
    pub cell: SetupCell,
    pub label: String,
    pub value: String,
    pub disabled_reason: Option<String>,
    pub warn: bool,
}

#[uniffi::remote(Record)]
pub struct NewThreadIssueView {
    pub key: String,
    pub display_key: String,
    pub title: String,
}

#[uniffi::remote(Record)]
pub struct NewThreadIssuesView {
    pub heading: String,
    pub rows: Vec<NewThreadIssueView>,
}

/// One entry of the new thread page's host picker: see `ot_app_core::HostChoiceView`.
#[uniffi::remote(Record)]
pub struct HostChoiceView {
    pub id: Option<String>,
    pub name: String,
    pub detail: String,
    pub favorite: bool,
    pub selected: bool,
    pub disabled: bool,
}

#[uniffi::remote(Record)]
pub struct HostPickerView {
    pub label: String,
    pub value: String,
    pub choices: Vec<HostChoiceView>,
}

#[uniffi::remote(Record)]
pub struct HostWeightRowView {
    pub environment: String,
    pub name: String,
    pub status: String,
    pub weight: u8,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct RepositoryHostsView {
    pub repository_id: String,
    pub title: String,
    pub note: String,
    pub max: u8,
    pub rows: Vec<HostWeightRowView>,
}

#[uniffi::remote(Record)]
pub struct StagedIssueView {
    pub display_key: String,
    pub title: String,
    pub note: String,
    pub remove_label: String,
}

#[uniffi::remote(Record)]
pub struct RecentThreadView {
    pub chat_id: String,
    pub title: String,
    pub when: String,
}

#[uniffi::remote(Record)]
pub struct RecentThreadsView {
    pub heading: String,
    pub rows: Vec<RecentThreadView>,
}

#[uniffi::remote(Record)]
pub struct NewThreadView {
    pub heading: String,
    pub subheading: String,
    pub setup: Vec<SetupCellView>,
    pub host: Option<HostPickerView>,
    pub staged_issue: Option<StagedIssueView>,
    pub issues: Option<NewThreadIssuesView>,
    pub recent: Option<RecentThreadsView>,
}

#[uniffi::remote(Record)]
pub struct LinkedIssueChipView {
    pub repository_id: String,
    pub key: String,
    pub display_key: String,
    pub title: String,
    pub url: String,
    pub sent: bool,
    pub remove_label: String,
}

#[uniffi::remote(Record)]
pub struct OpenLinkView {
    pub token: u64,
    pub url: String,
}

#[uniffi::remote(Record)]
pub struct AppAskView {
    pub ask_id: u64,
    pub action: String,
    pub summary: String,
    pub input: String,
    pub asker: String,
}

#[uniffi::remote(Record)]
pub struct AppDecidedView {
    pub action: String,
    pub summary: String,
    pub outcome: PermissionOutcome,
}

#[uniffi::remote(Enum)]
pub enum AppSurfaceView {
    Loading,
    Ready { html: String, border: bool },
    Unavailable { message: String },
}

#[uniffi::remote(Enum)]
pub enum StepDirection {
    Previous,
    Next,
}

#[uniffi::remote(Enum)]
pub enum WidthClass {
    Wide,
    Narrow,
}

#[uniffi::remote(Record)]
pub struct DrawerView {
    pub environment: Option<Vec<EnvironmentRow>>,
    pub session: Option<SessionView>,
    pub context: Option<ContextView>,
    pub cost: Option<CostView>,
    pub activity: Option<ActivityView>,
    pub agents: Option<Vec<ChildAgentRowView>>,
    pub actions: Option<Vec<ActionRunRowView>>,
    pub properties: Option<ThreadPropertiesView>,
    pub machine: Option<MachineStatsView>,
}

#[uniffi::remote(Record)]
pub struct HostStopConfirmView {
    pub title: String,
    pub body: String,
}

#[uniffi::remote(Record)]
pub struct MachineStatRowView {
    pub label: String,
    pub value: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct MachineStatDiskView {
    pub mount_point: String,
    pub value: String,
    pub holds: Option<String>,
}

#[uniffi::remote(Record)]
pub struct MachineStatsView {
    pub title: String,
    pub rows: Vec<MachineStatRowView>,
    pub disks: Vec<MachineStatDiskView>,
}

#[uniffi::remote(Enum)]
pub enum ActionRunState {
    NotRun,
    Running,
    Succeeded,
    Failed,
    Stopped,
}

#[uniffi::remote(Record)]
pub struct ActionRunRowView {
    pub action_id: String,
    pub name: String,
    pub command: String,
    pub shared_label: Option<String>,
    pub approval_label: Option<String>,
    pub shortcut_hint: Option<String>,
    pub state: ActionRunState,
    pub state_label: Option<String>,
    pub tone: Tone,
    pub terminal_id: Option<String>,
    pub can_run: bool,
    pub run_disabled_reason: Option<String>,
    pub preview: Option<ToolbarActionView>,
}

#[uniffi::remote(Enum)]
pub enum ActionsInput {
    New,
    Edit { action_id: String },
    SetName { text: String },
    SetCommand { text: String },
    SetShortcut { text: String },
    SetRunOnSettle { on: bool },
    SetStopOnSettle { on: bool },
    SetPreviewUrl { text: String },
    SetOpenPreview { on: bool },
    Save,
    Cancel,
    Delete { action_id: String },
    MoveUp { action_id: String },
    MoveDown { action_id: String },
    Reorder { action_ids: Vec<String> },
    Suggest,
    CloseSuggestions,
    AddSuggestion { name: String },
}

#[uniffi::remote(Record)]
pub struct ActionSettingsRowView {
    pub action_id: String,
    pub name: String,
    pub command: String,
    pub shortcut: Option<String>,
    pub shortcut_hint: Option<String>,
    pub options: Vec<String>,
    pub can_edit: bool,
    pub can_delete: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub edit_help: String,
    pub move_up_label: String,
    pub move_down_label: String,
    pub delete_label: String,
}

#[uniffi::remote(Record)]
pub struct ActionsLabelsView {
    pub title: String,
    pub note: String,
    pub loading: String,
    pub empty: String,
    pub add: String,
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

#[uniffi::remote(Record)]
pub struct ActionFormView {
    pub action_id: Option<String>,
    pub title: String,
    pub name: String,
    pub command: String,
    pub shortcut: String,
    pub shortcut_preview: Option<String>,
    pub name_error: Option<String>,
    pub command_error: Option<String>,
    pub shortcut_error: Option<String>,
    pub run_on_settle: bool,
    pub stop_on_settle: bool,
    pub preview_url: String,
    pub preview_url_error: Option<String>,
    pub open_preview: bool,
    pub can_open_preview: bool,
    pub open_preview_disabled_reason: Option<String>,
    pub error: Option<String>,
    pub can_save: bool,
    pub save_disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ActionSuggestionRowView {
    pub name: String,
    pub command: String,
    pub source: String,
    pub add_label: String,
}

#[uniffi::remote(Record)]
pub struct ActionSuggestionsView {
    pub trigger_label: String,
    pub can_suggest: bool,
    pub suggest_disabled_reason: Option<String>,
    pub open: bool,
    pub loading: bool,
    pub loading_label: String,
    pub rows: Vec<ActionSuggestionRowView>,
    pub empty: Option<String>,
    pub can_add: bool,
    pub add_disabled_reason: Option<String>,
    pub add_label: String,
    pub close_label: String,
}

#[uniffi::remote(Record)]
pub struct ActionsSettingsView {
    pub repository_id: String,
    pub rows: Vec<ActionSettingsRowView>,
    pub count_label: String,
    pub at_cap: bool,
    pub can_add: bool,
    pub add_disabled_reason: Option<String>,
    pub form: Option<ActionFormView>,
    pub suggestions: ActionSuggestionsView,
    pub working: bool,
    pub loading: bool,
    pub stale: bool,
    pub labels: ActionsLabelsView,
}

#[uniffi::remote(Record)]
pub struct SharedActionDialogView {
    pub title: String,
    pub body: String,
    pub notice: Option<String>,
    pub command: String,
    pub options: Vec<String>,
    pub hash: String,
    pub error: Option<String>,
    pub can_approve: bool,
    pub disabled_reason: Option<String>,
    pub approve_label: String,
    pub cancel_label: String,
}

#[uniffi::remote(Enum)]
pub enum ProjectConfigInput {
    Approve { name: String, hash: String },
    Revoke { name: String },
    SetHidden { name: String, hidden: bool },
    SetShortcut { name: String, text: String },
    SaveShortcut { name: String },
}

#[uniffi::remote(Record)]
pub struct ProjectConfigView {
    pub repository_id: String,
    pub title: String,
    pub note: String,
    pub loading: Option<String>,
    pub error: Option<String>,
    pub empty: Option<String>,
    pub settings: Vec<ProjectConfigSettingView>,
    pub warnings_title: Option<String>,
    pub warnings: Vec<String>,
    pub replaced_note: Option<String>,
    pub rows: Vec<SharedActionRowView>,
    pub disabled_reason: Option<String>,
    pub approve_label: String,
    pub revoke_label: String,
    pub shortcut_label: String,
    pub shortcut_placeholder: String,
    pub save_shortcut_label: String,
}

#[uniffi::remote(Record)]
pub struct ProjectConfigSettingView {
    pub label: String,
    pub value: String,
    pub overridden: bool,
    pub status_label: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SharedActionRowView {
    pub action_id: String,
    pub name: String,
    pub command: String,
    pub options: Vec<String>,
    pub hash: String,
    pub approved: bool,
    pub status_label: String,
    pub tone: Tone,
    pub notice: Option<String>,
    pub hidden: bool,
    pub hidden_label: Option<String>,
    pub hide_label: String,
    pub can_change: bool,
    pub approve_name: String,
    pub revoke_name: String,
    pub hide_name: String,
    pub shortcut_name: String,
    pub save_shortcut_name: String,
    pub shortcut: String,
    pub shortcut_preview: Option<String>,
    pub shortcut_error: Option<String>,
    pub can_save_shortcut: bool,
}

#[uniffi::remote(Enum)]
pub enum LoopValidationInput {
    Approve { list: String, hash: String },
    Withdraw { list: String },
    ApproveVerify { hash: String },
    WithdrawVerify,
    SetDraft { list: String, text: String },
    AddCommand { list: String },
    AddAction { list: String, action_id: String },
    Remove { list: String, index: u32 },
    MoveUp { list: String, index: u32 },
    MoveDown { list: String, index: u32 },
    SetTimeout { list: String, text: String },
}

#[uniffi::remote(Record)]
pub struct LoopValidationLabelsView {
    pub title: String,
    pub note: String,
    pub loading: String,
}

#[uniffi::remote(Record)]
pub struct LoopSettingRowView {
    pub index: u32,
    pub command: String,
    pub can_remove: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
}

#[uniffi::remote(Record)]
pub struct LoopActionOptionView {
    pub action_id: String,
    pub name: String,
    pub command: String,
}

#[uniffi::remote(Record)]
pub struct LoopSettingView {
    pub title: String,
    pub empty: Option<String>,
    pub rows: Vec<LoopSettingRowView>,
    pub add_key: String,
    pub add_placeholder: String,
    pub add_label: String,
    pub can_add: bool,
    pub actions_label: String,
    pub actions: Vec<LoopActionOptionView>,
    pub can_add_action: bool,
    pub timeout_label: String,
    pub timeout_placeholder: String,
    pub timeout: String,
    pub timeout_key: String,
    pub timeout_error: Option<String>,
    pub can_set_timeout: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct LoopFileView {
    pub hash: String,
    pub approved: bool,
    pub status_label: String,
    pub tone: Tone,
    pub notice: Option<String>,
    pub can_approve: bool,
    pub can_withdraw: bool,
    pub approve_label: String,
    pub withdraw_label: String,
}

#[uniffi::remote(Record)]
pub struct LoopListView {
    pub kind: String,
    pub label: String,
    pub description: String,
    pub source: String,
    pub source_label: String,
    pub commands: Vec<String>,
    pub empty: Option<String>,
    pub timeout_label: String,
    pub file: Option<LoopFileView>,
    pub shadowed_note: Option<String>,
    pub setting: LoopSettingView,
}

#[uniffi::remote(Enum)]
pub enum RepositoryBrowserInput {
    Approve { hash: String },
    Revoke,
}

#[uniffi::remote(Record)]
pub struct RepositoryBrowserSiteView {
    pub host: String,
    pub note: Option<String>,
}

#[uniffi::remote(Record)]
pub struct RepositoryBrowserListView {
    pub sites: Vec<RepositoryBrowserSiteView>,
    pub hash: String,
    pub approved: bool,
    pub status_label: String,
    pub tone: Tone,
    pub notice: Option<String>,
    pub can_approve: bool,
    pub can_revoke: bool,
    pub approve_label: String,
    pub revoke_label: String,
    pub not_installed: Option<String>,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct RepositoryBrowserView {
    pub repository_id: String,
    pub anchor: String,
    pub reveal: u32,
    pub title: String,
    pub note: String,
    pub loading: Option<String>,
    pub error: Option<String>,
    pub file_error: Option<String>,
    pub empty: Option<String>,
    pub list: Option<RepositoryBrowserListView>,
}

#[uniffi::remote(Record)]
pub struct LoopValidationView {
    pub repository_id: String,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub file_error: Option<String>,
    pub working: bool,
    pub lists: Vec<LoopListView>,
    pub verify: Option<LoopVerifyView>,
    pub labels: LoopValidationLabelsView,
}

#[uniffi::remote(Record)]
pub struct LoopVerifyView {
    pub title: String,
    pub description: String,
    pub source_label: String,
    pub commands: Vec<String>,
    pub about_label: String,
    pub about: Option<String>,
    pub approval: LoopFileView,
}

#[uniffi::remote(Record)]
pub struct TerminalTabView {
    pub terminal_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub program: Option<String>,
    pub running: bool,
    pub busy: bool,
    pub status_label: String,
    pub tone: Tone,
    pub focused: bool,
    pub can_dismiss: bool,
}

#[uniffi::remote(Record)]
pub struct TerminalView {
    pub terminal_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub command: String,
    pub cwd: String,
    pub running: bool,
    pub busy: bool,
    pub is_shell: bool,
    pub stopping: bool,
    pub status_label: String,
    pub tone: Tone,
    pub exit_label: Option<String>,
    pub exit_code: Option<i32>,
    pub loading: bool,
    pub error: Option<String>,
    pub epoch: u64,
    pub start_offset: u64,
    pub end_offset: u64,
    pub can_input: bool,
    pub input_disabled_reason: Option<String>,
    pub can_stop: bool,
    pub stop_disabled_reason: Option<String>,
    pub can_restart: bool,
    pub restart_disabled_reason: Option<String>,
    pub stale: bool,
    pub urls: Vec<String>,
    pub preview: Option<ToolbarActionView>,
}

#[uniffi::remote(Record)]
pub struct TerminalPanelView {
    pub open: bool,
    pub can_add_to_chat: bool,
    pub tabs: Vec<TerminalTabView>,
    pub focused: Option<String>,
    pub terminal: Option<TerminalView>,
    pub running_count: u32,
    pub banner: Option<String>,
    pub stale: bool,
    pub empty_text: String,
    pub new_terminal_label: String,
    pub new_terminal_shortcut: String,
    pub can_new_terminal: bool,
    pub new_terminal_disabled_reason: Option<String>,
    pub can_close_focused: bool,
    pub can_step: bool,
    pub can_find: bool,
    pub find_shortcut: String,
    pub search: Option<TerminalSearchView>,
    pub close_confirm: Option<TerminalCloseConfirmView>,
}

#[uniffi::remote(Record)]
pub struct TerminalCloseConfirmView {
    pub terminal_id: String,
    pub title: String,
    pub message: String,
    pub detail: String,
    pub process: Option<String>,
    pub confirm_label: String,
    pub cancel_label: String,
}

#[uniffi::remote(Record)]
pub struct TerminalSearchHit {
    pub rows_from_bottom: u32,
    pub start_col: u16,
    pub end_rows_from_bottom: u32,
    pub end_col: u16,
    pub seq: u64,
}

#[uniffi::remote(Record)]
pub struct TerminalSearchView {
    pub terminal_id: Option<String>,
    pub query: String,
    pub placeholder: String,
    pub case_sensitive: bool,
    pub case_label: String,
    pub count_label: String,
    pub searching: bool,
    pub error: Option<String>,
    pub can_step: bool,
    pub next_label: String,
    pub previous_label: String,
    pub close_label: String,
    pub focus_request: u64,
    pub current: Option<TerminalSearchHit>,
}

#[uniffi::remote(Record)]
pub struct TerminalBytes {
    pub epoch: u64,
    pub from: u64,
    pub end: u64,
    pub reset: bool,
    pub bytes: Vec<u8>,
}

#[uniffi::remote(Record)]
pub struct ChildAgentRowView {
    pub chat_id: String,
    pub title: String,
    pub detail: String,
    pub state_label: String,
    pub tone: Tone,
    pub outcome: Option<String>,
}

#[uniffi::remote(Record)]
pub struct EnvironmentRow {
    pub name: String,
    pub kind_label: String,
    pub path: String,
    pub branch: Option<String>,
    pub is_working_directory: bool,
}

#[uniffi::remote(Record)]
pub struct SessionView {
    pub driver: String,
    pub model: String,
    pub effort: Option<String>,
    pub access: String,
    pub warning: Option<String>,
}

#[uniffi::remote(Record)]
pub struct TokenRow {
    pub label: String,
    pub value: String,
}

#[uniffi::remote(Record)]
pub struct ContextView {
    pub percent_label: Option<String>,
    pub amount_label: Option<String>,
    pub fraction: Option<f64>,
    pub rows: Vec<TokenRow>,
}

#[uniffi::remote(Record)]
pub struct CostView {
    pub last_turn: Option<String>,
    pub total: Option<String>,
}

#[uniffi::remote(Record)]
pub struct InFlightView {
    pub name: String,
    pub elapsed_label: String,
}

#[uniffi::remote(Record)]
pub struct ActivityView {
    pub running: bool,
    pub in_flight: Vec<InFlightView>,
    pub finished_label: Option<String>,
    pub queued_label: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PlanRowView {
    pub id: String,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
    pub category: String,
    pub done: u32,
    pub total: u32,
    pub progress_label: String,
    pub progress: f32,
    pub is_active: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub project: Option<ProjectRefView>,
    pub state: PlanState,
    pub latest_run_label: Option<String>,
    pub latest_run_tone: Option<Tone>,
    pub repository: Option<String>,
    pub branch: Option<String>,
    pub meta: String,
    pub action: Option<PlanRowActionView>,
    pub loop_label: Option<String>,
    pub can_start_loop: bool,
    pub selected: bool,
}

#[uniffi::remote(Enum)]
pub enum PlanRowActionKind {
    Resume,
    Open,
    OpenLoop,
}

#[uniffi::remote(Record)]
pub struct PlanRowActionView {
    pub kind: PlanRowActionKind,
    pub label: String,
    pub disabled_reason: Option<String>,
    pub stack_id: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum PlanGroup {
    NeedsYou,
    Running,
    Queued,
    UpNext,
    Completed,
}

#[uniffi::remote(Enum)]
pub enum PlanStateKind {
    Running,
    Blocked,
    Stalled,
    Failed,
    InReview,
    Queued,
    UpNext,
    Done,
    Closed,
}

#[uniffi::remote(Record)]
pub struct PlanState {
    pub group: PlanGroup,
    pub kind: PlanStateKind,
    pub tone: Tone,
    pub note: String,
    pub task_position: Option<u32>,
    pub task_title: Option<String>,
    pub queue_stack: Option<String>,
    pub queue_position: Option<u32>,
}

#[uniffi::remote(Record)]
pub struct PlanGroupView {
    pub group: PlanGroup,
    pub label: String,
    pub rows: Vec<PlanRowView>,
}

#[uniffi::remote(Enum)]
pub enum PlanSort {
    Created,
    Updated,
    Title,
}

#[uniffi::remote(Record)]
pub struct AvatarRef {
    pub project_id: String,
    pub version: u32,
}

#[uniffi::remote(Record)]
pub struct ProjectBadge {
    pub abbreviation: String,
    pub color_hex: String,
    pub text_color_hex: String,
    pub avatar: Option<AvatarRef>,
}

#[uniffi::remote(Record)]
pub struct ProjectRefView {
    pub id: String,
    pub name: String,
    pub badge: ProjectBadge,
}

#[uniffi::remote(Record)]
pub struct AvatarImage {
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[uniffi::remote(Record)]
pub struct AttachmentImage {
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[uniffi::remote(Record)]
pub struct FileInput {
    pub file_name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[uniffi::remote(Enum)]
pub enum AttachmentKind {
    Image,
    Text,
}

#[uniffi::remote(Enum)]
pub enum AttachmentState {
    Uploading,
    Ready,
    Failed,
}

#[uniffi::remote(Record)]
pub struct ComposerAttachmentView {
    pub id: String,
    pub file_name: String,
    pub mime: String,
    pub kind: AttachmentKind,
    pub size_label: String,
    pub state: AttachmentState,
    pub error: Option<String>,
    pub progress: Option<u8>,
    pub image_key: String,
    pub attachment_id: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PageRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[uniffi::remote(Enum)]
pub enum PageContext {
    Element {
        url: String,
        selector: String,
        text: String,
        outer_html: String,
    },
    Region {
        url: String,
        rect: PageRect,
        note: String,
    },
}

#[uniffi::remote(Record)]
pub struct PageChipInput {
    pub context: PageContext,
    pub crop: Option<FileInput>,
}

#[uniffi::remote(Enum)]
pub enum ContextChipKind {
    Element,
    Region,
    ReviewComment,
    Terminal,
    Quote,
    PullRequest,
    Window,
}

#[uniffi::remote(Record)]
pub struct PromptLengthView {
    pub label: String,
    pub refusal: Option<String>,
}

#[uniffi::remote(Record)]
pub struct RecalledPromptView {
    pub seq: u64,
    pub text: String,
}

#[uniffi::remote(Record)]
pub struct StashRowView {
    pub id: String,
    pub title: String,
    pub detail: String,
}

#[uniffi::remote(Record)]
pub struct ContextChipView {
    pub id: String,
    pub kind: ContextChipKind,
    pub title: String,
    pub detail: String,
    pub comment: Option<String>,
    pub tip: String,
    pub image_key: Option<String>,
    pub state: AttachmentState,
    pub error: Option<String>,
    pub turn_id: Option<String>,
    pub focus_comment: bool,
    pub open: Option<Intent>,
    pub work: Option<Intent>,
    pub retry: Option<Intent>,
    pub app_text: Option<String>,
}

#[uniffi::remote(Record)]
pub struct TurnAttachmentView {
    pub id: String,
    pub file_name: String,
    pub mime: String,
    pub kind: AttachmentKind,
    pub size_label: String,
    pub loaded: bool,
    pub failed: bool,
}

#[uniffi::remote(Record)]
pub struct FilterChipView {
    pub filter: PlanFilter,
    pub label: String,
    pub count: u32,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct ProjectChoice {
    pub id: String,
    pub name: String,
    pub owner: Option<String>,
    pub repository: Option<String>,
    pub recent: Option<u32>,
    pub pinned: bool,
}

#[uniffi::remote(Record)]
pub struct SortOptionView {
    pub sort: PlanSort,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct PlansView {
    pub rows: Vec<PlanRowView>,
    pub groups: Vec<PlanGroupView>,
    pub filters: Vec<FilterChipView>,
    pub filter: PlanFilter,
    pub title: String,
    pub sort: PlanSort,
    pub sort_options: Vec<SortOptionView>,
    pub grouped: bool,
    pub projects: Vec<ProjectRefView>,
    pub project_filter: Option<ProjectRefView>,
    pub no_project_filter: bool,
    pub project_choices: Vec<ProjectChoice>,
    pub total: u32,
    pub loading: bool,
    pub has_more: bool,
    pub can_load_more: bool,
    pub loading_more: bool,
    pub stale: bool,
    pub empty_message: Option<String>,
    pub selection: PlanSelectionView,
}

#[uniffi::remote(Record)]
pub struct PlanSelectionView {
    pub selecting: bool,
    pub count: u32,
    pub queue_label: String,
    pub can_queue: bool,
    pub queue_blocked: Option<String>,
}

#[uniffi::remote(Record)]
pub struct TaskDetailRowView {
    pub id: String,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
    pub is_active: bool,
    pub description: Option<String>,
    pub description_excerpt: Option<String>,
    pub category: Option<String>,
    pub wave: Option<i64>,
    pub requirements: Vec<String>,
}

#[uniffi::remote(Enum)]
pub enum ReferenceKind {
    Plan,
    Task,
}

#[uniffi::remote(Record)]
pub struct ReferenceView {
    pub id: String,
    pub kind: ReferenceKind,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
    pub plan_id: String,
}

#[uniffi::remote(Record)]
pub struct RunRowView {
    pub id: String,
    pub status_label: String,
    pub tone: Tone,
    pub is_active: bool,
    pub driver: String,
    pub model: Option<String>,
    pub branch: Option<String>,
    pub pr_number: Option<i64>,
    pub settled_reason: Option<String>,
    pub created_at_ms: i64,
    pub settled_at_ms: Option<i64>,
}

#[uniffi::remote(Record)]
pub struct PlanIssueView {
    pub label: String,
    pub url: String,
    pub intent: Intent,
}

#[uniffi::remote(Record)]
pub struct PlanDetailView {
    pub plan_id: String,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
    pub description: Option<String>,
    pub description_doc: Option<Document>,
    pub references: Vec<ReferenceView>,
    pub issues: Vec<PlanIssueView>,
    pub summary: Option<String>,
    pub author: String,
    pub category: String,
    pub assignee: Option<String>,
    pub repository: Option<String>,
    pub repository_id: Option<String>,
    pub project: Option<ProjectRefView>,
    pub can_change_project: bool,
    pub change_project_disabled_reason: Option<String>,
    pub project_edit: Option<PlanProjectEditView>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub subtitle: String,
    pub progress: f32,
    pub tasks: Vec<TaskDetailRowView>,
    pub runs: Vec<RunRowView>,
    pub active_run_id: Option<String>,
    pub run_config: RunConfigView,
    pub can_start_run: bool,
    pub start_disabled_reason: Option<String>,
    pub start_problem: Option<StartProblemView>,
    pub can_cancel_run: bool,
    pub cancel_disabled_reason: Option<String>,
    pub loading: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub inspector_open: bool,
    pub dock: DockView,
    pub tab: PlanTab,
    pub tabs: Vec<UnderlineTabView>,
    pub pill_label: String,
    pub pill_tone: Tone,
    pub queue_chip: Option<QueueChipView>,
    pub meta: Vec<String>,
    pub segments: Vec<SegmentView>,
    pub progress_label: String,
    pub task_groups: Vec<TaskGroupView>,
    pub run_banner: Option<RunBannerView>,
    pub latest_run: Option<RunRowView>,
    pub run_summary: String,
    pub context: Option<PlanContextView>,
}

#[uniffi::remote(Enum)]
pub enum PlanTab {
    Tasks,
    Brief,
    Runs,
    Output,
    Chat,
}

#[uniffi::remote(Record)]
pub struct PlanTaskRowView {
    pub id: String,
    pub number: u32,
    pub title: String,
    pub excerpt: Option<String>,
    pub category: Option<String>,
    pub status_label: String,
    pub tone: Tone,
    pub is_active: bool,
    pub stalled: bool,
}

#[uniffi::remote(Record)]
pub struct TaskGroupView {
    pub header: Option<String>,
    pub note: Option<String>,
    pub rows: Vec<PlanTaskRowView>,
}

#[uniffi::remote(Record)]
pub struct SegmentView {
    pub tone: Tone,
    pub filled: bool,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct QueueChipView {
    pub label: String,
    pub stack_id: Option<String>,
}

#[uniffi::remote(Record)]
pub struct StartProblemView {
    pub title: String,
    pub message: String,
    pub tone: Tone,
    pub action_label: String,
}

#[uniffi::remote(Record)]
pub struct RunBannerView {
    pub title: String,
    pub message: String,
    pub tone: Tone,
    pub action_label: String,
    pub run_id: Option<String>,
}

#[uniffi::remote(Record)]
pub struct UnderlineTabView {
    pub label: String,
    pub count: Option<u32>,
    pub count_label: Option<String>,
    pub selected: bool,
    pub dot: Option<Tone>,
}

#[uniffi::remote(Record)]
pub struct CrumbView {
    pub label: String,
    pub intent: Intent,
}

#[uniffi::remote(Record)]
pub struct BreadcrumbView {
    pub ancestors: Vec<CrumbView>,
    pub current: String,
}

#[uniffi::remote(Record)]
pub struct ToolbarActionView {
    pub label: String,
    pub intent: Intent,
    pub disabled_reason: Option<String>,
    pub stat: Option<ToolbarStatView>,
    pub count: Option<u32>,
    pub tooltip: Option<String>,
    pub checked: Option<bool>,
}

#[uniffi::remote(Record)]
pub struct ToolbarStatView {
    pub additions: u32,
    pub deletions: u32,
}

#[uniffi::remote(Record)]
pub struct ToolbarStatusView {
    pub label: String,
    pub tone: Tone,
    pub details: Option<ToolbarStatusDetailsView>,
}

#[uniffi::remote(Record)]
pub struct ToolbarStatusDetailsView {
    pub title: String,
    pub facts: Vec<FactView>,
    pub link: Option<ToolbarLinkView>,
}

#[uniffi::remote(Record)]
pub struct ToolbarLinkView {
    pub label: String,
    pub name: String,
    pub url: String,
}

#[uniffi::remote(Record)]
pub struct ThreadStatusView {
    pub label: String,
    pub pill: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct BranchRowView {
    pub branch: String,
    pub copy: ToolbarActionView,
}

#[uniffi::remote(Record)]
pub struct ChangedFileRowView {
    pub path: String,
    pub additions: u32,
    pub deletions: u32,
    pub intent: Intent,
}

#[uniffi::remote(Record)]
pub struct ThreadPropertiesView {
    pub rows: Vec<PropertyRowView>,
    pub warning: Option<String>,
    pub branch: Option<BranchRowView>,
    pub work: Vec<PropertyRowView>,
    pub wake_on_pr: Option<WakeOnPrView>,
    pub files: Vec<ChangedFileRowView>,
    pub review: Option<ToolbarActionView>,
    pub allowed: Vec<AllowedRuleView>,
    pub secrets: Vec<SecretFileRowView>,
    pub dev_servers: Vec<DevServerRowView>,
    pub keys: Vec<PropertyRowView>,
    pub menu: ThreadDetailsMenuView,
}

#[uniffi::remote(Enum)]
pub enum ThreadDetail {
    Status,
    Project,
    Agent,
    Access,
    Context,
    Started,
    Branch,
    Plan,
    PullRequests,
    ChangedFiles,
    DevServers,
    Allowed,
    Secrets,
    Keys,
    Machine,
}

#[uniffi::remote(Record)]
pub struct ThreadDetailOptionView {
    pub detail: ThreadDetail,
    pub label: String,
    pub on: bool,
}

#[uniffi::remote(Record)]
pub struct ThreadDetailsMenuView {
    pub options: Vec<ThreadDetailOptionView>,
    pub can_reset: bool,
}

#[uniffi::remote(Record)]
pub struct DevServerRowView {
    pub url: String,
    pub source: String,
    pub open: ToolbarActionView,
    pub stop: ToolbarActionView,
    pub forward: Option<ToolbarActionView>,
    pub forwarded: Option<String>,
}

#[uniffi::remote(Record)]
pub struct WakeOnPrView {
    pub label: String,
    pub description: String,
    pub on: bool,
    pub can_toggle: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AllowedRuleView {
    pub rule_id: String,
    pub label: String,
    pub revoke: ToolbarActionView,
}

#[uniffi::remote(Record)]
pub struct SecretFileRowView {
    pub secret_id: String,
    pub name: String,
    pub left: String,
    pub remove: ToolbarActionView,
}

#[uniffi::remote(Record)]
pub struct PrimaryActionView {
    pub action: ToolbarActionView,
    pub menu: Vec<ToolbarActionView>,
}

#[uniffi::remote(Record)]
pub struct ToolbarStepperView {
    pub label: String,
    pub prev: ToolbarActionView,
    pub next: ToolbarActionView,
}

#[uniffi::remote(Record)]
pub struct ToolbarMenuView {
    pub label: String,
    pub tone: Tone,
    pub disabled_reason: Option<String>,
    pub entries: Vec<ToolbarActionView>,
}

#[uniffi::remote(Record)]
pub struct RouteToolbarView {
    pub breadcrumb: Option<BreadcrumbView>,
    pub secondary: Vec<ToolbarActionView>,
    pub more: Vec<ToolbarActionView>,
    pub primary: Option<PrimaryActionView>,
    pub stepper: Option<ToolbarStepperView>,
    pub menus: Vec<ToolbarMenuView>,
    pub status: Option<ToolbarStatusView>,
}

#[uniffi::remote(Record)]
pub struct PopoverItem {
    pub id: String,
    pub title: String,
    pub detail: Option<String>,
    pub group: Option<String>,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PopoverRowView {
    pub id: String,
    pub title: String,
    pub title_highlights: Vec<HighlightRange>,
    pub detail: Option<String>,
    pub detail_highlights: Vec<HighlightRange>,
    pub selected: bool,
    pub highlighted: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PopoverGroupView {
    pub label: Option<String>,
    pub rows: Vec<PopoverRowView>,
}

#[uniffi::remote(Record)]
pub struct PopoverListView {
    pub query: String,
    pub groups: Vec<PopoverGroupView>,
    pub empty_message: Option<String>,
}

/// The searchable popover list's query and keyboard place. Swift holds one per open popover and
/// passes the candidate items on every call; app-core does the ranking, grouping and highlight.
#[derive(Debug, Default, uniffi::Object)]
pub struct PopoverListState {
    inner: Mutex<PopoverList>,
}

#[uniffi::export]
impl PopoverListState {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The search box changed; the highlight goes back to the first row.
    pub fn set_query(&self, query: String) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set_query(query);
    }

    /// Up or Down: move the highlight by `delta` rows, wrapping.
    pub fn move_highlight(&self, items: Vec<PopoverItem>, delta: i32) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .move_highlight(&items, delta);
    }

    /// Return: the highlighted row's id, unless it is disabled or there is none.
    pub fn choose(&self, items: Vec<PopoverItem>) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .choose(&items)
    }

    /// The list as drawn; the row whose id is `selected` carries the check.
    pub fn view(&self, items: Vec<PopoverItem>, selected: Option<String>) -> PopoverListView {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .view(&items, selected.as_deref())
    }
}

/// The index of the tab after `current` in a row of `len`, wrapping; `delta` is -1 or +1.
#[uniffi::export]
pub fn underline_tab_step(current: u32, len: u32, delta: i32) -> Option<u32> {
    step_tab(current as usize, len as usize, delta).and_then(|at| u32::try_from(at).ok())
}

/// The intents that bind the demo repository to a demo Linear or Jira tracker (`"linear"` or
/// `"jira"`), for screenshots: the apps' `OT_APP_ISSUES_TRACKER` dev switch sends them in order.
#[uniffi::export]
pub fn demo_issue_tracker_intents(tracker: String) -> Vec<Intent> {
    ot_app_core::issue_settings::demo_tracker_intents(&tracker)
}

/// The plan tab at `index` in the tab row, `None` past the end.
#[uniffi::export]
pub fn plan_tab_at(index: u32) -> Option<PlanTab> {
    PlanTab::at(index as usize)
}

/// The thread status tab at `index` in the tab row (`ChatListView::tabs` follows its order),
/// `None` past the end.
#[uniffi::export]
pub fn chat_tab_at(index: u32) -> Option<ChatTab> {
    ChatTab::ALL.get(index as usize).copied()
}

/// The task panel tab at `index` in the tab row, `None` past the end.
#[uniffi::export]
pub fn task_tab_at(index: u32) -> Option<TaskTab> {
    TaskTab::ALL.get(index as usize).copied()
}

/// The project picker's rows: "All projects" (id `""`) first, a Recent group, then the projects
/// under their repository's owner.
#[uniffi::export]
pub fn project_picker_items(choices: Vec<ProjectChoice>) -> Vec<PopoverItem> {
    ot_app_core::project_items(&choices)
}

/// The project picker trigger's text while only plans with no project show.
#[uniffi::export]
pub fn no_project_label() -> String {
    ot_app_core::NO_PROJECT_LABEL.to_owned()
}

/// The project picker's footer entry that selects the no-project filter.
#[uniffi::export]
pub fn no_project_footer() -> String {
    ot_app_core::NO_PROJECT_FOOTER.to_owned()
}

/// The intent a click on a plan row's inline action (Resume or Open) sends for `plan_id`.
#[uniffi::export]
pub fn plan_row_action_intent(action: PlanRowActionView, plan_id: String) -> Intent {
    action.intent(&plan_id)
}

#[uniffi::remote(Record)]
pub struct PropertyRowView {
    pub label: String,
    pub value: String,
    pub tone: Tone,
    pub key: Option<String>,
    pub muted: bool,
    pub at_ms: Option<i64>,
    pub link: Option<Intent>,
    pub unlink: Option<Intent>,
    pub picker: Option<PropertyPickerView>,
}

#[uniffi::remote(Record)]
pub struct StepperView {
    pub position: u32,
    pub total: u32,
    pub prev_id: Option<String>,
    pub next_id: Option<String>,
    pub prev_key: String,
    pub next_key: String,
}

#[uniffi::remote(Record)]
pub struct ProjectChoiceView {
    pub project: ProjectRefView,
    pub selected: bool,
    pub pinned: bool,
}

#[uniffi::remote(Record)]
pub struct RepositoryChoiceView {
    pub id: String,
    pub name: String,
    pub remote_url: Option<String>,
    pub missing: bool,
}

#[uniffi::remote(Record)]
pub struct PlanProjectEditView {
    pub projects: Vec<ProjectChoiceView>,
    pub no_project_selected: bool,
    pub repositories: Vec<RepositoryChoiceView>,
    pub selected_repository_id: Option<String>,
    pub repository_hint: Option<String>,
    pub can_save: bool,
    pub save_disabled_reason: Option<String>,
    pub saving: bool,
}

#[uniffi::remote(Enum)]
pub enum ProjectsTab {
    All,
    WithOpenPlans,
    NeedsSetup,
    Archived,
}

#[uniffi::remote(Enum)]
pub enum ProjectsGroupBy {
    Owner,
    None,
}

#[uniffi::remote(Enum)]
pub enum ProjectsSort {
    Name,
    Updated,
}

#[uniffi::remote(Enum)]
pub enum ProjectsInput {
    SetTab { tab: ProjectsTab },
    SetFilter { text: String },
    SetGroupBy { group_by: ProjectsGroupBy },
    SetSort { sort: ProjectsSort },
}

#[uniffi::remote(Enum)]
pub enum ProjectDetailInput {
    ToggleCompleted,
    Step { direction: StepDirection },
    AskDelete,
    CancelDelete,
    SetTab { tab: ProjectTab },
    ShowMoreThreads,
    TogglePin,
    AskArchive,
    CancelArchive,
    Archive,
    Unarchive,
}

#[uniffi::remote(Enum)]
pub enum ProjectTab {
    Plans,
    Threads,
    Context,
}

#[uniffi::remote(Record)]
pub struct ScopedChatsView {
    pub rows: Vec<ChatRowView>,
    pub count: Option<u32>,
    pub loading: bool,
    pub empty_label: Option<String>,
    pub show_more_label: Option<String>,
    pub loading_more: bool,
    pub error: Option<String>,
    pub stale: bool,
    pub offline_label: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ProjectArchiveConfirmView {
    pub title: String,
    pub message: String,
    pub automations: String,
    pub confirm_label: String,
}

#[uniffi::remote(Record)]
pub struct ProjectDeleteConfirmView {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
}

#[uniffi::remote(Record)]
pub struct ProjectsTabView {
    pub tab: ProjectsTab,
    pub label: String,
    pub count: u32,
    pub tone: Tone,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct ProjectsGroupChoiceView {
    pub group_by: ProjectsGroupBy,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct ProjectsSortChoiceView {
    pub sort: ProjectsSort,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct ProjectKeyHintView {
    pub keys: String,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct ProjectOpenWorkView {
    pub label: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct ProjectCompactRowView {
    pub name: String,
    pub open_work: Option<ProjectOpenWorkView>,
    pub plans_label: String,
}

#[uniffi::remote(Record)]
pub struct ProjectRowView {
    pub id: String,
    pub name: String,
    pub badge: ProjectBadge,
    pub description: Option<String>,
    pub repositories_label: String,
    pub plans_label: String,
    pub plan_count: u32,
    pub needs_setup: bool,
    pub pinned: bool,
    pub archived_label: Option<String>,
    pub open_work: Option<ProjectOpenWorkView>,
    pub repository_label: Option<String>,
    pub updated_label: Option<String>,
    pub updated_at_ms: Option<i64>,
    pub compact: ProjectCompactRowView,
}

#[uniffi::remote(Record)]
pub struct ProjectGroupView {
    pub label: String,
    pub show_header: bool,
    pub tone: Tone,
    pub count: u32,
    pub note: Option<String>,
    pub rows: Vec<ProjectRowView>,
}

#[uniffi::remote(Record)]
pub struct ProjectColumnsView {
    pub open_work: bool,
    pub repository: bool,
    pub plans: bool,
    pub updated: bool,
}

#[uniffi::remote(Record)]
pub struct ProjectsView {
    pub rows: Vec<ProjectRowView>,
    pub groups: Vec<ProjectGroupView>,
    pub tabs: Vec<ProjectsTabView>,
    pub tab: ProjectsTab,
    pub filter: String,
    pub group_by: ProjectsGroupBy,
    pub sort: ProjectsSort,
    pub group_choices: Vec<ProjectsGroupChoiceView>,
    pub sort_choices: Vec<ProjectsSortChoiceView>,
    pub columns: ProjectColumnsView,
    pub key_hints: Vec<ProjectKeyHintView>,
    pub can_create: bool,
    pub create_disabled_reason: Option<String>,
    pub empty_message: Option<String>,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub add: Option<AddRepositoryView>,
}

#[uniffi::remote(Record)]
pub struct ProjectPlanProgressView {
    pub done: u32,
    pub total: u32,
    pub fraction: f32,
    pub label: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct ProjectPlanRowView {
    pub row: PlanRowView,
    pub progress: Option<ProjectPlanProgressView>,
}

#[uniffi::remote(Record)]
pub struct ProjectPlanGroupView {
    pub group: PlanGroup,
    pub label: String,
    pub tone: Tone,
    pub count: u32,
    pub collapsed: bool,
    pub can_toggle: bool,
    pub rows: Vec<ProjectPlanRowView>,
}

#[uniffi::remote(Enum)]
pub enum ProjectSetupStepKind {
    LinkRepository,
    AddFolder,
    WriteFirstPlan,
}

#[uniffi::remote(Record)]
pub struct ProjectSetupStepView {
    pub kind: ProjectSetupStepKind,
    pub title: String,
    pub detail: String,
    pub action_label: String,
    pub done: bool,
    pub available: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ProjectMissingFolderView {
    pub path: String,
    pub message: String,
    pub can_delete: bool,
    pub delete_disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ProjectSetupView {
    pub label: String,
    pub title: String,
    pub progress_label: String,
    pub steps: Vec<ProjectSetupStepView>,
    pub suggested_repository: Option<RepositoryChoiceView>,
    pub missing_folder: Option<ProjectMissingFolderView>,
}

#[uniffi::remote(Record)]
pub struct ProjectRepositoryRowView {
    pub missing: bool,
    pub missing_label: Option<String>,
    pub id: String,
    pub name: String,
    pub remote_url: Option<String>,
    pub archived: bool,
    pub can_unlink: bool,
    pub unlink_disabled_reason: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum ContextKind {
    Spec,
    Design,
    Thread,
}

#[uniffi::remote(Enum)]
pub enum ContextSourceKind {
    Authored,
    RepoFile,
    Url,
    Thread,
    Visual,
}

#[uniffi::remote(Enum)]
pub enum ContextInput {
    OpenAdd {
        kind: ContextKind,
    },
    OpenEdit {
        item_id: String,
    },
    CloseSheet,
    SetTitle {
        text: String,
    },
    SetSource {
        source: ContextSourceKind,
    },
    SetBody {
        text: String,
    },
    SetUrl {
        text: String,
    },
    SetRepository {
        repository_id: String,
    },
    SetPath {
        text: String,
    },
    PickPath {
        path: String,
    },
    SetChatFilter {
        text: String,
    },
    PickChat {
        chat_id: String,
    },
    SetFeedsPlans {
        on: bool,
    },
    SetImage {
        bytes: Vec<u8>,
    },
    RemoveImage,
    Save,
    SetItemFeedsPlans {
        item_id: String,
        on: bool,
    },
    Move {
        item_id: String,
        before: Option<String>,
    },
    MoveBy {
        item_id: String,
        direction: StepDirection,
    },
    Refresh {
        item_id: String,
    },
    CancelRefresh {
        item_id: String,
    },
    AskDelete {
        item_id: String,
    },
    ConfirmDelete,
    CancelDelete,
}

#[uniffi::remote(Enum)]
pub enum ContextAttachInput {
    Pick { project_id: String },
    Confirm,
    Close,
}

#[uniffi::remote(Enum)]
pub enum PlanContextInput {
    Exclude { item_id: String },
    Restore { item_id: String },
    Pin { item_id: String },
    Promote { item_id: String },
}

#[uniffi::remote(Record)]
pub struct PlanContextActionView {
    pub label: String,
    pub intent: Intent,
}

#[uniffi::remote(Enum)]
pub enum ContextPreviewView {
    Loading,
    Visual { label: String, html: String },
    Image { label: String, image_key: String },
    Failed { message: String },
}

#[uniffi::remote(Record)]
pub struct PlanContextRowView {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub badges: Vec<ContextBadgeView>,
    pub own: bool,
    pub preview: Option<ContextPreviewView>,
    pub actions: Vec<PlanContextActionView>,
}

#[uniffi::remote(Record)]
pub struct PlanContextView {
    pub items: Vec<PlanContextRowView>,
    pub excluded: Vec<PlanContextRowView>,
    pub pinnable: Vec<PlanContextRowView>,
    pub empty_label: Option<String>,
    pub budget_label: Option<String>,
    pub budget_used: f32,
    pub budget_notes: Vec<String>,
    pub over_budget: bool,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ContextBadgeView {
    pub label: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct ContextRowView {
    pub id: String,
    pub title: String,
    pub source_label: String,
    pub detail: Option<String>,
    pub badges: Vec<ContextBadgeView>,
    pub problem: Option<String>,
    pub added_by: Option<String>,
    pub feeds_plans: bool,
    pub can_edit: bool,
    pub disabled_reason: Option<String>,
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub refresh_label: Option<String>,
    pub can_refresh: bool,
    pub can_cancel_refresh: bool,
    pub open: Option<ToolbarActionView>,
    pub preview: Option<ContextPreviewView>,
}

#[uniffi::remote(Record)]
pub struct ContextGroupView {
    pub kind: ContextKind,
    pub label: String,
    pub count: u32,
    pub add_label: String,
    pub empty_label: String,
    pub rows: Vec<ContextRowView>,
}

#[uniffi::remote(Record)]
pub struct ContextSourceChoiceView {
    pub source: ContextSourceKind,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct ContextChatChoiceView {
    pub id: String,
    pub title: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct ContextSheetView {
    pub seq: u64,
    pub heading: String,
    pub kind: ContextKind,
    pub loading: bool,
    pub sources: Vec<ContextSourceChoiceView>,
    pub source: ContextSourceKind,
    pub name: String,
    pub name_placeholder: String,
    pub body: String,
    pub url: String,
    pub url_status: Option<String>,
    pub repositories: Vec<RepositoryChoiceView>,
    pub repository_id: Option<String>,
    pub path: String,
    pub path_epoch: u64,
    pub path_matches: Vec<String>,
    pub chats: Vec<ContextChatChoiceView>,
    pub chats_label: Option<String>,
    pub shows_summary: bool,
    pub takes_image: bool,
    pub image_label: Option<String>,
    pub image_pending: bool,
    pub can_remove_image: bool,
    pub feeds_plans: bool,
    pub saving: bool,
    pub save_label: String,
    pub can_save: bool,
    pub save_disabled_reason: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ContextDeleteConfirmView {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
}

#[uniffi::remote(Record)]
pub struct ProjectContextView {
    pub groups: Vec<ContextGroupView>,
    pub count: Option<u32>,
    pub loading: bool,
    pub can_add: bool,
    pub add_disabled_reason: Option<String>,
    pub error: Option<String>,
    pub sheet: Option<ContextSheetView>,
    pub delete_confirm: Option<ContextDeleteConfirmView>,
}

#[uniffi::remote(Record)]
pub struct ContextAttachProjectView {
    pub id: String,
    pub name: String,
    pub badge: ProjectBadge,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct FeedbackSheetView {
    pub kind: FeedbackKind,
    pub heading: String,
    pub title: String,
    pub title_placeholder: String,
    pub body: String,
    pub body_placeholder: String,
    pub include_diagnostics: bool,
    pub diagnostics_preview: String,
    pub submitting: bool,
    pub can_submit: bool,
    pub can_investigate: bool,
    pub status: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ContextAttachView {
    pub heading: String,
    pub message: String,
    pub projects: Vec<ContextAttachProjectView>,
    pub empty_message: Option<String>,
    pub confirm_label: String,
    pub can_confirm: bool,
    pub confirm_disabled_reason: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ProjectSettingView {
    pub label: String,
    pub value: String,
    pub is_set: bool,
}

#[uniffi::remote(Record)]
pub struct ProjectSettingsView {
    pub heading: String,
    pub note: String,
    pub link_label: String,
    pub title_style: ProjectSettingView,
    pub commit_instructions: ProjectSettingView,
}

#[uniffi::remote(Record)]
pub struct ProjectDetailView {
    pub folders: ProjectFoldersView,
    pub project_id: String,
    pub name: String,
    pub badge: ProjectBadge,
    pub description: Option<String>,
    pub repositories: Vec<ProjectRepositoryRowView>,
    pub repositories_empty_label: Option<String>,
    pub linkable_repositories: Vec<RepositoryChoiceView>,
    pub can_link: bool,
    pub link_disabled_reason: Option<String>,
    pub plans: Vec<PlanRowView>,
    pub plan_groups: Vec<ProjectPlanGroupView>,
    pub completed_expanded: bool,
    pub settings: Option<ProjectSettingsView>,
    pub properties: Vec<PropertyRowView>,
    pub stepper: Option<StepperView>,
    pub toolbar_stepper: Option<ToolbarStepperView>,
    pub key_hints: Vec<ProjectKeyHintView>,
    pub selection: PlanSelectionView,
    pub setup: Option<ProjectSetupView>,
    pub tabs: Vec<UnderlineTabView>,
    pub tab: ProjectTab,
    pub threads: Option<ScopedChatsView>,
    pub context: Option<ProjectContextView>,
    pub toolbar: RouteToolbarView,
    pub delete_confirm: Option<ProjectDeleteConfirmView>,
    pub archive_confirm: Option<ProjectArchiveConfirmView>,
    pub pinned: bool,
    pub archived_label: Option<String>,
    pub can_new_plan: bool,
    pub new_plan_disabled_reason: Option<String>,
    pub plans_label: String,
    pub can_edit: bool,
    pub edit_disabled_reason: Option<String>,
    pub can_delete: bool,
    pub delete_disabled_reason: Option<String>,
    pub working: bool,
    pub loading: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

#[uniffi::remote(Enum)]
pub enum AvatarState {
    None,
    Current,
    Pending,
    Removed,
}

#[uniffi::remote(Record)]
pub struct SwatchView {
    pub color_hex: String,
    pub text_color_hex: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct ProjectEditorView {
    pub project_id: Option<String>,
    pub is_new: bool,
    pub name: String,
    pub description: String,
    pub title_style: String,
    pub title_style_max: u32,
    pub show_title_style: bool,
    pub commit_instructions: String,
    pub commit_instructions_max: u32,
    pub abbreviation: String,
    pub abbreviation_placeholder: String,
    pub color_hex: String,
    pub swatches: Vec<SwatchView>,
    pub custom_color: bool,
    pub badge: ProjectBadge,
    pub avatar: AvatarState,
    pub can_set_avatar: bool,
    pub can_remove_avatar: bool,
    pub avatar_note: Option<String>,
    pub name_error: Option<String>,
    pub abbreviation_error: Option<String>,
    pub color_error: Option<String>,
    pub avatar_error: Option<String>,
    pub can_save: bool,
    pub save_disabled_reason: Option<String>,
    pub saving: bool,
    pub stale: bool,
}

#[uniffi::remote(Enum)]
pub enum RepositoriesTab {
    All,
    InAProject,
    NoProject,
    Archived,
}

#[uniffi::remote(Enum)]
pub enum RepositoriesGroupBy {
    Owner,
    None,
}

#[uniffi::remote(Enum)]
pub enum RepositoriesSort {
    Name,
    Updated,
}

#[uniffi::remote(Enum)]
pub enum RepositoriesInput {
    SetTab {
        tab: RepositoriesTab,
    },
    SetFilter {
        text: String,
    },
    SetGroupBy {
        group_by: RepositoriesGroupBy,
    },
    SetSort {
        sort: RepositoriesSort,
    },
    AddToProject {
        repository_id: String,
        project_id: String,
    },
}

#[uniffi::remote(Enum)]
pub enum RepositoryTab {
    AgentSetup,
    Skills,
    Plans,
    Threads,
    Checkouts,
}

#[uniffi::remote(Enum)]
pub enum RepositoryDetailInput {
    SetTab { tab: RepositoryTab },
    Step { direction: StepDirection },
    AskDelete,
    CancelDelete,
    ShowMoreThreads,
    PullNow,
}

#[uniffi::remote(Record)]
pub struct RepositoriesTabView {
    pub tab: RepositoriesTab,
    pub label: String,
    pub count: u32,
    pub tone: Tone,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct RepositoriesGroupChoiceView {
    pub group_by: RepositoriesGroupBy,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct RepositoriesSortChoiceView {
    pub sort: RepositoriesSort,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct RepositoryKeyHintView {
    pub keys: String,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct RepositoryOpenWorkView {
    pub label: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct RepositoryCompactRowView {
    pub owner: Option<String>,
    pub name: String,
    pub open_work: Option<RepositoryOpenWorkView>,
    pub checkouts_label: Option<String>,
}

#[uniffi::remote(Record)]
pub struct RepositoryAddToProjectView {
    pub label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct RepositoryProjectChoiceView {
    pub project_id: String,
    pub name: String,
    pub badge: ProjectBadge,
}

#[uniffi::remote(Record)]
pub struct RepositoryRowView {
    pub id: String,
    pub name: String,
    pub owner: Option<String>,
    pub remote_url: Option<String>,
    pub default_branch: Option<String>,
    pub archived: bool,
    pub meta: String,
    pub open_work: Option<RepositoryOpenWorkView>,
    pub checkouts_label: Option<String>,
    pub checkout_count: u32,
    pub missing_checkout_count: u32,
    pub visible_projects: Vec<ProjectBadge>,
    pub more_projects: u32,
    pub project_names: Vec<String>,
    pub in_no_project: bool,
    pub add_to_project: Option<RepositoryAddToProjectView>,
    pub updated_label: Option<String>,
    pub updated_at_ms: Option<i64>,
    pub compact: RepositoryCompactRowView,
}

#[uniffi::remote(Record)]
pub struct RepositoryGroupView {
    pub label: String,
    pub show_header: bool,
    pub tone: Tone,
    pub count: u32,
    pub rows: Vec<RepositoryRowView>,
}

#[uniffi::remote(Record)]
pub struct RepositoryColumnsView {
    pub open_work: bool,
    pub default_branch: bool,
    pub checkouts: bool,
    pub projects: bool,
    pub updated: bool,
}

#[uniffi::remote(Record)]
pub struct RepositoriesView {
    pub rows: Vec<RepositoryRowView>,
    pub groups: Vec<RepositoryGroupView>,
    pub tabs: Vec<RepositoriesTabView>,
    pub tab: RepositoriesTab,
    pub filter: String,
    pub group_by: RepositoriesGroupBy,
    pub sort: RepositoriesSort,
    pub group_choices: Vec<RepositoriesGroupChoiceView>,
    pub sort_choices: Vec<RepositoriesSortChoiceView>,
    pub columns: RepositoryColumnsView,
    pub key_hints: Vec<RepositoryKeyHintView>,
    pub project_choices: Vec<RepositoryProjectChoiceView>,
    pub empty_message: Option<String>,
    pub add_actions: Vec<AddActionView>,
    pub add_primary: AddActionView,
    pub add_secondary: Vec<AddActionView>,
    pub empty_actions: Vec<AddActionView>,
    pub add: Option<AddRepositoryView>,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub filter_label: String,
    pub filter_placeholder: String,
    pub group_label: String,
    pub sort_label: String,
    pub tabs_label: String,
    pub archived_label: String,
    pub more_add_label: String,
    pub open_label: String,
}

#[uniffi::remote(Record)]
pub struct RepositoryTabView {
    pub tab: RepositoryTab,
    pub label: String,
    pub count: Option<u32>,
    pub selected: bool,
    pub placeholder: bool,
    pub placeholder_message: Option<String>,
}

#[uniffi::remote(Record)]
pub struct RepositoryPropertiesView {
    pub name: String,
    pub can_rename: bool,
    pub rename_disabled_reason: Option<String>,
    pub host: String,
    pub default_branch: Option<String>,
    pub issue_tracker: Option<String>,
    pub remote_url: Option<String>,
    pub can_copy_remote: bool,
    pub copy_remote_label: String,
    pub copy_remote_accessibility: String,
    pub copy_remote_name: String,
}

#[uniffi::remote(Record)]
pub struct RepositoryMetaItemView {
    pub text: String,
    pub mono: bool,
}

#[uniffi::remote(Record)]
pub struct RepositoryDetailLabelsView {
    pub archived: String,
    pub working: String,
    pub tabs: String,
    pub checkouts_title: String,
    pub checkouts_empty: String,
    pub in_use: String,
    pub plans_empty: Option<String>,
    pub rail: String,
    pub properties_title: String,
    pub name: String,
    pub rename: String,
    pub rename_field: String,
    pub save: String,
    pub host: String,
    pub default_branch: String,
    pub issue_tracker: String,
    pub projects_title: String,
    pub projects_empty: String,
    pub rail_checkouts_empty: String,
    pub archive: String,
    pub unarchive: String,
    pub delete: String,
    pub action_notes: Vec<String>,
}

#[uniffi::remote(Enum)]
pub enum AddAction {
    AddFolder,
    Clone,
    NewProject,
}

#[uniffi::remote(Record)]
pub struct AddActionView {
    pub action: AddAction,
    pub label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

/// What the user can do with the window's tabs: see `ot_app_core::WindowTabInput`.
#[uniffi::remote(Enum)]
pub enum WindowTabInput {
    New,
    Close { id: Option<String> },
    Select { id: String },
    SelectAt { position: u32 },
    Next,
    Previous,
    Reopen,
    Move { id: String, to: u32 },
    Open { target: TabTarget, background: bool },
    Pin { id: String },
    Unpin { id: String },
    ShowBeside { id: String },
    FocusPane { id: String },
    FocusOtherPane,
    EndSplit,
    Promote { id: String },
    SelectMore { id: String },
    SelectRange { id: String },
    CloseSelected,
    CloseOthers { id: String },
    ToggleMaximize,
}

/// Something a tab can be opened on: see `ot_app_core::TabTarget`.
#[uniffi::remote(Enum)]
pub enum TabTarget {
    Section {
        tab: Tab,
    },
    Plan {
        plan_id: String,
    },
    Task {
        plan_id: String,
        task_id: String,
    },
    Run {
        plan_id: String,
        run_id: Option<String>,
    },
    Thread {
        chat_id: Option<String>,
    },
    Automation {
        automation_id: String,
    },
    AutomationRun {
        automation_id: String,
        run_id: String,
    },
    Loop {
        stack_id: String,
    },
    Project {
        project_id: String,
    },
    Repository {
        repository_id: String,
    },
    Skill {
        name: String,
    },
    Issue {
        repository_id: String,
        key: String,
    },
    PullRequest {
        repository_id: String,
        number: u64,
    },
    ListedIssue {
        key: String,
    },
    Reference {
        id: String,
    },
    Link {
        url: String,
    },
    Browser {
        page_id: String,
    },
}

#[uniffi::remote(Enum)]
pub enum LoopsInput {
    StartLoop {
        plan_id: String,
    },
    SelectPlans {
        on: bool,
    },
    TogglePlanSelected {
        plan_id: String,
        title: String,
    },
    QueueSelected,
    ResumeLoop {
        loop_id: String,
    },
    RequestStopLoop {
        loop_id: String,
    },
    RequestStopChain {
        chain_id: String,
    },
    CancelStop,
    ConfirmStop {
        stop_children: bool,
    },
    DeleteLoop {
        loop_id: String,
    },
    SetAutoStartChildren {
        loop_id: String,
        on: bool,
    },
    DelegatePlan {
        parent_loop_id: String,
        plan_id: String,
    },
    DelegateChain {
        parent_loop_id: String,
        name: String,
        plan_ids: Vec<String>,
    },
    CreateChain {
        name: String,
        plan_ids: Vec<String>,
    },
    DeleteChain {
        chain_id: String,
    },
    Chain {
        chain_id: String,
        input: ChainInput,
    },
    ToggleRecent,
    SetMaxConcurrent {
        slots: u32,
    },
    SetFilterText {
        text: String,
    },
    SetFilterState {
        state: Option<StackFilterState>,
    },
    SetFilterScope {
        id: String,
    },
    ClearFilters,
    SelectStack {
        stack_id: String,
    },
    CloseStack,
    StepStack {
        delta: i32,
    },
    OpenAddSlot {
        stack_id: String,
        parent_plan_id: Option<String>,
    },
    CloseAddSlot,
    StackAction {
        stack_id: String,
        action: StackAction,
    },
}

#[uniffi::remote(Enum)]
pub enum ChainInput {
    Add {
        plan_id: String,
    },
    AddBefore {
        plan_id: String,
        before: String,
    },
    Remove {
        plan_id: String,
    },
    MoveUp {
        plan_id: String,
    },
    MoveDown {
        plan_id: String,
    },
    Move {
        plan_id: String,
        before: Option<String>,
    },
    SetStack {
        stack: bool,
    },
    SetSkipOnFailure {
        skip: bool,
    },
    SetKeepOrder {
        keep: bool,
    },
    SetDriver {
        driver: String,
    },
    SetModel {
        model: Option<String>,
    },
    SetEffort {
        effort: Option<String>,
    },
    Start,
    Pause,
    Retry {
        plan_id: String,
    },
    ClearFinished,
    AddUnder {
        plan_ids: Vec<String>,
        parent_plan_id: Option<String>,
    },
    SetParent {
        plan_id: String,
        parent_plan_id: Option<String>,
    },
}

#[uniffi::remote(Enum)]
pub enum LoopStateView {
    Paused,
    Waiting,
    Running,
    Done,
    Failed,
    Stopped,
}

#[uniffi::remote(Record)]
pub struct LoopActionView {
    pub label: String,
    pub enabled: bool,
    pub reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct LoopRowView {
    pub loop_id: String,
    pub plan_id: String,
    pub title: String,
    pub state: LoopStateView,
    pub status: String,
    pub tone: Tone,
    pub progress: Option<f32>,
    pub origin_label: Option<String>,
    pub settings_label: String,
    pub failure: Option<String>,
    pub run_id: Option<String>,
    pub attempts: u32,
    pub attempts_label: Option<String>,
    pub chain_name: Option<String>,
    pub auto_start_children: bool,
    pub children: u32,
    pub stop: LoopActionView,
    pub resume: Option<LoopActionView>,
    pub can_delete: bool,
    pub delegate: LoopActionView,
}

#[uniffi::remote(Record)]
pub struct ChainRowView {
    pub chain_id: String,
    pub name: String,
    pub phase: ChainPhase,
    pub status_label: Option<String>,
    pub tone: Tone,
    pub summary: String,
    pub origin_label: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum LoopNodeView {
    Loop { depth: u32, row: LoopRowView },
    Chain { depth: u32, chain: ChainRowView },
}

#[uniffi::remote(Record)]
pub struct LoopStopConfirmView {
    pub heading: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
    pub also_stop_children_label: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum ChainPhase {
    Building,
    Running,
    Pausing,
    Paused,
    Stopped,
}

#[uniffi::remote(Enum)]
pub enum ChainCardState {
    Queued,
    Running,
    Done,
    Failed,
    Skipped,
}

#[uniffi::remote(Record)]
pub struct ChainSegmentView {
    pub plan_id: String,
    pub weight: u32,
    pub progress: f32,
    pub state: ChainCardState,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct ChainCardView {
    pub plan_id: String,
    pub number: u32,
    pub title: String,
    pub state: ChainCardState,
    pub status: String,
    pub tone: Tone,
    pub stack_note: String,
    pub progress: Option<f32>,
    pub failure: Option<String>,
    pub pr_label: Option<String>,
    pub pr_url: Option<String>,
    pub run_id: Option<String>,
    pub reorderable: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub can_remove: bool,
    pub can_retry: bool,
}

#[uniffi::remote(Record)]
pub struct ChainSettingsView {
    pub stack: bool,
    pub skip_on_failure: bool,
    pub keep_order: bool,
    pub drivers: Vec<DriverChoiceView>,
    pub models: Vec<ChoiceView>,
    pub efforts: Vec<ChoiceView>,
    pub editable: bool,
    pub disabled_reason: Option<String>,
    pub summary: Vec<String>,
}

#[uniffi::remote(Record)]
pub struct ChainPanelView {
    pub chain_id: String,
    pub name: String,
    pub phase: ChainPhase,
    pub status_label: Option<String>,
    pub tone: Tone,
    pub summary: String,
    pub origin_label: Option<String>,
    pub plan_count: u32,
    pub task_count: u32,
    pub tasks_done: u32,
    pub segments: Vec<ChainSegmentView>,
    pub base_label: String,
    pub cards: Vec<ChainCardView>,
    pub drop_label: String,
    pub empty_hint: Option<String>,
    pub settings: ChainSettingsView,
    pub start: LoopActionView,
    pub pause: LoopActionView,
    pub stop: LoopActionView,
    pub can_clear_finished: bool,
    pub can_delete: bool,
    pub can_add: bool,
}

#[uniffi::remote(Record)]
pub struct LoopsView {
    pub loaded: bool,
    pub slots_used: u32,
    pub slots_total: u32,
    pub slots_label: String,
    pub slots_max: u32,
    pub waiting_label: Option<String>,
    pub tree: Vec<LoopNodeView>,
    pub empty_hint: Option<String>,
    pub recent: Vec<LoopRowView>,
    pub recent_open: bool,
    pub recent_label: String,
    pub chains: Vec<ChainPanelView>,
    pub confirm_stop: Option<LoopStopConfirmView>,
    pub keep_awake: Option<String>,
    pub busy: bool,
    pub can_create: bool,
    pub plan_choices: Vec<LoopPlanChoiceView>,
    pub groups: Vec<StackGroupView>,
    pub filters: LoopsFilterView,
    pub stacks_empty_hint: Option<String>,
    pub panel: Option<StackPanelView>,
    pub key_hints: Vec<ProjectKeyHintView>,
}

#[uniffi::remote(Enum)]
pub enum StackFilterState {
    NeedsYou,
    Running,
    NotStarted,
    Failed,
    Done,
}

#[uniffi::remote(Record)]
pub struct StackStatView {
    pub state: StackFilterState,
    pub label: String,
    pub count: u32,
    pub tone: Tone,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct LoopsScopeGroupView {
    pub heading: Option<String>,
    pub choices: Vec<ChoiceView>,
}

#[uniffi::remote(Record)]
pub struct LoopsFilterView {
    pub stats: Vec<StackStatView>,
    pub text: String,
    pub scopes: Vec<LoopsScopeGroupView>,
    pub active: bool,
    pub no_match: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum StackGroup {
    NeedsYou,
    Running,
    NotStarted,
    Recent,
}

#[uniffi::remote(Enum)]
pub enum StackNodeState {
    Queued,
    Held,
    Waiting,
    Running,
    Paused,
    Done,
    Failed,
    Skipped,
    Stopped,
}

#[uniffi::remote(Enum)]
pub enum StackNodeKind {
    Plan,
    Delegated,
}

#[uniffi::remote(Record)]
pub struct StackNodeView {
    pub key: String,
    pub kind: StackNodeKind,
    pub plan_id: Option<String>,
    pub loop_id: Option<String>,
    pub title: String,
    pub state: StackNodeState,
    pub status: String,
    pub tone: Tone,
    pub progress: Option<f32>,
    pub relation: String,
    pub failure: Option<String>,
    pub pr_label: Option<String>,
    pub pr_url: Option<String>,
    pub run_id: Option<String>,
    pub open_stack: Option<String>,
    pub can_stack_on: bool,
    pub can_move: bool,
    pub indent_parent: Option<String>,
    pub can_outdent: bool,
    pub outdent_parent: Option<String>,
    pub can_remove: bool,
    pub can_retry: bool,
    pub resume: Option<LoopActionView>,
}

#[uniffi::remote(Record)]
pub struct StackAddSlotView {
    pub parent_plan_id: Option<String>,
    pub label: String,
    pub open: bool,
    pub enabled: bool,
}

#[uniffi::remote(Enum)]
pub enum StackTreeItemView {
    Node(StackNodeView),
    AddSlot(StackAddSlotView),
}

#[uniffi::remote(Record)]
pub struct StackTreeRowView {
    pub depth: u32,
    pub last: bool,
    pub rails: Vec<bool>,
    pub has_children: bool,
    pub item: StackTreeItemView,
}

#[uniffi::remote(Record)]
pub struct StackCountsView {
    pub plans: u32,
    pub delegated: u32,
    pub running: u32,
    pub waiting: u32,
    pub queued: u32,
    pub held: u32,
    pub done: u32,
    pub failed: u32,
    pub label: String,
}

#[uniffi::remote(Enum)]
pub enum StackAction {
    Start,
    Restart,
    Pause,
    Stop,
    ClearFinished,
    Delete,
}

#[uniffi::remote(Record)]
pub struct StackActionView {
    pub action: StackAction,
    pub label: String,
    pub enabled: bool,
    pub reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct StackRowView {
    pub stack_id: String,
    pub name: String,
    pub group: StackGroup,
    pub selected: bool,
    pub plans: u32,
    pub branches: u32,
    pub delegated: u32,
    pub slots: u32,
    pub shape: String,
    pub status: String,
    pub tone: Tone,
    pub strip: Vec<StackNodeState>,
    pub origin_label: Option<String>,
}

#[uniffi::remote(Record)]
pub struct StackGroupView {
    pub group: StackGroup,
    pub label: String,
    pub count: u32,
    pub folded: bool,
    pub rows: Vec<StackRowView>,
}

#[uniffi::remote(Record)]
pub struct StackPanelView {
    pub stack_id: String,
    pub chain_id: Option<String>,
    pub name: String,
    pub group: StackGroup,
    pub status_label: String,
    pub tone: Tone,
    pub status: String,
    pub origin_label: Option<String>,
    pub counts: StackCountsView,
    pub base_label: String,
    pub rows: Vec<StackTreeRowView>,
    pub rules: Vec<String>,
    pub settings: Option<ChainSettingsView>,
    pub actions: Vec<StackActionView>,
    pub key_hints: Vec<ProjectKeyHintView>,
}

#[uniffi::remote(Record)]
pub struct LoopPlanChoiceView {
    pub plan_id: String,
    pub title: String,
    pub meta: String,
}

#[uniffi::remote(Enum)]
pub enum AddRepositoryInput {
    Open { action: AddAction },
    Close,
    FolderChosen { path: String },
    FolderPanelCancelled,
    BrowseTo { path: Option<String> },
    ConfirmInitialise,
    CancelInitialise,
    SelectForge { forge: Option<String> },
    SelectOwner { owner: Option<String> },
    SetDestination { text: String },
    SetQuery { text: String },
    PickRepository { owner: String, name: String },
    SetUrl { text: String },
    StartClone,
    CancelClone,
    OpenExisting,
    SetName { text: String },
    SetPrivate { private: bool },
    CreateProject,
    RetryPublish,
}

#[uniffi::remote(Enum)]
pub enum AddRepositoryView {
    AddFolder { view: AddFolderView },
    Clone { view: CloneView },
    NewProject { view: NewProjectView },
}

#[uniffi::remote(Record)]
pub struct AddFolderView {
    pub title: String,
    pub uses_panel: bool,
    pub panel_request: u64,
    pub browser: Option<FolderBrowserView>,
    pub initialise: Option<InitialiseView>,
    pub adding: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct FolderBrowserView {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<FolderEntryView>,
    pub empty_label: Option<String>,
    pub truncated: bool,
    pub truncated_label: Option<String>,
    pub loading: bool,
    pub choose_label: String,
    pub can_choose: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct FolderEntryView {
    pub name: String,
    pub path: String,
    pub hidden: bool,
    pub is_git_repository: bool,
    pub is_symlink: bool,
    pub registered_repository_id: Option<String>,
    pub note: Option<String>,
    pub error: Option<String>,
    pub can_open: bool,
}

#[uniffi::remote(Record)]
pub struct InitialiseView {
    pub path: String,
    pub file_count: u32,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

#[uniffi::remote(Record)]
pub struct ForgeTabView {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub reason: Option<String>,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct OwnerChoiceView {
    pub id: String,
    pub label: String,
    pub personal: bool,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct CloneView {
    pub title: String,
    pub forges: Vec<ForgeTabView>,
    pub forges_loading: bool,
    pub forge: Option<String>,
    pub all_owners_label: String,
    pub owners: Vec<OwnerChoiceView>,
    pub owner: Option<String>,
    pub query: String,
    pub results: Vec<RemoteRepositoryRowView>,
    pub results_loading: bool,
    pub results_message: Option<String>,
    pub url: String,
    pub destination: String,
    pub destination_is_default: bool,
    pub clone_label: String,
    pub can_clone: bool,
    pub clone_disabled_reason: Option<String>,
    pub progress: Option<CloneProgressView>,
    pub already: Option<AlreadyClonedView>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct RemoteRepositoryRowView {
    pub owner: String,
    pub name: String,
    pub full_name: String,
    pub private: bool,
    pub visibility_label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct CloneProgressView {
    pub phase: String,
    pub percent: Option<u8>,
    pub output: Vec<String>,
    pub can_cancel: bool,
    pub cancelling: bool,
    pub failed: bool,
}

#[uniffi::remote(Record)]
pub struct AlreadyClonedView {
    pub repository_id: String,
    pub path: String,
    pub message: String,
    pub open_label: String,
}

#[uniffi::remote(Record)]
pub struct NewProjectView {
    pub title: String,
    pub name: String,
    pub destination: String,
    pub destination_is_default: bool,
    pub forges: Vec<ForgeTabView>,
    pub forges_loading: bool,
    pub forge: Option<String>,
    pub no_remote_label: String,
    pub owners: Vec<OwnerChoiceView>,
    pub owners_loading: bool,
    pub owner: Option<String>,
    pub private: bool,
    pub private_label: String,
    pub create_label: String,
    pub can_create: bool,
    pub create_disabled_reason: Option<String>,
    pub creating: bool,
    pub incomplete: Option<PublishIncompleteView>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PublishIncompleteView {
    pub repository_id: String,
    pub message: String,
    pub finished: Vec<String>,
    pub failed: String,
    pub web_url: Option<String>,
    pub retry_label: String,
    pub can_retry: bool,
    pub retrying: bool,
    pub open_label: String,
}

#[uniffi::remote(Enum)]
pub enum PublishInput {
    Open,
    Close,
    SelectForge { forge: String },
    SelectOwner { owner: Option<String> },
    SetName { text: String },
    SetPrivate { private: bool },
    Submit,
}

#[uniffi::remote(Record)]
pub struct PublishView {
    pub button_label: String,
    pub open: bool,
    pub title: String,
    pub forges: Vec<ForgeTabView>,
    pub forges_loading: bool,
    pub forge: Option<String>,
    pub owners: Vec<OwnerChoiceView>,
    pub owners_loading: bool,
    pub owner: Option<String>,
    pub name: String,
    pub private: bool,
    pub private_label: String,
    pub submit_label: String,
    pub can_submit: bool,
    pub submit_disabled_reason: Option<String>,
    pub publishing: bool,
    pub incomplete: Option<PublishIncompleteView>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct CheckoutRowView {
    pub id: String,
    pub name: String,
    pub path: String,
    pub kind_label: String,
    pub branch: Option<String>,
    pub branch_label: Option<String>,
    pub rail_detail: String,
    pub busy: bool,
    pub can_make_primary: bool,
    pub make_primary_shown: bool,
    pub make_primary_disabled_reason: Option<String>,
    pub make_primary_label: String,
}

#[uniffi::remote(Record)]
pub struct RepositoryPullView {
    pub title: String,
    pub result: String,
    pub tone: Tone,
    pub note: Option<String>,
    pub automatic_label: String,
    pub pull_label: String,
    pub can_pull: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct RepositoryDetailView {
    pub repository_id: String,
    pub name: String,
    pub owner: Option<String>,
    pub remote_url: Option<String>,
    pub default_branch: Option<String>,
    pub archived: bool,
    pub checkouts: Vec<CheckoutRowView>,
    pub busy: bool,
    pub busy_label: Option<String>,
    pub projects: Vec<ProjectRefView>,
    pub can_rename: bool,
    pub rename_disabled_reason: Option<String>,
    pub can_archive: bool,
    pub archive_disabled_reason: Option<String>,
    pub can_unarchive: bool,
    pub unarchive_disabled_reason: Option<String>,
    pub can_delete: bool,
    pub delete_disabled_reason: Option<String>,
    pub working: bool,
    pub loading: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub mcp: McpRepositoryView,
    pub actions: ActionsSettingsView,
    pub loop_validation: LoopValidationView,
    pub browser_sites: RepositoryBrowserView,
    pub project_config: ProjectConfigView,
    pub hosts: Option<RepositoryHostsView>,
    pub pull: Option<RepositoryPullView>,
    pub publish: Option<PublishView>,
    pub tab: RepositoryTab,
    pub tabs: Vec<RepositoryTabView>,
    pub plans: Vec<PlanRowView>,
    pub threads: ScopedChatsView,
    pub properties: RepositoryPropertiesView,
    pub stepper: Option<StepperView>,
    pub toolbar_stepper: Option<ToolbarStepperView>,
    pub key_hints: Vec<RepositoryKeyHintView>,
    pub toolbar: RouteToolbarView,
    pub delete_confirm: Option<RepositoryDeleteConfirmView>,
    pub skills: RepositorySkillsView,
    pub skills_card: SkillsCardView,
    pub skill: Option<RepositorySkillDetailView>,
    pub meta: Vec<RepositoryMetaItemView>,
    pub labels: RepositoryDetailLabelsView,
}

// The Skills list and a skill's page: see `ot_app_core::skill_library`.

#[uniffi::remote(Enum)]
pub enum SkillRange {
    Week,
    Month,
    Quarter,
}

#[uniffi::remote(Record)]
pub struct SkillRangeChoiceView {
    pub range: SkillRange,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Enum)]
pub enum SkillLibraryInput {
    SetRange {
        range: SkillRange,
    },
    SetTab {
        tab: SkillLibraryTab,
    },
    SetFilter {
        text: String,
    },
    SetChip {
        chip: SkillChip,
        key: Option<String>,
    },
    SetGroupBy {
        group_by: SkillLibraryGroupBy,
    },
    SetSort {
        sort: SkillLibrarySort,
    },
    Open {
        name: String,
    },
    Step {
        direction: StepDirection,
    },
    SetHidden {
        name: String,
        hidden: bool,
    },
    RevealInFinder {
        name: String,
    },
    OpenInEditor {
        name: String,
    },
    SetPageTab {
        tab: SkillPageTab,
    },
    ShowMoreCalls,
    SetHiddenIn {
        repository_id: String,
        hidden: bool,
    },
    RevealCopy {
        path: String,
    },
    OpenCopyInEditor {
        path: String,
    },
    SelectFile {
        path: String,
    },
    SetRendered {
        rendered: bool,
    },
    CompareCopies {
        path: String,
    },
    CompareFile {
        file: String,
    },
    CloseComparison,
    StartThread {
        name: String,
    },
}

#[uniffi::remote(Enum)]
pub enum SkillChip {
    Agent,
    Repository,
    Path,
}

#[uniffi::remote(Record)]
pub struct SkillChipView {
    pub chip: SkillChip,
    pub label: String,
    pub value: Option<String>,
    pub choices: Vec<SkillChipChoiceView>,
}

#[uniffi::remote(Record)]
pub struct SkillChipChoiceView {
    pub key: Option<String>,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Enum)]
pub enum SkillLibraryTab {
    All,
    Called,
    NeverCalled,
    WorthALook,
    Hidden,
}

#[uniffi::remote(Enum)]
pub enum SkillLibraryGroupBy {
    Source,
    None,
}

#[uniffi::remote(Enum)]
pub enum SkillLibrarySort {
    MostCalled,
    LastCalled,
    Name,
}

#[uniffi::remote(Record)]
pub struct SkillLibraryTabView {
    pub tab: SkillLibraryTab,
    pub label: String,
    pub count: Option<u32>,
    pub tone: Tone,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct SkillLibraryGroupChoiceView {
    pub group_by: SkillLibraryGroupBy,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct SkillLibrarySortChoiceView {
    pub sort: SkillLibrarySort,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct SkillFlagView {
    pub label: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct SkillAgentBadgeView {
    pub key: String,
    pub label: String,
    pub color_token: String,
}

#[uniffi::remote(Enum)]
pub enum SkillCallsView {
    Loading,
    Unavailable {
        message: String,
    },
    Never {
        label: String,
    },
    Called {
        calls: String,
        bar: ProportionBar,
        bar_label: String,
    },
}

#[uniffi::remote(Record)]
pub struct SkillLibraryRowView {
    pub name: String,
    pub description: Option<String>,
    pub hidden: bool,
    pub state_label: String,
    pub flag: Option<SkillFlagView>,
    pub attention_reason: Option<String>,
    pub location: String,
    pub agents: Vec<SkillAgentBadgeView>,
    pub agents_label: String,
    pub calls: SkillCallsView,
    pub last_called: String,
    pub can_hide: bool,
}

#[uniffi::remote(Record)]
pub struct SkillLibraryGroupView {
    pub label: String,
    pub show_header: bool,
    pub count: u32,
    pub path_hint: String,
    pub rows: Vec<SkillLibraryRowView>,
}

#[uniffi::remote(Record)]
pub struct SkillOutcomeRowView {
    pub key: String,
    pub label: String,
    pub count: u32,
    pub share_label: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct SkillCountView {
    pub key: String,
    pub label: String,
    pub count: u32,
}

#[uniffi::remote(Record)]
pub struct SkillAgentCountView {
    pub agent: SkillAgentBadgeView,
    pub count: u32,
}

#[uniffi::remote(Record)]
pub struct SkillAttentionView {
    pub name: String,
    pub reason: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct SkillLibraryInspectorView {
    pub calls_heading: String,
    pub calls: Option<String>,
    pub succeeded: Option<String>,
    pub detail: Option<String>,
    pub message: Option<String>,
    pub outcomes_heading: String,
    pub outcome_bar: Option<ProportionBar>,
    pub outcome_bar_label: String,
    pub outcomes: Vec<SkillOutcomeRowView>,
    pub paths_heading: String,
    pub paths: Vec<SkillCountView>,
    pub agents: Vec<SkillAgentCountView>,
    pub attention_heading: String,
    pub attention: Vec<SkillAttentionView>,
    pub notes: Vec<String>,
}

#[uniffi::remote(Record)]
pub struct SkillLibraryView {
    pub range: SkillRange,
    pub ranges: Vec<SkillRangeChoiceView>,
    pub tab: SkillLibraryTab,
    pub tabs: Vec<SkillLibraryTabView>,
    pub chips: Vec<SkillChipView>,
    pub filter: String,
    pub filter_label: String,
    pub filter_placeholder: String,
    pub group_by: SkillLibraryGroupBy,
    pub group_label: String,
    pub group_choices: Vec<SkillLibraryGroupChoiceView>,
    pub sort: SkillLibrarySort,
    pub sort_label: String,
    pub sort_choices: Vec<SkillLibrarySortChoiceView>,
    pub groups: Vec<SkillLibraryGroupView>,
    pub empty_message: Option<String>,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub loading: bool,
    pub stale: bool,
    pub inspector: SkillLibraryInspectorView,
    pub key_hints: Vec<RepositoryKeyHintView>,
    pub footer: String,
}

#[uniffi::remote(Enum)]
pub enum SkillPageTab {
    Activity,
    SkillMd,
    Files,
    Calls,
    Repositories,
}

#[uniffi::remote(Record)]
pub struct SkillPageTabView {
    pub tab: SkillPageTab,
    pub label: String,
    pub count: Option<u32>,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct SkillPageMetaView {
    pub text: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct SkillTileView {
    pub key: String,
    pub label: String,
    pub value: String,
    pub detail: Option<String>,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct SkillLegendView {
    pub key: String,
    pub label: String,
    pub count: u32,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct SkillDaySegmentView {
    pub key: String,
    pub offset: f64,
    pub height: f64,
}

#[uniffi::remote(Record)]
pub struct SkillDayBarView {
    pub label: String,
    pub calls: u32,
    pub segments: Vec<SkillDaySegmentView>,
}

#[uniffi::remote(Record)]
pub struct SkillChartView {
    pub title: String,
    pub legend: Vec<SkillLegendView>,
    pub days: Vec<SkillDayBarView>,
    pub axis_labels: Vec<String>,
    pub label: String,
    pub message: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SkillCallRowView {
    pub id: String,
    pub outcome: String,
    pub outcome_label: String,
    pub outcome_tone: Tone,
    pub title: String,
    pub note: Option<String>,
    pub open: Option<Intent>,
    pub repository: Option<String>,
    pub agent: SkillAgentBadgeView,
    pub path_label: String,
    pub called: String,
}

#[uniffi::remote(Record)]
pub struct SkillActivityView {
    pub tiles: Vec<SkillTileView>,
    pub chart: SkillChartView,
    pub calls_heading: String,
    pub calls: Vec<SkillCallRowView>,
    pub calls_message: Option<String>,
    pub all_calls_label: Option<String>,
    pub notes: Vec<String>,
}

#[uniffi::remote(Record)]
pub struct SkillCallsTabView {
    pub rows: Vec<SkillCallRowView>,
    pub message: Option<String>,
    pub show_more_label: Option<String>,
    pub can_show_more: bool,
    pub loading_more: bool,
    pub error: Option<String>,
    pub offline_label: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SkillRepositoryRowView {
    pub path: String,
    pub label: String,
    pub shown: bool,
    pub state_label: String,
    pub calls: Option<String>,
    pub difference: Option<String>,
    pub difference_tone: Tone,
    pub can_compare: bool,
    pub repository_id: Option<String>,
    pub toggle_label: Option<String>,
    pub toggle_disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SkillRepositoriesView {
    pub rows: Vec<SkillRepositoryRowView>,
    pub message: Option<String>,
    pub offline_label: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SkillLocationView {
    pub label: String,
    pub shown: bool,
    pub state_label: String,
    pub calls: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SkillCopyDifferenceView {
    pub path: String,
    pub note: String,
    pub compare_label: String,
    pub compare_disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SkillComparedFileView {
    pub path: String,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct SkillCompareView {
    pub heading: String,
    pub files: Vec<SkillComparedFileView>,
    pub file: String,
    pub additions: u32,
    pub deletions: u32,
    pub hunks: Vec<DiffHunkView>,
    pub message: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SkillAgentUsageView {
    pub agent: SkillAgentBadgeView,
    pub calls: u32,
    pub share_label: String,
    pub bar: ProportionBar,
    pub bar_label: String,
}

#[uniffi::remote(Record)]
pub struct SkillFileView {
    pub path: String,
    pub detail: String,
}

#[uniffi::remote(Record)]
pub struct SkillPageInspectorView {
    pub locations_heading: String,
    pub shown_label: String,
    pub hidden_label: String,
    pub can_hide: bool,
    pub hide_disabled_reason: Option<String>,
    pub locations: Vec<SkillLocationView>,
    pub differ_note: Option<String>,
    pub differences: Vec<SkillCopyDifferenceView>,
    pub agents_heading: String,
    pub agents: Vec<SkillAgentUsageView>,
    pub paths_heading: String,
    pub paths: Vec<SkillCountView>,
    pub files_heading: String,
    pub files: Vec<SkillFileView>,
    pub files_note: Option<String>,
    pub keys: Vec<PropertyRowView>,
}

#[uniffi::remote(Record)]
pub struct SkillPageView {
    pub name: String,
    pub description: Option<String>,
    pub hidden: bool,
    pub state_label: String,
    pub state_tone: Tone,
    pub meta: Vec<SkillPageMetaView>,
    pub empty_message: Option<String>,
    pub tab: SkillPageTab,
    pub tabs: Vec<SkillPageTabView>,
    pub ranges: Vec<SkillRangeChoiceView>,
    pub activity: SkillActivityView,
    pub calls: SkillCallsTabView,
    pub repositories: SkillRepositoriesView,
    pub reader: Option<SkillReaderView>,
    pub reader_message: Option<String>,
    pub inspector: SkillPageInspectorView,
    pub compare: Option<SkillCompareView>,
    pub stepper: Option<StepperView>,
    pub toolbar: RouteToolbarView,
    pub stale: bool,
}

#[uniffi::remote(Record)]
pub struct SkillReaderView {
    pub frontmatter: Vec<SkillFieldView>,
    pub files: Vec<SkillFileRowView>,
    pub files_note: Option<String>,
    pub content: SkillContentView,
}

#[uniffi::remote(Enum)]
pub enum RepositorySkillsInput {
    SetFilter { text: String },
    SetHiddenOnly { hidden_only: bool },
    Rescan,
    Open { path: String },
    Step { direction: StepDirection },
    SelectFile { path: String },
    SetRendered { rendered: bool },
    CopyPath,
    RevealInFinder,
    OpenInEditor,
    BackToList,
    BackToRepository,
}

#[uniffi::remote(Enum)]
pub enum SkillGroupKind {
    Repository,
    Mac,
    Plugins,
    NotFound,
}

#[uniffi::remote(Enum)]
pub enum SkillContentKind {
    Loading,
    Failed,
    Markdown,
    Source,
    TooLarge,
    NotPreviewable,
}

#[uniffi::remote(Record)]
pub struct SkillRowView {
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    pub found: bool,
    pub loaded: bool,
    pub state_label: String,
    pub note: Option<String>,
    pub note_tone: Tone,
    pub options: Vec<SkillChoiceView>,
    pub repository_id: String,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub current: bool,
}

#[uniffi::remote(Record)]
pub struct SkillGroupView {
    pub kind: SkillGroupKind,
    pub label: String,
    pub count: u32,
    pub path_hint: String,
    pub rows: Vec<SkillRowView>,
}

#[uniffi::remote(Record)]
pub struct SkillsSummaryView {
    pub loaded: u32,
    pub hidden_here: u32,
    pub hidden_in_settings: u32,
    pub total: u32,
    pub headline: String,
    pub rows: Vec<PropertyRowView>,
}

#[uniffi::remote(Record)]
pub struct SkillSourceView {
    pub path: String,
    pub detail: String,
}

#[uniffi::remote(Record)]
pub struct RepositorySkillsView {
    pub repository_id: String,
    pub loading: bool,
    pub error: Option<String>,
    pub empty_message: Option<String>,
    pub filter: String,
    pub filter_placeholder: String,
    pub hidden_only: bool,
    pub hidden_only_label: String,
    pub rescan_label: String,
    pub can_rescan: bool,
    pub summary: SkillsSummaryView,
    pub groups: Vec<SkillGroupView>,
    pub sources_heading: String,
    pub sources: Vec<SkillSourceView>,
    pub scanned_note: Option<String>,
    pub settings_action: ToolbarActionView,
    pub key_hints: Vec<PropertyRowView>,
}

#[uniffi::remote(Record)]
pub struct SkillsCardView {
    pub title: String,
    pub headline: Option<String>,
    pub detail: Option<String>,
    pub hidden_detail: Option<String>,
    pub message: Option<String>,
    pub action_label: String,
}

#[uniffi::remote(Record)]
pub struct SkillSourceLineView {
    pub number: u32,
    pub text: String,
}

#[uniffi::remote(Record)]
pub struct SkillModeChoiceView {
    pub rendered: bool,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct SkillContentView {
    pub kind: SkillContentKind,
    pub path: String,
    pub header: String,
    pub is_other_file: bool,
    pub back_label: Option<String>,
    pub markdown: Option<Document>,
    pub source_lines: Vec<SkillSourceLineView>,
    pub rendered: bool,
    pub modes: Vec<SkillModeChoiceView>,
    pub notice: Option<String>,
    pub notice_action_label: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SkillFileRowView {
    pub path: String,
    pub detail: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct SkillFieldView {
    pub key: String,
    pub value: String,
}

#[uniffi::remote(Record)]
pub struct SkillChoiceBlockView {
    pub heading: String,
    pub name: String,
    pub repository_id: String,
    pub options: Vec<SkillChoiceView>,
    pub explanation: String,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct RepositorySkillDetailView {
    pub repository_id: String,
    pub path: String,
    pub name: String,
    pub loaded: bool,
    pub state_label: String,
    pub state_tone: Tone,
    pub source_label: String,
    pub folder_label: String,
    pub slash_label: String,
    pub files_label: String,
    pub rail: Vec<SkillGroupView>,
    pub rail_heading: String,
    pub frontmatter: Vec<SkillFieldView>,
    pub choice: SkillChoiceBlockView,
    pub properties_heading: String,
    pub properties: Vec<PropertyRowView>,
    pub files_heading: String,
    pub files: Vec<SkillFileRowView>,
    pub files_note: Option<String>,
    pub content: SkillContentView,
    pub loading: bool,
    pub error: Option<String>,
    pub stepper: Option<StepperView>,
    pub toolbar: RouteToolbarView,
    pub key_hints: Vec<PropertyRowView>,
}

#[uniffi::remote(Record)]
pub struct RepositoryDeleteConfirmView {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

#[uniffi::remote(Record)]
pub struct DockView {
    pub chat_id: Option<String>,
    pub finding: bool,
    pub error: Option<String>,
    pub thread: Option<ChatView>,
    pub subject_label: String,
    pub has_subject: bool,
    pub expanded: bool,
    pub message_count: u32,
    pub messages_label: String,
    pub last_reply: Option<String>,
    pub chat_is_tab: bool,
    pub on_chat_tab: bool,
}

#[uniffi::remote(Record)]
pub struct TaskDetailView {
    pub plan_id: String,
    pub task_id: String,
    pub plan_title: String,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
    pub is_active: bool,
    pub position: String,
    pub description: Option<String>,
    pub description_doc: Option<Document>,
    pub references: Vec<ReferenceView>,
    pub summary: Option<String>,
    pub category: Option<String>,
    pub assignee: Option<String>,
    pub wave: Option<i64>,
    pub skill: Option<String>,
    pub requirements: Vec<String>,
    pub parent_task_id: Option<String>,
    pub parent_task_title: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub completed_at_ms: Option<i64>,
    pub previous_task_id: Option<String>,
    pub next_task_id: Option<String>,
    pub loading: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub inspector_open: bool,
    pub dock: DockView,
    pub stalled: bool,
    pub meta: Vec<String>,
    pub progress_label: String,
    pub progress: f32,
    pub rail: RailView,
    pub rail_open: bool,
    pub stepper: Option<StepperView>,
    pub requirements_empty: String,
    pub builds_on: Vec<TaskRefView>,
    pub builds_on_empty: String,
    pub panel: TaskPanelView,
    pub properties: Vec<PropertyRowView>,
    pub keys: Vec<PropertyRowView>,
}

#[uniffi::remote(Record)]
pub struct TaskRefView {
    pub id: String,
    pub number: u32,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
}

#[uniffi::remote(Enum)]
pub enum TaskTab {
    Output,
    Changes,
    Summary,
    Messages,
}

#[uniffi::remote(Record)]
pub struct TaskMessageView {
    pub kind_label: String,
    pub body: String,
    pub created_at_ms: i64,
    pub delivered_at_ms: Option<i64>,
}

#[uniffi::remote(Record)]
pub struct PanelNoticeView {
    pub title: String,
    pub message: String,
    pub tone: Tone,
    pub action: Option<ToolbarActionView>,
}

#[uniffi::remote(Enum)]
pub enum TaskChangesInput {
    SelectCommit { sha: String },
    Review { input: ChangesInput },
    EditComment { id: String },
    CancelEdit,
    DeleteComment { id: String },
    Send,
    Approve,
}

#[uniffi::remote(Record)]
pub struct TaskReviewBarView {
    pub state_label: Option<String>,
    pub tone: Tone,
    pub note: Option<String>,
    pub reply: Option<String>,
    pub send_label: String,
    pub show_send: bool,
    pub can_send: bool,
    pub send_disabled_reason: Option<String>,
    pub show_approve: bool,
    pub can_approve: bool,
    pub approve_disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct TaskCommitView {
    pub sha: String,
    pub label: String,
    pub at_ms: i64,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct TaskChangesView {
    pub loading: bool,
    pub error: Option<String>,
    pub empty_message: Option<String>,
    pub commits: Vec<TaskCommitView>,
    pub commit_label: Option<String>,
    pub drafts_label: Option<String>,
    pub bar: Option<TaskReviewBarView>,
    pub note: Option<String>,
    pub review: Option<ChangesReviewView>,
}

#[uniffi::remote(Record)]
pub struct TaskPanelView {
    pub tab: TaskTab,
    pub tabs: Vec<UnderlineTabView>,
    pub loading: bool,
    pub output: Vec<OutputLineView>,
    pub output_hidden: u32,
    pub output_notice: Option<PanelNoticeView>,
    pub changes: TaskChangesView,
    pub summary: Option<String>,
    pub screenshots: Vec<TaskScreenshotView>,
    pub messages: Vec<TaskMessageView>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct TaskScreenshotView {
    pub image_key: String,
    pub name: String,
    pub path: String,
    pub recorded_at_ms: i64,
    pub loaded: bool,
    pub failed: bool,
}

#[uniffi::remote(Record)]
pub struct TaskRowView {
    pub id: String,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
    pub is_active: bool,
}

#[uniffi::remote(Record)]
pub struct RailView {
    pub groups: Vec<RailGroupView>,
}

#[uniffi::remote(Record)]
pub struct RailGroupView {
    pub header: Option<String>,
    pub note: Option<String>,
    pub rows: Vec<RailRowView>,
}

#[uniffi::remote(Record)]
pub struct RailRowView {
    pub id: String,
    pub tone: Tone,
    pub icon: Option<IssueStateIcon>,
    pub key: String,
    pub title: String,
    pub status: Option<String>,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct FactView {
    pub label: String,
    pub value: String,
    pub detail: Option<String>,
    pub muted: bool,
    pub tone: Tone,
    pub mono: bool,
    pub url: Option<String>,
    pub copy: Option<CopyFactView>,
}

#[uniffi::remote(Record)]
pub struct CopyFactView {
    pub head: String,
    pub tail: String,
    pub intent: Intent,
}

#[uniffi::remote(Record)]
pub struct LineSegmentView {
    pub text: String,
    pub hit: bool,
}

#[uniffi::remote(Record)]
pub struct OutputLineView {
    pub segments: Vec<LineSegmentView>,
}

#[uniffi::remote(Record)]
pub struct BlockNoticeView {
    pub title: String,
    pub message: String,
    pub tone: Tone,
    pub action: Option<ToolbarActionView>,
}

#[uniffi::remote(Record)]
pub struct OutputBlockView {
    pub task_id: Option<String>,
    pub heading: String,
    pub status_label: Option<String>,
    pub tone: Tone,
    pub is_active: bool,
    pub lines: Vec<OutputLineView>,
    pub empty_label: Option<String>,
    pub notice: Option<BlockNoticeView>,
}

/// One raced candidate's score on the run screen.
#[uniffi::remote(Record)]
pub struct RaceCandidateView {
    pub label: String,
    pub outcome: String,
    pub outcome_tone: Tone,
    pub validation: String,
    pub validation_tone: Tone,
    pub diff: String,
    pub cost: String,
    pub time: String,
    pub winner: bool,
}

/// One raced task: its candidates and the verdict.
#[uniffi::remote(Record)]
pub struct RaceView {
    pub task_id: Option<String>,
    pub heading: String,
    pub verdict: String,
    pub verdict_tone: Tone,
    pub detail: Option<String>,
    pub cost: String,
    pub candidates: Vec<RaceCandidateView>,
}

/// One driver/model's win rate and cost over the plan's races.
#[uniffi::remote(Record)]
pub struct DriverStatView {
    pub label: String,
    pub entered: u32,
    pub wins: u32,
    pub win_rate: String,
    pub cost: String,
    pub average_cost: String,
}

/// The races of a run and the drivers' totals.
#[uniffi::remote(Record)]
pub struct RacesView {
    pub races: Vec<RaceView>,
    pub drivers: Vec<DriverStatView>,
    pub summary: String,
}

#[uniffi::remote(Record)]
pub struct RunView {
    pub plan_id: String,
    pub run_id: Option<String>,
    pub title: String,
    pub subtitle: String,
    pub progress: f32,
    pub run_status_label: String,
    pub run_tone: Tone,
    pub run_detail: Option<String>,
    pub billed_account: Option<String>,
    pub is_running: bool,
    pub tasks: Vec<TaskRowView>,
    pub facts: Vec<FactView>,
    pub rail: RailView,
    pub rail_open: bool,
    pub task_only: bool,
    pub task_scope_label: String,
    pub can_scope_task: bool,
    pub find: String,
    pub find_matches: u64,
    pub follow: bool,
    pub blocks: Vec<OutputBlockView>,
    pub races: RacesView,
    pub output_message: Option<String>,
    pub log_lines: Vec<String>,
    pub log_hidden: u64,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub can_start: bool,
    pub start_disabled_reason: Option<String>,
    pub can_cancel: bool,
    pub cancel_disabled_reason: Option<String>,
    pub close_out: Option<CloseOutView>,
    pub recover: Option<RecoverView>,
    pub is_live: bool,
    pub stale: bool,
    pub loading: bool,
    pub agent_tabs: AgentTabsView,
}

/// The confirmation before a run left open is closed out.
#[uniffi::remote(Record)]
pub struct CloseOutView {
    pub heading: String,
    pub message: String,
    pub choices: Vec<ToolbarActionView>,
    pub cancel_label: String,
    pub closing: bool,
}

/// The dialog that marks a failed run recovered by hand.
#[uniffi::remote(Record)]
pub struct RecoverView {
    pub heading: String,
    pub message: String,
    pub label: String,
    pub placeholder: String,
    pub draft: String,
    pub error: Option<String>,
    pub confirm_label: String,
    pub can_confirm: bool,
    pub confirm_disabled_reason: Option<String>,
    pub cancel_label: String,
    pub recovering: bool,
}

#[uniffi::remote(Record)]
pub struct SearchHitView {
    pub source: SourceKind,
    pub source_label: String,
    pub id: String,
    pub title: String,
    pub snippet: String,
    pub plan_id: Option<String>,
    pub task_id: Option<String>,
    pub chat_id: Option<String>,
    pub project_id: Option<String>,
    pub can_open: bool,
    pub archived: bool,
}

#[uniffi::remote(Record)]
pub struct SearchGroupView {
    pub source: SourceKind,
    pub label: String,
    pub hits: Vec<SearchHitView>,
}

#[uniffi::remote(Record)]
pub struct SearchView {
    pub query: String,
    pub searching: bool,
    pub can_search: bool,
    pub offline_reason: Option<String>,
    pub groups: Vec<SearchGroupView>,
    pub hit_count: u32,
    pub lexical_notice: Option<String>,
    pub model_download: Option<ModelDownloadView>,
    pub empty_message: Option<String>,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub stale: bool,
    pub include_archived: bool,
}

// The usage screen (plan ed3dae8b) and the chart models it carries (`ot-charts`). The charts are
// unit-viewport geometry: both UIs draw the same `PathCommand`s.

#[uniffi::remote(Enum)]
pub enum PullRequestStateFilter {
    Open,
    Merged,
    Closed,
    All,
}

#[uniffi::remote(Enum)]
pub enum PullRequestChecksState {
    Passing,
    Failing,
    Pending,
}

#[uniffi::remote(Enum)]
pub enum PullRequestSort {
    Updated,
    Created,
    Number,
    Title,
}

#[uniffi::remote(Enum)]
pub enum PullRequestSortOrder {
    Descending,
    Ascending,
}

#[uniffi::remote(Enum)]
pub enum PullRequestsInput {
    Refresh,
    LoadMore,
    RetryFailed,
    DismissFailures,
    SetState {
        state: PullRequestStateFilter,
    },
    SetAuthor {
        login: Option<String>,
    },
    SetReviewRequested {
        login: Option<String>,
    },
    ToggleRepository {
        repository_id: String,
    },
    ClearRepositories,
    SetChecks {
        checks: Option<PullRequestChecksState>,
    },
    SetSort {
        sort: PullRequestSort,
        order: PullRequestSortOrder,
    },
    QueryCommitted {
        text: String,
    },
    ClearFilters,
    PickView {
        id: Option<String>,
    },
    StartSave,
    StartRename {
        id: String,
    },
    NameChanged {
        text: String,
    },
    CommitName,
    CancelName,
    UpdateView,
    DeleteView {
        id: String,
    },
    MoveView {
        id: String,
        later: bool,
    },
}

#[uniffi::remote(Record)]
pub struct PullRequestMenuOption {
    pub label: String,
    pub selected: bool,
    pub input: PullRequestsInput,
}

#[uniffi::remote(Record)]
pub struct PullRequestMenuView {
    pub id: String,
    pub label: String,
    pub options: Vec<PullRequestMenuOption>,
    pub active: bool,
}

#[uniffi::remote(Record)]
pub struct PullRequestThreadView {
    pub title: String,
    pub open: Intent,
}

#[uniffi::remote(Record)]
pub struct PullRequestBadgeView {
    pub label: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct PullRequestSaveView {
    pub label: String,
    pub input: PullRequestsInput,
}

#[uniffi::remote(Record)]
pub struct PullRequestNameFormView {
    pub title: String,
    pub text: String,
    pub confirm_label: String,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PullRequestRowView {
    pub key: String,
    pub number_label: String,
    pub title: String,
    pub repository: String,
    pub author: Option<String>,
    pub state_label: String,
    pub state_tone: Tone,
    pub draft: bool,
    pub review: Option<PullRequestBadgeView>,
    pub checks: Option<PullRequestBadgeView>,
    pub updated_label: Option<String>,
    pub threads: Vec<PullRequestThreadView>,
    pub open: Intent,
    pub work: Option<Intent>,
}

#[uniffi::remote(Enum)]
pub enum PullRequestsPhase {
    Loading,
    LoadingMore,
    Ready,
    Failed,
}

#[uniffi::remote(Record)]
pub struct PullRequestFailureView {
    pub repository: String,
    pub reason: String,
    pub detail: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PullRequestFailuresView {
    pub summary: String,
    pub lines: Vec<PullRequestFailureView>,
    pub retrying: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PullRequestsView {
    pub phase: PullRequestsPhase,
    pub loading_label: Option<String>,
    pub error: Option<String>,
    pub stale_label: Option<String>,
    pub failures: Option<PullRequestFailuresView>,
    pub can_load_more: bool,
    pub more_error: Option<String>,
    pub tabs: Vec<UnderlineTabView>,
    pub tab_picks: Vec<PullRequestsInput>,
    pub menus: Vec<PullRequestMenuView>,
    pub view_menu: Option<PullRequestMenuView>,
    pub query: String,
    pub rows: Vec<PullRequestRowView>,
    pub total: u32,
    pub count_label: String,
    pub empty_message: Option<String>,
    pub can_clear: bool,
    pub offline: bool,
    pub fetched_label: Option<String>,
    pub save: Option<PullRequestSaveView>,
    pub name_form: Option<PullRequestNameFormView>,
}

#[uniffi::remote(Enum)]
pub enum PullRequestTab {
    Overview,
    Conversation,
    Checks,
    Commits,
    Files,
}

#[uniffi::remote(Enum)]
pub enum PullRequestInput {
    Refresh,
    LoadMoreFiles,
    SelectTab { tab: PullRequestTab },
    Review { input: ChangesInput },
    CommentText { text: String },
    SubmitComment,
    SendReview { kind: PullRequestReviewKind },
    StartReply { thread_id: String },
    ReplyText { text: String },
    SubmitReply,
    CancelReply,
    SetResolved { thread_id: String, resolved: bool },
    EditDraft { id: String },
    DeleteDraft { id: String },
    CancelDraftEdit,
    SetReviewKind { kind: PullRequestReviewKind },
    SummaryText { text: String },
    SubmitReview,
    SetMergeMethod { id: String },
    MergeTitleText { text: String },
    MergeBodyText { text: String },
    SubmitMerge,
    SetAutoMerge { on: bool },
    Revert,
    ApproveRuns,
    OpenCiLog { job_id: String },
    CloseCiLog,
    RetryCiJob { job_id: String },
    MergeStack,
    RebaseStack,
    GenerateGuide,
    FollowGuide,
    StopGuide,
    GuideStep { next: bool },
    GuideGoto { index: u32 },
}

#[uniffi::remote(Enum)]
pub enum PullRequestReviewKind {
    Comment,
    Approve,
    RequestChanges,
}

#[uniffi::remote(Record)]
pub struct PullRequestReviewChoiceView {
    pub kind: PullRequestReviewKind,
    pub label: String,
    pub selected: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct OutdatedDraftView {
    pub id: String,
    pub location: String,
    pub body: String,
}

#[uniffi::remote(Record)]
pub struct PullRequestReviewBarView {
    pub count_label: String,
    pub choices: Vec<PullRequestReviewChoiceView>,
    pub summary: String,
    pub can_submit: bool,
    pub disabled_reason: Option<String>,
    pub outdated_note: Option<String>,
    pub outdated: Vec<OutdatedDraftView>,
}

#[uniffi::remote(Record)]
pub struct PullRequestReviewerView {
    pub login: String,
    pub state_label: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct PullRequestFactView {
    pub label: String,
    pub value: String,
    pub tone: Option<Tone>,
}

#[uniffi::remote(Record)]
pub struct PullRequestCommentView {
    pub key: String,
    pub author: String,
    pub when: Option<String>,
    pub body: Document,
}

#[uniffi::remote(Record)]
pub struct PullRequestReplyView {
    pub text: String,
    pub can_send: bool,
}

#[uniffi::remote(Record)]
pub struct PullRequestThreadItemView {
    pub id: String,
    pub location: String,
    pub resolved: bool,
    pub comments: Vec<PullRequestCommentView>,
    pub reply_disabled: Option<String>,
    pub resolve_label: Option<String>,
    pub resolve_disabled: Option<String>,
    pub reply: Option<PullRequestReplyView>,
}

#[uniffi::remote(Record)]
pub struct PullRequestNewCommentView {
    pub text: String,
    pub reviews: Vec<PullRequestReviewChoiceView>,
    pub can_send: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PullRequestCheckView {
    pub name: String,
    pub state_label: String,
    pub tone: Tone,
    pub open: Option<Intent>,
}

#[uniffi::remote(Record)]
pub struct PullRequestCommitView {
    pub sha: String,
    pub short_sha: String,
    pub headline: String,
    pub author: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PullRequestMergeChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct PullRequestMergeView {
    pub choices: Vec<PullRequestMergeChoiceView>,
    pub caution: Option<String>,
    pub methods_note: Option<String>,
    pub show_message: bool,
    pub title: String,
    pub body: String,
    pub credits_note: Option<String>,
    pub merge_label: String,
    pub can_merge: bool,
    pub merge_disabled: Option<String>,
    pub auto_merge_label: String,
    pub auto_merge: bool,
    pub can_auto_merge: bool,
    pub auto_merge_disabled: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PullRequestOverviewView {
    pub description: Option<Document>,
    pub facts: Vec<PullRequestFactView>,
    pub reviewers: Vec<PullRequestReviewerView>,
    pub reviewers_note: Option<String>,
    pub labels: Vec<String>,
    pub merge: Option<PullRequestMergeView>,
    pub stack: Option<PullRequestStackView>,
}

#[uniffi::remote(Record)]
pub struct PullRequestStackLayerView {
    pub number_label: String,
    pub title: String,
    pub branches: String,
    pub current: bool,
    pub status_label: Option<String>,
    pub status_tone: Tone,
    pub detail: Option<String>,
    pub open: Option<Intent>,
}

#[uniffi::remote(Record)]
pub struct PullRequestStackView {
    pub base_label: String,
    pub layers: Vec<PullRequestStackLayerView>,
    pub merge_label: String,
    pub can_merge: bool,
    pub merge_disabled: Option<String>,
    pub rebase_label: String,
    pub can_rebase: bool,
    pub rebase_disabled: Option<String>,
    pub running: Option<String>,
    pub summary: Option<String>,
    pub summary_tone: Tone,
}

#[uniffi::remote(Record)]
pub struct PullRequestConversationView {
    pub comments: Vec<PullRequestCommentView>,
    pub comments_note: Option<String>,
    pub threads: Vec<PullRequestThreadItemView>,
    pub threads_note: Option<String>,
    pub new_comment: PullRequestNewCommentView,
}

#[uniffi::remote(Record)]
pub struct PullRequestActionView {
    pub label: String,
    pub enabled: bool,
    pub reason: Option<String>,
    pub busy: bool,
}

#[uniffi::remote(Record)]
pub struct PullRequestCiJobView {
    pub id: String,
    pub name: String,
    pub status_label: String,
    pub tone: Tone,
    pub duration: Option<String>,
    pub open: bool,
    pub can_retry: bool,
    pub retrying: bool,
}

#[uniffi::remote(Record)]
pub struct PullRequestCiStageView {
    pub name: String,
    pub jobs: Vec<PullRequestCiJobView>,
}

#[uniffi::remote(Record)]
pub struct PullRequestCiLogView {
    pub job_name: String,
    pub text: String,
    pub note: Option<String>,
    pub live: bool,
    pub loading: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PullRequestCiView {
    pub summary: String,
    pub stages: Vec<PullRequestCiStageView>,
    pub log: Option<PullRequestCiLogView>,
    pub open: Option<Intent>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PullRequestChecksView {
    pub ci: Option<PullRequestCiView>,
    pub approve_runs: Option<PullRequestActionView>,
    pub summary: String,
    pub checks: Vec<PullRequestCheckView>,
    pub note: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PullRequestDiffMissingView {
    pub reason: String,
    pub retrying: bool,
    pub can_retry: bool,
}

#[uniffi::remote(Record)]
pub struct PullRequestMoreFilesView {
    pub count_label: String,
    pub button_label: Option<String>,
    pub loading: bool,
    pub can_load: bool,
    pub error: Option<String>,
    pub note: Option<String>,
    pub open: Option<Intent>,
}

#[uniffi::remote(Record)]
pub struct PullRequestFileNoteView {
    pub text: String,
    pub open: Option<Intent>,
}

#[uniffi::remote(Record)]
pub struct PullRequestFilesView {
    pub loading: bool,
    pub diff_missing: Option<PullRequestDiffMissingView>,
    pub review: Option<ChangesReviewView>,
    pub message: Option<String>,
    pub more: Option<PullRequestMoreFilesView>,
    pub notice: Option<String>,
    pub file_note: Option<PullRequestFileNoteView>,
    pub waiting: Option<String>,
    pub bar: Option<PullRequestReviewBarView>,
    pub guide: PullRequestGuideView,
}

#[uniffi::remote(Enum)]
pub enum PullRequestPhase {
    Loading,
    Loaded,
    Failed,
}

#[uniffi::remote(Record)]
pub struct PullRequestDetailView {
    pub phase: PullRequestPhase,
    pub automation_runs: Option<AutomationRunsAboutView>,
    pub loading: bool,
    pub error: Option<String>,
    pub number_label: String,
    pub title: String,
    pub state_label: String,
    pub state_tone: Tone,
    pub draft: bool,
    pub repository: String,
    pub branches: Option<String>,
    pub byline: Option<String>,
    pub open_on_forge: Option<Intent>,
    pub work_on: Option<Intent>,
    pub revert: Option<PullRequestActionView>,
    pub tabs: Vec<UnderlineTabView>,
    pub tab_picks: Vec<PullRequestTab>,
    pub tab: PullRequestTab,
    pub overview: PullRequestOverviewView,
    pub conversation: PullRequestConversationView,
    pub checks: PullRequestChecksView,
    pub commits: Vec<PullRequestCommitView>,
    pub commits_note: Option<String>,
    pub files: PullRequestFilesView,
    pub busy: bool,
    pub offline: bool,
    pub fetched_label: Option<String>,
    pub via_label: Option<String>,
    pub signed_out: Option<String>,
    pub pending: Vec<String>,
}

/// The window the usage screen summarises.
#[uniffi::remote(Enum)]
pub enum UsageRange {
    Day,
    Week,
    Month,
    SixtyDays,
    NinetyDays,
}

#[uniffi::remote(Enum)]
pub enum UsageMetric {
    Cost,
    Tokens,
}

#[uniffi::remote(Enum)]
pub enum UsageBreakdown {
    Model,
    Day,
}

#[uniffi::remote(Enum)]
pub enum UsageHoverStep {
    Previous,
    Next,
}

#[uniffi::remote(Enum)]
pub enum TooltipSide {
    Right,
    Left,
}

#[uniffi::remote(Record)]
pub struct HoverPoint {
    pub key: String,
    pub point: ChartPoint,
}

#[uniffi::remote(Record)]
pub struct UsageTooltipRowView {
    pub key: String,
    pub label: String,
    pub color_token: String,
    pub value: String,
    pub share: f64,
    pub share_label: Option<String>,
}

#[uniffi::remote(Record)]
pub struct UsageChartTooltipView {
    pub index: u32,
    pub label: String,
    pub sessions: String,
    pub rows: Vec<UsageTooltipRowView>,
    pub total: String,
    pub x: f64,
    pub side: TooltipSide,
    pub points: Vec<HoverPoint>,
}

#[uniffi::remote(Record)]
pub struct UsageCostTooltipView {
    pub index: u32,
    pub key: String,
    pub label: String,
    pub cost: String,
    pub share: f64,
    pub share_label: String,
    pub tokens: String,
}

#[uniffi::remote(Enum)]
pub enum PathCommand {
    MoveTo {
        x: f64,
        y: f64,
    },
    LineTo {
        x: f64,
        y: f64,
    },
    CubicTo {
        c1x: f64,
        c1y: f64,
        c2x: f64,
        c2y: f64,
        x: f64,
        y: f64,
    },
    Close,
}

#[uniffi::remote(Record)]
pub struct ChartPoint {
    pub x: f64,
    pub y: f64,
    pub value: f64,
}

#[uniffi::remote(Record)]
pub struct SeriesPath {
    pub key: String,
    pub line: Vec<PathCommand>,
    pub area: Vec<PathCommand>,
    pub points: Vec<ChartPoint>,
}

#[uniffi::remote(Record)]
pub struct XLabel {
    pub index: u32,
    pub x: f64,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct Tick {
    pub value: f64,
    pub y: f64,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct TimeSeriesChart {
    pub y_max: f64,
    pub y_ticks: Vec<Tick>,
    pub x_labels: Vec<XLabel>,
    pub series: Vec<SeriesPath>,
}

#[uniffi::remote(Record)]
pub struct BarSegment {
    pub key: String,
    pub label: String,
    pub value: f64,
    pub share: f64,
    pub offset: f64,
    pub width: f64,
}

#[uniffi::remote(Record)]
pub struct ProportionBar {
    pub total: f64,
    pub segments: Vec<BarSegment>,
}

#[uniffi::remote(Record)]
pub struct UsageRangeChoiceView {
    pub range: UsageRange,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct UsageMetricChoiceView {
    pub metric: UsageMetric,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct UsageBreakdownChoiceView {
    pub breakdown: UsageBreakdown,
    pub label: String,
    pub selected: bool,
    pub count: u32,
}

#[uniffi::remote(Record)]
pub struct UsageCostLegendView {
    pub key: String,
    pub label: String,
    pub value: String,
    pub share_label: String,
}

#[uniffi::remote(Record)]
pub struct UsageProviderRowView {
    pub key: String,
    pub label: String,
    pub color_token: String,
    pub sessions: String,
    pub value: String,
    pub share: f64,
    pub share_label: String,
    pub tokens: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct UsageTileView {
    pub key: String,
    pub label: String,
    pub value: String,
}

#[uniffi::remote(Record)]
pub struct UsageBreakdownRowView {
    pub id: String,
    pub label: String,
    pub input: String,
    pub output: String,
    pub cache: String,
    pub cost: String,
    pub sessions: String,
    pub custom_price: bool,
    pub merged_note: Option<String>,
}

#[uniffi::remote(Record)]
pub struct UsageUnpricedModelView {
    pub model: UsageModelRef,
    pub action_label: String,
    pub can_price: bool,
}

/// The Usage page's machine picker: see `ot_app_core::UsageMachinesView`.
#[uniffi::remote(Record)]
pub struct UsageMachinesView {
    pub choices: Vec<UsageMachineChoiceView>,
    pub help: String,
}

#[uniffi::remote(Record)]
pub struct UsageMachineChoiceView {
    pub key: String,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct UsageScreenView {
    pub range: UsageRange,
    pub ranges: Vec<UsageRangeChoiceView>,
    pub provider: Option<String>,
    pub machines: Option<UsageMachinesView>,
    pub machine_notes: Vec<LimitsNoteView>,
    pub metric: UsageMetric,
    pub metrics: Vec<UsageMetricChoiceView>,
    pub breakdown: UsageBreakdown,
    pub breakdowns: Vec<UsageBreakdownChoiceView>,
    pub headline: String,
    pub headline_note: Option<String>,
    pub unpriced: Vec<UsageUnpricedModelView>,
    pub unpriced_more: Option<String>,
    pub approximate_note: Option<String>,
    pub sessions_label: String,
    pub estimated: bool,
    pub estimate_note: Option<String>,
    pub providers: Vec<UsageProviderRowView>,
    pub chart_title: String,
    pub chart: TimeSeriesChart,
    pub chart_note: Option<String>,
    pub cost_bar: Option<ProportionBar>,
    pub chart_tooltip: Option<UsageChartTooltipView>,
    pub cost_tooltip: Option<UsageCostTooltipView>,
    pub cost_legend: Vec<UsageCostLegendView>,
    pub tiles: Vec<UsageTileView>,
    pub breakdown_title: String,
    pub breakdown_rows: Vec<UsageBreakdownRowView>,
    pub consent: Vec<UsageConsentCardView>,
    pub prices: Option<UsagePricesView>,
    pub limits: Option<SubscriptionLimitsView>,
    pub empty_message: Option<String>,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub loading: bool,
    pub can_refresh: bool,
    pub refresh_disabled_reason: Option<String>,
    pub last_scanned_at_ms: Option<i64>,
    pub stale: bool,
}

#[uniffi::remote(Record)]
pub struct DeviceRowView {
    pub id: String,
    pub name: String,
    pub created_at_ms: i64,
    pub last_seen_ms: Option<i64>,
    pub can_revoke: bool,
    pub access: String,
    pub preset: Option<DevicePreset>,
    pub can_set_access: bool,
    pub can_rename: bool,
}

#[uniffi::remote(Record)]
pub struct MachineRowView {
    pub name: String,
    pub route: String,
    pub addresses: Vec<String>,
    pub access: String,
    pub linked_at_ms: i64,
    pub last_seen_ms: Option<i64>,
    pub ssh_host: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SshStepView {
    pub stage: String,
    pub ok: bool,
    pub detail: String,
}

#[uniffi::remote(Record)]
pub struct SshCheckView {
    pub target: String,
    pub busy: Option<String>,
    pub steps: Vec<SshStepView>,
    pub verdict: Option<String>,
    pub ok: bool,
    pub needs_login: bool,
}

#[uniffi::remote(Enum)]
pub enum LinkStatus {
    Waiting,
    Linked,
    Failed,
}

#[uniffi::remote(Record)]
pub struct PendingLinkView {
    pub id: String,
    pub address: String,
    pub code: String,
    pub fingerprint: String,
    pub expires_at_ms: i64,
    pub status: LinkStatus,
    pub message: Option<String>,
}

#[uniffi::remote(Record)]
pub struct MachinesView {
    pub rows: Vec<MachineRowView>,
    pub pending: Vec<PendingLinkView>,
    pub can_manage: bool,
    pub empty_message: String,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub aliases: Vec<String>,
    pub ssh: Option<SshCheckView>,
}

#[uniffi::remote(Record)]
pub struct MachineOfferView {
    pub name: String,
    pub route: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AccessRequestView {
    pub id: String,
    pub name: String,
    pub code: String,
    pub fingerprint: String,
    pub expires_at_ms: i64,
}

#[uniffi::remote(Record)]
pub struct EnvironmentView {
    pub name: String,
    pub host_name: String,
    pub can_rename: bool,
    pub favorite: bool,
}

/// What a paired device may do: see `ot_domain::DevicePreset`.
#[uniffi::remote(Enum)]
pub enum DevicePreset {
    ReadOnly,
    Standard,
    Full,
}

#[uniffi::remote(Record)]
pub struct PairingView {
    pub payload: String,
    pub fingerprint: String,
    pub addresses: Vec<String>,
    pub expires_at_ms: i64,
}

#[uniffi::remote(Record)]
pub struct ConnectionTestView {
    pub route: Option<String>,
    pub busy: bool,
    pub summary: Option<String>,
    pub tone: Tone,
    pub lines: Vec<String>,
}

#[uniffi::remote(Record)]
pub struct ForwardRowView {
    pub remote_port: u16,
    pub local_port: u16,
    pub url: String,
    pub detail: String,
}

#[uniffi::remote(Record)]
pub struct ForwardsView {
    pub rows: Vec<ForwardRowView>,
    pub busy: bool,
    pub error: Option<String>,
    pub lifetime_note: String,
    pub access_note: String,
}

#[uniffi::remote(Record)]
pub struct PhoneAccessView {
    pub enabled: bool,
    pub status: String,
    pub tone: Tone,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    pub busy: bool,
    pub bind: String,
    pub advertise: String,
    pub addresses: Vec<String>,
    pub routes: String,
    pub tailscale: Option<String>,
    pub tailscale_tone: Tone,
    pub tailscale_fix: Option<String>,
    pub tailscale_https: Option<String>,
    pub tailscale_https_tone: Tone,
    pub tailscale_https_note: Option<String>,
    pub fingerprint: Option<String>,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub explanation: String,
}

#[uniffi::remote(Enum)]
pub enum WebhookPreset {
    Generic,
    Github,
}

#[uniffi::remote(Enum)]
pub enum WebhookSource {
    Header,
    Body,
}

#[uniffi::remote(Enum)]
pub enum WebhookOperator {
    Equals,
    Contains,
    Exists,
}

#[uniffi::remote(Enum)]
pub enum WebhookRotation {
    Token,
    Secret,
}

#[uniffi::remote(Enum)]
pub enum WebhookInput {
    PresetSelected(WebhookPreset),
    ToleranceChanged(String),
    ConditionAdded,
    ConditionRemoved(u32),
    ConditionSourceSelected {
        index: u32,
        source: WebhookSource,
    },
    ConditionPathChanged {
        index: u32,
        path: String,
    },
    ConditionOperatorSelected {
        index: u32,
        operator: WebhookOperator,
    },
    ConditionValueChanged {
        index: u32,
        value: String,
    },
    DedupeSourceSelected(Option<WebhookSource>),
    DedupePathChanged(String),
    CoalesceChanged(String),
    PerMinuteChanged(String),
    PerHourChanged(String),
    TestPayloadChanged(String),
    TestHeadersChanged(String),
    TestTapped,
    RotateTapped(WebhookRotation),
    RotateCancelled,
    RotateConfirmed,
    RevealDismissed,
    SenderNoticeDismissed,
}

#[uniffi::remote(Record)]
pub struct WebhookConditionView {
    pub index: u32,
    pub sources: Vec<ChoiceView>,
    pub path: String,
    pub path_placeholder: String,
    pub operators: Vec<ChoiceView>,
    pub value: String,
    pub shows_value: bool,
}

#[uniffi::remote(Record)]
pub struct WebhookRevealView {
    pub title: String,
    pub url: Option<String>,
    pub secret: Option<String>,
    pub note: String,
    pub done_label: String,
}

#[uniffi::remote(Record)]
pub struct WebhookSenderNoticeView {
    pub message: String,
    pub url: Option<String>,
    pub secret: Option<String>,
}

#[uniffi::remote(Record)]
pub struct WebhookRotateConfirmView {
    pub rotation: WebhookRotation,
    pub message: String,
    pub confirm_label: String,
}

#[uniffi::remote(Record)]
pub struct WebhookTestView {
    pub payload: String,
    pub headers: String,
    pub can_test: bool,
    pub disabled_reason: Option<String>,
    pub testing: bool,
    pub verdict: Option<String>,
    pub verdict_tone: Tone,
    pub prompt: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct WebhookEditorView {
    pub presets: Vec<ChoiceView>,
    pub preset_note: String,
    pub tolerance: String,
    pub tolerance_applies: bool,
    pub conditions: Vec<WebhookConditionView>,
    pub can_add_condition: bool,
    pub conditions_note: String,
    pub dedupe_sources: Vec<ChoiceView>,
    pub dedupe_path: String,
    pub dedupe_note: String,
    pub coalesce: String,
    pub per_minute: String,
    pub per_hour: String,
    pub config_error: Option<String>,
    pub template_hint: String,
    pub endpoint_note: String,
    pub relay_status: String,
    pub relay_tone: Tone,
    pub reveal: Option<WebhookRevealView>,
    pub sender_notice: Option<WebhookSenderNoticeView>,
    pub can_rotate: bool,
    pub rotate_disabled_reason: Option<String>,
    pub rotating: bool,
    pub rotate_confirm: Option<WebhookRotateConfirmView>,
    pub test: WebhookTestView,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AutomationDeliveryRowView {
    pub id: String,
    pub when_label: String,
    pub when_ms: i64,
    pub outcome_label: String,
    pub tone: Tone,
    pub reason: Option<String>,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AutomationDeliveryHeaderView {
    pub name: String,
    pub value: String,
}

#[uniffi::remote(Record)]
pub struct AutomationDeliveryDetailView {
    pub outcome_label: String,
    pub tone: Tone,
    pub reason: Option<String>,
    pub received_label: String,
    pub headers: Vec<AutomationDeliveryHeaderView>,
    pub payload: Option<String>,
    pub payload_note: Option<String>,
    pub prompt: Option<String>,
    pub prompt_note: Option<String>,
    pub chat_id: Option<String>,
    pub open_run: Option<ToolbarActionView>,
}

#[uniffi::remote(Record)]
pub struct AutomationDeliveriesTabView {
    pub rows: Vec<AutomationDeliveryRowView>,
    pub detail: Option<AutomationDeliveryDetailView>,
    pub loading: bool,
    pub empty_message: Option<String>,
    pub error: Option<String>,
    pub note: String,
}

#[uniffi::remote(Record)]
pub struct WebhookRelayView {
    pub status: String,
    pub tone: Tone,
    pub url: String,
    pub default_url: bool,
    pub account: Option<String>,
    pub gap: Option<String>,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
    pub explanation: String,
}

#[uniffi::remote(Record)]
pub struct RelayView {
    pub enabled: bool,
    pub status: String,
    pub tone: Tone,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    pub busy: bool,
    pub url: String,
    pub account: Option<String>,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub explanation: String,
}

#[uniffi::remote(Record)]
pub struct WakeView {
    pub enabled: bool,
    pub status: String,
    pub tone: Tone,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
    pub explanation: String,
}

/// Settings › Automations' overall limit: see `ot_app_core::AutomationLimitView`.
#[uniffi::remote(Record)]
pub struct AutomationLimitView {
    pub title: String,
    pub explanation: String,
    pub on: bool,
    pub value: String,
    pub error: Option<String>,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    pub busy: bool,
}

#[uniffi::remote(Enum)]
pub enum AutomationLimitInput {
    Toggled { on: bool },
    Committed { text: String },
}

#[uniffi::remote(Enum)]
pub enum PowerInput {
    SetProfile { key: String },
    SetDuringTurns { on: bool },
}

#[uniffi::remote(Record)]
pub struct PowerProfileView {
    pub key: String,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct TurnsAwakeView {
    pub title: String,
    pub explanation: String,
    pub on: bool,
}

#[uniffi::remote(Record)]
pub struct PowerSettingsView {
    pub title: String,
    pub state: String,
    pub profiles: Vec<PowerProfileView>,
    pub note: String,
    pub turns: Option<TurnsAwakeView>,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct KeepAwakeView {
    pub title: String,
    pub explanation: String,
    pub enabled: bool,
    pub status: String,
    pub tone: Tone,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PermissionsView {
    pub screen_recording: PermissionRowView,
}

#[uniffi::remote(Record)]
pub struct PermissionRowView {
    pub label: String,
    pub status: String,
    pub tone: Tone,
    pub granted: bool,
    pub can_ask: bool,
    pub ask_disabled_reason: Option<String>,
    pub busy: bool,
    pub offer_restart: bool,
    pub error: Option<String>,
    pub explanation: String,
}

#[uniffi::remote(Record)]
pub struct NotificationsView {
    pub enabled: bool,
    pub every_run: bool,
    pub can_pick_scope: bool,
    pub explanation: String,
    pub delivery_note: Option<String>,
}

/// Where web links open: see `ot_app_core::OpenLinksIn`.
#[uniffi::remote(Enum)]
pub enum OpenLinksIn {
    OpenThrottle,
    SystemBrowser,
}

/// One line of Settings › Storage's sizes: see `ot_app_core::StorageRowView`.
#[uniffi::remote(Record)]
pub struct StorageRowView {
    pub label: String,
    pub detail: String,
    pub size: String,
}

/// What a retention row keeps: see `ot_app_core::RetentionKind`.
#[uniffi::remote(Enum)]
pub enum RetentionKind {
    Logs,
    Captures,
}

/// How long one kind of file is kept: see `ot_app_core::RetentionRowView`.
#[uniffi::remote(Record)]
pub struct RetentionRowView {
    pub kind: RetentionKind,
    pub label: String,
    pub detail: String,
    pub on: bool,
    pub can_be_off: bool,
    pub days: u32,
    pub max_days: u32,
    pub unit_label: String,
    pub off_label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

/// The dialog before files are kept for less long: see `ot_app_core::RetentionConfirmView`.
#[uniffi::remote(Record)]
pub struct RetentionConfirmView {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

/// One track of Settings › Updates: see `ot_app_core::TrackView`.
#[uniffi::remote(Record)]
pub struct TrackView {
    pub id: String,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

/// The update card: see `ot_app_core::UpdateCardView`.
#[uniffi::remote(Record)]
pub struct UpdateCardView {
    pub headline: String,
    pub notes: Option<Document>,
    pub progress: Option<u8>,
    pub detail: Option<String>,
    pub can_install: bool,
    pub install_label: String,
    pub managed_by: Option<String>,
    pub command: Option<String>,
    pub failed: bool,
}

/// One line of "Update everything": see `ot_app_core::UpdateRowView`.
#[uniffi::remote(Record)]
pub struct UpdateRowView {
    pub key: String,
    pub label: String,
    pub detail: String,
    pub progress: Option<u8>,
    pub busy: bool,
    pub failed: bool,
    pub can_retry: bool,
}

/// Settings › Updates: see `ot_app_core::UpdatesView`.
#[uniffi::remote(Record)]
pub struct UpdatesView {
    pub app_version: String,
    pub daemon_version: Option<String>,
    pub track: String,
    pub tracks: Vec<TrackView>,
    pub check_automatically: bool,
    pub checking: bool,
    pub check_label: String,
    pub status_line: Option<String>,
    pub card: Option<UpdateCardView>,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
    pub install_method: Option<String>,
    pub can_update_everything: bool,
    pub update_everything_label: String,
    pub rows: Vec<UpdateRowView>,
    pub track_note: Option<String>,
}

/// Settings › Storage: see `ot_app_core::StorageView`.
#[uniffi::remote(Record)]
pub struct StorageView {
    pub rows: Vec<StorageRowView>,
    pub loading: bool,
    pub refresh_label: String,
    pub can_refresh: bool,
    pub refresh_disabled_reason: Option<String>,
    pub sizes_notice: Option<String>,
    pub reclaim_label: String,
    pub reclaiming: bool,
    pub reclaim_note: Option<String>,
    pub notice: Option<String>,
    pub can_reclaim: bool,
    pub last_result: Option<String>,
    pub retention: Vec<RetentionRowView>,
    pub confirm: Option<RetentionConfirmView>,
}

/// One page of Settings: see `ot_app_core::SettingsPage`.
#[uniffi::remote(Enum)]
pub enum SettingsPage {
    General,
    Appearance,
    Terminal,
    Dictation,
    SnapShots,
    Import,
    AgentClis,
    Models,
    Mcp,
    Browser,
    Devices,
    ConnectedAgents,
    Worktrees,
    SourceControl,
    Issues,
    Permissions,
    Automations,
    Threads,
    PairedDevices,
    Machines,
    Secrets,
    Storage,
    Updates,
    Licenses,
    Diagnostics,
}

/// A heading of the Settings sidebar: see `ot_app_core::SettingsGroup`.
#[uniffi::remote(Enum)]
pub enum SettingsGroup {
    App,
    Agents,
    Repositories,
    Automation,
    Access,
    Data,
}

/// A page of Settings as a list shows it: see `ot_app_core::SettingsPageEntry`.
#[uniffi::remote(Record)]
pub struct SettingsPageEntry {
    pub page: SettingsPage,
    pub group: SettingsGroup,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

/// A group heading and its pages: see `ot_app_core::SettingsGroupEntry`.
#[uniffi::remote(Record)]
pub struct SettingsGroupEntry {
    pub group: SettingsGroup,
    pub label: String,
    pub pages: Vec<SettingsPageEntry>,
}

#[uniffi::remote(Record)]
pub struct SettingsView {
    pub page: SettingsPage,
    pub pages: Vec<SettingsPageEntry>,
    pub groups: Vec<SettingsGroupEntry>,
    pub socket_path: String,
    pub connection_label: String,
    pub connection_tone: Tone,
    pub online: bool,
    pub connection_detail: Option<String>,
    pub latency_ms: Option<u64>,
    pub search_mode: Option<String>,
    pub search_note: Option<String>,
    pub cache_path: Option<String>,
    pub cache_saved_at_ms: Option<i64>,
    pub devices: Vec<DeviceRowView>,
    pub access_requests: Vec<AccessRequestView>,
    pub machine_offers: Vec<MachineOfferView>,
    pub devices_empty_message: String,
    pub connection_test: Option<ConnectionTestView>,
    pub forwards: Option<ForwardsView>,
    pub pairing: Option<PairingView>,
    pub pairing_access: DevicePreset,
    pub environment: Option<EnvironmentView>,
    pub phone_access: Option<PhoneAccessView>,
    pub relay: Option<RelayView>,
    pub webhook_relay: Option<WebhookRelayView>,
    pub permissions: Option<PermissionsView>,
    pub wake: Option<WakeView>,
    pub automation_limit: Option<AutomationLimitView>,
    pub keep_awake: Option<KeepAwakeView>,
    pub power: Option<PowerSettingsView>,
    pub notifications: Option<NotificationsView>,
    pub open_links_in: OpenLinksIn,
    pub agents: Vec<AgentRowView>,
    pub agents_loaded: bool,
    pub agents_refreshing: bool,
    pub can_refresh_agents: bool,
    pub refresh_agents_disabled_reason: Option<String>,
    pub agents_error: Option<String>,
    pub agents_path_note: Option<AgentPathNoteView>,
    pub extra_path: Option<ExtraPathView>,
    pub textgen: TextGenSettingsView,
    pub local_models: LocalModelsSettingsView,
    pub agent_models: AgentModelsSettingsView,
    pub browser: BrowserSettingsView,
    pub host_devices: DevicesSettingsView,
    pub usage_consent: UsageConsentSettingsView,
    pub usage_sources: UsageSourcesView,
    pub secrets: SecretsSettingsView,
    pub credential_checks: Vec<CredentialCheckView>,
    pub agent_clients: AgentClientsSettingsView,
    pub can_pair: bool,
    pub pair_disabled_reason: Option<String>,
    pub pair_needs_phone_access: bool,
    pub pairing_busy: bool,
    pub devices_error: Option<String>,
    pub devices_notice: Option<String>,
    pub machines: MachinesView,
    pub storage: StorageView,
    pub diagnostics: DiagnosticsView,
    pub licenses: LicensesView,
    pub agent_feedback: Option<AgentFeedbackPanelView>,
    pub updates: UpdatesView,
    pub worktrees: WorktreeSettingsView,
    pub source_control: SourceControlView,
    pub issues: IssueSettingsView,
    pub thread_permissions: PermissionSettingsView,
    pub threads: ThreadSettingsView,
    pub agent_switches: AgentSwitchesView,
    pub inspector: Option<SettingInspectorView>,
    pub environments: Option<SettingsEnvironmentsView>,
    pub import: SessionImportView,
    pub terminal: TerminalSettingsView,
    pub automation_worktrees: AutomationWorktreesView,
    pub mcp: McpSettingsView,
    pub dictation: DictationSettingsView,
    pub snap_shots: SnapShotsView,
    pub model: ModelDownloadView,
    pub reveal: Option<SettingsReveal>,
    pub live_markdown: bool,
    pub announcements: AnnouncementLevel,
    pub live_markdown_label: String,
    pub live_markdown_description: String,
    pub steer_follow_ups: bool,
    pub follow_ups_label: String,
    pub follow_ups_description: String,
    pub suggest_prompts: bool,
    pub suggest_prompts_label: String,
    pub suggest_prompts_description: String,
}

#[uniffi::remote(Enum)]
pub enum SourceControlSourceKind {
    Default,
    Inherited,
    Own,
}

#[uniffi::remote(Record)]
pub struct SourceControlCredential {
    pub forge: String,
    pub username: String,
    pub token: String,
}

#[uniffi::remote(Enum)]
pub enum SourceControlInput {
    Open,
    Refresh,
    ResetScope,
    ScopeChanged { repository_id: Option<String> },
    ForgeToggled { forge: String, on: bool },
    RemoteCommitted { text: String },
    DraftToggled { on: bool },
    AutoPullToggled { on: bool },
    BaseBranchCommitted { text: String },
    ForgeKindChosen { forge: Option<String> },
    HostMappingAdded { host: String, forge: String },
    HostMappingRemoved { host: String },
    Reset { key: String },
    CredentialSubmitted { credential: SourceControlCredential },
    CredentialCleared { forge: String },
}

#[uniffi::remote(Record)]
pub struct SourceControlRowInfo {
    pub key: String,
    pub label: String,
    pub description: String,
    pub source: SourceControlSourceKind,
    pub source_label: String,
    pub can_reset: bool,
    pub reset_label: String,
    pub enabled: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SourceControlToggleView {
    pub info: SourceControlRowInfo,
    pub on: bool,
}

#[uniffi::remote(Record)]
pub struct SourceControlTextView {
    pub info: SourceControlRowInfo,
    pub value: String,
    pub placeholder: String,
    pub rejected_value: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ForgeChoiceView {
    pub id: String,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct VcsRowView {
    pub name: String,
    pub detail: String,
    pub tone: Tone,
    pub available: bool,
    pub coming_soon: bool,
}

#[uniffi::remote(Record)]
pub struct ForgeCredentialView {
    pub title: String,
    pub help: String,
    pub username_label: String,
    pub token_label: String,
    pub save_label: String,
    pub clear_label: String,
    pub is_set: bool,
    pub hint: Option<String>,
    pub can_edit: bool,
    pub can_clear: bool,
    pub busy: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct ForgeRowView {
    pub forge: String,
    pub name: String,
    pub enabled: SourceControlToggleView,
    pub status_label: String,
    pub tone: Tone,
    pub cli_label: Option<String>,
    pub account: Option<String>,
    pub reason: Option<String>,
    pub credential: Option<ForgeCredentialView>,
}

#[uniffi::remote(Record)]
pub struct HostMappingView {
    pub host: String,
    pub forge: String,
    pub forge_label: String,
}

#[uniffi::remote(Record)]
pub struct HostMappingsView {
    pub info: SourceControlRowInfo,
    pub rows: Vec<HostMappingView>,
    pub options: Vec<ForgeChoiceView>,
    pub add_label: String,
    pub remove_label: String,
    pub empty_message: String,
}

#[uniffi::remote(Record)]
pub struct ForgeKindView {
    pub info: SourceControlRowInfo,
    pub options: Vec<ForgeChoiceView>,
    pub selected: Option<String>,
    pub detect_label: String,
}

#[uniffi::remote(Record)]
pub struct SourceControlView {
    pub scope_label: String,
    pub scope_groups: Vec<WorktreeScopeGroupView>,
    pub scope_selected_label: String,
    pub scope_project_id: Option<String>,
    pub scope_repository_id: Option<String>,
    pub scope_status: String,
    pub scope_reset_label: String,
    pub scope_can_reset: bool,
    pub scope_reset_note: String,
    pub scope_enabled: bool,
    pub loaded: bool,
    pub stale: bool,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub read_only: bool,
    pub empty_message: Option<String>,
    pub busy: bool,
    pub refresh_label: String,
    pub can_refresh: bool,
    pub refreshing: bool,
    pub error: Option<String>,
    pub version_control_heading: String,
    pub version_control: Vec<VcsRowView>,
    pub forges_heading: String,
    pub forges: Vec<ForgeRowView>,
    pub host_mappings: HostMappingsView,
    pub forge_kind: Option<ForgeKindView>,
    pub pull_requests_heading: String,
    pub remote: SourceControlTextView,
    pub draft: SourceControlToggleView,
    pub base_branch: SourceControlTextView,
    pub default_branch_heading: String,
    pub auto_pull: SourceControlToggleView,
}

// ----- Issues (OT plan 01a2344c): the browser and Settings > Issues -----

/// Which issues a listing wants by state: see `ot_app_core::domain::IssueStateFilter`.
#[uniffi::remote(Enum)]
pub enum IssueStateFilter {
    Open,
    Closed,
    All,
}

/// How a listing is ordered: see `ot_app_core::domain::IssueSort`.
#[uniffi::remote(Enum)]
pub enum IssueSort {
    Updated,
    Created,
    Priority,
}

/// Where an issue's priority ranks: see `ot_app_core::domain::IssuePriorityRank`.
#[uniffi::remote(Enum)]
pub enum IssuePriorityRank {
    Urgent,
    High,
    Medium,
    Low,
    None,
}

#[uniffi::remote(Enum)]
pub enum IssueTab {
    Open,
    Assigned,
    Closed,
    All,
}

#[uniffi::remote(Enum)]
pub enum IssueGroupBy {
    Status,
    None,
    Assignee,
    Priority,
}

#[uniffi::remote(Enum)]
pub enum IssueStateIcon {
    Backlog,
    Unstarted,
    Started,
    Review,
    Done,
    Cancelled,
}

#[uniffi::remote(Enum)]
pub enum IssueFilterKind {
    Assignee,
    Label,
    Priority,
    HasThread,
}

#[uniffi::remote(Enum)]
pub enum IssueAssigneeMode {
    Anyone,
    Me,
    Someone,
}

#[uniffi::remote(Enum)]
pub enum IssuesInput {
    SelectRepository {
        repository_id: String,
    },
    SetState {
        state: IssueStateFilter,
    },
    SetAssigneeMode {
        mode: IssueAssigneeMode,
    },
    QueryCommitted {
        text: String,
    },
    ClearFilters,
    Refresh,
    OpenIssue {
        key: String,
    },
    SetCommentDraft {
        text: String,
    },
    SubmitComment,
    Transition {
        transition_id: String,
    },
    StartNewIssue,
    SetNewIssueTitle {
        text: String,
    },
    SetNewIssueBody {
        text: String,
    },
    SubmitNewIssue,
    CancelNewIssue,
    OpenSettings,
    OpenRepository,
    LinkToChat {
        chat_id: String,
    },
    LinkToNewChat,
    CreatePlan,
    QuoteReply {
        comment_id: Option<String>,
        selection: Option<String>,
    },
    ReferenceInNewIssue {
        comment_id: Option<String>,
    },
    StartEdit {
        comment_id: Option<String>,
    },
    SetEditDraft {
        title: Option<String>,
        body: Option<String>,
    },
    SaveEdit,
    CancelEdit,
    PinIssue,
    UnpinIssue,
    HideComment {
        comment_id: String,
        reason: HideReason,
    },
    UnhideComment {
        comment_id: String,
    },
    RequestDelete {
        comment_id: Option<String>,
    },
    ConfirmDelete,
    CancelDelete,
    ToggleHiddenComment {
        comment_id: String,
    },
    OpenPicker {
        kind: IssuePickerKind,
    },
    SetPickerQuery {
        text: String,
    },
    MovePickerHighlight {
        delta: i32,
    },
    TogglePickerRow {
        id: String,
    },
    TogglePickerHighlighted,
    ClearPicker,
    RefreshPicker,
    ClosePicker,
    AssignYourself,
    SetDuplicateDraft {
        text: String,
    },
    SubmitDuplicate,
    CancelDuplicate,
    SetTab {
        tab: IssueTab,
    },
    SetGroupBy {
        group: IssueGroupBy,
    },
    SetSort {
        sort: IssueSort,
    },
    SetPriorityFilter {
        priority: Option<IssuePriorityRank>,
    },
    SetHasThread {
        value: Option<bool>,
    },
    FocusNext,
    FocusPrevious,
    FocusRow {
        key: String,
    },
    OpenFocused,
    FocusFilter,
    StartThreadForFocused,
    SetRowAssignees {
        key: String,
        assignees: Vec<String>,
    },
    SetRowLabels {
        key: String,
        labels: Vec<String>,
    },
    SetRowPriority {
        key: String,
        priority_id: Option<String>,
    },
    SetRowStatus {
        key: String,
        transition_id: String,
    },
    CloseDetail,
    StepIssue {
        direction: StepDirection,
    },
    SetActivityTab {
        tab: IssueActivityTab,
    },
    SetDockMode {
        mode: IssueDockMode,
    },
    StartThread,
    SetDockDraft {
        text: String,
    },
    SubmitDock,
    SetIssuePriority {
        priority_id: Option<String>,
    },
}

#[uniffi::remote(Enum)]
pub enum IssueActivityTab {
    Activity,
    Comments,
    Threads,
}

#[uniffi::remote(Enum)]
pub enum IssueDockMode {
    Comment,
    Ask,
}

#[uniffi::remote(Enum)]
pub enum IssueActivityKind {
    Opened,
    State,
    Label,
    Assignee,
    Other,
    ThreadLinked,
    PullRequest,
}

#[uniffi::remote(Record)]
pub struct IssueStatusRowView {
    pub id: String,
    pub label: String,
    pub hint: String,
    pub icon: IssueStateIcon,
    pub tone: Tone,
    pub current: bool,
    pub asks_for_original: bool,
    pub can_choose: bool,
    pub disabled_reason: Option<String>,
    pub input: Option<IssuesInput>,
}

#[uniffi::remote(Record)]
pub struct IssueStatusMenuView {
    pub label: String,
    pub icon: IssueStateIcon,
    pub tone: Tone,
    pub title: String,
    pub key: String,
    pub rows: Vec<IssueStatusRowView>,
    pub loading: bool,
    pub can_open: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct IssuePullRequestView {
    pub label: String,
    pub state_label: String,
    pub tone: Tone,
    pub url: String,
    pub open: Intent,
}

#[uniffi::remote(Record)]
pub struct IssueThreadView {
    pub chat_id: String,
    pub title: String,
    pub state_label: String,
    pub tone: Tone,
    pub pull_request: Option<IssuePullRequestView>,
    pub linked_label: Option<String>,
    pub latest: bool,
    pub open: Intent,
}

#[uniffi::remote(Record)]
pub struct IssuePlanView {
    pub plan_id: String,
    pub title: String,
    pub label: String,
    pub progress_label: String,
    pub status_label: String,
    pub tone: Tone,
    pub linked_label: Option<String>,
    pub open: Intent,
}

#[uniffi::remote(Record)]
pub struct IssueBranchView {
    pub name: String,
    pub suggested: bool,
    pub copy: CopyActionView,
}

#[uniffi::remote(Record)]
pub struct IssueWorkView {
    pub heading: String,
    pub plans: Vec<IssuePlanView>,
    pub threads: Vec<IssueThreadView>,
    pub threads_empty: String,
    pub pull_requests: Vec<IssuePullRequestView>,
    pub pull_requests_empty: String,
    pub branch: Option<IssueBranchView>,
}

#[uniffi::remote(Record)]
pub struct IssueActivityRowView {
    pub kind: IssueActivityKind,
    pub text: String,
    pub when: Option<String>,
    pub at_ms: Option<i64>,
    pub from_openthrottle: bool,
    pub open: Option<Intent>,
}

#[uniffi::remote(Record)]
pub struct IssueActivityView {
    pub tabs: Vec<UnderlineTabView>,
    pub kinds: Vec<IssueActivityTab>,
    pub selected: IssueActivityTab,
    pub rows: Vec<IssueActivityRowView>,
    pub empty_message: Option<String>,
}

#[uniffi::remote(Record)]
pub struct IssueDockModeView {
    pub mode: IssueDockMode,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct IssueDockView {
    pub modes: Vec<IssueDockModeView>,
    pub mode: IssueDockMode,
    pub draft: String,
    pub placeholder: String,
    pub send_label: String,
    pub can_send: bool,
    pub send_disabled_reason: Option<String>,
    pub sending: bool,
    pub focus: u64,
    pub hint: Option<String>,
    pub starts_thread: bool,
}

#[uniffi::remote(Record)]
pub struct PropertyPickerView {
    pub intent: Intent,
    pub can_open: bool,
    pub disabled_reason: Option<String>,
}

/// Which issue picker: see `ot_app_core::IssuePickerKind`.
#[uniffi::remote(Enum)]
pub enum IssuePickerKind {
    Assignees,
    Labels,
    IssueType,
    Milestone,
    Priority,
    NewIssueAssignees,
    NewIssueLabels,
    FilterAssignee,
    FilterLabels,
    FilterPriority,
    RowStatus,
    RowAssignees,
    RowLabels,
    RowPriority,
}

/// A background and the text colour to draw over it, both `#RRGGBB`.
#[uniffi::remote(Record)]
pub struct ChipColorView {
    pub background: String,
    pub foreground: String,
}

/// One row of a picker: see `ot_app_core::PickerRowView`.
#[uniffi::remote(Record)]
pub struct PickerRowView {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub avatar_url: Option<String>,
    pub swatch: Option<ChipColorView>,
    pub checked: bool,
    pub highlighted: bool,
    pub title_highlights: Vec<HighlightRange>,
    pub subtitle_highlights: Vec<HighlightRange>,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct PickerView {
    pub query: String,
    pub rows: Vec<PickerRowView>,
    pub highlighted: Option<String>,
    pub single: bool,
    pub checked_count: u32,
    pub empty_message: Option<String>,
}

#[uniffi::remote(Record)]
pub struct IssueUserView {
    pub id: String,
    pub login: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
}

#[uniffi::remote(Record)]
pub struct IssueLabelView {
    pub name: String,
    pub description: Option<String>,
    pub color: Option<ChipColorView>,
}

#[uniffi::remote(Record)]
pub struct IssueTypeView {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub color: Option<ChipColorView>,
}

#[uniffi::remote(Record)]
pub struct IssueMilestoneView {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub due_label: Option<String>,
}

#[uniffi::remote(Record)]
pub struct IssueControlView {
    pub kind: IssuePickerKind,
    pub label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AssignYourselfView {
    pub label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct IssueChoicePickerView {
    pub kind: IssuePickerKind,
    pub title: String,
    pub search_placeholder: String,
    pub picker: PickerView,
    pub loading: bool,
    pub error: Option<String>,
    pub retry_label: String,
    pub refresh_label: Option<String>,
    pub can_refresh: bool,
    pub can_clear: bool,
    pub clear_label: String,
    pub assign_yourself: Option<AssignYourselfView>,
    pub apply_disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct DuplicatePromptView {
    pub heading: String,
    pub label: String,
    pub placeholder: String,
    pub draft: String,
    pub error: Option<String>,
    pub original: Option<String>,
    pub submit_label: String,
    pub cancel_label: String,
    pub can_submit: bool,
    pub submit_disabled_reason: Option<String>,
    pub submitting: bool,
}

/// What a feedback sheet's controls do: see `ot_app_core::feedback::FeedbackInput`.
#[uniffi::remote(Enum)]
pub enum FeedbackInput {
    Open { kind: FeedbackKind },
    SetTitle { text: String },
    SetBody { text: String },
    ToggleDiagnostics,
    Submit,
    OpenInBrowser,
    Investigate,
    Close,
}

/// Bug report or feature request: see `ot_app_core::domain::FeedbackKind`.
#[uniffi::remote(Enum)]
pub enum FeedbackKind {
    Bug,
    Feature,
}

/// Why a comment is hidden: see `ot_app_core::domain::HideReason`.
#[uniffi::remote(Enum)]
pub enum HideReason {
    Spam,
    Abuse,
    OffTopic,
    Outdated,
    Duplicate,
    Resolved,
}

/// One "…" menu entry on the issue or a comment.
#[uniffi::remote(Enum)]
pub enum IssueAction {
    QuoteReply,
    ReferenceInNewIssue,
    Edit,
    Pin,
    Unpin,
    Hide,
    Unhide,
    Delete,
}

#[uniffi::remote(Record)]
pub struct HideReasonChoiceView {
    pub reason: HideReason,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct IssueActionView {
    pub id: IssueAction,
    pub label: String,
    pub destructive: bool,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub hide_reasons: Vec<HideReasonChoiceView>,
}

#[uniffi::remote(Record)]
pub struct IssueMenuView {
    pub copy_actions: Vec<CopyActionView>,
    pub actions: Vec<IssueActionView>,
}

#[uniffi::remote(Record)]
pub struct IssueEditView {
    pub heading: String,
    pub title: Option<String>,
    pub body: String,
    pub save_label: String,
    pub cancel_label: String,
    pub saving: bool,
    pub can_save: bool,
    pub save_disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct IssueDeleteView {
    pub heading: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
    pub deleting: bool,
    pub can_confirm: bool,
    pub confirm_disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct LinkChatChoiceView {
    pub chat_id: String,
    pub title: String,
}

#[uniffi::remote(Record)]
pub struct IssueRowView {
    pub key: String,
    pub display_key: String,
    pub title: String,
    pub state_label: String,
    pub state_tone: Tone,
    pub assignees: Vec<IssueUserView>,
    pub assignees_label: Option<String>,
    pub labels: Vec<IssueLabelView>,
    pub updated_label: Option<String>,
    pub updated_short: Option<String>,
    pub url: String,
    pub selected: bool,
    pub focused: bool,
    pub state_icon: IssueStateIcon,
    pub priority: Option<IssuePriorityView>,
    pub linked_work: Option<LinkedWorkView>,
}

#[uniffi::remote(Record)]
pub struct IssuePriorityView {
    pub name: String,
    pub rank: IssuePriorityRank,
}

#[uniffi::remote(Record)]
pub struct IssueGroupChoiceView {
    pub group: IssueGroupBy,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct IssueSortChoiceView {
    pub sort: IssueSort,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct IssueGroupView {
    pub label: String,
    pub show_header: bool,
    pub tone: Tone,
    pub count: u32,
    pub rows: Vec<IssueRowView>,
}

#[uniffi::remote(Record)]
pub struct IssueFilterButtonView {
    pub kind: IssueFilterKind,
    pub label: String,
    pub value: Option<String>,
    pub active: bool,
    pub input: IssuesInput,
    pub disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct IssueKeyHintView {
    pub keys: String,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct LinkedWorkView {
    pub text: String,
    pub tone: Tone,
    pub more: Option<String>,
}

#[uniffi::remote(Record)]
pub struct IssueTransitionView {
    pub id: String,
    pub label: String,
    pub to_label: String,
    pub to_tone: Tone,
    pub to_icon: IssueStateIcon,
    pub asks_for_original: bool,
}

#[uniffi::remote(Record)]
pub struct IssueCommentView {
    pub id: String,
    pub url: Option<String>,
    pub author: String,
    pub body: Document,
    pub body_text: String,
    pub created_label: Option<String>,
    pub menu: IssueMenuView,
    pub hidden_reason: Option<String>,
    pub expanded: bool,
    pub expand_label: Option<String>,
    pub editing: Option<IssueEditView>,
    pub pending_delete: Option<IssueDeleteView>,
}

#[uniffi::remote(Record)]
pub struct IssueDetailView {
    pub automation_runs: Option<AutomationRunsAboutView>,
    pub key: String,
    pub display_key: String,
    pub title: String,
    pub state_label: String,
    pub state_tone: Tone,
    pub assignees: Vec<IssueUserView>,
    pub assignees_label: String,
    pub labels: Vec<IssueLabelView>,
    pub assignee_control: Option<IssueControlView>,
    pub assign_yourself: Option<AssignYourselfView>,
    pub label_control: Option<IssueControlView>,
    pub issue_type: Option<IssueTypeView>,
    pub type_control: Option<IssueControlView>,
    pub milestone: Option<IssueMilestoneView>,
    pub milestone_control: Option<IssueControlView>,
    pub duplicate_prompt: Option<DuplicatePromptView>,
    pub url: String,
    pub open_label: String,
    pub byline: Option<String>,
    pub body: Option<Document>,
    pub body_text: String,
    pub body_empty_message: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub comments_heading: String,
    pub comments: Vec<IssueCommentView>,
    pub comments_empty_message: Option<String>,
    pub transitions_label: String,
    pub transitions: Vec<IssueTransitionView>,
    pub transitions_loading: bool,
    pub can_transition: bool,
    pub transition_disabled_reason: Option<String>,
    pub transitioning: Option<String>,
    pub comment_draft: String,
    pub comment_placeholder: String,
    pub comment_label: String,
    pub can_comment: bool,
    pub comment_disabled_reason: Option<String>,
    pub comment_sending: bool,
    pub comment_focus: u64,
    pub menu: IssueMenuView,
    pub pinned: bool,
    pub editing: Option<IssueEditView>,
    pub pending_delete: Option<IssueDeleteView>,
    pub link_chat_label: String,
    pub link_chat_choices: Vec<LinkChatChoiceView>,
    pub link_new_chat_label: String,
    pub can_link_chat: bool,
    pub link_chat_disabled_reason: Option<String>,
    pub can_link_new_chat: bool,
    pub link_new_chat_disabled_reason: Option<String>,
    pub linking_chat: bool,
    pub link_chat_status: Option<String>,
    pub create_plan_label: String,
    pub can_create_plan: bool,
    pub create_plan_disabled_reason: Option<String>,
    pub creating_plan: bool,
    pub position: Option<StepperView>,
    pub rail_title: String,
    pub rail_note: String,
    pub rail: RailView,
    pub properties_heading: String,
    pub properties: Vec<PropertyRowView>,
    pub keys_heading: String,
    pub keys: Vec<PropertyRowView>,
    pub status_menu: IssueStatusMenuView,
    pub work: IssueWorkView,
    pub activity: IssueActivityView,
    pub dock: IssueDockView,
}

#[uniffi::remote(Record)]
pub struct NewIssueSheetView {
    pub heading: String,
    pub title_label: String,
    pub title: String,
    pub title_placeholder: String,
    pub body_label: String,
    pub body: String,
    pub body_placeholder: String,
    pub labels_label: String,
    pub labels: Vec<IssueLabelView>,
    pub label_control: Option<IssueControlView>,
    pub assignees_label: String,
    pub assignees: Vec<IssueUserView>,
    pub assignee_control: Option<IssueControlView>,
    pub submit_label: String,
    pub cancel_label: String,
    pub can_submit: bool,
    pub submitting: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct IssuesUnavailableView {
    pub message: String,
    pub action_label: String,
    pub action: IssuesInput,
}

#[uniffi::remote(Record)]
pub struct IssuesView {
    pub title: String,
    pub repository_label: String,
    pub repository_groups: Vec<WorktreeScopeGroupView>,
    pub repository_id: Option<String>,
    pub repository_name: String,
    pub can_pick_repository: bool,
    pub tracker_label: Option<String>,
    pub toolbar: RouteToolbarView,
    pub tabs: Vec<UnderlineTabView>,
    pub group_label: String,
    pub group_choices: Vec<IssueGroupChoiceView>,
    pub sort_label: String,
    pub sort_choices: Vec<IssueSortChoiceView>,
    pub filters: Vec<IssueFilterButtonView>,
    pub assignee_filter: Option<IssueUserView>,
    pub assignee_control: Option<IssueControlView>,
    pub label_filter: Vec<IssueLabelView>,
    pub label_control: Option<IssueControlView>,
    pub picker: Option<IssueChoicePickerView>,
    pub query: String,
    pub query_placeholder: String,
    pub can_clear_filters: bool,
    pub clear_filters_label: String,
    pub groups: Vec<IssueGroupView>,
    pub synced_label: Option<String>,
    pub footer_label: Option<String>,
    pub key_strip: Vec<IssueKeyHintView>,
    pub filter_focus: u64,
    pub loading: bool,
    pub loaded: bool,
    pub empty_message: Option<String>,
    pub unavailable: Option<IssuesUnavailableView>,
    pub error: Option<String>,
    pub stale: bool,
    pub refresh_label: String,
    pub can_refresh: bool,
    pub new_issue_label: String,
    pub can_create: bool,
    pub create_disabled_reason: Option<String>,
    pub new_issue: Option<NewIssueSheetView>,
    pub detail: Option<IssueDetailView>,
}

#[uniffi::remote(Record)]
pub struct IssueCredentialInput {
    pub username: String,
    pub secret: String,
}

#[uniffi::remote(Enum)]
pub enum IssueSettingsInput {
    Open,
    Refresh,
    ResetScope,
    ScopeChanged {
        repository_id: Option<String>,
    },
    TrackerChosen {
        tracker: String,
    },
    CredentialSubmitted {
        tracker: String,
        credential: IssueCredentialInput,
    },
    CredentialCleared {
        tracker: String,
    },
    LinearTeamChosen {
        team: Option<String>,
    },
    JiraSiteCommitted {
        text: String,
    },
    JiraProjectChosen {
        project: Option<String>,
    },
    Reset {
        key: String,
    },
}

#[uniffi::remote(Record)]
pub struct IssueTrackerChoiceView {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct IssueTrackerPickerView {
    pub info: SourceControlRowInfo,
    pub options: Vec<IssueTrackerChoiceView>,
    pub selected: String,
}

#[uniffi::remote(Record)]
pub struct IssueCredentialView {
    pub tracker: String,
    pub title: String,
    pub help: String,
    pub username_label: Option<String>,
    pub secret_label: String,
    pub secret_placeholder: String,
    pub save_label: String,
    pub clear_label: String,
    pub is_set: bool,
    pub username: Option<String>,
    pub hint: Option<String>,
    pub status_label: String,
    pub status_tone: Tone,
    pub can_edit: bool,
    pub can_clear: bool,
    pub busy: bool,
    pub error: Option<String>,
}

/// The usage-limit card under a turn: see `ot_app_core::UsageLimitView`.
#[uniffi::remote(Record)]
pub struct UsageLimitView {
    pub chat_id: String,
    pub pending_label: Option<String>,
    pub cancel_label: String,
    pub resume_now_label: String,
    pub resume_at_label: Option<String>,
    pub snooze_label: String,
    pub snooze_opens_presets: bool,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

/// A button of the usage-limit card: see `ot_app_core::UsageLimitAction`.
#[uniffi::remote(Enum)]
pub enum UsageLimitAction {
    ResumeNow,
    ResumeAtReset,
    SnoozeUntilReset,
    CancelResume,
}

/// Settings › Import: see `ot_app_core::SessionImportView`.
#[uniffi::remote(Record)]
pub struct SessionImportView {
    pub header: String,
    pub import_label: String,
    pub can_import: bool,
    pub disabled_reason: Option<String>,
    pub search: String,
    pub search_placeholder: String,
    pub all: bool,
    pub rows: Vec<SessionImportRowView>,
    pub note: Option<String>,
    pub missing_heading: Option<String>,
    pub missing_open: bool,
    pub missing: Vec<SessionImportRowView>,
    pub progress: Option<SessionImportProgressView>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SessionImportRowView {
    pub path: String,
    pub title: String,
    pub path_label: String,
    pub ticked: bool,
    pub sources: Vec<SessionImportSourceView>,
    pub sessions_label: String,
    pub last_active_ms: Option<i64>,
    pub note: String,
    pub history_note: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SessionImportSourceView {
    pub name: String,
    pub sessions: u32,
}

#[uniffi::remote(Record)]
pub struct SessionImportProgressView {
    pub running: bool,
    pub cancelling: bool,
    pub label: String,
    pub percent: u32,
    pub indexing_label: Option<String>,
    pub result: Option<String>,
    pub warnings: Vec<String>,
    pub can_cancel: bool,
}

#[uniffi::remote(Record)]
pub struct SessionImportCardView {
    pub message: String,
    pub action_label: String,
    pub dismiss_label: String,
}

/// What the user does on Settings › Import and its card: see `ot_app_core::SessionImportInput`.
#[uniffi::remote(Enum)]
pub enum SessionImportInput {
    Open,
    SearchChanged { text: String },
    ModeChanged { all: bool },
    ToggleRow { path: String },
    ToggleMissing,
    Start,
    Cancel,
    DismissCard,
}

/// See `ot_app_core::secrets_settings::SecretsInput`.
#[uniffi::remote(Enum)]
pub enum SecretsInput {
    Open,
    Refresh,
    ModeChosen { id: String },
    AccountCommitted { text: String },
    HostCommitted { text: String },
    TokenSubmitted { token: String },
    TokenCleared,
    Check { reference: String },
}

/// See `ot_app_core::secrets_settings::SecretsStatusRowView`.
#[uniffi::remote(Record)]
pub struct SecretsStatusRowView {
    pub id: String,
    pub label: String,
    pub description: String,
    pub status_label: String,
    pub status_tone: Tone,
}

/// See `ot_app_core::secrets_settings::SecretsModeView`.
#[uniffi::remote(Record)]
pub struct SecretsModeView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// See `ot_app_core::secrets_settings::SecretsTextView`.
#[uniffi::remote(Record)]
pub struct SecretsTextView {
    pub label: String,
    pub description: String,
    pub value: String,
    pub placeholder: String,
}

/// See `ot_app_core::secrets_settings::SecretsTokenView`.
#[uniffi::remote(Record)]
pub struct SecretsTokenView {
    pub label: String,
    pub description: String,
    pub placeholder: String,
    pub save_label: String,
    pub clear_label: String,
    pub can_clear: bool,
}

/// See `ot_app_core::secrets_settings::SecretsUseView`.
#[uniffi::remote(Record)]
pub struct SecretsUseView {
    pub label: String,
    pub place: String,
    pub reference: String,
    pub field: CredentialFieldView,
}

/// See `ot_app_core::secrets_settings::CredentialCheckView`.
#[uniffi::remote(Record)]
pub struct CredentialCheckView {
    pub reference: String,
    pub checking: bool,
    pub message: String,
    pub tone: Tone,
    pub refused: bool,
    pub unreachable: bool,
}

/// See `ot_app_core::secrets_settings::CredentialFieldView`.
#[uniffi::remote(Record)]
pub struct CredentialFieldView {
    pub reference: bool,
    pub check_label: String,
    pub can_check: bool,
    pub checking: bool,
    pub message: Option<String>,
    pub tone: Tone,
    pub blocks_save: bool,
    pub save_anyway: bool,
}

/// See `ot_app_core::secrets_settings::SecretsSettingsView`.
#[uniffi::remote(Record)]
pub struct SecretsSettingsView {
    pub explanation: String,
    pub status_heading: String,
    pub status: Vec<SecretsStatusRowView>,
    pub refresh_label: String,
    pub refresh_description: String,
    pub can_refresh: bool,
    pub sign_in_heading: String,
    pub modes: Vec<SecretsModeView>,
    pub mode_description: String,
    pub environment_note: Option<String>,
    pub account: Option<SecretsTextView>,
    pub host: Option<SecretsTextView>,
    pub token: Option<SecretsTokenView>,
    pub uses_heading: String,
    pub uses: Vec<SecretsUseView>,
    pub uses_empty: Option<String>,
    pub can_edit: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// Settings › Devices: see `ot_app_core::devices_settings::DevicesSettingsView`.
#[uniffi::remote(Record)]
pub struct DevicesSettingsView {
    pub tools_heading: String,
    pub kinds: Vec<DeviceKindRowView>,
    pub check_label: String,
    pub can_check: bool,
    pub agents_heading: String,
    pub agents_label: String,
    pub agents_description: String,
    pub agents_allowed: bool,
    pub agents_enabled: bool,
    pub disabled_reason: Option<String>,
    pub connect_heading: String,
    pub usb_label: String,
    pub usb_description: String,
    pub wireless_label: String,
    pub wireless_description: String,
    pub sources: DeviceSourcesView,
    pub versions: DeviceVersionsView,
    pub setup: Option<DevicesSetupView>,
    pub error: Option<String>,
}

/// A kind of device on Settings › Devices: see `ot_app_core::devices_settings::DeviceKindRowView`.
#[uniffi::remote(Record)]
pub struct DeviceKindRowView {
    pub id: String,
    pub label: String,
    pub description: String,
    pub status_label: String,
    pub status_tone: Tone,
}

/// See `ot_app_core::domain::UsageConsentKind`.
#[uniffi::remote(Enum)]
pub enum UsageConsentKind {
    History,
    Limits,
}

/// See `ot_app_core::usage_consent::UsageConsentInput`.
#[uniffi::remote(Enum)]
pub enum UsageConsentInput {
    Answered {
        agent: String,
        kind: UsageConsentKind,
        allowed: bool,
    },
}

/// A question on the Usage page: see `ot_app_core::usage_consent::UsageConsentCardView`.
#[uniffi::remote(Record)]
pub struct UsageConsentCardView {
    pub agent: String,
    pub title: String,
    pub message: String,
    pub allow_label: String,
    pub deny_label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// Settings › Agent CLIs' Usage card: see `ot_app_core::usage_consent::UsageConsentSettingsView`.
#[uniffi::remote(Record)]
pub struct UsageConsentSettingsView {
    pub heading: String,
    pub description: String,
    pub rows: Vec<UsageConsentRowView>,
    pub empty_label: Option<String>,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// One of its switches: see `ot_app_core::usage_consent::UsageConsentRowView`.
#[uniffi::remote(Record)]
pub struct UsageConsentRowView {
    pub id: String,
    pub agent: String,
    pub kind: UsageConsentKind,
    pub label: String,
    pub description: String,
    pub on: bool,
}

/// See `ot_app_core::subscription_limits::SubscriptionLimitsInput`.
#[uniffi::remote(Enum)]
pub enum SubscriptionLimitsInput {
    Show {
        limits: bool,
    },
    Refresh,
    Answered {
        machine: Option<String>,
        agent: String,
        allowed: bool,
    },
    RefreshCard,
    CloseCard,
}

/// The Usage page's Limits view: see `ot_app_core::subscription_limits::SubscriptionLimitsView`.
#[uniffi::remote(Record)]
pub struct SubscriptionLimitsView {
    pub machines: Vec<LimitsNoteView>,
    pub questions: Vec<LimitsQuestionView>,
    pub groups: Vec<LimitsGroupView>,
    pub silent_note: Option<String>,
    pub empty_message: Option<String>,
    pub reading_label: Option<String>,
    pub can_refresh: bool,
    pub refresh_disabled_reason: Option<String>,
}

/// See `ot_app_core::subscription_limits::LimitsNoteView`.
#[uniffi::remote(Record)]
pub struct LimitsNoteView {
    pub text: String,
    pub tone: Tone,
}

/// See `ot_app_core::subscription_limits::LimitsQuestionView`.
#[uniffi::remote(Record)]
pub struct LimitsQuestionView {
    pub id: String,
    pub machine: Option<String>,
    pub agent: String,
    pub title: String,
    pub message: String,
    pub allow_label: String,
    pub deny_label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// See `ot_app_core::subscription_limits::LimitsGroupView`.
#[uniffi::remote(Record)]
pub struct LimitsGroupView {
    pub id: String,
    pub label: String,
    pub accounts: Vec<LimitsAccountView>,
    pub notes: Vec<LimitsNoteView>,
}

/// See `ot_app_core::subscription_limits::LimitsAccountView`.
#[uniffi::remote(Record)]
pub struct LimitsAccountView {
    pub id: String,
    pub title: String,
    pub plan: Option<String>,
    pub machines: String,
    pub source: Option<String>,
    pub windows: Vec<LimitWindowView>,
    pub read_label: Option<String>,
    pub problem: Option<String>,
    pub credits: Option<String>,
    pub credits_note: Option<String>,
}

/// See `ot_app_core::subscription_limits::LimitWindowView`.
#[uniffi::remote(Record)]
pub struct LimitWindowView {
    pub id: String,
    pub label: String,
    pub percent_left: Option<f64>,
    pub left_label: String,
    pub reset_label: Option<String>,
    pub reset_at_label: Option<String>,
    pub state_label: Option<String>,
    pub tone: Tone,
    pub spoken: String,
}

/// The card `/usage-limits` opens: see `ot_app_core::LimitsCardView`.
#[uniffi::remote(Record)]
pub struct LimitsCardView {
    pub title: String,
    pub accounts: Vec<LimitsAccountView>,
    pub note: Option<LimitsNoteView>,
    pub reading_label: Option<String>,
    pub can_refresh: bool,
}

/// See `ot_app_core::usage_sources::UsageSourcesInput`.
#[uniffi::remote(Enum)]
pub enum UsageSourcesInput {
    Add,
    Edit { id: String },
    Close,
    SetLabel { text: String },
    SetUrl { text: String },
    DropToken { drop: bool },
    Save { token: String },
    Test { token: String },
    TestSaved { id: String },
    Remove { id: String },
    KeepIt,
    ConfirmRemove,
}

/// Settings › Agent CLIs' Usage sources: see `ot_app_core::usage_sources::UsageSourcesView`.
#[uniffi::remote(Record)]
pub struct UsageSourcesView {
    pub heading: String,
    pub description: String,
    pub rows: Vec<UsageSourceRowView>,
    pub empty_label: Option<String>,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
    pub sheet: Option<UsageSourceSheetView>,
}

#[uniffi::remote(Record)]
pub struct UsageSourceRowView {
    pub id: String,
    pub label: String,
    pub description: String,
    pub test: Option<UsageSourceTestView>,
    pub confirming: bool,
}

#[uniffi::remote(Record)]
pub struct UsageSourceTestView {
    pub text: String,
    pub tone: Tone,
    pub accounts: Vec<String>,
}

#[uniffi::remote(Record)]
pub struct UsageSourceSheetView {
    pub heading: String,
    pub label: String,
    pub url: String,
    pub token_note: String,
    pub drop_label: Option<String>,
    pub dropping: bool,
    pub can_save: bool,
    pub can_test: bool,
    pub enabled: bool,
    pub save_label: String,
    pub test: Option<UsageSourceTestView>,
    pub error: Option<String>,
}

/// See `ot_app_core::usage_prices::UsageRate`.
#[uniffi::remote(Enum)]
pub enum UsageRate {
    Input,
    Output,
    CacheRead,
    CacheWrite,
}

/// See `ot_app_core::usage_prices::UsageModelRef`.
#[uniffi::remote(Record)]
pub struct UsageModelRef {
    pub provider: String,
    pub model: String,
}

/// See `ot_app_core::usage_prices::UsagePricesInput`.
#[uniffi::remote(Enum)]
pub enum UsagePricesInput {
    Open { model: Option<UsageModelRef> },
    Close,
    Toggle { model: UsageModelRef },
    SetRate { rate: UsageRate, text: String },
    SetTarget { target: Option<String> },
    Save,
    Reset,
}

/// The Model prices sheet: see `ot_app_core::usage_prices::UsagePricesView`.
#[uniffi::remote(Record)]
pub struct UsagePricesView {
    pub heading: String,
    pub description: String,
    pub machines_note: Option<String>,
    pub groups: Vec<UsagePriceGroupView>,
    pub empty_label: Option<String>,
    pub error: Option<String>,
    pub focus_rates: bool,
}

#[uniffi::remote(Record)]
pub struct UsagePriceGroupView {
    pub label: String,
    pub rows: Vec<UsagePriceRowView>,
}

#[uniffi::remote(Record)]
pub struct UsagePriceRowView {
    pub model: UsageModelRef,
    pub calls: String,
    pub price: String,
    pub unpriced: bool,
    pub custom: bool,
    pub mapped: Option<String>,
    pub differs_note: Option<String>,
    pub unsaved: bool,
    pub editor: Option<UsagePriceEditorView>,
}

#[uniffi::remote(Record)]
pub struct UsagePriceEditorView {
    pub shipped: String,
    pub rates: Vec<UsageRateFieldView>,
    pub target: String,
    pub targets: Vec<String>,
    pub can_map: bool,
    pub target_note: String,
    pub target_error: Option<String>,
    pub can_save: bool,
    pub save_note: Option<String>,
    pub reset_label: String,
    pub can_reset: bool,
    pub error: Option<String>,
    pub status: Option<String>,
    pub saving: bool,
}

#[uniffi::remote(Record)]
pub struct UsageRateFieldView {
    pub rate: UsageRate,
    pub label: String,
    pub text: String,
    pub error: Option<String>,
}

/// The first-time question: see `ot_app_core::devices_settings::DevicesSetupView`.
#[uniffi::remote(Record)]
pub struct DevicesSetupView {
    pub heading: String,
    pub message: String,
    pub allow_label: String,
    pub deny_label: String,
}

/// What the user does on Settings › Devices: see `ot_app_core::devices_settings::DevicesSettingsInput`.
#[uniffi::remote(Enum)]
pub enum DevicesSettingsInput {
    Open,
    CheckAgain,
    PaneShown,
    AgentsAllowedChanged { on: bool },
    Sources { input: DeviceSourcesInput },
    Versions { input: DeviceVersionsInput },
}

/// The machines used over SSH: see `ot_app_core::devices_settings::DeviceSourcesView`.
#[uniffi::remote(Record)]
pub struct DeviceSourcesView {
    pub heading: String,
    pub description: String,
    pub rows: Vec<DeviceSourceRowView>,
    pub empty_label: Option<String>,
    pub remove_label: String,
    pub add_heading: String,
    pub ssh_label: String,
    pub ssh_description: String,
    pub placeholder: String,
    pub target: String,
    pub aliases: Vec<String>,
    pub test_label: String,
    pub add_label: String,
    pub can_manage: bool,
    pub can_test: bool,
    pub can_add: bool,
    pub disabled_reason: Option<String>,
    pub test: Option<DeviceSourceTestView>,
    pub error: Option<String>,
}

/// One of them: see `ot_app_core::devices_settings::DeviceSourceRowView`.
#[uniffi::remote(Record)]
pub struct DeviceSourceRowView {
    pub target: String,
    pub description: String,
    pub status_label: String,
    pub status_tone: Tone,
    pub busy: bool,
}

/// A connection test: see `ot_app_core::devices_settings::DeviceSourceTestView`.
#[uniffi::remote(Record)]
pub struct DeviceSourceTestView {
    pub target: String,
    pub message: Option<String>,
    pub running: bool,
    pub lines: Vec<DeviceSourceCheckView>,
}

/// A line of one: see `ot_app_core::devices_settings::DeviceSourceCheckView`.
#[uniffi::remote(Record)]
pub struct DeviceSourceCheckView {
    pub label: String,
    pub ok: bool,
    pub detail: String,
    pub fix: Option<String>,
}

/// See `ot_app_core::devices_settings::DeviceSourcesInput`.
#[uniffi::remote(Enum)]
pub enum DeviceSourcesInput {
    TargetChanged { text: String },
    Test { target: String },
    Add,
    Remove { target: String },
}

/// The versions of tools and helpers: see `ot_app_core::devices_settings::DeviceVersionsView`.
#[uniffi::remote(Record)]
pub struct DeviceVersionsView {
    pub heading: String,
    pub description: String,
    pub check_label: String,
    pub can_check: bool,
    pub machines: Vec<DeviceMachineVersionsView>,
    pub empty_label: Option<String>,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// A machine's: see `ot_app_core::devices_settings::DeviceMachineVersionsView`.
#[uniffi::remote(Record)]
pub struct DeviceMachineVersionsView {
    pub name: String,
    pub problem: Option<String>,
    pub tools: Vec<DeviceToolVersionView>,
    pub helpers: Vec<DeviceHelperVersionView>,
}

/// See `ot_app_core::devices_settings::DeviceToolVersionView`.
#[uniffi::remote(Record)]
pub struct DeviceToolVersionView {
    pub name: String,
    pub version: String,
}

/// See `ot_app_core::devices_settings::DeviceHelperVersionView`.
#[uniffi::remote(Record)]
pub struct DeviceHelperVersionView {
    pub id: String,
    pub label: String,
    pub description: String,
    pub status_label: String,
    pub status_tone: Tone,
    pub update_label: Option<String>,
    pub can_update: bool,
}

/// See `ot_app_core::devices_settings::DeviceVersionsInput`.
#[uniffi::remote(Enum)]
pub enum DeviceVersionsInput {
    Check,
    Update { id: String },
}

/// See `ot_app_core::devices_pane::DeviceNoticeView`.
#[uniffi::remote(Record)]
pub struct DeviceNoticeView {
    pub message: String,
    pub command: String,
    pub dismiss_label: String,
}

/// See `ot_app_core::devices_pane::DeviceAgentView`.
#[uniffi::remote(Record)]
pub struct DeviceAgentView {
    pub message: String,
    pub held: bool,
    pub action_label: String,
}

/// A thread's Devices pane: see `ot_app_core::devices_pane::DevicesPaneView`.
#[uniffi::remote(Record)]
pub struct DevicesPaneView {
    pub tabs: Vec<DeviceTabView>,
    pub new_label: String,
    pub toolbar: Vec<DeviceToolView>,
    pub agent: Option<DeviceAgentView>,
    pub notice: Option<DeviceNoticeView>,
    pub confirm: Option<DeviceConfirmView>,
    pub picker: Option<DevicePickerView>,
    pub screen: Option<DeviceScreenView>,
    pub stage: Option<DeviceStageView>,
    pub drawer: Option<DeviceDrawerView>,
    pub setup: Option<DevicesSetupView>,
    pub floating: Option<FloatingDeviceView>,
    pub button: Option<DeviceButtonView>,
    pub error: Option<String>,
}

/// The device over the chat: see `ot_app_core::devices_pane::FloatingDeviceView`.
#[uniffi::remote(Record)]
pub struct FloatingDeviceView {
    pub title: String,
    pub detail: String,
    pub devices: Vec<DeviceTabView>,
    pub collapsed: bool,
    pub corner: PreviewCorner,
    pub landscape: bool,
    pub tools: Vec<DeviceToolView>,
}

/// The button above a phone's composer: see `ot_app_core::devices_pane::DeviceButtonView`.
#[uniffi::remote(Record)]
pub struct DeviceButtonView {
    pub label: String,
    pub detail: String,
    pub live: bool,
}

/// What happens to the devices outside the pane: see `ot_app_core::devices_pane::DeviceFloatInput`.
#[uniffi::remote(Enum)]
pub enum DeviceFloatInput {
    Watch,
    Unwatch,
    Show { area: DevicesArea },
    Hide,
    Select { device_id: String },
    ToggleCollapsed,
    Close,
    MoveTo { corner: PreviewCorner },
    Dock,
    OpenPane,
}

/// A button of the device toolbar: see `ot_app_core::devices_pane::DeviceTool`.
#[uniffi::remote(Enum)]
pub enum DeviceTool {
    Home,
    Back,
    Recents,
    RotateLeft,
    RotateRight,
    Fold,
    Unfold,
    ThreeD,
    Tools,
    Float,
    PowerOff,
}

/// How that button is drawn: see `ot_app_core::devices_pane::DeviceToolView`.
#[uniffi::remote(Record)]
pub struct DeviceToolView {
    pub tool: DeviceTool,
    pub label: String,
    pub tip: String,
    pub enabled: bool,
    pub on: bool,
}

/// The question Power off asks: see `ot_app_core::devices_pane::DeviceConfirmView`.
#[uniffi::remote(Record)]
pub struct DeviceConfirmView {
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

/// How far the 3D view is turned: see `ot_app_core::devices_pane::DeviceTiltView`.
#[uniffi::remote(Record)]
pub struct DeviceTiltView {
    pub yaw: f64,
    pub pitch: f64,
}

/// An open device: see `ot_app_core::devices_pane::DeviceTabView`.
#[uniffi::remote(Record)]
pub struct DeviceTabView {
    pub id: String,
    pub title: String,
    pub selected: bool,
    pub connecting: bool,
}

/// The devices to pick from: see `ot_app_core::devices_pane::DevicePickerView`.
#[uniffi::remote(Record)]
pub struct DevicePickerView {
    pub heading: String,
    pub groups: Vec<DeviceGroupView>,
    pub message: Option<String>,
    pub fixes: Vec<DeviceKindRowView>,
    pub settings_label: String,
    pub refresh_label: String,
    pub can_refresh: bool,
    pub can_close: bool,
}

/// The devices of one kind: see `ot_app_core::devices_pane::DeviceGroupView`.
#[uniffi::remote(Record)]
pub struct DeviceGroupView {
    pub label: String,
    pub devices: Vec<DeviceChoiceView>,
}

/// A device to pick: see `ot_app_core::devices_pane::DeviceChoiceView`.
#[uniffi::remote(Record)]
pub struct DeviceChoiceView {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub state_label: String,
    pub state_tone: Tone,
    pub action_label: String,
    pub enabled: bool,
    pub note: Option<String>,
}

/// The selected device's screen: see `ot_app_core::devices_pane::DeviceScreenView`.
#[uniffi::remote(Record)]
pub struct DeviceScreenView {
    pub data: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub bezel: f64,
    pub tilt: Option<DeviceTiltView>,
    pub outline: Option<DeviceOutlineView>,
}

/// What shows in place of a screen: see `ot_app_core::devices_pane::DeviceStageView`.
#[uniffi::remote(Record)]
pub struct DeviceStageView {
    pub message: String,
    pub action_label: Option<String>,
}

/// The area a device is drawn in: see `ot_app_core::devices_pane::DevicesArea`.
#[uniffi::remote(Record)]
pub struct DevicesArea {
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

/// What the user does in the Devices pane: see `ot_app_core::devices_pane::DevicesPaneInput`.
#[uniffi::remote(Enum)]
pub enum DevicesPaneInput {
    Show {
        area: DevicesArea,
    },
    Hide,
    Resize {
        area: DevicesArea,
    },
    OpenPicker,
    ClosePicker,
    Refresh,
    Pick {
        device_id: String,
    },
    SelectTab {
        device_id: String,
    },
    CloseTab {
        device_id: String,
    },
    Connect,
    TakeControl,
    HandBack,
    Tool {
        tool: DeviceTool,
    },
    Drawer {
        input: DeviceDrawerInput,
    },
    Float {
        input: DeviceFloatInput,
    },
    ConfirmPowerOff,
    CancelPowerOff,
    ResetTilt,
    Pointer {
        phase: HostDeviceTouch,
        x: f64,
        y: f64,
    },
    Wheel {
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    },
    Text {
        text: String,
    },
    Key {
        key: String,
        modifiers: HostDeviceModifiers,
    },
    DismissNotice,
    DismissError,
}

/// What the user does in the Tools drawer: see `ot_app_core::devices_pane::DeviceDrawerInput`.
#[uniffi::remote(Enum)]
pub enum DeviceDrawerInput {
    Reload,
    Inspect,
    Hover {
        index: Option<u32>,
    },
    Select {
        index: u32,
    },
    Switch {
        setting: HostDeviceSetting,
        on: bool,
    },
    Choose {
        setting: HostDeviceSetting,
        choice: String,
    },
    EditLatitude {
        text: String,
    },
    EditLongitude {
        text: String,
    },
    PickPlace {
        index: u32,
    },
    SetLocation,
    ClearLocation,
    Permission {
        id: String,
        access: HostDeviceAccess,
    },
    EditPayload {
        text: String,
    },
    SendPush,
    DismissError,
}

/// One value of a device's setting: see `ot_app_core::devices_pane::DeviceOptionView`.
#[uniffi::remote(Record)]
pub struct DeviceOptionView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// A device's setting: see `ot_app_core::devices_pane::DeviceControlView`.
#[uniffi::remote(Record)]
pub struct DeviceControlView {
    pub setting: HostDeviceSetting,
    pub name: String,
    pub label: String,
    pub on: bool,
    pub options: Vec<DeviceOptionView>,
    pub enabled: bool,
    pub note: Option<String>,
}

/// Settings that go together: see `ot_app_core::devices_pane::DeviceControlGroupView`.
#[uniffi::remote(Record)]
pub struct DeviceControlGroupView {
    pub label: String,
    pub controls: Vec<DeviceControlView>,
}

/// A row of the accessibility tree: see `ot_app_core::devices_pane::DeviceElementView`.
#[uniffi::remote(Record)]
pub struct DeviceElementView {
    pub depth: u32,
    pub role: String,
    pub label: String,
    pub frame: String,
    pub selected: bool,
}

/// Inspect app: see `ot_app_core::devices_pane::DeviceInspectView`.
#[uniffi::remote(Record)]
pub struct DeviceInspectView {
    pub action_label: String,
    pub enabled: bool,
    pub note: String,
    pub elements: Vec<DeviceElementView>,
}

/// Mock location: see `ot_app_core::devices_pane::DeviceLocationView`.
#[uniffi::remote(Record)]
pub struct DeviceLocationView {
    pub latitude: String,
    pub longitude: String,
    pub places: Vec<String>,
    pub enabled: bool,
    pub can_set: bool,
    pub can_clear: bool,
    pub note: Option<String>,
}

/// A permission of the app in front: see `ot_app_core::devices_pane::DevicePermissionView`.
#[uniffi::remote(Record)]
pub struct DevicePermissionView {
    pub id: String,
    pub label: String,
    pub state_label: Option<String>,
    pub allowed: bool,
    pub enabled: bool,
    pub note: Option<String>,
}

/// Its permissions: see `ot_app_core::devices_pane::DevicePermissionsView`.
#[uniffi::remote(Record)]
pub struct DevicePermissionsView {
    pub rows: Vec<DevicePermissionView>,
    pub note: Option<String>,
}

/// Test push: see `ot_app_core::devices_pane::DevicePushView`.
#[uniffi::remote(Record)]
pub struct DevicePushView {
    pub payload: String,
    pub enabled: bool,
    pub note: Option<String>,
}

/// The Tools drawer: see `ot_app_core::devices_pane::DeviceDrawerView`.
#[uniffi::remote(Record)]
pub struct DeviceDrawerView {
    pub app: Option<String>,
    pub message: Option<String>,
    pub can_reload: bool,
    pub error: Option<String>,
    pub done: Option<String>,
    pub inspect: DeviceInspectView,
    pub groups: Vec<DeviceControlGroupView>,
    pub location: Option<DeviceLocationView>,
    pub permissions: Option<DevicePermissionsView>,
    pub push: Option<DevicePushView>,
}

/// The outline of the element inspected: see `ot_app_core::devices_pane::DeviceOutlineView`.
#[uniffi::remote(Record)]
pub struct DeviceOutlineView {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[uniffi::remote(Enum)]
pub enum HostDeviceSetting {
    DarkMode,
    TextSize,
    IncreaseContrast,
    LayoutBounds,
    ShowTouches,
    VoiceOver,
    Location,
    Permissions,
    Push,
    Orientation,
    Wifi,
    MobileData,
    AirplaneMode,
}

#[uniffi::remote(Enum)]
pub enum HostDeviceAccess {
    Grant,
    Revoke,
    Reset,
}

#[uniffi::remote(Enum)]
pub enum HostDeviceTouch {
    Down,
    Move,
    Up,
}

#[uniffi::remote(Record)]
pub struct HostDeviceModifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub meta: bool,
}

/// See `ot_app_core::setting_inspector::SettingInspectorInput`.
#[uniffi::remote(Enum)]
pub enum SettingInspectorInput {
    Open { key: String, label: String },
    Close,
    ResetAll,
    CancelReset,
    ConfirmReset,
    ApplyToAll { environment: String },
}

#[uniffi::remote(Record)]
pub struct SettingMachinesView {
    pub environment: String,
    pub value: String,
    pub names: String,
    pub can_apply: bool,
}

#[uniffi::remote(Record)]
pub struct SettingsEnvironmentOptionView {
    pub key: String,
    pub label: String,
    pub detail: Option<String>,
    pub selected: bool,
}

/// See `ot_app_core::settings_environments::SettingsEnvironmentsView`.
#[uniffi::remote(Record)]
pub struct SettingsEnvironmentsView {
    pub label: String,
    pub options: Vec<SettingsEnvironmentOptionView>,
    pub selected_label: String,
    pub all: bool,
    pub scope_note: Option<String>,
    pub action_note: Option<String>,
    pub notices: Vec<String>,
    pub mixed: Vec<String>,
    pub mixed_label: String,
}

#[uniffi::remote(Record)]
pub struct SettingLayerView {
    pub label: String,
    pub name: Option<String>,
    pub value: String,
    pub is_set: bool,
    pub in_effect: bool,
}

#[uniffi::remote(Record)]
pub struct SettingOverrideView {
    pub key: String,
    pub kind: String,
    pub name: String,
    pub value: String,
    pub current: bool,
}

#[uniffi::remote(Record)]
pub struct SettingInspectorConfirmView {
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

/// See `ot_app_core::setting_inspector::SettingInspectorView`.
#[uniffi::remote(Record)]
pub struct SettingInspectorView {
    pub key: String,
    pub title: String,
    pub layers: Vec<SettingLayerView>,
    pub in_effect_label: String,
    pub project_note: Option<String>,
    pub loading: bool,
    pub overrides_heading: String,
    pub overrides: Vec<SettingOverrideView>,
    pub reset_label: String,
    pub can_reset: bool,
    pub reset_disabled_reason: Option<String>,
    pub confirm: Option<SettingInspectorConfirmView>,
    pub error: Option<String>,
    pub machines: Vec<SettingMachinesView>,
    pub skipped: Vec<String>,
    pub apply_label: String,
}

/// Settings › Agents' switches: see `ot_app_core::agent_switch_settings::AgentSwitchesView`.
#[uniffi::remote(Record)]
pub struct AgentSwitchesView {
    pub scope_label: String,
    pub scope_groups: Vec<WorktreeScopeGroupView>,
    pub scope_selected_label: String,
    pub scope_project_id: Option<String>,
    pub scope_repository_id: Option<String>,
    pub scope_status: String,
    pub scope_reset_label: String,
    pub scope_can_reset: bool,
    pub scope_reset_note: String,
    pub scope_enabled: bool,
    pub heading: String,
    pub description: String,
    pub rows: Vec<AgentSwitchRowView>,
    pub empty_label: Option<String>,
    pub show_machine_cards: bool,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// See `ot_app_core::agent_switch_settings::AgentSwitchRowView`.
#[uniffi::remote(Record)]
pub struct AgentSwitchRowView {
    pub driver: String,
    pub info: SourceControlRowInfo,
    pub on: bool,
}

/// See `ot_app_core::agent_switch_settings::AgentSwitchInput`.
#[uniffi::remote(Enum)]
pub enum AgentSwitchInput {
    Open,
    ResetScope,
    Switched { driver: String, on: bool },
    Reset { driver: String },
}

/// Settings › Threads: see `ot_app_core::thread_settings::ThreadSettingsView`.
#[uniffi::remote(Record)]
pub struct ThreadSettingsView {
    pub scope_label: String,
    pub scope_groups: Vec<WorktreeScopeGroupView>,
    pub scope_selected_label: String,
    pub scope_project_id: Option<String>,
    pub scope_repository_id: Option<String>,
    pub scope_status: String,
    pub scope_reset_label: String,
    pub scope_can_reset: bool,
    pub scope_reset_note: String,
    pub scope_enabled: bool,
    pub agent_heading: String,
    pub default_agent: SourceControlRowInfo,
    pub agent_options: Vec<ThreadOptionView>,
    pub agent_selected: String,
    pub agent_value: String,
    pub model_label: String,
    pub model_options: Vec<ThreadOptionView>,
    pub model_selected: String,
    pub effort_label: String,
    pub effort_options: Vec<ThreadOptionView>,
    pub effort_selected: String,
    pub heading: String,
    pub auto_resume_info: SourceControlRowInfo,
    pub auto_resume: bool,
    pub continue_info: SourceControlRowInfo,
    pub continue_after_restart: bool,
    pub show_device_rows: bool,
    pub device_heading: String,
    pub auto_open_changes_label: String,
    pub auto_open_changes_description: String,
    pub auto_open_changes: bool,
    pub strip_agent_credits_label: String,
    pub strip_agent_credits_description: String,
    pub strip_agent_credits: bool,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// See `ot_app_core::thread_settings::ThreadOptionView`.
#[uniffi::remote(Record)]
pub struct ThreadOptionView {
    pub id: String,
    pub label: String,
    pub can_select: bool,
}

/// What the user does on Settings › Threads: see `ot_app_core::thread_settings::ThreadSettingsInput`.
#[uniffi::remote(Enum)]
pub enum ThreadSettingsInput {
    Open,
    ResetScope,
    Reset { key: String },
    DefaultAgentChosen { id: String },
    DefaultModelChosen { id: String },
    DefaultEffortChosen { id: String },
    AutoResumeChanged { on: bool },
    ContinueAfterRestartChanged { on: bool },
}

#[uniffi::remote(Enum)]
pub enum PermissionSettingsInput {
    Open,
    ResetScope,
    ScopeChanged { repository_id: Option<String> },
    DefaultAccessChosen { id: String },
    Reset,
    RevokeRule { id: String },
}

#[uniffi::remote(Record)]
pub struct RepositoryRuleView {
    pub id: String,
    pub rule: String,
    pub added_label: String,
}

#[uniffi::remote(Record)]
pub struct PermissionModeOptionView {
    pub id: String,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct PermissionSettingsView {
    pub scope_label: String,
    pub scope_groups: Vec<WorktreeScopeGroupView>,
    pub scope_selected_label: String,
    pub scope_project_id: Option<String>,
    pub scope_repository_id: Option<String>,
    pub scope_status: String,
    pub scope_reset_label: String,
    pub scope_can_reset: bool,
    pub scope_reset_note: String,
    pub scope_enabled: bool,
    pub read_only: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
    pub heading: String,
    pub default_access: SourceControlRowInfo,
    pub options: Vec<PermissionModeOptionView>,
    pub selected: String,
    pub show_rules: bool,
    pub rules_heading: String,
    pub rules_note: String,
    pub rules: Vec<RepositoryRuleView>,
    pub revoke_label: String,
    pub can_revoke: bool,
}

#[uniffi::remote(Record)]
pub struct IssuePickerOptionView {
    pub id: String,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct IssuePickerView {
    pub info: SourceControlRowInfo,
    pub options: Vec<IssuePickerOptionView>,
    pub selected: Option<String>,
    pub none_label: String,
    pub loading: bool,
    pub reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct LinearSettingsView {
    pub heading: String,
    pub api_key: IssueCredentialView,
    pub team: IssuePickerView,
}

#[uniffi::remote(Record)]
pub struct JiraSettingsView {
    pub heading: String,
    pub site: SourceControlTextView,
    pub login: Option<IssueCredentialView>,
    pub login_note: Option<String>,
    pub project: IssuePickerView,
}

#[uniffi::remote(Record)]
pub struct IssueSettingsView {
    pub scope_label: String,
    pub scope_groups: Vec<WorktreeScopeGroupView>,
    pub scope_selected_label: String,
    pub scope_project_id: Option<String>,
    pub scope_repository_id: Option<String>,
    pub scope_status: String,
    pub scope_reset_label: String,
    pub scope_can_reset: bool,
    pub scope_reset_note: String,
    pub scope_enabled: bool,
    pub loaded: bool,
    pub stale: bool,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub read_only: bool,
    pub empty_message: Option<String>,
    pub busy: bool,
    pub refresh_label: String,
    pub can_refresh: bool,
    pub error: Option<String>,
    pub tracker_heading: String,
    pub tracker: IssueTrackerPickerView,
    pub resolved_label: Option<String>,
    pub status_reason: Option<String>,
    pub status_tone: Tone,
    pub linear: Option<LinearSettingsView>,
    pub jira: Option<JiraSettingsView>,
}

#[uniffi::remote(Enum)]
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
    RepositoriesLocation,
    ThreadMode,
    BrowserLocation,
}

#[uniffi::remote(Enum)]
pub enum WorktreeGroup {
    Creation,
    Cleanup,
}

#[uniffi::remote(Enum)]
pub enum WorktreeSourceKind {
    Default,
    Inherited,
    ProjectFile,
    Own,
}

#[uniffi::remote(Enum)]
pub enum WorktreeInput {
    ApproveCommand { kind: String },
    RevokeCommand { kind: String },
    ScopeChanged { repository_id: Option<String> },
    LocationCommitted { text: String },
    RepositoriesLocationCommitted { text: String },
    ThreadModeChosen { value: String },
    StartFromRemoteToggled { on: bool },
    SubmodulesChosen { value: String },
    SparsePatternsPathCommitted { text: String },
    FastCloneToggled { on: bool },
    PrepareWhileTypingToggled { on: bool },
    BranchNamingChosen { value: String },
    BranchPrefixCommitted { text: String },
    BranchInstructionsCommitted { text: String },
    DeleteWithDeletedToggled { on: bool },
    DeleteMergedToggled { on: bool },
    InactiveToggled { on: bool },
    InactiveDaysCommitted { days: u32 },
    DeleteMergedBranchesToggled { on: bool },
    DryRunToggled { on: bool },
    ToggleAdvanced { group: WorktreeGroup },
    ResetField { field: WorktreeField },
    ResetScope,
    PreviewCleanup,
    DismissPreview,
    CleanUpNow,
    LoadMoreCleanupLog,
}

#[uniffi::remote(Record)]
pub struct WorktreeFieldInfo {
    pub field: WorktreeField,
    pub label: String,
    pub description: String,
    pub source: WorktreeSourceKind,
    pub source_label: String,
    pub can_reset: bool,
    pub reset_label: String,
    pub enabled: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct WorktreeToggleView {
    pub info: WorktreeFieldInfo,
    pub on: bool,
}

#[uniffi::remote(Record)]
pub struct WorktreeTextView {
    pub info: WorktreeFieldInfo,
    pub value: String,
    pub placeholder: String,
    pub rejected_value: Option<String>,
}

#[uniffi::remote(Record)]
pub struct WorktreeChoiceOptionView {
    pub id: String,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct WorktreeChoiceView {
    pub info: WorktreeFieldInfo,
    pub options: Vec<WorktreeChoiceOptionView>,
    pub selected: String,
}

#[uniffi::remote(Record)]
pub struct WorktreeBranchExampleView {
    pub label: String,
    pub name: String,
    pub note: String,
}

#[uniffi::remote(Record)]
pub struct WorktreeInactiveView {
    pub info: WorktreeFieldInfo,
    pub on: bool,
    pub days: u32,
    pub off_label: String,
    pub unit_label: String,
    pub min_days: u32,
}

#[uniffi::remote(Record)]
pub struct WorktreeAdvancedView {
    pub group: WorktreeGroup,
    pub title: String,
    pub expanded: bool,
}

/// Settings › Terminal's shell rows: see `ot_app_core::TerminalSettingsInput`.
#[uniffi::remote(Enum)]
pub enum TerminalSettingsInput {
    Refresh,
    SetShell { text: String },
    SaveShell,
    UseLoginShell,
    SetArgs { text: String },
    SaveArgs,
    UseDefaultArgs,
    SetPagesTarget { id: String },
}

#[uniffi::remote(Record)]
pub struct TerminalShellRowView {
    pub label: String,
    pub help: String,
    pub current: String,
    pub draft: String,
    pub placeholder: String,
    pub can_save: bool,
    pub can_reset: bool,
    pub reset_label: String,
    pub error: Option<String>,
    pub busy: bool,
}

#[uniffi::remote(Record)]
pub struct TerminalPagesRowView {
    pub label: String,
    pub help: String,
    pub options: Vec<BrowserChoiceView>,
    pub error: Option<String>,
    pub busy: bool,
}

/// Settings › Terminal's shell rows: see `ot_app_core::TerminalSettingsView`.
#[uniffi::remote(Record)]
pub struct TerminalSettingsView {
    pub title: String,
    pub explanation: String,
    pub shell: TerminalShellRowView,
    pub args: TerminalShellRowView,
    pub pages: Option<TerminalPagesRowView>,
    pub loaded: bool,
    pub load_error: Option<String>,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum TextGenInput {
    Refresh,
    SetMode { mode: String },
    SetDriver { driver: String },
    SetProvider { provider: String },
    SetBaseUrl { text: String },
    SetModel { text: String },
    SetTitleStyle { text: String },
    SetCommitInstructions { text: String },
    SetKey { text: String },
    Save,
    Revert,
    SaveKey,
    ClearKey,
    Test,
}

#[uniffi::remote(Record)]
pub struct TextGenChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct TextGenRowView {
    pub kind_label: String,
    pub generator: String,
    pub at_ms: i64,
    pub elapsed: String,
    pub text: String,
    pub ok: bool,
}

#[uniffi::remote(Record)]
pub struct TextGenTestView {
    pub ok: bool,
    pub text: String,
    pub detail: String,
}

#[uniffi::remote(Record)]
pub struct TextGenSettingsView {
    pub title: String,
    pub explanation: String,
    pub loaded: bool,
    pub modes: Vec<TextGenChoiceView>,
    pub show_driver: bool,
    pub drivers: Vec<TextGenChoiceView>,
    pub show_provider: bool,
    pub providers: Vec<TextGenChoiceView>,
    pub base_url: String,
    pub base_url_placeholder: String,
    pub show_model: bool,
    pub model: String,
    pub model_placeholder: String,
    pub title_style: String,
    pub title_style_max: u32,
    pub commit_instructions: String,
    pub commit_instructions_max: u32,
    pub key: String,
    pub key_status: String,
    pub can_save_key: bool,
    pub can_clear_key: bool,
    pub status: String,
    pub tone: Tone,
    pub dirty: bool,
    pub can_save: bool,
    pub can_test: bool,
    pub disabled_reason: Option<String>,
    pub busy: bool,
    pub testing: bool,
    pub test: Option<TextGenTestView>,
    pub recent_title: String,
    pub recent: Vec<TextGenRowView>,
    pub recent_empty: String,
    pub error: Option<String>,
}

/// A thread's Browser pane: see `ot_app_core::browser_pane`.
#[uniffi::remote(Enum)]
pub enum BrowserPaneInput {
    Show {
        viewport: BrowserViewport,
    },
    Hide,
    Resize {
        viewport: BrowserViewport,
    },
    SetAddress {
        text: String,
    },
    CommitAddress,
    CancelAddress,
    FocusAddress,
    NewTab,
    OpenUrl {
        url: String,
    },
    RevealUrl {
        url: String,
        reload: bool,
    },
    NewWindow {
        tab_id: String,
        url: String,
    },
    SelectTab {
        tab_id: String,
    },
    CloseTab {
        tab_id: String,
    },
    CloseSelected,
    Back,
    Forward,
    Reload,
    Stop,
    Page {
        input: BrowserPageInput,
    },
    OpenFind,
    SetFindQuery {
        text: String,
    },
    FindNext,
    FindPrevious,
    CloseFind,
    TogglePicker,
    NativePicked {
        tab_id: String,
        answer: String,
    },
    ToggleAnnotator,
    SetAnnotationNote {
        text: String,
    },
    AddAnnotation,
    DiscardAnnotation,
    NativeAnnotated {
        tab_id: String,
        answer: String,
    },
    NativeSnapshot {
        tab_id: String,
        png: Option<Vec<u8>>,
    },
    ToggleRecording,
    RecordingLimitReached,
    OpenSignInWindow,
    DismissError,
    NativeEngine {
        available: bool,
        host_name: Option<String>,
    },
    TunnelEngine {
        available: bool,
    },
    NativeState {
        tab_id: String,
        url: String,
        title: String,
        loading: bool,
        can_go_back: bool,
        can_go_forward: bool,
    },
    NativeFailed {
        tab_id: String,
        message: String,
    },
    StreamSelected,
    SetViewport {
        choice: BrowserViewportChoice,
    },
    RotateViewport,
    ResizeViewport {
        width: f64,
        height: f64,
    },
    ZoomIn,
    ZoomOut,
    ResetZoom,
}

#[uniffi::remote(Enum)]
pub enum BrowserViewportChoice {
    Fill,
    Freeform,
    Preset { id: String },
}

#[uniffi::remote(Record)]
pub struct BrowserViewportView {
    pub label: String,
    pub size_label: Option<String>,
    pub options: Vec<BrowserViewportOption>,
    pub can_rotate: bool,
    pub rotate_label: String,
    pub enabled: bool,
}

#[uniffi::remote(Record)]
pub struct BrowserViewportOption {
    pub choice: BrowserViewportChoice,
    pub label: String,
    pub detail: Option<String>,
    pub selected: bool,
    pub group_start: bool,
}

#[uniffi::remote(Record)]
pub struct BrowserDeviceView {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub zoom: f64,
    pub size_label: String,
    pub resizable: bool,
}

#[uniffi::remote(Enum)]
pub enum BrowserNativeAction {
    Load {
        url: String,
    },
    Back,
    Forward,
    Reload,
    Stop,
    Pick {
        on: bool,
    },
    Annotate {
        on: bool,
    },
    AnnotateDraft {
        keep: bool,
    },
    Snapshot {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
}

#[uniffi::remote(Record)]
pub struct BrowserNativeRequest {
    pub seq: u64,
    pub tab_id: String,
    pub action: BrowserNativeAction,
}

#[uniffi::remote(Record)]
pub struct BrowserViewport {
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    pub mobile: bool,
    pub color_scheme: Option<BrowserColorScheme>,
}

#[uniffi::remote(Enum)]
pub enum BrowserColorScheme {
    Light,
    Dark,
}

#[uniffi::remote(Enum)]
pub enum BrowserPageInput {
    Mouse {
        event: BrowserMouseKind,
        x: f64,
        y: f64,
        button: BrowserMouseButton,
        click_count: u32,
        modifiers: u32,
    },
    Wheel {
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        modifiers: u32,
    },
    Key {
        event: BrowserKeyKind,
        key: String,
        code: String,
        text: Option<String>,
        key_code: Option<u32>,
        modifiers: u32,
    },
    Text {
        text: String,
    },
}

#[uniffi::remote(Enum)]
pub enum BrowserMouseKind {
    Move,
    Press,
    Release,
}

#[uniffi::remote(Enum)]
pub enum BrowserMouseButton {
    None,
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

#[uniffi::remote(Enum)]
pub enum BrowserKeyKind {
    Down,
    Up,
    RawDown,
    Char,
}

#[uniffi::remote(Record)]
pub struct BrowserFrame {
    pub data: String,
    pub page_width: f64,
    pub page_height: f64,
}

#[uniffi::remote(Record)]
pub struct BrowserTabView {
    pub id: String,
    pub title: String,
    pub url: String,
    pub selected: bool,
    pub loading: bool,
    pub native: bool,
    pub native_url: Option<String>,
}

#[uniffi::remote(Record)]
pub struct BotCheckView {
    pub message: String,
    pub action_label: String,
}

#[uniffi::remote(Record)]
pub struct BrowserFindView {
    pub query: String,
    pub count_label: String,
    pub can_step: bool,
    pub focus: u64,
    pub placeholder: String,
    pub next_label: String,
    pub previous_label: String,
    pub close_label: String,
}

#[uniffi::remote(Record)]
pub struct BrowserPaneView {
    pub tabs: Vec<BrowserTabView>,
    pub selected: Option<String>,
    pub address: String,
    pub address_error: Option<String>,
    pub focus_address: u64,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub loading: bool,
    pub can_stop: bool,
    pub frame: Option<BrowserFrame>,
    pub bot_check: Option<BotCheckView>,
    pub find: Option<BrowserFindView>,
    pub empty_message: Option<String>,
    pub error: Option<String>,
    pub native: bool,
    pub engine_label: Option<String>,
    pub engine_detail: Option<String>,
    pub native_requests: Vec<BrowserNativeRequest>,
    pub viewport: BrowserViewportView,
    pub device: Option<BrowserDeviceView>,
    pub address_placeholder: String,
    pub zoom_label: Option<String>,
    pub zoom_reset_label: String,
    pub page_zoom: f64,
    pub page_dark: Option<bool>,
    pub picker_label: String,
    pub can_pick: bool,
    pub picker: Option<BrowserPickerView>,
    pub annotate_label: String,
    pub annotator: Option<BrowserAnnotatorView>,
    pub record_label: String,
    pub can_record: bool,
    pub recorder: Option<BrowserRecorderView>,
}

#[uniffi::remote(Record)]
pub struct BrowserRecorderView {
    pub on: bool,
    pub started_at_ms: Option<i64>,
    pub max_seconds: u32,
    pub status: String,
    pub detail: Option<String>,
    pub stop_label: Option<String>,
}

/// A recording's length so far: `0:07` (plan 01a27bad).
#[uniffi::export]
pub fn browser_recording_elapsed_label(elapsed_ms: i64) -> String {
    ot_app_core::browser_pane::elapsed_label(elapsed_ms)
}

#[uniffi::remote(Record)]
pub struct BrowserAnnotatorView {
    pub hint: String,
    pub added_label: Option<String>,
    pub done_label: String,
    pub outlines: Vec<BrowserViewRect>,
    pub drawing: Option<BrowserViewRect>,
    pub note: Option<BrowserAnnotationNoteView>,
}

#[uniffi::remote(Record)]
pub struct BrowserAnnotationNoteView {
    pub at: Option<BrowserViewPoint>,
    pub title: String,
    pub note: String,
    pub placeholder: String,
    pub add_label: String,
    pub discard_label: String,
    pub focus: u64,
}

#[uniffi::remote(Record)]
pub struct BrowserViewRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[uniffi::remote(Record)]
pub struct BrowserViewPoint {
    pub x: f64,
    pub y: f64,
}

#[uniffi::remote(Record)]
pub struct BrowserPickerView {
    pub hint: String,
    pub hover_label: Option<String>,
    pub cancel_label: String,
}

/// An agent's browser tabs: see `ot_app_core::agent_preview`.
#[uniffi::remote(Enum)]
pub enum AgentTabsSlot {
    Thread,
    Run,
}

#[uniffi::remote(Enum)]
pub enum PreviewCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[uniffi::remote(Enum)]
pub enum AgentTabsInput {
    Show {
        scale: f64,
    },
    Hide,
    PaneShown {
        shown: bool,
    },
    SelectTab {
        target_id: String,
    },
    ToggleCollapsed,
    Close,
    MoveTo {
        corner: PreviewCorner,
    },
    OpenInPane,
    Float,
    TakeControl,
    HandBack,
    Page {
        input: BrowserPageInput,
        width: f64,
        height: f64,
    },
}

#[uniffi::remote(Record)]
pub struct AgentTabChoice {
    pub target_id: String,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AgentPreviewView {
    pub title: String,
    pub host: String,
    pub url: String,
    pub tabs: Vec<AgentTabChoice>,
    pub count_label: String,
    pub collapsed: bool,
    pub corner: PreviewCorner,
    pub frame: Option<BrowserFrame>,
    pub placeholder: Option<String>,
    pub width: f64,
    pub height: f64,
    pub held: bool,
    pub notice: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AgentTabsView {
    pub floating: Option<AgentPreviewView>,
    pub docked: Option<AgentPreviewView>,
}

/// Settings › Browser: see `ot_app_core::browser_settings`.
#[uniffi::remote(Enum)]
pub enum BrowserInput {
    Refresh,
    LocationCommitted { text: String },
    ResetLocation,
    Open { id: String },
    RequestClear { id: String },
    RequestDelete { id: String },
    CancelConfirm,
    Confirm,
    AddProfile { name: String },
    StartRename { id: String },
    CancelRename,
    Rename { id: String, name: String },
    MakeDefault { id: String },
    OpenImport { id: String },
    CloseImport,
    ChooseImportSource { key: String },
    SetImportSearch { text: String },
    ToggleImportSite { host: String },
    StartImport,
    SiteAdded { text: String },
    SiteRemoved { site: String },
    ChoosePageOption { row: BrowserPageRow, id: String },
    SetCustomSearch { text: String },
    SaveCustomSearch,
}

#[uniffi::remote(Enum)]
pub enum BrowserPageRow {
    Zoom,
    ColorScheme,
    NewWindow,
    Search,
    OpenedLinks,
    AgentTabs,
    RecordingFrameRate,
    RecordingInput,
}

#[uniffi::remote(Record)]
pub struct BrowserChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct BrowserChoiceRowView {
    pub row: BrowserPageRow,
    pub label: String,
    pub help: String,
    pub options: Vec<BrowserChoiceView>,
    pub busy: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct BrowserCustomSearchView {
    pub text: String,
    pub placeholder: String,
    pub help: String,
    pub save_label: String,
    pub can_save: bool,
    pub problem: Option<String>,
}

#[uniffi::remote(Record)]
pub struct BrowserPagesView {
    pub title: String,
    pub explanation: String,
    pub loaded: bool,
    pub zoom: BrowserChoiceRowView,
    pub color_scheme: BrowserChoiceRowView,
    pub new_window: BrowserChoiceRowView,
    pub search: BrowserChoiceRowView,
    pub custom_search: Option<BrowserCustomSearchView>,
    pub opened_links: BrowserChoiceRowView,
    pub agent_tabs: BrowserChoiceRowView,
    pub recording_frame_rate: BrowserChoiceRowView,
    pub recording_input: BrowserChoiceRowView,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct BrowserSitesView {
    pub label: String,
    pub description: String,
    pub sites: Vec<String>,
    pub empty_note: String,
    pub placeholder: String,
    pub add_label: String,
    pub remove_label: String,
    pub can_edit: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct BrowserConfirmView {
    pub heading: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

#[uniffi::remote(Record)]
pub struct BrowserProfileRowView {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub is_default: bool,
    pub default_badge: Option<String>,
    pub running: bool,
    pub status_label: String,
    pub status_tone: Tone,
    pub sign_in_label: String,
    pub can_sign_in: bool,
    pub sign_in_reason: Option<String>,
    pub clear_label: String,
    pub can_clear: bool,
    pub clear_reason: Option<String>,
    pub rename_label: String,
    pub can_rename: bool,
    pub renaming: bool,
    pub delete_label: String,
    pub can_delete: bool,
    pub delete_reason: Option<String>,
    pub make_default_label: Option<String>,
    pub can_make_default: bool,
    pub import_label: String,
    pub can_import: bool,
    pub import_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct BrowserImportSourceView {
    pub key: String,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct BrowserImportSiteView {
    pub host: String,
    pub count_label: String,
    pub ticked: bool,
}

#[uniffi::remote(Record)]
pub struct BrowserAccessView {
    pub heading: String,
    pub steps: Vec<String>,
}

#[uniffi::remote(Record)]
pub struct BrowserImportView {
    pub heading: String,
    pub explanation: String,
    pub source_label: String,
    pub sources: Vec<BrowserImportSourceView>,
    pub sources_note: Option<String>,
    pub search_placeholder: String,
    pub search: String,
    pub can_search: bool,
    pub sites: Vec<BrowserImportSiteView>,
    pub sites_note: Option<String>,
    pub access: Option<BrowserAccessView>,
    pub ticked_label: String,
    pub import_label: String,
    pub can_import: bool,
    pub importing: bool,
    pub result: Option<String>,
    pub error: Option<String>,
    pub close_label: String,
}

#[uniffi::remote(Record)]
pub struct BrowserProfilesView {
    pub title: String,
    pub explanation: String,
    pub loaded: bool,
    pub rows: Vec<BrowserProfileRowView>,
    pub add_placeholder: String,
    pub add_label: String,
    pub can_add: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct BrowserSettingsView {
    pub anchor: String,
    pub title: String,
    pub explanation: String,
    pub loaded: bool,
    pub location: WorktreeTextView,
    pub profiles: BrowserProfilesView,
    pub sites: BrowserSitesView,
    pub pages: BrowserPagesView,
    pub folder: Option<String>,
    pub installed: bool,
    pub status_label: String,
    pub status_tone: Tone,
    pub detail: String,
    pub confirm: Option<BrowserConfirmView>,
    pub import: Option<BrowserImportView>,
    pub busy: bool,
    pub notice: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum AgentModelsInput {
    PickAgent { driver: String },
    SetId { text: String },
    SetName { text: String },
    SetContextWindow { text: String },
    Add,
    Rename { id: String },
    SetRename { text: String },
    SaveRename,
    CancelRename,
    Remove { id: String },
}

#[uniffi::remote(Record)]
pub struct AgentModelsChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AgentModelRowView {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub remove_label: Option<String>,
    pub renaming: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AgentModelsSettingsView {
    pub anchor: String,
    pub title: String,
    pub explanation: String,
    pub loaded: bool,
    pub agents: Vec<AgentModelsChoiceView>,
    pub models: Vec<AgentModelRowView>,
    pub new_id: String,
    pub new_name: String,
    pub new_context_window: String,
    pub add_error: Option<String>,
    pub can_add: bool,
    pub can_edit: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum LocalModelsInput {
    Refresh,
    SetKind { kind: String },
    SetBaseUrl { text: String },
    EditUrl,
    ResetUrl,
    SetKey { text: String },
    Save,
    Revert,
    SaveKey,
    ClearKey,
    Test,
}

#[uniffi::remote(Record)]
pub struct LocalChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct LocalModelsTestView {
    pub ok: bool,
    pub text: String,
    pub models: Option<String>,
    pub detail: String,
}

#[uniffi::remote(Record)]
pub struct LocalModelsSettingsView {
    pub anchor: String,
    pub title: String,
    pub explanation: String,
    pub loaded: bool,
    pub kinds: Vec<LocalChoiceView>,
    pub show_endpoint: bool,
    pub base_url: String,
    pub base_url_placeholder: String,
    pub base_url_editable: bool,
    pub can_override_url: bool,
    pub can_reset_url: bool,
    pub url_error: Option<String>,
    pub key: String,
    pub key_status: String,
    pub can_save_key: bool,
    pub can_clear_key: bool,
    pub status: String,
    pub tone: Tone,
    pub dirty: bool,
    pub can_save: bool,
    pub can_test: bool,
    pub disabled_reason: Option<String>,
    pub busy: bool,
    pub testing: bool,
    pub progress: Option<String>,
    pub test: Option<LocalModelsTestView>,
    pub error: Option<String>,
}

/// Settings › Connected agents: see `ot_app_core::agent_clients_settings`.
#[uniffi::remote(Enum)]
pub enum AgentClientsInput {
    Refresh,
    SetSetup { id: String },
    SetSetupTier { tier: String },
    SetName { text: String },
    CopyCommand,
    Create,
    CopyToken,
    DismissToken,
    SetTier { id: String, tier: String },
    Renew { id: String },
    Revoke { id: String },
    ConfirmRevoke,
    CancelRevoke,
    Test { id: String },
    StopTest,
    CopyHint { id: String },
}

#[uniffi::remote(Record)]
pub struct AgentChoiceView {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct AgentSetupView {
    pub choices: Vec<AgentChoiceView>,
    pub tiers: Vec<AgentChoiceView>,
    pub steps: Vec<String>,
    pub command: Option<String>,
    pub unavailable: Option<String>,
    pub show_name: bool,
    pub name: String,
    pub name_placeholder: String,
    pub show_create: bool,
    pub can_create: bool,
    pub creating: bool,
}

#[uniffi::remote(Record)]
pub struct IssuedTokenView {
    pub title: String,
    pub token: String,
    pub note: String,
}

#[uniffi::remote(Record)]
pub struct AgentTestView {
    pub running: bool,
    pub ok: bool,
    pub text: String,
}

#[uniffi::remote(Record)]
pub struct AgentClientRowView {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub expired: bool,
    pub tone: Tone,
    pub tiers: Vec<AgentChoiceView>,
    pub hint: Option<String>,
    pub hint_command: Option<String>,
    pub can_renew: bool,
    pub can_test: bool,
    pub can_change: bool,
    pub confirm_revoke: Option<String>,
    pub busy: bool,
    pub test: Option<AgentTestView>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AgentClientsSettingsView {
    pub anchor: String,
    pub title: String,
    pub explanation: String,
    pub unavailable: Option<String>,
    pub setup: AgentSetupView,
    pub issued: Option<IssuedTokenView>,
    pub loaded: bool,
    pub clients: Vec<AgentClientRowView>,
    pub empty_message: String,
    pub refreshing: bool,
    pub can_refresh: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Enum)]
pub enum AutomationWorktreeInput {
    Refresh,
    RemoveClean,
    Remove { checkout_id: String },
    Confirm { checkout_id: String },
    CancelConfirm,
    PruneBranches,
    DismissNotice,
}

#[uniffi::remote(Record)]
pub struct AutomationWorktreeRowView {
    pub checkout_id: String,
    pub title: String,
    pub path: String,
    pub repository: String,
    pub run_at_ms: i64,
    pub run_status_label: String,
    pub run_tone: Tone,
    pub chat_id: Option<String>,
    pub size_label: String,
    pub state_label: String,
    pub state_tone: Tone,
    pub dirty: bool,
    pub unpushed: bool,
    pub needs_confirm: bool,
    pub can_remove: bool,
    pub remove_label: String,
    pub remove_disabled_reason: Option<String>,
    pub confirming: bool,
    pub confirm_message: Option<String>,
    pub confirm_label: String,
}

#[uniffi::remote(Record)]
pub struct AutomationWorktreeGroupView {
    pub automation_id: String,
    pub title: String,
    pub subtitle: String,
    pub rows: Vec<AutomationWorktreeRowView>,
}

#[uniffi::remote(Record)]
pub struct AutomationWorktreesView {
    pub title: String,
    pub note: String,
    pub loaded: bool,
    pub loading: bool,
    pub busy: bool,
    pub can_act: bool,
    pub disabled_reason: Option<String>,
    pub empty_message: Option<String>,
    pub summary: Option<String>,
    pub groups: Vec<AutomationWorktreeGroupView>,
    pub remove_clean_label: String,
    pub can_remove_clean: bool,
    pub prune_label: String,
    pub can_prune: bool,
    pub notice: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct WorktreeScopeOptionView {
    pub key: String,
    pub repository_id: Option<String>,
    pub label: String,
    #[uniffi(default = None)]
    pub detail: Option<String>,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct WorktreeScopeGroupView {
    pub heading: Option<String>,
    pub options: Vec<WorktreeScopeOptionView>,
}

#[uniffi::remote(Record)]
pub struct WorktreePreviewRowView {
    pub path: String,
    pub branch: Option<String>,
    pub policy_label: String,
    pub action_label: String,
    pub tone: Tone,
    pub reason: String,
}

#[uniffi::remote(Record)]
pub struct WorktreePreviewView {
    pub button_label: String,
    pub can_run: bool,
    pub running: bool,
    pub summary: Option<String>,
    pub rows: Vec<WorktreePreviewRowView>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct WorktreeCleanNowView {
    pub button_label: String,
    pub can_run: bool,
    pub running: bool,
    pub summary: Option<String>,
    pub rows: Vec<WorktreePreviewRowView>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct WorktreeCleanupLogRowView {
    pub when_label: String,
    pub path: String,
    pub branch: Option<String>,
    pub policy_label: String,
    pub action_label: String,
    pub tone: Tone,
    pub reason: String,
}

#[uniffi::remote(Record)]
pub struct WorktreeCleanupLogView {
    pub heading: String,
    pub rows: Vec<WorktreeCleanupLogRowView>,
    pub empty_label: String,
    pub loading: bool,
    pub can_load_more: bool,
    pub load_more_label: String,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct WorktreeSettingsView {
    pub commands: Option<WorktreeCommandsView>,
    pub scope_label: String,
    pub scope_groups: Vec<WorktreeScopeGroupView>,
    pub scope_selected_label: String,
    pub scope_project_id: Option<String>,
    pub scope_repository_id: Option<String>,
    pub scope_enabled: bool,
    pub scope_status: String,
    pub scope_reset_label: String,
    pub scope_can_reset: bool,
    pub scope_reset_note: String,
    pub loaded: bool,
    pub stale: bool,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub empty_message: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
    pub creation_heading: String,
    pub thread_mode: WorktreeChoiceView,
    pub location: WorktreeTextView,
    pub repositories_location: Option<WorktreeTextView>,
    pub start_from_remote: WorktreeToggleView,
    pub creation_advanced: WorktreeAdvancedView,
    pub submodules: WorktreeChoiceView,
    pub sparse_patterns_path: WorktreeTextView,
    pub fast_clone: WorktreeToggleView,
    pub prepare_while_typing: WorktreeToggleView,
    pub branches_heading: String,
    pub branch_naming: WorktreeChoiceView,
    pub branch_examples: Vec<WorktreeBranchExampleView>,
    pub branch_instructions: Option<WorktreeTextView>,
    pub branch_instructions_max: u32,
    pub branch_prefix: WorktreeTextView,
    pub cleanup_heading: String,
    pub cleanup_note: String,
    pub delete_with_deleted: WorktreeToggleView,
    pub delete_merged: WorktreeToggleView,
    pub inactive: WorktreeInactiveView,
    pub cleanup_advanced: WorktreeAdvancedView,
    pub delete_merged_branches: WorktreeToggleView,
    pub dry_run: WorktreeToggleView,
    pub preview: WorktreePreviewView,
    pub clean_now: WorktreeCleanNowView,
    pub cleanup_log: WorktreeCleanupLogView,
    pub reset_scope_label: String,
    pub reset_scope_description: String,
    pub can_reset_scope: bool,
}

#[uniffi::remote(Record)]
pub struct WaitingView {
    pub code: String,
    pub fingerprint: String,
    pub expires_at_ms: i64,
}

#[uniffi::remote(Record)]
pub struct PairView {
    pub payload_text: String,
    pub device_name: String,
    pub payload_error: Option<String>,
    pub daemon_summary: Option<String>,
    pub can_submit: bool,
    pub submit_disabled_reason: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
    pub paired: bool,
    pub request_mode: bool,
    pub address_text: String,
    pub waiting: Option<WaitingView>,
}

#[uniffi::remote(Record)]
pub struct Credentials {
    pub token: String,
    pub device_id: String,
    pub device_name: String,
    pub fingerprint: String,
    pub addresses: Vec<String>,
}

#[uniffi::remote(Enum)]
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
    Issues {
        view: IssuesView,
    },
    PullRequests {
        view: PullRequestsView,
    },
    PullRequest {
        view: PullRequestDetailView,
    },
    Search {
        view: SearchView,
    },
    Usage {
        view: UsageScreenView,
    },
    Loops,
    LoopDetail,
    Settings {
        view: SettingsView,
    },
    ChatList {
        view: ChatListView,
        selected: Option<ChatView>,
    },
    Chat {
        view: ChatView,
        list: ChatListView,
    },
    Automations {
        view: AutomationsView,
    },
    AutomationDetail {
        view: AutomationDetailView,
        list: AutomationsView,
    },
    AutomationRuns {
        view: AutomationRunsView,
    },
    AutomationEditor {
        view: AutomationEditorView,
        list: AutomationsView,
        detail: Option<AutomationDetailView>,
    },
    Browser {
        page_id: String,
        view: BrowserPaneView,
    },
}

#[uniffi::remote(Record)]
pub struct ConnectionBanner {
    pub text: String,
    pub tone: Tone,
    pub busy: bool,
    pub quiet: bool,
    pub actions: Vec<BannerAction>,
}

#[uniffi::remote(Record)]
pub struct BannerAction {
    pub action: ConnectionAction,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct ScreenProblem {
    pub text: String,
    pub tone: Tone,
    pub can_retry: bool,
}

#[uniffi::remote(Record)]
pub struct ConnectionView {
    pub status: ConnectionStatus,
    pub online: bool,
    pub label: String,
    pub tone: Tone,
    pub detail: Option<String>,
    pub banner: Option<ConnectionBanner>,
    pub diagnostics: String,
    pub environment: Option<String>,
}

#[uniffi::remote(Record)]
pub struct HighlightRange {
    pub start: u32,
    pub end: u32,
}

#[uniffi::remote(Enum)]
pub enum CommanderRowKind {
    Command,
    Plan,
    Task,
    Note,
    Chat,
    Context,
    SearchFallback,
}

#[uniffi::remote(Record)]
pub struct CommanderRowView {
    pub id: String,
    pub kind: CommanderRowKind,
    pub title: String,
    pub subtitle: Option<String>,
    pub status: Option<String>,
    pub status_tone: Option<Tone>,
    pub shortcut_hint: Option<String>,
    pub title_highlights: Vec<HighlightRange>,
    pub id_text: Option<String>,
    pub id_highlight: Option<HighlightRange>,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub open_tab: Option<CommanderOpenTabView>,
}

#[uniffi::remote(Record)]
pub struct CommanderOpenTabView {
    pub tab_id: String,
    pub window: Option<u64>,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct CommanderHintView {
    pub keys: String,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct CommanderGroupView {
    pub title: String,
    pub rows: Vec<CommanderRowView>,
}

#[uniffi::remote(Record)]
pub struct CommanderView {
    pub query: String,
    pub groups: Vec<CommanderGroupView>,
    pub selected: Option<String>,
    pub id_lookup_pending: bool,
    pub search_pending: bool,
    pub search_mode_note: Option<String>,
    pub model_download: Option<ModelDownloadView>,
    pub stale: bool,
    pub hints: Vec<CommanderHintView>,
}

#[uniffi::remote(Record)]
pub struct PageScrollView {
    pub seq: u64,
    pub offset: i32,
}

#[uniffi::remote(Record)]
pub struct AttachmentPreviewView {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub loading: bool,
    pub error: Option<String>,
    pub note: Option<String>,
    pub can_show_source: bool,
    pub show_source: bool,
    pub can_open: bool,
    pub can_mark_up: bool,
    pub can_revert: bool,
}

#[uniffi::remote(Enum)]
pub enum MarkColor {
    Red,
    Yellow,
    Green,
    Blue,
    Black,
    White,
}

#[uniffi::remote(Enum)]
pub enum MarkTool {
    Pen,
    Arrow,
    Rect,
    Text,
}

#[uniffi::remote(Record)]
pub struct MarkPointer {
    pub x: i32,
    pub y: i32,
    pub view_width: u32,
    pub view_height: u32,
}

// A secret's value: a plain string in Swift, which must not print or keep it.
uniffi::custom_type!(SecretText, String, {
    remote,
    lower: |value| value.into_exposed(),
    try_lift: |value| Ok(SecretText::new(value)),
});

/// See `ot_app_core::PastedKey`.
#[uniffi::remote(Record)]
pub struct PastedKey {
    pub name: String,
    pub label: String,
    pub value: SecretText,
    pub line: SecretText,
}

/// See `ot_app_core::PastedKeysInput`.
#[uniffi::remote(Enum)]
pub enum PastedKeysInput {
    Pasted { keys: Vec<PastedKey> },
    Reveal { key_id: String, shown: bool },
    Rename { key_id: String, name: String },
    Replace { key_id: String },
    Remove { key_id: String },
    PasteAsIs { key_id: String },
    Secure { key_id: String },
    SecureAll,
    OpenSheet,
    CloseSheet,
    Add { name: String, value: SecretText },
}

/// See `ot_app_core::SecretSheetView`.
#[uniffi::remote(Record)]
pub struct SecretSheetView {
    pub id: String,
    pub name: String,
    pub notice: Option<String>,
    pub problem: Option<String>,
    pub limit: String,
    pub checks: Vec<CredentialCheckView>,
    pub can_check: bool,
}

/// See `ot_app_core::PastedKeyView`.
#[uniffi::remote(Record)]
pub struct PastedKeyView {
    pub id: String,
    pub name: String,
    pub label: String,
    pub hint: String,
    pub reference: bool,
    pub pasted: bool,
    pub shown: Option<SecretText>,
    pub status: String,
    pub secured: bool,
    pub problem: Option<String>,
    pub can_replace: bool,
    pub can_secure: bool,
    pub can_change: bool,
}

/// See `ot_app_core::PastedKeysView`.
#[uniffi::remote(Record)]
pub struct PastedKeysView {
    pub keys: Vec<PastedKeyView>,
    pub note: String,
    pub secure_label: Option<String>,
    pub can_secure: bool,
    pub error: Option<String>,
}

/// Mark up on an unsent image: see `ot_app_core::MarkupInput`.
#[uniffi::remote(Enum)]
pub enum MarkupInput {
    Start { attachment_id: String },
    Revert { attachment_id: String },
    ImageSize { width: u32, height: u32 },
    Tool(MarkTool),
    Color(MarkColor),
    Press(MarkPointer),
    Move(MarkPointer),
    Release(MarkPointer),
    Text(String),
    CommitText,
    DiscardText,
    Undo,
    Redo,
    Clear,
    ActualSize(bool),
    Done,
    Dismiss,
    Cancel,
    Flattened { png: Vec<u8> },
    FlattenFailed { message: String },
}

#[uniffi::remote(Record)]
pub struct MarkColorView {
    pub color: MarkColor,
    pub label: String,
    pub hex: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct MarkTextView {
    pub left: u32,
    pub top: u32,
    pub text: String,
}

#[uniffi::remote(Record)]
pub struct MarkupView {
    pub image_key: String,
    pub file_name: String,
    pub loading: bool,
    pub width: u32,
    pub height: u32,
    pub svg: String,
    pub tool: MarkTool,
    pub colors: Vec<MarkColorView>,
    pub can_undo: bool,
    pub can_redo: bool,
    pub can_clear: bool,
    pub can_finish: bool,
    pub actual_size: bool,
    pub flatten: bool,
    pub text: Option<MarkTextView>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AppView {
    pub screen: ScreenView,
    pub title: String,
    pub tab: Tab,
    pub sidebar_tab: Tab,
    pub tabs: Vec<TabEntry>,
    pub open_tabs: OpenTabsView,
    pub live_plans: Vec<LivePlanView>,
    pub live_threads: Vec<LiveThreadView>,
    pub environments: Option<EnvironmentSwitcherView>,
    pub loops: LoopsView,
    pub can_go_back: bool,
    pub can_go_history_back: bool,
    pub can_go_forward: bool,
    pub page_scroll: PageScrollView,
    pub connection: ConnectionView,
    pub update_available: Option<String>,
    pub host_warning: Option<String>,
    pub host_stop: Option<HostStopConfirmView>,
    pub shared_action: Option<SharedActionDialogView>,
    pub refreshing: bool,
    pub problem: Option<ScreenProblem>,
    pub import_card: Option<SessionImportCardView>,
    pub commander: Option<CommanderView>,
    pub theme_picker: bool,
    pub sidebar_hidden: bool,
    pub sidebar_width: Option<u32>,
    pub window_title: String,
    pub terminal_panel: TerminalPanelView,
    pub action_chords: Vec<String>,
    pub attachment_preview: Option<AttachmentPreviewView>,
    pub markup: Option<MarkupView>,
    pub toasts: Vec<ToastView>,
    pub toast_overflow: u32,
    pub toolbar: Option<RouteToolbarView>,
    pub context_attach: Option<ContextAttachView>,
    pub feedback: Option<FeedbackSheetView>,
    pub welcome: Option<Box<WelcomeView>>,
    pub beside: Option<Box<BesidePaneView>>,
}

/// A step of the Welcome page: see `ot_app_core::WelcomeStep`.
#[uniffi::remote(Enum)]
pub enum WelcomeStep {
    Agents,
    Projects,
    Tools,
    Phone,
}

/// What the user does on the Welcome page: see `ot_app_core::WelcomeInput`.
#[uniffi::remote(Enum)]
pub enum WelcomeInput {
    Open,
    Next,
    Back,
    Show { step: WelcomeStep },
    Close,
    InstallTools,
    PairPhone,
}

/// One entry of the step list: see `ot_app_core::WelcomeStepView`.
#[uniffi::remote(Record)]
pub struct WelcomeStepView {
    pub step: WelcomeStep,
    pub label: String,
    pub current: bool,
}

/// The command-line tools step: see `ot_app_core::WelcomeToolsView`.
#[uniffi::remote(Record)]
pub struct WelcomeToolsView {
    pub available: bool,
    pub busy: bool,
    pub button_label: String,
    pub lines: Vec<String>,
    pub errors: Vec<String>,
}

/// The Welcome page: see `ot_app_core::WelcomeView`.
#[uniffi::remote(Record)]
pub struct WelcomeView {
    pub title: String,
    pub step: WelcomeStep,
    pub steps: Vec<WelcomeStepView>,
    pub line: String,
    pub can_go_back: bool,
    pub next_label: String,
    pub skip_label: String,
    pub settings: SettingsView,
    pub add_actions: Vec<AddActionView>,
    pub add: Option<AddRepositoryView>,
    pub repositories: Vec<String>,
    pub tools: WelcomeToolsView,
}

/// The split's other pane: see `ot_app_core::BesidePaneView`.
#[uniffi::remote(Record)]
pub struct BesidePaneView {
    pub screen: ScreenView,
    pub title: String,
    pub can_go_back: bool,
    pub can_go_history_back: bool,
    pub can_go_forward: bool,
    pub problem: Option<ScreenProblem>,
    pub toolbar: Option<RouteToolbarView>,
}

/// What a toast is about: see `ot_app_core::ToastTone`.
#[uniffi::remote(Enum)]
pub enum ToastTone {
    Info,
    Success,
    Warning,
    Error,
}

/// A toast's button: see `ot_app_core::ToastActionView`.
#[uniffi::remote(Record)]
pub struct ToastActionView {
    pub id: u8,
    pub label: String,
}

/// One toast to draw, newest first: see `ot_app_core::ToastView`.
#[uniffi::remote(Record)]
pub struct ToastView {
    pub id: u64,
    pub tone: ToastTone,
    pub title: String,
    pub body: Option<String>,
    pub copy_text: Option<String>,
    pub actions: Vec<ToastActionView>,
    pub dismissible: bool,
    pub remaining_ms: Option<u64>,
    pub timer_generation: u64,
    pub total_ms: Option<u64>,
    pub hovered: bool,
}

/// Where a dictation is: see `ot_app_core::DictationPhase`.
#[uniffi::remote(Enum)]
pub enum DictationPhase {
    Idle,
    Listening,
    Stopping,
}

/// The composer's dictation control: see `ot_app_core::DictationView`.
#[uniffi::remote(Record)]
pub struct DictationView {
    pub available: bool,
    pub phase: DictationPhase,
    pub partial: String,
    pub can_start: bool,
    pub start_disabled_reason: Option<String>,
    pub can_stop: bool,
    pub can_cancel: bool,
    pub error: Option<String>,
    pub model: DictationModelView,
    pub needs_model: bool,
    pub model_hint: Option<String>,
}

/// Where the embedding model and its download stand: see `ot_app_core::ModelDownloadState`.
#[uniffi::remote(Enum)]
pub enum ModelDownloadState {
    Unknown,
    Present,
    Missing,
    Downloading,
    Failed,
}

/// The embedding model and its download, ready to draw: see `ot_app_core::ModelDownloadView`.
#[uniffi::remote(Record)]
pub struct ModelDownloadView {
    pub state: ModelDownloadState,
    pub title: String,
    pub status_label: String,
    pub status_tone: Tone,
    pub detail: Option<String>,
    pub percent: Option<u8>,
    pub download_label: String,
    pub can_download: bool,
    pub download_disabled_reason: Option<String>,
    pub can_cancel: bool,
    pub offer: bool,
}

/// Where the speech model stands: see `ot_app_core::DictationModelStatus`.
#[uniffi::remote(Enum)]
pub enum DictationModelStatus {
    Unknown,
    NotInstalled,
    Downloading,
    Installed,
    Unsupported,
    Failed,
}

/// The speech model, ready to draw: see `ot_app_core::DictationModelView`.
#[uniffi::remote(Record)]
pub struct DictationModelView {
    pub status: DictationModelStatus,
    pub percent: Option<u8>,
    pub language: Option<String>,
    pub error: Option<String>,
    pub can_install: bool,
}

/// A section Settings should scroll to: see `ot_app_core::SettingsReveal`.
#[uniffi::remote(Record)]
pub struct SettingsReveal {
    pub anchor: String,
    pub token: u64,
    pub highlight: bool,
}

/// Settings › Dictation: see `ot_app_core::DictationSettingsView`.
#[uniffi::remote(Record)]
pub struct DictationSettingsView {
    pub anchor: String,
    pub title: String,
    pub available: bool,
    pub unavailable_note: Option<String>,
    pub model: DictationModelView,
    pub model_title: String,
    pub status_label: String,
    pub status_tone: Tone,
    pub detail: Option<String>,
    pub action_label: Option<String>,
    pub language: Option<String>,
    pub usage: Option<String>,
}

/// A captured window: see `ot_app_core::snap_shot::Capture`.
#[uniffi::remote(Record)]
pub struct Capture {
    pub png: Vec<u8>,
    pub app_name: String,
    pub window_title: String,
    pub text: Option<String>,
    pub text_cut: bool,
}

/// A setting of SnapShots: see `ot_app_core::snap_shot::SnapShotInput`.
#[uniffi::remote(Enum)]
pub enum SnapShotInput {
    SetEnabled { on: bool },
    SetIncludeText { on: bool },
    SetSound { on: bool },
    SetFlash { on: bool },
    SetAnimation { on: bool },
    SetShortcut { shortcut: String },
    RecordShortcut { on: bool },
    Recorded { shortcut: String },
    CheckPermissions,
    AskPermission { permission: SnapShotPermission },
    OpenPermissionSettings { permission: SnapShotPermission },
    TestCapture,
    ResetScreenRecording,
}

/// A system permission SnapShots use: see `ot_app_core::snap_shot::SnapShotPermission`.
#[uniffi::remote(Enum)]
pub enum SnapShotPermission {
    ScreenRecording,
    Accessibility,
}

/// Where it stands: see `ot_app_core::snap_shot::SnapShotPermissionStatus`.
#[uniffi::remote(Enum)]
pub enum SnapShotPermissionStatus {
    Unknown,
    Granted,
    NotGranted,
    NeedsReopen,
}

/// What SnapShots can do here: see `ot_app_core::snap_shot::SnapShotSupport`.
#[uniffi::remote(Record)]
pub struct SnapShotSupport {
    pub app_text: bool,
    pub modifier_pairs: bool,
}

/// The button of a missing permission: see `ot_app_core::snap_shot::SnapShotPermissionAction`.
#[uniffi::remote(Enum)]
pub enum SnapShotPermissionAction {
    Ask,
    OpenSettings,
}

/// Whether SnapShots work: see `ot_app_core::snap_shot::SnapShotStatusView`.
#[uniffi::remote(Record)]
pub struct SnapShotStatusView {
    pub label: String,
    pub detail: String,
    pub tone: Tone,
}

/// What a test capture took: see `ot_app_core::snap_shot::SnapShotTestView`.
#[uniffi::remote(Record)]
pub struct SnapShotTestView {
    pub id: u64,
    pub app_name: String,
    pub window_title: String,
    pub text: Option<String>,
    pub text_note: Option<String>,
}

/// SnapShots, ready to draw: see `ot_app_core::snap_shot::SnapShotsView`. Never `available` in the
/// Swift apps, which give no engine.
#[uniffi::remote(Record)]
pub struct SnapShotsView {
    pub available: bool,
    pub support: SnapShotSupport,
    pub status: SnapShotStatusView,
    pub enabled: bool,
    pub include_text: bool,
    pub sound: bool,
    pub flash: bool,
    pub animation: bool,
    pub shortcut: String,
    pub shortcut_label: String,
    pub can_reset_shortcut: bool,
    pub shortcut_warning: Option<String>,
    pub shortcut_error: Option<String>,
    pub recording: bool,
    pub recorder_note: Option<String>,
    pub screen_recording: SnapShotPermissionStatus,
    pub accessibility: SnapShotPermissionStatus,
    pub screen_recording_note: Option<String>,
    pub accessibility_note: Option<String>,
    pub screen_recording_action: Option<SnapShotPermissionAction>,
    pub accessibility_action: Option<SnapShotPermissionAction>,
    pub reset_warning: Option<String>,
    pub reset_error: Option<String>,
    pub testing: bool,
    pub test_disabled_reason: Option<String>,
    pub test_error: Option<String>,
    pub tested: Option<SnapShotTestView>,
}

/// What an engine says about its speech model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ModelAvailability {
    /// It can be downloaded but is not on this device.
    NotInstalled,
    /// It is on this device: dictation can start.
    Installed,
    /// No model exists for the device's language.
    Unsupported,
}

impl From<ModelAvailability> for CoreModelAvailability {
    fn from(availability: ModelAvailability) -> Self {
        match availability {
            ModelAvailability::NotInstalled => Self::NotInstalled,
            ModelAvailability::Installed => Self::Installed,
            ModelAvailability::Unsupported => Self::Unsupported,
        }
    }
}

/// Implemented in Swift: turns speech into text for the chat composer. The same interface fits any
/// engine (SpeechAnalyzer on Apple platforms, later one backed by the daemon).
///
/// Sessions are numbered from 1 and only one is live at a time. Every call must return quickly:
/// do the work on your own threads and report through the `sink` given to `start`.
#[uniffi::export(with_foreign)]
pub trait DictationEngine: Send + Sync {
    /// Begin listening for `session`, reporting to `sink`. Keep the sink until the session ends.
    fn start(&self, session: u64, sink: Arc<DictationSink>);
    /// Stop listening and finish: you must still deliver the final transcript with
    /// `DictationSink.finished` (or `failed`).
    fn stop(&self, session: u64);
    /// Discard the session: deliver nothing more for it.
    fn cancel(&self, session: u64);
    /// Say where the speech model stands, once, with `ModelSink.status` (or `failed`).
    fn check_model(&self, sink: Arc<ModelSink>);
    /// Download and install the speech model: report `ModelSink.progress` while it runs, then
    /// `status` with `installed`, or `failed`.
    fn install_model(&self, sink: Arc<ModelSink>);
}

/// How a `DictationEngine` reports on one speech-model request. Safe to call from any thread.
#[derive(Debug, uniffi::Object)]
pub struct ModelSink {
    inner: CoreModelSink,
}

#[uniffi::export]
impl ModelSink {
    /// Where the model stands, and the language it is for, as a name to show.
    pub fn status(&self, availability: ModelAvailability, language: Option<String>) {
        self.inner.status(availability.into(), language);
    }

    /// How far a download has come, from 0 to 1, or nil when the platform cannot tell.
    pub fn progress(&self, fraction: Option<f64>) {
        self.inner.progress(fraction);
    }

    /// The check or download failed. `message` is shown to the user.
    pub fn failed(&self, message: String) {
        self.inner.failed(message);
    }
}

/// How a `DictationEngine` reports back for one session. Safe to call from any thread.
#[derive(Debug, uniffi::Object)]
pub struct DictationSink {
    inner: CoreDictationSink,
}

#[uniffi::export]
impl DictationSink {
    /// The whole session's transcript so far, including the not-yet-final tail. Each call
    /// replaces the previous one.
    pub fn partial(&self, text: String) {
        self.inner.partial(text);
    }

    /// The final transcript: the session is over. An empty transcript inserts nothing.
    pub fn finished(&self, text: String) {
        self.inner.finished(text);
    }

    /// The session is over with an error (permission denied, a model failed to download, no
    /// audio). `message` is shown to the user.
    pub fn failed(&self, message: String) {
        self.inner.failed(message);
    }
}

/// Adapts the Swift engine to app-core's.
struct EngineAdapter(Arc<dyn DictationEngine>);

impl CoreDictationEngine for EngineAdapter {
    fn start(&self, session: u64, sink: CoreDictationSink) {
        self.0
            .start(session, Arc::new(DictationSink { inner: sink }));
    }

    fn stop(&self, session: u64) {
        self.0.stop(session);
    }

    fn cancel(&self, session: u64) {
        self.0.cancel(session);
    }

    fn check_model(&self, sink: CoreModelSink) {
        self.0.check_model(Arc::new(ModelSink { inner: sink }));
    }

    fn install_model(&self, sink: CoreModelSink) {
        self.0.install_model(Arc::new(ModelSink { inner: sink }));
    }
}

/// An automation run that settled, for the platform to show: see `ot_app_core::Notification`.
#[derive(Clone, Debug, uniffi::Record)]
pub struct RunNotification {
    /// Stable per run: posting twice replaces rather than stacks.
    pub id: String,
    pub title: String,
    pub body: String,
    /// The chat to open when it is tapped: send `Intent.selectChat` with it.
    pub chat_id: Option<String>,
}

/// Implemented in Swift: shows local notifications (`UNUserNotificationCenter`). app-core decides
/// whether and what; this only delivers. Every call must return quickly.
#[uniffi::export(with_foreign)]
pub trait Notifier: Send + Sync {
    /// Show `notification`, asking the user's permission first if it has not been asked.
    fn notify(&self, notification: RunNotification);
    /// The user turned notifications on: ask the permission now if it has not been asked.
    fn prepare(&self);
}

/// Implemented in Swift: what only the platform can do for a toast (`Effect::CopyText` and
/// `Effect::OpenUrl`). Every call must return quickly; `open_url` is only asked for a safe link.
#[uniffi::export(with_foreign)]
pub trait Platform: Send + Sync {
    /// Put `text` on the system clipboard.
    fn copy_text(&self, text: String);
    /// Open `url` in the default browser.
    fn open_url(&self, url: String);
}

/// Adapts the Swift platform to app-core's.
struct PlatformAdapter(Arc<dyn Platform>);

impl CorePlatform for PlatformAdapter {
    fn copy_text(&self, text: &str) {
        self.0.copy_text(text.to_owned());
    }

    fn open_url(&self, url: &str) {
        self.0.open_url(url.to_owned());
    }
}

/// Adapts the Swift notifier to app-core's.
struct NotifierAdapter(Arc<dyn Notifier>);

impl CoreNotifier for NotifierAdapter {
    fn notify(&self, notification: CoreNotification) {
        self.0.notify(RunNotification {
            id: notification.id,
            title: notification.title,
            body: notification.body,
            chat_id: notification.chat_id,
        });
    }

    fn prepare(&self) {
        self.0.prepare();
    }
}

/// Implemented in Swift: receives each new view, on a Rust thread.
#[uniffi::export(with_foreign)]
pub trait AppViewListener: Send + Sync {
    fn render(&self, view: AppView);
}

/// Implemented in Swift: told, on a Rust thread, when the focused terminal's buffer grew (plan
/// a80e5bd0). Terminal output alone does not render a view: hop to the main actor and pull with
/// `AppHandle.terminalBytes` from the `(epoch, end)` the widget last drew, as a render would have
/// it do. At most one call a frame per terminal while output streams, the first after a quiet
/// spell at once. Set with `AppHandle.setTerminalBytesListener`; return quickly.
#[uniffi::export(with_foreign)]
pub trait TerminalBytesListener: Send + Sync {
    fn bytes_ready(&self, terminal_id: String);
}

/// Where the driver's terminal notifications go: set after the handle exists, and cleared with nil.
#[derive(Default)]
struct TerminalListenerSlot(Mutex<Option<Arc<dyn TerminalBytesListener>>>);

impl TerminalListenerSlot {
    fn get(&self) -> Option<Arc<dyn TerminalBytesListener>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set(&self, listener: Option<Arc<dyn TerminalBytesListener>>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = listener;
    }
}

// Not derived: a Swift listener is not `Debug`.
impl std::fmt::Debug for TerminalListenerSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TerminalListenerSlot")
    }
}

struct ListenerSink {
    views: Arc<dyn AppViewListener>,
    terminal: Arc<TerminalListenerSlot>,
}

impl ViewSink for ListenerSink {
    fn render(&self, view: AppView) {
        self.views.render(view);
    }

    fn terminal_bytes_ready(&self, terminal_id: &str) {
        // Not called with the lock held: the listener is Swift code.
        if let Some(listener) = self.terminal.get() {
            listener.bytes_ready(terminal_id.to_owned());
        }
    }
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap_or_else(|err| panic!("cannot start the core runtime: {err}"))
    })
}

/// The running app. Dropping it (Swift releasing the last reference) stops the driver.
#[derive(Debug, uniffi::Object)]
pub struct AppHandle {
    controller: Controller,
    terminal_listener: Arc<TerminalListenerSlot>,
}

impl AppHandle {
    fn spawn(
        source: Source,
        cache_dir: Option<String>,
        listener: Arc<dyn AppViewListener>,
        dictation: Option<Arc<dyn DictationEngine>>,
        notifier: Option<Arc<dyn Notifier>>,
        platform: Option<Arc<dyn Platform>>,
    ) -> Arc<Self> {
        let _guard = runtime().enter();
        let options = Options {
            cache_dir: cache_dir.map(PathBuf::from),
            dictation: dictation
                .map(|engine| Arc::new(EngineAdapter(engine)) as Arc<dyn CoreDictationEngine>),
            notifier: notifier
                .map(|notifier| Arc::new(NotifierAdapter(notifier)) as Arc<dyn CoreNotifier>),
            platform: platform
                .map(|platform| Arc::new(PlatformAdapter(platform)) as Arc<dyn CorePlatform>),
            ..Options::default()
        };
        let terminal_listener = Arc::new(TerminalListenerSlot::default());
        let sink = ListenerSink {
            views: listener,
            terminal: Arc::clone(&terminal_listener),
        };
        let controller = driver::spawn(source, options, Arc::new(sink));
        Arc::new(Self {
            controller,
            terminal_listener,
        })
    }
}

#[uniffi::export]
impl AppHandle {
    /// The whole app over a real daemon's Unix socket. `cache_dir` is where the offline cache
    /// lives (created if missing); pass nil to run without one. `dictation` is the engine behind
    /// the composer's microphone; nil hides it. `notifier` shows automation-run notifications; nil
    /// writes them to the log. `platform` copies text and opens links for toasts; nil logs them.
    #[uniffi::constructor(default(dictation = None, notifier = None, platform = None))]
    pub fn daemon(
        listener: Arc<dyn AppViewListener>,
        socket: String,
        cache_dir: Option<String>,
        dictation: Option<Arc<dyn DictationEngine>>,
        notifier: Option<Arc<dyn Notifier>>,
        platform: Option<Arc<dyn Platform>>,
    ) -> Arc<Self> {
        Self::spawn(
            Source::Daemon {
                socket: PathBuf::from(socket),
            },
            cache_dir,
            listener,
            dictation,
            notifier,
            platform,
        )
    }

    /// The whole app as a paired phone, over TCP+TLS: pinned to the daemon's certificate
    /// (`fingerprint`, 64 hex digits) and authenticated with `token` from the Keychain.
    /// `addresses` (`host:port`) are tried in order. `dictation` as for `daemon`.
    #[uniffi::constructor(default(dictation = None, notifier = None, platform = None))]
    #[allow(
        clippy::too_many_arguments,
        reason = "a uniffi constructor takes each Swift argument separately"
    )]
    pub fn remote(
        listener: Arc<dyn AppViewListener>,
        addresses: Vec<String>,
        fingerprint: String,
        token: String,
        cache_dir: Option<String>,
        dictation: Option<Arc<dyn DictationEngine>>,
        notifier: Option<Arc<dyn Notifier>>,
        platform: Option<Arc<dyn Platform>>,
    ) -> Arc<Self> {
        Self::spawn(
            Source::Remote {
                addresses,
                fingerprint,
                token,
                credentials_path: None,
            },
            cache_dir,
            listener,
            dictation,
            notifier,
            platform,
        )
    }

    /// The whole app over realistic fake data and a simulated run: no daemon needed. With
    /// `start_on_run` it opens the simulated plan's live run screen at startup, and with
    /// `autostart` that run is already underway. `lines_per_second` is the simulated output rate.
    /// `dictation` as for `daemon`. `onboarding` stages the onboarding screens for screenshots: a
    /// comma-separated list of `host-browser`, `no-repositories`, `local-repository`,
    /// `publish-fails`, `clone-stalls` (`OT_DEMO_ONBOARDING`).
    #[uniffi::constructor(default(dictation = None, notifier = None, platform = None, onboarding = None))]
    #[allow(
        clippy::too_many_arguments,
        reason = "a uniffi constructor takes each Swift argument separately"
    )]
    pub fn demo(
        listener: Arc<dyn AppViewListener>,
        lines_per_second: u32,
        autostart: bool,
        start_on_run: bool,
        cache_dir: Option<String>,
        dictation: Option<Arc<dyn DictationEngine>>,
        notifier: Option<Arc<dyn Notifier>>,
        platform: Option<Arc<dyn Platform>>,
        onboarding: Option<String>,
    ) -> Arc<Self> {
        Self::spawn(
            Source::Demo(Demo {
                lines_per_second,
                autostart,
                start_on_run,
                task_duration: Duration::from_secs(3),
                onboarding: onboarding
                    .map(|list| ot_app_core::memory::DemoOnboarding::parse(&list))
                    .unwrap_or_default(),
                ..Demo::default()
            }),
            cache_dir,
            listener,
            dictation,
            notifier,
            platform,
        )
    }

    /// Send what the user did. Ids are the strings the views carry.
    pub fn send(&self, intent: Intent) {
        self.controller.intent(intent);
    }

    /// Say what the host is doing about the daemon it manages (the macOS app's login item), so
    /// the connection banner can tell a daemon that is starting from one that is down. A host
    /// that manages none never calls it.
    pub fn daemon_lifecycle(&self, lifecycle: DaemonLifecycle) {
        self.controller
            .send(ot_app_core::Event::DaemonLifecycle(lifecycle));
    }

    /// The cached image of a badge's avatar (`AvatarRef.projectId`, `.version`), or nil while it
    /// has not arrived: draw the abbreviation on the color until then. Cheap: call it as the badge
    /// is drawn. The cache lives beside the offline cache, so an iPhone shows it offline.
    pub fn avatar(&self, project_id: String, version: u32) -> Option<AvatarImage> {
        self.controller.avatar(&project_id, version)
    }

    /// The image of a composer chip (`ComposerAttachmentView.imageKey`) or of a sent turn's
    /// attachment (`TurnAttachmentView.id`), or nil while it has not arrived: draw a placeholder
    /// until then. Cheap: call it as the thumbnail is drawn.
    pub fn attachment_image(&self, key: String) -> Option<AttachmentImage> {
        self.controller.attachment_image(&key)
    }

    /// Be told when the focused terminal's buffer grew, so its widget pulls `terminalBytes` at
    /// once instead of waiting for a view. Replaces the one set before; nil stops the calls.
    pub fn set_terminal_bytes_listener(&self, listener: Option<Arc<dyn TerminalBytesListener>>) {
        self.terminal_listener.set(listener);
    }

    /// A terminal's bytes after offset `from`, for a view that last drew `epoch`
    /// (`TerminalView.epoch`, `.endOffset`): feed them to the terminal widget and ask again from
    /// `end`. When `reset` is set, clear the widget first. Nil for a terminal the app does not
    /// know. Cheap: call it when a view changes.
    pub fn terminal_bytes(
        &self,
        terminal_id: String,
        epoch: u64,
        from: u64,
    ) -> Option<TerminalBytes> {
        self.controller.terminal_bytes(&terminal_id, epoch, from)
    }
}

/// The phone's pairing screen: paste or scan the code, exchange it for credentials. Wraps
/// `ot_app_core::pairing::PairScreen`; every method returns the view to draw.
#[derive(Debug, uniffi::Object)]
pub struct PairFlow {
    screen: Mutex<PairScreen>,
}

impl PairFlow {
    fn screen(&self) -> std::sync::MutexGuard<'_, PairScreen> {
        self.screen.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[uniffi::export]
impl PairFlow {
    /// `device_name` is what the phone is called by default, e.g. the device's name.
    #[uniffi::constructor]
    pub fn new(device_name: String) -> Arc<Self> {
        Arc::new(Self {
            screen: Mutex::new(PairScreen::new(device_name)),
        })
    }

    pub fn view(&self) -> PairView {
        self.screen().view()
    }

    /// The code text changed: typed, pasted or scanned.
    pub fn set_payload(&self, text: String) -> PairView {
        let mut screen = self.screen();
        screen.update(pairing::Event::PayloadChanged(text));
        screen.view()
    }

    pub fn set_device_name(&self, name: String) -> PairView {
        let mut screen = self.screen();
        screen.update(pairing::Event::NameChanged(name));
        screen.view()
    }

    /// Exchange the code for credentials. **Blocks** until the daemon answers (up to ten seconds
    /// per address), so call it off the main thread. Returns the view after: `paired`, or
    /// `error`.
    pub fn submit(&self) -> PairView {
        let effects = self.screen().update(pairing::Event::Submit);
        for effect in effects {
            let event = runtime().block_on(pairing::complete(effect));
            self.screen().update(event);
        }
        self.screen().view()
    }

    /// Dismiss a failure and edit again.
    pub fn start_over(&self) -> PairView {
        let mut screen = self.screen();
        screen.update(pairing::Event::StartOver);
        screen.view()
    }

    /// The credentials, once pairing has worked. The token is a secret: keep it in the Keychain.
    pub fn credentials(&self) -> Option<Credentials> {
        self.screen().credentials().cloned()
    }
}

/// What is wrong with a typed MCP server name, for the connect form's inline error; `taken` are
/// the names in use (`McpConnectView::taken_names`).
#[uniffi::export]
pub fn mcp_name_problem(name: String, taken: Vec<String>) -> Option<String> {
    core_mcp_name_problem(&name, &taken)
}

/// What is wrong with a typed skill name, for a hidden-skills add box's inline error.
#[uniffi::export]
pub fn skill_name_problem(name: String) -> Option<String> {
    core_skill_name_problem(&name)
}

/// An icon-only control with a tooltip: see `ot_app_core::Control`.
#[uniffi::remote(Enum)]
pub enum Control {
    NewThread,
    NewGroup,
    HideSidebar,
    ShowSidebar,
    HideSessionDetails,
    ShowSessionDetails,
}

/// The control's accessibility label ("New thread").
#[uniffi::export]
pub fn control_label(control: Control) -> String {
    control.label().to_owned()
}

/// The control's tooltip with its shortcut when bound ("New thread (⌘N)"); `mac` picks ⌘ over Ctrl+.
#[uniffi::export]
pub fn control_tooltip(control: Control, mac: bool) -> String {
    control.tooltip_text(mac)
}

/// The text size the user picked with Cmd+ / Cmd− / Cmd 0: see `ot_app_core::TextScale`.
#[uniffi::remote(Record)]
pub struct TextScale {
    pub percent: u16,
}

/// The default text size, 100%.
#[uniffi::export]
pub fn text_scale_default() -> TextScale {
    TextScale::default()
}

/// The text size for a stored percentage; a value off the ladder snaps to the nearest step.
#[uniffi::export]
pub fn text_scale_from_percent(percent: i64) -> TextScale {
    TextScale::from_percent(percent)
}

/// One step bigger, or the same at the largest step.
#[uniffi::export]
pub fn text_scale_increased(scale: TextScale) -> TextScale {
    scale.increased()
}

/// One step smaller, or the same at the smallest step.
#[uniffi::export]
pub fn text_scale_decreased(scale: TextScale) -> TextScale {
    scale.decreased()
}

/// Whether "Increase Text Size" can do anything.
#[uniffi::export]
pub fn text_scale_can_increase(scale: TextScale) -> bool {
    scale.can_increase()
}

/// Whether "Decrease Text Size" can do anything.
#[uniffi::export]
pub fn text_scale_can_decrease(scale: TextScale) -> bool {
    scale.can_decrease()
}

/// The multiplier for a design-token font size: 1.0 at the default.
#[uniffi::export]
pub fn text_scale_factor(scale: TextScale) -> f32 {
    scale.factor()
}

/// Which appearance the app draws in: see `ot_app_core::AppearanceScheme`.
#[uniffi::remote(Enum)]
pub enum AppearanceScheme {
    System,
    Light,
    Dark,
}

/// A font choice: see `ot_app_core::FontChoice`.
#[uniffi::remote(Enum)]
pub enum FontChoice {
    System,
    SystemMono,
    Serif,
    Custom { name: String },
}

/// How SwiftUI picks a system font when no family is named.
#[uniffi::remote(Enum)]
pub enum FontDesign {
    Default,
    Serif,
    Monospaced,
}

/// What a device stores for appearance: see `ot_app_core::AppearancePrefs`. Swift keeps the JSON
/// text from [`appearance_prefs_to_json`] in `UserDefaults`.
#[uniffi::remote(Record)]
pub struct AppearancePrefs {
    pub scheme: AppearanceScheme,
    pub light_theme: String,
    pub dark_theme: String,
    pub accent: Option<String>,
    pub ui_font: FontChoice,
    pub mono_font: FontChoice,
    pub terminal_font: TerminalFont,
    pub terminal_font_size: u16,
    pub terminal_theme: String,
    pub preview_language: PreviewLanguage,
    pub render_math: bool,
    pub panel_ms: u16,
    pub broadcast_mode: bool,
    pub theme_revision: u64,
    pub allowed_css: Vec<String>,
}

/// The language of the Appearance preview's code sample: see `ot_app_core::PreviewLanguage`.
#[uniffi::remote(Enum)]
pub enum PreviewLanguage {
    Rust,
    TypeScript,
    Python,
    Go,
    Java,
    CSharp,
    Cpp,
    Swift,
    Kotlin,
    Ruby,
}

/// One entry in the preview's language dropdown: see `ot_app_core::PreviewLanguageChoiceView`.
#[uniffi::remote(Record)]
pub struct PreviewLanguageChoiceView {
    pub language: PreviewLanguage,
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// The Appearance page's Preview card: see `ot_app_core::AppearancePreviewView`.
#[uniffi::remote(Record)]
pub struct AppearancePreviewView {
    pub title: String,
    pub description: String,
    pub row_title: String,
    pub row_detail: String,
    pub row_link: String,
    pub row_status: String,
    pub row_action: String,
    pub language_label: String,
    pub languages: Vec<PreviewLanguageChoiceView>,
    pub file_name: String,
    pub lines: Vec<String>,
}

/// The Appearance page's Preview card for these prefs.
#[uniffi::export]
pub fn appearance_preview(prefs: AppearancePrefs) -> AppearancePreviewView {
    prefs.preview()
}

#[uniffi::export]
pub fn appearance_with_preview_language(
    prefs: AppearancePrefs,
    language: PreviewLanguage,
) -> AppearancePrefs {
    prefs.with_preview_language(language)
}

/// The terminal's font family: see `ot_app_core::TerminalFont`.
#[uniffi::remote(Enum)]
pub enum TerminalFont {
    SameAsAppMono,
    SystemMono,
    Custom { name: String },
}

/// The terminal's appearance for one colour scheme: see `ot_app_core::TerminalAppearanceView`.
#[uniffi::remote(Record)]
pub struct TerminalAppearanceView {
    pub font_stack: String,
    pub font_family: Option<String>,
    pub font_size: u16,
    pub foreground: String,
    pub background: String,
    pub cursor: String,
    pub selection: String,
    pub ansi: Vec<String>,
}

/// The appearance resolved to what the UI applies: see `ot_app_core::AppearanceView`.
#[uniffi::remote(Record)]
pub struct AppearanceView {
    pub palette: String,
    pub light_theme: String,
    pub dark_theme: String,
    pub theme_css: String,
    pub scheme_attribute: Option<String>,
    pub accent: Option<String>,
    pub focus_ring: Option<String>,
    pub ui_font_stack: String,
    pub mono_font_stack: String,
    pub ui_font_family: Option<String>,
    pub ui_font_design: FontDesign,
    pub mono_font_family: Option<String>,
    pub css_variables: String,
}

#[uniffi::remote(Record)]
pub struct SchemeChoiceView {
    pub scheme: AppearanceScheme,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct PaletteSwatchView {
    pub id: String,
    pub label: String,
    pub selected: bool,
    pub selected_light: bool,
    pub selected_dark: bool,
    pub light: Vec<String>,
    pub dark: Vec<String>,
}

#[uniffi::remote(Record)]
pub struct FontChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
    pub custom: bool,
    pub stack: String,
}

#[uniffi::remote(Record)]
pub struct FontRowView {
    pub label: String,
    pub help: String,
    pub choices: Vec<FontChoiceView>,
    pub custom_name: String,
    pub custom_placeholder: String,
    pub custom_help: String,
}

#[uniffi::remote(Record)]
pub struct ThemeSideView {
    pub label: String,
    pub theme: String,
    pub missing: Option<String>,
}

#[uniffi::remote(Record)]
pub struct AppearancePageView {
    pub scheme_label: String,
    pub scheme_help: String,
    pub scheme: Vec<SchemeChoiceView>,
    pub palette_label: String,
    pub palette_help: String,
    pub palettes: Vec<PaletteSwatchView>,
    pub theme_sides: Vec<ThemeSideView>,
    pub accent_label: String,
    pub accent_help: String,
    pub accent: Option<String>,
    pub accent_default_light: String,
    pub accent_default_dark: String,
    pub can_reset_accent: bool,
    pub ui_font: FontRowView,
    pub mono_font: FontRowView,
    pub text_size_label: String,
    pub text_size_help: String,
    pub text_size_percent: u16,
    pub can_increase_text: bool,
    pub can_decrease_text: bool,
    pub text_size_is_default: bool,
}

/// The default appearance.
#[uniffi::export]
pub fn appearance_prefs_default() -> AppearancePrefs {
    AppearancePrefs::default()
}

/// The prefs in stored JSON, normalised; unreadable text is the defaults.
#[uniffi::export]
pub fn appearance_prefs_from_json(json: String) -> AppearancePrefs {
    AppearancePrefs::from_json(&json)
}

/// The stored JSON text for prefs.
#[uniffi::export]
pub fn appearance_prefs_to_json(prefs: AppearancePrefs) -> String {
    prefs.to_json()
}

/// The prefs resolved to what the UI applies.
#[uniffi::export]
pub fn appearance_view(prefs: AppearancePrefs) -> AppearanceView {
    prefs.view(ThemeCatalogue::built_in())
}

/// The Appearance page's rows.
#[uniffi::export]
pub fn appearance_page_view(prefs: AppearancePrefs, text_scale: TextScale) -> AppearancePageView {
    prefs.page(ThemeCatalogue::built_in(), text_scale)
}

#[uniffi::export]
pub fn appearance_with_scheme(prefs: AppearancePrefs, scheme: AppearanceScheme) -> AppearancePrefs {
    prefs.with_scheme(scheme)
}

/// The palette for both schemes. An unknown id is kept and draws as the default palette.
#[uniffi::export]
pub fn appearance_with_palette(prefs: AppearancePrefs, palette: String) -> AppearancePrefs {
    prefs.with_theme(ThemeCatalogue::built_in(), &palette)
}

/// `#RRGGBB`, or none for the palette's own; a bad hex is none.
#[uniffi::export]
pub fn appearance_with_accent(prefs: AppearancePrefs, accent: Option<String>) -> AppearancePrefs {
    prefs.with_accent(accent)
}

#[uniffi::export]
pub fn appearance_with_ui_font(prefs: AppearancePrefs, font: FontChoice) -> AppearancePrefs {
    prefs.with_ui_font(font)
}

#[uniffi::export]
pub fn appearance_with_mono_font(prefs: AppearancePrefs, font: FontChoice) -> AppearancePrefs {
    prefs.with_mono_font(font)
}

/// The font choice for a row's option id (`system`, `system-mono`, `serif`) or a typed family name.
#[uniffi::export]
pub fn font_choice_from_stored(stored: String) -> FontChoice {
    FontChoice::from_stored(&stored)
}

/// A custom family from typed text; empty text is the system font.
#[uniffi::export]
pub fn font_choice_custom(name: String) -> FontChoice {
    FontChoice::custom(&name)
}

/// One theme in Settings › Terminal's theme row: see `ot_app_core::TerminalThemeSwatchView`.
#[uniffi::remote(Record)]
pub struct TerminalThemeSwatchView {
    pub id: String,
    pub label: String,
    pub selected: bool,
    pub light: Vec<String>,
    pub dark: Vec<String>,
}

/// Settings › Terminal's font, size and theme rows: see `ot_app_core::TerminalAppearancePageView`.
#[uniffi::remote(Record)]
pub struct TerminalAppearancePageView {
    pub title: String,
    pub font: FontRowView,
    pub size_label: String,
    pub size_help: String,
    pub font_size: u16,
    pub can_increase_size: bool,
    pub can_decrease_size: bool,
    pub size_is_default: bool,
    pub default_font_size: u16,
    pub theme_label: String,
    pub theme_help: String,
    pub themes: Vec<TerminalThemeSwatchView>,
}

/// Settings › Terminal's font, size and theme rows for these prefs.
#[uniffi::export]
pub fn appearance_terminal_page(prefs: AppearancePrefs) -> TerminalAppearancePageView {
    prefs.terminal_page(ThemeCatalogue::built_in())
}

/// The terminal's font, size and colours for the scheme showing (`dark`).
#[uniffi::export]
pub fn appearance_terminal_view(prefs: AppearancePrefs, dark: bool) -> TerminalAppearanceView {
    prefs.terminal_view(ThemeCatalogue::built_in(), dark)
}

#[uniffi::export]
pub fn appearance_with_terminal_font(
    prefs: AppearancePrefs,
    font: TerminalFont,
) -> AppearancePrefs {
    prefs.with_terminal_font(font)
}

/// Points, clamped to the allowed range.
#[uniffi::export]
pub fn appearance_with_terminal_font_size(prefs: AppearancePrefs, points: i64) -> AppearancePrefs {
    prefs.with_terminal_font_size(points)
}

/// A built-in theme's id or `follow-app`; anything unknown follows the app.
#[uniffi::export]
pub fn appearance_with_terminal_theme(prefs: AppearancePrefs, theme: String) -> AppearancePrefs {
    prefs.with_terminal_theme(&theme)
}

/// The terminal font for a row's option id (`app-mono`, `system-mono`) or a typed family name.
#[uniffi::export]
pub fn terminal_font_from_stored(stored: String) -> TerminalFont {
    TerminalFont::from_stored(&stored)
}

/// A custom terminal family from typed text; empty text is the app's code font.
#[uniffi::export]
pub fn terminal_font_custom(name: String) -> TerminalFont {
    TerminalFont::custom(&name)
}

/// A key a terminal line-editing chord is made on: see `ot_app_core::ChordKey`.
#[uniffi::remote(Enum)]
pub enum ChordKey {
    Left,
    Right,
    Up,
    Down,
    Backspace,
}

/// What a terminal line-editing chord does: see `ot_app_core::ChordAction`.
#[uniffi::remote(Enum)]
pub enum ChordAction {
    Send { bytes: Vec<u8> },
    ScrollToTop,
    ScrollToBottom,
}

/// What the chord of `key` with exactly ⌘ (`meta`) and ⌥ (`alt`) held does in a terminal, from
/// app-core's one table (`ot_app_core::terminal::terminal_chords`); nil when the app keeps it.
#[uniffi::export]
pub fn terminal_chord(key: ChordKey, meta: bool, alt: bool) -> Option<ChordAction> {
    ot_app_core::terminal::terminal_chord(key, meta, alt)
}

/// See `ot_app_core::mark_first_frame`.
#[uniffi::export]
pub fn mark_first_frame() {
    ot_app_core::mark_first_frame();
}

/// See `ot_app_core::LicensesInput`.
#[uniffi::remote(Enum)]
pub enum LicensesInput {
    SetQuery { text: String },
    Open { index: u32 },
    Close,
    Copy,
}

/// See `ot_app_core::LicenseRow`.
#[uniffi::remote(Record)]
pub struct LicenseRow {
    pub index: u32,
    pub name: String,
    pub version: String,
    pub license: String,
}

/// See `ot_app_core::LicenseFileView`.
#[uniffi::remote(Record)]
pub struct LicenseFileView {
    pub name: String,
    pub text: String,
}

/// See `ot_app_core::LicenseDetailView`.
#[uniffi::remote(Record)]
pub struct LicenseDetailView {
    pub title: String,
    pub license: String,
    pub authors: String,
    pub note: String,
    pub source_url: Option<String>,
    pub files: Vec<LicenseFileView>,
}

/// See `ot_app_core::LicensesView`.
#[uniffi::remote(Record)]
pub struct LicensesView {
    pub query: String,
    pub status: Option<String>,
    pub count: String,
    pub rows: Vec<LicenseRow>,
    pub detail: Option<LicenseDetailView>,
}

/// See `ot_app_core::DiagnosticsRange`.
#[uniffi::remote(Enum)]
pub enum DiagnosticsRange {
    Hour,
    SixHours,
    Day,
}

/// See `ot_app_core::DiagnosticsLevel`.
#[uniffi::remote(Enum)]
pub enum DiagnosticsLevel {
    All,
    Info,
    Warn,
    Error,
}

/// See `ot_app_core::AgentFeedbackInput`.
#[uniffi::remote(Enum)]
pub enum AgentFeedbackInput {
    File { id: String },
    Decline { id: String },
    SetMode { key: String },
}

/// See `ot_app_core::AgentFeedbackCardView`.
#[uniffi::remote(Record)]
pub struct AgentFeedbackCardView {
    pub id: String,
    pub heading: String,
    pub origin: String,
    pub title: String,
    pub body: String,
    pub open: bool,
    pub note: Option<String>,
    pub status: Option<String>,
    pub tone: Tone,
    pub url: Option<String>,
    pub file_label: String,
    pub can_answer: bool,
    pub disabled_reason: Option<String>,
}

/// See `ot_app_core::AgentFeedbackThreadCard`.
#[uniffi::remote(Record)]
pub struct AgentFeedbackThreadCard {
    pub after_turn: Option<String>,
    pub card: AgentFeedbackCardView,
}

/// See `ot_app_core::AgentFeedbackModeView`.
#[uniffi::remote(Record)]
pub struct AgentFeedbackModeView {
    pub key: String,
    pub label: String,
    pub selected: bool,
}

/// See `ot_app_core::AgentFeedbackPanelView`.
#[uniffi::remote(Record)]
pub struct AgentFeedbackPanelView {
    pub modes: Vec<AgentFeedbackModeView>,
    pub explanation: String,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    pub reports: Vec<AgentFeedbackCardView>,
    pub empty: Option<String>,
    pub error: Option<String>,
}

/// See `ot_app_core::DiagnosticsInput`.
#[uniffi::remote(Enum)]
pub enum DiagnosticsInput {
    Refresh,
    SetRange { range: DiagnosticsRange },
    AskStop { pid: u32, started_at_ms: u64 },
    ConfirmStop,
    CancelStop,
    ShowFailure { index: u32 },
    SetLevel { level: DiagnosticsLevel },
    SetText { text: String },
    TogglePause,
    Older,
    Copy,
    Reveal,
    SetExportUrl { url: String },
    TestExport,
}

/// See `ot_app_core::DiagnosticsProcessRow`.
#[uniffi::remote(Record)]
pub struct DiagnosticsProcessRow {
    pub pid: u32,
    pub started_at_ms: u64,
    pub program: String,
    pub purpose: String,
    pub cpu: String,
    pub memory: String,
    pub stop_label: String,
}

/// See `ot_app_core::DiagnosticsStopConfirm`.
#[uniffi::remote(Record)]
pub struct DiagnosticsStopConfirm {
    pub title: String,
    pub message: String,
}

/// See `ot_app_core::DiagnosticsFailureRow`.
#[uniffi::remote(Record)]
pub struct DiagnosticsFailureRow {
    pub name: String,
    pub from_log: bool,
    pub kind: String,
    pub tone: Tone,
    pub count: String,
    pub last_seen: String,
    pub action_label: String,
}

/// See `ot_app_core::DiagnosticsLogRow`.
#[uniffi::remote(Record)]
pub struct DiagnosticsLogRow {
    pub time: String,
    pub level: String,
    pub tone: Tone,
    pub target: String,
    pub message: String,
}

/// See `ot_app_core::DiagnosticsTraceRow`.
#[uniffi::remote(Record)]
pub struct DiagnosticsTraceRow {
    pub name: String,
    pub count: String,
    pub failed: String,
    pub p50: String,
    pub p95: String,
    pub max: String,
}

/// See `ot_app_core::DiagnosticsSpanRow`.
#[uniffi::remote(Record)]
pub struct DiagnosticsSpanRow {
    pub name: String,
    pub detail: String,
    pub duration: String,
    pub time: String,
    pub outcome: String,
    pub tone: Tone,
}

/// See `ot_app_core::DiagnosticsExportView`.
#[uniffi::remote(Record)]
pub struct DiagnosticsExportView {
    pub url: String,
    pub locked_by: Option<String>,
    pub can_edit: bool,
    pub status: String,
    pub status_tone: Tone,
    pub can_test: bool,
    pub testing: bool,
    pub result: Option<String>,
    pub result_tone: Tone,
    pub error: Option<String>,
}

/// See `ot_app_core::DiagnosticsView`.
#[uniffi::remote(Record)]
pub struct DiagnosticsView {
    pub unavailable: Option<String>,
    pub notice: Option<String>,
    pub loading: bool,
    pub ranges: Vec<String>,
    pub range: DiagnosticsRange,
    pub cpu_chart: TimeSeriesChart,
    pub cpu_summary: String,
    pub memory_chart: TimeSeriesChart,
    pub memory_summary: String,
    pub processes: Vec<DiagnosticsProcessRow>,
    pub processes_note: Option<String>,
    pub can_stop: bool,
    pub stop_disabled_reason: Option<String>,
    pub confirm_stop: Option<DiagnosticsStopConfirm>,
    pub failures: Vec<DiagnosticsFailureRow>,
    pub failures_note: Option<String>,
    pub level: DiagnosticsLevel,
    pub levels: Vec<String>,
    pub text: String,
    pub paused: bool,
    pub logs: Vec<DiagnosticsLogRow>,
    pub logs_status: String,
    pub can_older: bool,
    pub can_reveal: bool,
    pub traces: Vec<DiagnosticsTraceRow>,
    pub slowest: Vec<DiagnosticsSpanRow>,
    pub traces_note: Option<String>,
    pub export: DiagnosticsExportView,
}

#[cfg(test)]
mod tests {
    #[test]
    fn core_version_is_the_crate_version() {
        assert_eq!(super::core_version(), env!("CARGO_PKG_VERSION"));
    }
}

// MCP servers (OT plan c95247a4): Settings › MCP servers and a repository's MCP block. A secret
// typed by the user crosses only as `McpSecretEntry::value` / `McpEntryForm::value`; no view
// carries one.

#[uniffi::remote(Enum)]
pub enum McpTransportKind {
    Stdio,
    Http,
}

#[uniffi::remote(Record)]
pub struct McpSecretEntry {
    pub field: String,
    pub value: String,
}

#[uniffi::remote(Record)]
pub struct McpEntryForm {
    pub key: String,
    pub value: String,
    pub secret: bool,
}

#[uniffi::remote(Record)]
pub struct McpConnectForm {
    pub preset_key: Option<String>,
    pub name: String,
    pub kind: McpTransportKind,
    pub command: String,
    pub args: String,
    pub url: String,
    pub entries: Vec<McpEntryForm>,
    pub secrets: Vec<McpSecretEntry>,
    pub oauth: bool,
    pub repository_id: Option<String>,
}

#[uniffi::remote(Record)]
pub struct McpOAuthClientEntry {
    pub client_id: String,
    pub client_secret: String,
}

#[uniffi::remote(Enum)]
pub enum McpInput {
    OpenConnect {
        preset_key: Option<String>,
    },
    CloseConnect,
    Connect {
        form: McpConnectForm,
    },
    OpenManage {
        instance_id: String,
    },
    CloseManage,
    SetGlobal {
        instance_id: String,
        enabled: bool,
    },
    SetRepository {
        instance_id: String,
        repository_id: String,
        enabled: Option<bool>,
    },
    SaveSecret {
        instance_id: String,
        secret: McpSecretEntry,
    },
    SaveAllowedTools {
        instance_id: String,
        tools: String,
    },
    RemoveAsked {
        instance_id: String,
    },
    RemoveCancelled,
    RemoveConfirmed {
        instance_id: String,
    },
    SignIn {
        instance_id: String,
    },
    SignOut {
        instance_id: String,
    },
    SaveOAuthClient {
        instance_id: String,
        client: McpOAuthClientEntry,
    },
    Import(McpImportInput),
    Merge(McpMergeInput),
    SetRepositoryTransport {
        instance_id: String,
        repository_id: String,
        text: Option<String>,
    },
    Skills(SkillsInput),
}

#[uniffi::remote(Enum)]
pub enum SkillsInput {
    Hide {
        name: String,
    },
    Show {
        name: String,
    },
    SetRepository {
        name: String,
        repository_id: String,
        hidden: Option<bool>,
    },
}

#[uniffi::remote(Record)]
pub struct HiddenSkillRowView {
    pub name: String,
    pub detail: Option<String>,
    pub show_label: String,
    pub can_show: bool,
}

#[uniffi::remote(Record)]
pub struct SkillsView {
    pub heading: String,
    pub intro: String,
    pub rows: Vec<HiddenSkillRowView>,
    pub empty_message: Option<String>,
    pub add_placeholder: String,
    pub add_label: String,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct SkillChoiceView {
    pub hidden: Option<bool>,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct SkillOverrideRowView {
    pub name: String,
    pub repository_id: String,
    pub hidden: bool,
    pub status_label: String,
    pub source_label: String,
    pub options: Vec<SkillChoiceView>,
    pub can_change: bool,
}

#[uniffi::remote(Record)]
pub struct SkillsRepositoryView {
    pub heading: String,
    pub note: String,
    pub rows: Vec<SkillOverrideRowView>,
    pub loaded: bool,
    pub empty_message: Option<String>,
    pub add_placeholder: String,
    pub add_label: String,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct McpScopeOptionView {
    pub repository_id: Option<String>,
    pub label: String,
}

#[uniffi::remote(Record)]
pub struct McpTransportOverrideView {
    pub label: String,
    pub text: String,
    pub placeholder: String,
    pub overridden: bool,
    pub status_label: String,
    pub help: String,
    pub save_label: String,
    pub reset_label: String,
    pub can_change: bool,
}

#[uniffi::remote(Enum)]
pub enum McpImportInput {
    Open { repository_id: String },
    Close,
    Pick { row_id: String, picked: bool },
    Rename { row_id: String, name: String },
    Import,
}

#[uniffi::remote(Enum)]
pub enum McpMergeInput {
    Open,
    Close,
    Confirm,
}

#[uniffi::remote(Record)]
pub struct McpMergeSetView {
    pub kept: String,
    pub removes: String,
    pub carries: Option<String>,
}

#[uniffi::remote(Record)]
pub struct McpMergeView {
    pub available: bool,
    pub action_label: String,
    pub open: bool,
    pub hint: String,
    pub sets: Vec<McpMergeSetView>,
    pub differing: Vec<String>,
    pub confirm_label: String,
    pub cancel_label: String,
    pub merging: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
}

#[uniffi::remote(Record)]
pub struct McpImportRenameView {
    pub text: String,
    pub placeholder: String,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct McpImportRowView {
    pub row_id: String,
    pub source: String,
    pub key: String,
    pub title: String,
    pub sources: Option<String>,
    pub transport: String,
    pub secrets: Vec<String>,
    pub env_note: Option<String>,
    pub existing: Option<String>,
    pub picked: bool,
    pub rename: Option<McpImportRenameView>,
    pub warnings: Vec<String>,
    pub rename_label: String,
}

#[uniffi::remote(Record)]
pub struct McpImportView {
    pub repository_id: String,
    pub available: bool,
    pub action_label: String,
    pub summary: Option<String>,
    pub changed_badge: Option<String>,
    pub open: bool,
    pub loading: bool,
    pub rows: Vec<McpImportRowView>,
    pub problems: Vec<String>,
    pub import_label: String,
    pub can_import: bool,
    pub importing: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub title: String,
    pub cancel_label: String,
    pub hint: String,
}

#[uniffi::remote(Record)]
pub struct McpBadgeView {
    pub label: String,
    pub tone: Tone,
}

#[uniffi::remote(Record)]
pub struct McpServerRowView {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    pub kind_label: String,
    pub transport: String,
    pub enabled: bool,
    pub status_label: String,
    pub badges: Vec<McpBadgeView>,
    pub needs_secret: Option<String>,
    pub sign_in: Option<McpBadgeView>,
    pub overrides_label: Option<String>,
    pub can_toggle: bool,
    pub toggle_disabled_reason: Option<String>,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct McpPresetView {
    pub key: Option<String>,
    pub name: String,
    pub description: String,
    pub auth_labels: Vec<String>,
    pub badges: Vec<McpBadgeView>,
    pub docs_url: Option<String>,
    pub can_add: bool,
    pub add_disabled_reason: Option<String>,
}

#[uniffi::remote(Record)]
pub struct McpSecretFieldView {
    pub field: String,
    pub label: String,
    pub note: Option<String>,
}

#[uniffi::remote(Record)]
pub struct McpConnectView {
    pub title: String,
    pub preset_key: Option<String>,
    pub description: String,
    pub notes: Option<String>,
    pub docs_url: Option<String>,
    pub auth_labels: Vec<String>,
    pub badges: Vec<McpBadgeView>,
    pub transport: Option<String>,
    pub default_name: String,
    pub taken_names: Vec<String>,
    pub secret_fields: Vec<McpSecretFieldView>,
    pub oauth_offered: bool,
    pub oauth_only: bool,
    pub oauth_default: bool,
    pub oauth_label: String,
    pub oauth_note: Option<String>,
    pub scope_label: String,
    pub scope_options: Vec<McpScopeOptionView>,
    pub reference_hint: Option<String>,
    pub submit_label: String,
    pub can_submit: bool,
    pub submit_disabled_reason: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct McpSecretRowView {
    pub field: String,
    pub label: String,
    pub status: String,
    pub saved: bool,
    pub note: Option<String>,
    pub error: Option<String>,
    pub can_save: bool,
}

#[uniffi::remote(Record)]
pub struct McpToolsView {
    pub summary: String,
    pub all: bool,
    pub text: String,
    pub placeholder: String,
    pub help: String,
    pub error: Option<String>,
    pub can_save: bool,
}

#[uniffi::remote(Record)]
pub struct McpChoiceView {
    pub enabled: Option<bool>,
    pub label: String,
    pub selected: bool,
}

#[uniffi::remote(Record)]
pub struct McpOverrideRowView {
    pub instance_id: String,
    pub repository_id: String,
    pub name: String,
    pub detail: Option<String>,
    pub effective_on: bool,
    pub inherited_on: bool,
    pub status_label: String,
    pub source_label: String,
    pub badges: Vec<McpBadgeView>,
    pub options: Vec<McpChoiceView>,
    pub can_change: bool,
    pub transport: Option<McpTransportOverrideView>,
    pub group_label: String,
}

#[uniffi::remote(Record)]
pub struct McpOAuthView {
    pub status_label: String,
    pub tone: Tone,
    pub detail: Option<String>,
    pub sign_in_label: String,
    pub can_sign_in: bool,
    pub sign_in_disabled_reason: Option<String>,
    pub waiting_url: Option<String>,
    pub can_sign_out: bool,
    pub needs_own_client: bool,
    pub client_id: String,
    pub client_secret_hint: Option<String>,
    pub client_note: String,
    pub can_save_client: bool,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct McpOpenUrlView {
    pub id: u64,
    pub url: String,
}

#[uniffi::remote(Record)]
pub struct McpManageView {
    pub instance_id: String,
    pub name: String,
    pub builtin: bool,
    pub kind_label: String,
    pub transport: String,
    pub docs_url: Option<String>,
    pub notes: Option<String>,
    pub badges: Vec<McpBadgeView>,
    pub global_label: String,
    pub enabled: bool,
    pub can_toggle: bool,
    pub toggle_disabled_reason: Option<String>,
    pub oauth: Option<McpOAuthView>,
    pub secrets_note: Option<String>,
    pub secrets: Vec<McpSecretRowView>,
    pub tools: McpToolsView,
    pub overrides_heading: String,
    pub overrides_note: String,
    pub overrides: Vec<McpOverrideRowView>,
    pub can_remove: bool,
    pub remove_disabled_reason: Option<String>,
    pub remove_prompt: Option<String>,
    pub error: Option<String>,
}

#[uniffi::remote(Record)]
pub struct McpSettingsView {
    pub anchor: String,
    pub intro: String,
    pub loaded: bool,
    pub stale: bool,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub empty_message: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub servers_heading: String,
    pub servers: Vec<McpServerRowView>,
    pub add_heading: String,
    pub presets: Vec<McpPresetView>,
    pub connect: Option<McpConnectView>,
    pub manage: Option<McpManageView>,
    pub open_url: Option<McpOpenUrlView>,
    pub merge: McpMergeView,
    pub skills: SkillsView,
}

#[uniffi::remote(Record)]
pub struct McpRepositoryView {
    pub heading: String,
    pub note: String,
    pub rows: Vec<McpOverrideRowView>,
    pub summary: String,
    pub on_count: u32,
    pub off_count: u32,
    pub overridden_count: u32,
    pub loaded: bool,
    pub empty_message: Option<String>,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
    pub import: McpImportView,
    pub merge: McpMergeView,
    pub skills: SkillsRepositoryView,
    pub add_by_url: McpAddByUrlView,
}

#[uniffi::remote(Record)]
pub struct McpAddByUrlView {
    pub label: String,
    pub expanded_label: String,
    pub collapsed_label: String,
    pub name_label: String,
    pub name_placeholder: String,
    pub url_label: String,
    pub url_placeholder: String,
    pub submit_label: String,
}
