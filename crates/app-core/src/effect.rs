//! What a screen model asks the outside world to do. The driver performs an effect and reports
//! back with events; a model never waits.

use ot_client::domain::GoalAction;
use ot_client::{ComposerDraftItem, ComposerDraftTarget, ComposerStashContent};
use std::time::Duration;

use ot_client::domain::{
    ArtifactId, AttachmentId, AttachmentMime, AutomationId, AutomationRunId, AutomationSpec,
    ChatBulkAction, ChatGroupId, ChatId, ChatRuleId, ChatTurnId, CheckoutId, ContextItemId,
    ContextOverrideMode, DeviceId, DevicePreset, ForgeKind, IssueFilter, IssueTrackerKind, JobId,
    LoopCommandsSetting, LoopListKind, McpField, McpInstanceId, McpScope, McpTransport,
    NewContextItem, NewIssue, NewPlan, NewProjectRemote, NewTaskReviewComment, PermissionChoice,
    PlanId, PlanSort, ProjectActionId, ProjectFolderId, ProjectId, QuestionAnswers,
    QuestionAttachments, RepositoryId, RepositoryRuleId, RuleSpec, RunId, RunStatus, SettingKey,
    SettingsScope, SkillName, SkillScope, TaskId, TaskReviewCommentId, ThreadMode, UsageRange,
    WorkStatus, WorktreeCommandKind, WorktreeSettingsPatch,
};
use ot_client::{
    ChangesBase, Cursor, ForgeCredentialUpdate, IssueCredentialUpdate, McpImportPick,
    McpInstancePatch, NewMcpInstance, PhoneAccessUpdate, RewindConfirm, ShipMessages, TerminalId,
    TurnSettings,
};
use uuid::Uuid;

use crate::actions::{ActionWrite, SharedActionWrite};
use crate::automation_editor::AutomationSave;
use crate::automations::AutomationWrite;
use crate::chat_prefs::ChatPrefs;
use crate::client::{CloneSource, PublishTarget};
use crate::commander_prefs::CommanderPrefs;
use crate::dictation_usage::DictationRecord;
use crate::forge_picker::ForgeFlow;
use crate::mcp_settings::SecretText;
use crate::notifications::NotifyPrefs;
use crate::plans::PlanFilter;
use crate::project_context::{ContextImageChange, ContextSave, ContextWrite};
use crate::project_editor::{AvatarChange, ProjectSave};
use crate::projects::ProjectWrite;
use crate::repositories::RepositoryWrite;
use crate::run_config::RunSettings;
use crate::session_commands::SessionCommand;
use crate::worktree_settings::WorktreeField;

/// Every effect any screen can ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Decompress the bundled licence list (`licenses::load`), off the UI thread.
    LoadLicenses,
    /// Settings › Diagnostics' reads, log follow and actions.
    Diagnostics(crate::diagnostics::DiagnosticsEffect),
    /// One `plan.page` of the plans list: the first page of `filter`, or the page `after` a
    /// cursor. `generation` is echoed back, so a page asked for before a refresh or a filter
    /// change is dropped.
    LoadPlans {
        filter: PlanFilter,
        /// Only this project's plans.
        project_id: Option<ProjectId>,
        /// Only plans with no project.
        no_project: bool,
        /// Only plans whose title contains this, ignoring case; blank is every plan.
        title: String,
        sort: PlanSort,
        after: Option<Cursor>,
        generation: u64,
    },
    /// The plans the sidebar lists as live (`IN_PROGRESS` and `BLOCKED`, newest first), whatever
    /// the Plans list shows. `generation` is echoed back, so an answer that was overtaken is dropped.
    LoadLivePlans {
        generation: u64,
    },
    /// The threads the sidebar lists as live: those that need the user and those working
    /// (`chat.list` once per state), whatever the Threads list shows. `generation` is echoed back,
    /// so an answer that was overtaken is dropped.
    LoadLiveThreads {
        generation: u64,
    },
    /// Everything the Loops view draws (`loop.overview`). `generation` is echoed back, so an
    /// answer that was overtaken is dropped.
    LoadLoops {
        generation: u64,
    },
    /// One write to the loops and chains; a chain write answers with the whole chain.
    WriteLoops {
        write: crate::loops::LoopsWrite,
    },
    /// Every project and every repository, archived ones included: the catalog the badges, names
    /// and pickers read.
    LoadCatalog,
    /// A repository's checkouts, with their busy state.
    LoadCheckouts {
        repository_id: RepositoryId,
    },
    WriteRepository {
        repository_id: RepositoryId,
        write: RepositoryWrite,
    },
    /// What the last pull of the repository's default branch did (`repository.pullStatus`).
    LoadRepositoryPull {
        repository_id: RepositoryId,
    },
    /// Pull it now (`repository.pullNow`).
    PullRepositoryNow {
        repository_id: RepositoryId,
    },
    /// The skills on disk a run in the repository could load (`repository.skills`).
    LoadRepositorySkills {
        repository_id: RepositoryId,
    },
    /// One skill's files and one file of it (`repository.readSkill`); `file` is relative to the
    /// folder, `SKILL.md` without one.
    ReadRepositorySkill {
        repository_id: RepositoryId,
        skill_path: String,
        file: Option<String>,
    },
    // ----- adding a repository: add folder, clone, new project, publish -----
    /// Which forges work on this machine (`sourceControl.status`). Reports the flow's
    /// `ForgeEvent::Status`.
    LoadForges {
        flow: ForgeFlow,
    },
    /// Where a forge's account can create repositories (`sourceControl.listOwners`). Reports
    /// the flow's `ForgeEvent::Owners`.
    LoadOwners {
        flow: ForgeFlow,
        kind: ForgeKind,
    },
    /// The repositories a forge's account can see (`sourceControl.listRemoteRepositories`).
    /// `token` is echoed back, so an answer to an older query is dropped.
    ListRemoteRepositories {
        token: u64,
        kind: ForgeKind,
        owner: Option<String>,
        query: Option<String>,
    },
    /// After `delay`, report the sidebar's live plans' `RefreshDue`.
    LivePlansDebounce {
        delay: Duration,
    },
    /// After `delay`, report the plans list's `TitleDebounced { token }`.
    PlansTitleDebounce {
        token: u64,
        delay: Duration,
    },
    /// After `delay`, report the clone list's `QueryDebounced { token }`.
    RepositoryDebounce {
        token: u64,
        delay: Duration,
    },
    /// A folder's child directories on the daemon's host (`fs.listDirectories`); the home folder
    /// for `None`. `token` is echoed back.
    ListDirectories {
        token: u64,
        path: Option<String>,
    },
    /// Register a folder as a repository (`repository.addFolder`).
    AddFolder {
        token: u64,
        path: String,
        initialise: bool,
    },
    /// Start a clone job (`repository.clone`).
    StartClone {
        token: u64,
        source: CloneSource,
        destination: Option<String>,
    },
    /// Follow a clone job's events (`repository.subscribeClone`), replacing any earlier follow.
    /// The driver's own: it reports `CloneEvent`s and then `CloneStreamEnded`.
    SubscribeClone {
        job_id: JobId,
    },
    /// Stop following the clone job. The driver's own.
    UnsubscribeClone,
    /// A clone job as it stands (`repository.cloneStatus`), when its stream ended early.
    LoadCloneStatus {
        job_id: JobId,
    },
    /// Stop a clone job (`repository.cloneCancel`).
    CancelClone {
        job_id: JobId,
    },
    /// Make a new project (`repository.create`).
    CreateRepository {
        token: u64,
        name: String,
        destination: Option<String>,
        remote: Option<NewProjectRemote>,
    },
    /// Publish a local-only repository (`repository.publish`). `token` is echoed back; `flow`
    /// says who asked (a New project retrying, or the repository's own Publish).
    PublishRepository {
        flow: ForgeFlow,
        token: u64,
        repository_id: RepositoryId,
        target: PublishTarget,
    },
    /// The first page of one project's plans.
    LoadProjectPlans {
        project_id: ProjectId,
    },
    /// The first page of one repository's plans (`plan.page` with `repositoryId`).
    LoadRepositoryPlans {
        repository_id: RepositoryId,
    },
    /// One page of a scoped thread list (`chat.list` with the scope's filter): the first when
    /// `after` is `None`, read with `chat.counts` beside it, or the page `after` a cursor.
    /// Answered as the scope's `scoped_chats::Event::Loaded` / `LoadFailed` with `token`.
    LoadScopedChats {
        scope: crate::scoped_chats::ChatScope,
        token: u64,
        after: Option<Cursor>,
    },
    /// After `delay`, report the scope's `scoped_chats::Event::RefreshDue { token }`.
    ScopedChatsDebounce {
        scope: crate::scoped_chats::ChatScope,
        token: u64,
        delay: Duration,
    },
    WriteProject {
        project_id: ProjectId,
        write: ProjectWrite,
    },
    /// Create or update a project, then set or clear its avatar.
    SaveProject {
        save: ProjectSave,
        avatar: AvatarChange,
    },
    /// Move a plan to a project and repository (either may be none) in one `plan.update`.
    UpdatePlanProject {
        plan_id: PlanId,
        project_id: Option<ProjectId>,
        repository_id: Option<RepositoryId>,
    },
    /// Fetch a project's avatar into the avatar cache; reports `avatars::Event::Loaded`.
    LoadAvatar {
        project_id: ProjectId,
        version: u32,
    },
    /// Some screen saw the plans change (a run ended): the app reloads the list's first page.
    ReloadPlans,
    /// A plan, its tasks and its runs.
    LoadPlan {
        plan_id: PlanId,
    },
    /// Which of the ids the plan's and its tasks' descriptions mention are plans or tasks
    /// (`item.resolve`). Reports `detail::Event::ItemsResolved`.
    ResolveItems {
        plan_id: PlanId,
        ids: Vec<Uuid>,
    },
    /// What the live run screen shows: the plan, its tasks and its runs.
    LoadRun {
        plan_id: PlanId,
    },
    /// Queue a run. The effect reads the plan's run configuration for the driver and model, so
    /// every screen that starts a run starts it the same way.
    StartRun {
        plan_id: PlanId,
    },
    /// Write the driver, model and effort of the plan's runs into its `run_config`, keeping its
    /// other keys. Reports `detail::Event::PlanUpdated`.
    SavePlanRunConfig {
        plan_id: PlanId,
        settings: RunSettings,
    },
    /// Read `agents.list` and `chat.capabilities` (settings' refresh, the plan's run
    /// configuration). Reports `Event::Agents`.
    LoadAgents,
    /// [`Effect::LoadAgents`] after the daemon looked again: `agents.refresh` (settings' Refresh
    /// button only). Reports `Event::Agents`.
    RefreshAgents,
    /// Update one agent CLI (`agents.update`). Reports `Event::Settings` with `AgentUpdated` or
    /// `AgentUpdateFailed`.
    UpdateAgent {
        driver: String,
    },
    /// Add and remove `extra_path` folders (`path.set`). Reports `Event::Settings` with
    /// `PathChanged` or `PathChangeFailed`.
    SetExtraPath {
        add: Vec<String>,
        remove: Vec<String>,
    },
    CancelRun {
        plan_id: PlanId,
        run_id: RunId,
    },
    /// Read one task's output chunks and the plan's messages (the task screen's panel). Reports
    /// `Event::TaskPanel` with `Loaded` or `LoadFailed`, carrying `generation` back.
    LoadTaskPanel {
        plan_id: PlanId,
        task_id: TaskId,
        generation: u64,
    },
    /// Fetch a task's screenshot into the image cache (`ledger.screenshot`) under
    /// `task_panel::screenshot_key`, unless it is there; reports
    /// `task_panel::Event::ScreenshotLoaded`.
    LoadScreenshot {
        id: ArtifactId,
    },
    /// Read a task's commits with one's diff (`task.changes`; the newest without `sha`) and its
    /// review comments (`taskReview.get`). Reports `Event::TaskChanges` with `Loaded`.
    LoadTaskChanges {
        task_id: TaskId,
        sha: Option<String>,
        ignore_whitespace: bool,
        generation: u64,
    },
    /// Write a draft comment on a line (`taskReview.addComment`). Reports `CommentSaved`.
    AddTaskComment {
        task_id: TaskId,
        comment: NewTaskReviewComment,
    },
    /// Change a draft (`taskReview.updateComment`). Reports `CommentSaved`.
    UpdateTaskComment {
        task_id: TaskId,
        id: TaskReviewCommentId,
        body: String,
    },
    /// Delete a draft (`taskReview.deleteComment`). Reports `CommentDeleted`.
    DeleteTaskComment {
        task_id: TaskId,
        id: TaskReviewCommentId,
    },
    /// Send a task's drafts to its agent (`taskReview.send`). Reports `Sent`.
    SendTaskReview {
        task_id: TaskId,
    },
    /// Let a task through the review gate (`taskReview.approve`). Reports `Approved`.
    ApproveTaskReview {
        task_id: TaskId,
    },
    /// Move one task to `status` (`task.update`). The daemon's status event then reaches every
    /// screen; a refusal reports `Event::TaskPanel` with `StatusFailed`.
    SetTaskStatus {
        plan_id: PlanId,
        task_id: TaskId,
        status: WorkStatus,
    },
    /// Close out a run left open: `run.settle` as `status`, with no commit or pull request.
    /// Reports `run_screen::Event::ClosedOut` or `CloseOutFailed`.
    CloseOutRun {
        run_id: RunId,
        status: RunStatus,
    },
    /// Mark a failed run recovered by hand: `run.settle` as `COMPLETED` with the pull request its
    /// work shipped as. Reports `run_screen::Event::Recovered` or `RecoverFailed`.
    MarkRunRecovered {
        run_id: RunId,
        pr_number: i64,
    },
    /// After `delay`, read the plan's output above `after` and the run's current state. A timer
    /// effect: the model polls by asking for the next one.
    PollOutput {
        plan_id: PlanId,
        run_id: RunId,
        after: Option<i64>,
        delay: Duration,
        /// Echoed back, so a stale poll chain is ignored.
        generation: u64,
    },
    Search {
        query: String,
        /// Archived threads too (`includeArchived`): the Search tab's Include archived switch.
        include_archived: bool,
    },
    /// After `delay`, report `DebounceElapsed { token }`.
    Debounce {
        token: u64,
        delay: Duration,
    },
    /// A round trip, to show the daemon's latency in settings.
    Ping,
    /// Start the one status-event stream (every plan), replaying from `since`.
    Subscribe {
        since: Option<i64>,
    },
    /// After `delay`, read the paired devices. `generation` is echoed back so a pairing poll that
    /// was dismissed stops itself.
    LoadDevices {
        delay: Duration,
        generation: u64,
    },
    /// Ask the daemon for a one-time pairing code whose device gets `preset`.
    BeginPairing {
        preset: DevicePreset,
    },
    /// Change what a paired device may do.
    SetDeviceAccess {
        device_id: DeviceId,
        preset: DevicePreset,
    },
    /// Rename a paired device (a device may rename itself).
    RenameDevice {
        device_id: DeviceId,
        name: String,
    },
    /// Rename this environment for every device; `None` goes back to the host's name.
    RenameEnvironment {
        name: Option<String>,
    },
    RevokeDevice {
        device_id: DeviceId,
    },
    /// Read the devices waiting to be let in, after `delay` (the watch's poll).
    LoadAccessRequests {
        delay: Duration,
        generation: u64,
    },
    /// Read the linked machines on offer to this device (R3).
    LoadOffers,
    /// Take a token for each of `names`, and keep the ones that come back.
    AcceptOffers {
        names: Vec<String>,
    },
    DeclineOffers {
        names: Vec<String>,
    },
    /// Approve the request showing `code`; its device gets `preset`.
    ApproveAccess {
        code: String,
        preset: DevicePreset,
    },
    DenyAccess {
        request_id: String,
    },
    /// Read the linked machines and the links in progress, after `delay` (the Machines page's watch).
    LoadMachines {
        delay: Duration,
        generation: u64,
    },
    /// Link a machine by its pairing code.
    LinkMachine {
        target: String,
        name: Option<String>,
    },
    /// Ask the machine at `address` to let this one in, by a short code.
    RequestMachineLink {
        address: String,
        name: Option<String>,
    },
    RenameMachine {
        name: String,
        new_name: String,
    },
    UnlinkMachine {
        name: String,
    },
    CancelMachineLink {
        id: String,
    },
    /// Read the host aliases in `~/.ssh/config` (Settings › Machines, plan 01a2a1cb R9).
    LoadSshAliases,
    /// Check an SSH host without changing it.
    SshTest {
        target: String,
    },
    /// Open an SSH host's first sign-in in the terminal.
    SshLogin {
        target: String,
    },
    /// Add an SSH host as a linked machine.
    SshAdd {
        target: String,
        name: Option<String>,
    },
    /// Try every address of the daemon once and report each stage (Settings › Paired devices).
    TestConnection,
    /// Forward `port` on the daemon's machine to this one (plan 01a2a1cb, R14); `chat_id` is the
    /// thread whose dev server it is, if it is one.
    ForwardPort {
        port: u16,
        chat_id: Option<ChatId>,
    },
    /// Close the forward listening on this machine's `local` port.
    StopForward {
        local: u16,
    },
    /// Read whether the daemon serves phones.
    LoadPhoneAccess,
    /// Change whether (and where) the daemon serves phones.
    SetPhoneAccess {
        update: PhoneAccessUpdate,
    },
    /// Read the relay setting and whether the daemon is connected to it.
    LoadRelay,
    /// Change the relay setting (on or off, or its address).
    SetRelay {
        update: ot_client::RelayUpdate,
    },
    /// Read the webhook relay setting and connection (`webhookRelay.get`).
    LoadWebhookRelay,
    /// Change the webhook relay's address (`webhookRelay.set`).
    SetWebhookRelay {
        update: ot_client::WebhookRelayUpdate,
    },
    /// Dismiss the relay's gap notice, or one automation's sender-update notice
    /// (`webhookRelay.dismiss`). Answered as a relay status either way.
    DismissWebhookRelay {
        automation_id: Option<AutomationId>,
    },
    /// Read the embedding model's state (`model.status`).
    LoadModelStatus,
    /// Download the embedding model (`model.fetch`), then follow it.
    StartModelFetch,
    /// Stop the model download (`model.fetchCancel`).
    CancelModelFetch,
    /// Follow the model download's events (`model.subscribeFetch`), replacing any earlier follow.
    /// The driver's own: it reports each `ModelFetchEvent`, then `StreamEnded`.
    SubscribeModelFetch,
    /// Read the background text generation setting (plan 01a23a7f).
    LoadTextGen,
    /// Save the text generation choice and/or a provider's key.
    SaveTextGen {
        update: ot_client::TextGenUpdate,
    },
    /// Generate one title with `config`, to test it.
    TestTextGen {
        config: ot_client::TextGenConfig,
    },
    /// `browser.pages.create` (plan 01a27bad): answered as `Event::BrowserPageCreated`, which
    /// carries `url` back.
    CreateBrowserPage {
        url: Option<String>,
    },
    /// `browser.pages.remove`: a Browser page no tab can come back to any more. Nothing answers.
    RemoveBrowserPage {
        page_id: ChatId,
    },
    /// Read the browser profile's state (plan 01a25310).
    LoadBrowser,
    /// Read the Browser pane's page defaults (`crate::browser_pages::PAGE_KEYS`, global):
    /// answered as `browser_settings::Event::PagesLoaded` or `PagesLoadFailed`.
    LoadBrowserPages,
    /// Save one page default globally: answered as `browser_settings::Event::PageWritten` or
    /// `PageWriteFailed`.
    WriteBrowserPageSetting {
        key: SettingKey,
        value: serde_json::Value,
    },
    /// Save the browser's allowed sites (`browser.allowedSites`), empty clearing the list: answered
    /// as `browser_settings::Event::SitesSaved` or `SitesSaveFailed`.
    SaveBrowserSites {
        sites: Vec<String>,
    },
    /// Save the browser profile's folder (`None` clears it to the default), then read the state.
    SaveBrowserLocation {
        value: Option<String>,
    },
    /// Read the browser profiles and whether each one's browser runs (plan 01a27bad-f70c):
    /// answered as `browser_settings::Event::ProfilesLoaded` or `ProfilesLoadFailed`.
    LoadBrowserProfiles,
    /// Add, rename, make default or delete a browser profile, then read them all again:
    /// answered as `browser_settings::Event::ProfilesChanged` or `ProfileChangeFailed`.
    ChangeBrowserProfile {
        change: crate::client::BrowserProfileChange,
    },
    /// List the browsers sign-ins can be imported from (plan 01a27bad-f70c): answered as
    /// `browser_settings::Event::ImportSourcesLoaded` or `ImportSourcesFailed`.
    LoadImportSources,
    /// List a source's sites with their cookie counts: answered as
    /// `browser_settings::Event::ImportSitesLoaded` or `ImportSitesFailed`.
    LoadImportSites {
        browser: String,
        profile: String,
    },
    /// Copy the cookies of `hosts` from a source into a browser profile. Only sent when the user
    /// pressed Import. Answered as `browser_settings::Event::Imported` or `ImportFailed`.
    ImportSignIns {
        profile: ot_client::domain::BrowserProfileId,
        browser: String,
        source_profile: String,
        hosts: Vec<String>,
    },
    /// Open a browser profile in a visible window, to sign in.
    OpenBrowser {
        profile: ot_client::domain::BrowserProfileId,
    },
    /// Delete a browser profile's contents. Only sent after the user confirmed.
    ClearBrowserProfile {
        profile: ot_client::domain::BrowserProfileId,
    },
    /// Read the local models endpoint (plan 22da6d99).
    LoadLocalModels,
    /// `agentModels.list`.
    LoadAgentModels,
    /// `agentModels.save`.
    SaveAgentModel {
        driver: String,
        id: String,
        name: Option<String>,
        context_window: Option<u64>,
    },
    /// `agentModels.remove`.
    RemoveAgentModel {
        driver: String,
        id: String,
    },
    /// Save the local models endpoint and/or its key.
    SaveLocalModels {
        update: ot_client::LocalEndpointUpdate,
    },
    /// Ask the endpoint `config` for its models, to test it without saving.
    TestLocalModels {
        config: ot_client::LocalEndpointConfig,
    },
    /// Read the connected agents and the browser sign-in address (OT plan 01a23a7f), after
    /// `delay`. `generation` is the connection test poll it belongs to (0 for a plain load).
    LoadAgentClients {
        delay: std::time::Duration,
        generation: u64,
    },
    /// Make a token for another MCP client.
    IssueAgentClient {
        client: ot_client::NewAgentClient,
    },
    /// Change a connected agent's tier.
    SetAgentClientTier {
        id: ot_client::domain::AgentClientId,
        tier: ot_client::domain::AgentTier,
    },
    /// Give a connected agent a new token.
    RenewAgentClient {
        id: ot_client::domain::AgentClientId,
    },
    /// Revoke a connected agent.
    RevokeAgentClient {
        id: ot_client::domain::AgentClientId,
    },
    /// Read the "wake this Mac for scheduled runs" setting.
    LoadWake,
    /// Turn that setting on or off.
    SetWake {
        enabled: bool,
    },
    /// Read the "keep this Mac awake" setting.
    LoadKeepAwake,
    /// Read `power.get` after `delay`.
    LoadPower {
        delay: Duration,
        generation: u64,
    },
    /// Write `power.profile`.
    SetPowerProfile {
        profile: ot_client::domain::PowerProfile,
    },
    /// Switch `keepAwake.set`'s `duringTurns`.
    SetAwakeDuringTurns {
        on: bool,
    },
    /// Read `agentFeedback.list`.
    LoadAgentFeedback {
        generation: u64,
    },
    /// Read `feedback.agents`.
    LoadAgentFeedbackMode,
    /// `agentFeedback.approve`: file the report.
    ApproveAgentFeedback {
        id: ot_client::domain::AgentFeedbackId,
    },
    /// `agentFeedback.decline`.
    DeclineAgentFeedback {
        id: ot_client::domain::AgentFeedbackId,
    },
    /// Write `feedback.agents`.
    SetAgentFeedbackMode {
        mode: ot_client::domain::AgentFeedbackMode,
    },
    /// Read how many automations may run at once (`automations.maxConcurrent`).
    LoadAutomationLimit,
    /// Set it, or clear it for no limit.
    SaveAutomationLimit {
        most: Option<u32>,
    },
    /// Turn that setting on or off.
    SetKeepAwake {
        enabled: bool,
    },
    /// Read otd's macOS permissions (`permissions.get`).
    LoadPermissions,
    /// Reset otd's Screen Recording entry, ask macOS and read it again (`permissions.request`).
    RequestScreenRecording,
    /// Read which repositories have settings of their own (`settings.overrides`), for the
    /// scope bar's status line on Worktrees, Source control and Issues.
    LoadSettingsOverrides,
    /// Read a scope's worktree settings (OT plan 4ae66d2c), and where new threads start.
    LoadWorktreeSettings {
        scope: SettingsScope,
    },
    /// Save part of a scope's worktree settings. `token` is echoed back, so answers apply in
    /// order; `field` is the one being saved, for an error to land on.
    SaveWorktreeSettings {
        scope: SettingsScope,
        patch: WorktreeSettingsPatch,
        field: Option<WorktreeField>,
        token: u64,
    },
    /// Save the global repositories location (`None` clears it to the default), then answer with
    /// the global state as `SaveWorktreeSettings` does.
    SaveRepositoriesLocation {
        value: Option<String>,
        token: u64,
    },
    /// Clear every override of a scope, and its `chat.defaultThreadMode` with `thread_mode`.
    ResetWorktreeSettings {
        scope: SettingsScope,
        thread_mode: bool,
        token: u64,
    },
    /// Ask what cleanup would remove now, removing nothing.
    PreviewWorktreeCleanup {
        scope: SettingsScope,
        token: u64,
    },
    /// Run one cleanup pass now for a scope.
    RunWorktreeCleanup {
        scope: SettingsScope,
        token: u64,
    },
    /// Read a page of the recorded cleanup decisions for a scope, newest first.
    LoadWorktreeCleanupLog {
        scope: SettingsScope,
        token: u64,
        after: Option<Cursor>,
    },
    /// Read what Settings > Source control shows for a scope; `refresh` asks the forge CLIs again.
    LoadSourceControl {
        scope: SettingsScope,
        refresh: bool,
    },
    /// Override (`Some`) or clear (`None`) one setting at a scope.
    WriteSourceControl {
        scope: SettingsScope,
        key: SettingKey,
        value: Option<serde_json::Value>,
    },
    /// Save a forge login; its secret is never shown, even by `Debug`.
    SaveForgeCredential {
        scope: SettingsScope,
        update: ForgeCredentialUpdate,
    },
    /// Delete a forge login.
    ClearForgeCredential {
        scope: SettingsScope,
        kind: ForgeKind,
        host: String,
        repository_id: Option<RepositoryId>,
    },
    // ----- issues (OT plan 01a2344c) -----
    /// A repository's issues (`issues.list`). `token` is echoed back, so an answer to an older
    /// filter or repository is dropped.
    LoadIssues {
        token: u64,
        repository_id: RepositoryId,
        filter: IssueFilter,
    },
    /// The new thread page's open issues of a repository (`issues.list`, at most `limit`).
    /// `token` is echoed back, so an answer for another repository is dropped.
    LoadNewThreadIssues {
        token: u64,
        repository_id: RepositoryId,
        limit: usize,
    },
    /// Which linked environments hold `repository_id` (matched by remote URL) and the weights its
    /// settings give them (plan 01a2a1cb, R12). The driver's own, as it reads every connection;
    /// reports `Event::HostOptions`, `token` echoed back.
    LoadHostOptions {
        token: u64,
        repository_id: RepositoryId,
    },
    /// The repository's host weights (`settings.get` of `project.hostWeights`); reports
    /// `Event::HostWeights`.
    LoadHostWeights {
        repository_id: RepositoryId,
    },
    /// Save the repository's host weights (`settings.set`); reports `Event::HostWeights`.
    SetHostWeights {
        repository_id: RepositoryId,
        weights: std::collections::BTreeMap<String, u8>,
    },
    /// One issue with its body and comments (`issues.get`).
    LoadIssue {
        token: u64,
        repository_id: RepositoryId,
        key: String,
    },
    /// The moves an issue can make (`issues.transitions`).
    LoadIssueTransitions {
        token: u64,
        repository_id: RepositoryId,
        key: String,
    },
    CommentOnIssue {
        repository_id: RepositoryId,
        key: String,
        body: String,
    },
    TransitionIssue {
        repository_id: RepositoryId,
        key: String,
        transition: String,
        /// Why a close happened, on a tracker that takes one.
        reason: Option<ot_client::domain::IssueStateReason>,
        /// The original's number or key, for a duplicate.
        duplicate_of: Option<String>,
    },
    /// Read a picker's candidates (`issues.labels`, `assignableUsers`, `milestones`, `types`);
    /// answered with `issues::Event::CandidatesLoaded`. `refresh` skips the daemon's cache.
    LoadIssueCandidates {
        repository_id: RepositoryId,
        kind: crate::issues::IssueCandidateKind,
        refresh: bool,
    },
    /// File feedback on apex itself (`feedback.file`); answered with
    /// `feedback::FeedbackEvent::Filed`.
    FileFeedback {
        token: u64,
        feedback: ot_client::domain::NewFeedback,
    },
    /// Make a thread for an agent to investigate a problem with apex (`triage.prepare`); answered
    /// with `feedback::FeedbackEvent::Triaged`.
    PrepareTriage {
        token: u64,
        title: String,
        body: String,
        driver: Option<String>,
    },
    CreateIssue {
        token: u64,
        repository_id: RepositoryId,
        issue: NewIssue,
    },
    /// Edit, pin, hide or delete on an issue or one of its comments (OT plan 389a511d); answered
    /// with `issues::Event::Written`.
    WriteIssue {
        repository_id: RepositoryId,
        key: String,
        write: crate::issues::IssueWrite,
    },
    /// How many issues each tab of a repository's list holds (`issues.counts`); answered with
    /// `issues::Event::CountsLoaded`, which never holds the rows up.
    LoadIssueCounts {
        token: u64,
        repository_id: RepositoryId,
    },
    /// What OpenThrottle has linked to up to 100 of the shown rows (`issues.linkedWork`);
    /// answered with `issues::Event::LinkedWorkLoaded`.
    LoadIssueLinkedWork {
        token: u64,
        repository_id: RepositoryId,
        keys: Vec<String>,
    },
    /// Write the Issues list's remembered view (the driver's own: a file beside the cache).
    SaveIssuesPrefs {
        prefs: crate::issues_prefs::IssuesPrefs,
    },
    /// `sessionImport.scan`: the import picker's rows, answered as `session_import::Event::Scanned`.
    LoadSessionImportScan,
    /// `sessionImport.start` for these rows' paths.
    StartSessionImport {
        folders: Vec<String>,
    },
    /// `sessionImport.progress`, after `delay`: how far the import is.
    PollSessionImport {
        delay: std::time::Duration,
    },
    /// `sessionImport.cancel`.
    CancelSessionImport,
    /// `sessionImport.dismissCard`: the one-time card never shows again.
    DismissSessionImportCard,
    /// `secrets.status`: answered, as the next three are, as `secrets_settings::Event`.
    LoadSecretsStatus,
    /// `secrets.set`.
    SaveSecretsSettings {
        update: ot_client::OnePasswordUpdate,
    },
    /// `secrets.refresh`.
    RefreshSecrets,
    /// `secrets.check`. 1Password may ask the user, so this can take most of a minute.
    CheckSecretReference {
        reference: String,
    },
    /// `devices.status`: answered as `devices_settings::Event::StatusLoaded` or `StatusFailed`.
    LoadDevicesStatus,
    /// Read `devices.agentsAllowed` (global): answered as `devices_settings::Event::AllowedLoaded`
    /// or `AllowedLoadFailed`.
    LoadAgentsUseDevices,
    /// Write it, then read it back: answered as `devices_settings::Event::AllowedLoaded` or
    /// `AllowedWriteFailed`.
    WriteAgentsUseDevices {
        on: bool,
    },
    /// `devices.sources.list`: answered, as the three after it are, as `devices_settings::Event::Sources`.
    LoadDeviceSources,
    /// `devices.sources.test`.
    TestDeviceSource {
        target: String,
    },
    /// `devices.sources.add`.
    AddDeviceSource {
        target: String,
    },
    /// `devices.sources.remove`.
    RemoveDeviceSource {
        target: String,
    },
    /// `devices.versions.check`: answered, as the next, as `devices_settings::Event::Versions`.
    CheckDeviceVersions,
    /// `devices.versions.update`.
    UpdateDeviceHelper {
        place: crate::devices_settings::DeviceHelperPlace,
    },
    /// Read where a setting's value at a scope comes from (`settings.inspect`).
    InspectSetting {
        setting: ot_client::domain::ScopedSetting,
        scope: SettingsScope,
    },
    /// Ask this app's own daemon which machines it is linked to and connect to each, for Settings'
    /// environment choice. The driver's own.
    ConnectSettingsEnvironments,
    /// Perform `effect` against the linked machine `id`, not this app's own daemon; its answers
    /// come back as `settings_environments::Event::Of`. The driver's own.
    OnEnvironment {
        id: String,
        effect: Box<Effect>,
    },
    /// Read settings' values for all repositories, to compare the machines by.
    LoadGlobalSettings {
        settings: Vec<ot_client::domain::ScopedSetting>,
    },
    /// Set (`Some`) or clear (`None`) one setting for all repositories: "Apply to all".
    WriteGlobalSetting {
        setting: ot_client::domain::ScopedSetting,
        value: Option<serde_json::Value>,
    },
    /// Clear a setting in every project and repository (`settings.clearOverrides`).
    ClearSettingOverrides {
        setting: ot_client::domain::ScopedSetting,
    },
    /// Read which agents each layer of a scope turns on or off, and the agents of the machine.
    LoadAgentSwitches {
        scope: SettingsScope,
    },
    /// Turn an agent on or off at a scope, or make it inherit (`None`).
    WriteAgentSwitch {
        scope: SettingsScope,
        driver: String,
        on: Option<bool>,
    },
    /// Clear every agent switch the scope stores.
    ResetAgentSwitches {
        scope: SettingsScope,
    },
    /// Read what Settings > Threads shows for a scope, and what the agents offer.
    LoadThreadSettings {
        scope: SettingsScope,
    },
    /// Override (`Some`) or clear (`None`) one setting of Settings > Threads at a scope.
    WriteThreadSetting {
        scope: SettingsScope,
        key: ot_client::domain::SettingKey,
        value: Option<serde_json::Value>,
    },
    /// Clear every setting of Settings > Threads the scope stores.
    ResetThreadSettings {
        scope: SettingsScope,
    },
    /// Read what Settings > Permissions shows for a scope.
    LoadPermissionSettings {
        scope: SettingsScope,
    },
    /// Override (`Some`) or clear (`None`) `chat.defaultAccess` at a scope.
    WritePermissionSetting {
        scope: SettingsScope,
        value: Option<serde_json::Value>,
    },
    /// Read the defaults of new threads again for the composer (`chat.accessDefaults`,
    /// `chat.agentDefaults`), and where they start (`chat.threadModeDefaults`) for Settings ›
    /// Worktrees too.
    LoadNewThreadDefaults,
    /// Override (`Some`) or clear (`None`) `chat.defaultThreadMode` at a scope, then answer as
    /// `SaveWorktreeSettings` does.
    SaveDefaultThreadMode {
        scope: SettingsScope,
        mode: Option<ThreadMode>,
        token: u64,
    },
    /// Read what Settings > Issues shows for a scope (`issues.status`).
    LoadIssueSettings {
        scope: SettingsScope,
    },
    /// Override (`Some`) or clear (`None`) one `issues.*` setting at a scope.
    WriteIssueSetting {
        scope: SettingsScope,
        key: SettingKey,
        value: Option<serde_json::Value>,
    },
    /// Save a tracker login; its secret is never shown, even by `Debug`.
    SaveIssueCredential {
        scope: SettingsScope,
        update: IssueCredentialUpdate,
    },
    ClearIssueCredential {
        scope: SettingsScope,
        kind: IssueTrackerKind,
        site: Option<String>,
        repository_id: Option<RepositoryId>,
    },
    /// Read a chat's linked issues (`chat.issueLinks`).
    LoadChatIssueLinks {
        chat_id: ChatId,
    },
    /// Read which recordings the retention setting removed (`chat.removedCaptures`).
    LoadRemovedCaptures {
        chat_id: ChatId,
    },
    /// Link an issue to the chat on screen by URL or key (`chat.linkIssue`): a pasted issue URL.
    /// A failure is the composer's error.
    LinkChatIssue {
        chat_id: ChatId,
        reference: String,
    },
    /// Unlink an issue from a chat (`chat.unlinkIssue`).
    UnlinkChatIssue {
        chat_id: ChatId,
        repository_id: RepositoryId,
        key: String,
    },
    /// The Issues browser's "Link to chat": link issue `key` to `chat_id`. `token` is echoed.
    LinkIssueToChat {
        token: u64,
        chat_id: ChatId,
        key: String,
    },
    /// The Issues browser's "New chat": create a chat on `checkout_id` (the repository's primary
    /// checkout) with no turn, then link issue `key` to it. A chat whose link fails is deleted.
    LinkIssueToNewChat {
        token: u64,
        checkout_id: CheckoutId,
        key: String,
    },
    /// The Issues detail's "Create plan from issue": create `plan` (titled after the issue, on
    /// its repository), then link issue `key` to it. A plan whose link fails is deleted. `token`
    /// is echoed with `issues::Event::PlanCreated`.
    CreatePlanFromIssue {
        token: u64,
        plan: Box<NewPlan>,
        key: String,
    },
    /// The Issues detail's "Ask the agent": send `prompt` to `chat_id` (the issue's most recent
    /// linked thread), or, with none, create a chat on `checkout_id` (the repository's primary
    /// checkout), link issue `key` to it and send `prompt` as its first turn. A chat whose link
    /// or turn fails is deleted. `token` is echoed.
    AskAgentAboutIssue {
        token: u64,
        chat_id: Option<ChatId>,
        checkout_id: Option<CheckoutId>,
        key: String,
        prompt: String,
    },
    /// The Linear teams the scope's API key can see (`issues.linearTeams`).
    LoadLinearTeams {
        scope: SettingsScope,
    },
    /// The Jira projects the scope's site login can see (`issues.jiraProjects`).
    LoadJiraProjects {
        scope: SettingsScope,
    },
    /// Read what the data takes on disk (`storage.summary`, then `storage.usage`).
    LoadStorage,
    /// Reclaim space: prune, checkpoint and vacuum the database (`storage.reclaim`).
    ReclaimStorage,
    /// What keeping logs or recordings for `days` would delete (`storage.retentionPreview`).
    PreviewRetention {
        kind: crate::storage::RetentionKind,
        days: Option<u32>,
    },
    /// Keep them for `days`; otd deletes what is older at once.
    SaveRetention {
        kind: crate::storage::RetentionKind,
        days: Option<u32>,
    },
    /// "Update everything": read this daemon's agents and linked machines
    /// (`updates::Event::Planned`).
    PlanUpdateEverything,
    /// "Update everything": update one of this daemon's agent CLIs.
    UpdateEverythingAgent {
        driver: String,
    },
    /// "Update everything": update a linked machine, following each step.
    UpdateLinkedMachine {
        name: String,
        track: String,
    },
    /// Send the release track to the linked machines: `only` those, or every one.
    PushUpdateTrack {
        track: String,
        only: Option<Vec<String>>,
    },
    /// "Update everything": check for this machine's own update (`updates::Event::LocalChecked`).
    CheckUpdatesForRun,
    /// Follow otd's updater (`updates.subscribe`); each status arrives as an `updates::Event`.
    SubscribeUpdates,
    /// Follow the themes otd publishes (`themes.subscribe`); they go to `Platform::machine_themes`.
    SubscribeThemes,
    /// Follow the machine's readings (`host.subscribe`) on the daemon that holds `chat`, naming
    /// the linked machine `environment` in each event. Replaces any follow before it.
    SubscribeHost {
        chat: ChatId,
        environment: Option<String>,
    },
    UnsubscribeHost,
    /// Follow otd's host health notices (`host.subscribeNotices`).
    SubscribeHostNotices,
    /// Stop the agent run whose CLI is `pid` (`host.stopRun`), `name` being what to call it.
    StopHostRun {
        pid: u32,
        name: String,
    },
    /// An OS notification of a new host notice, unless the app has the focus.
    NotifyHost {
        id: String,
        title: String,
        body: String,
    },
    /// Read the updater status once (`updates.status`).
    LoadUpdates,
    /// Read `app.welcomeDone`: answered as a [`crate::welcome::Event`].
    LoadWelcome,
    /// Write `app.welcomeDone`: the Welcome page was finished or skipped.
    MarkWelcomeDone,
    /// Run `ot cli install` and `ot mcp install` through the platform's
    /// [`crate::welcome::CliTools`]; the driver performs it.
    InstallCliTools,
    /// Read the release feed now (`updates.check`); `track` overrides the setting for this check.
    CheckUpdates {
        track: Option<String>,
    },
    /// Install the downloaded update (`updates.apply`); `now` does not wait for running commands.
    InstallUpdate {
        now: bool,
    },
    /// Write a global updater setting (`updates.track`, `updates.checkAutomatically`).
    WriteUpdateSetting {
        key: ot_client::domain::SettingKey,
        value: serde_json::Value,
    },
    /// An update is ready: post an OS notification, named by the version so it posts once.
    NotifyUpdate {
        version: String,
    },
    /// Read the per-run worktrees automation runs left (`automation.worktrees`). `token` is
    /// echoed back, so an older answer is dropped. `scope` names whose list asked: `None` is
    /// Settings › Worktrees, an automation is that automation's Worktrees tab (the answer goes back to
    /// it, and the same holds for the other worktree effects).
    LoadAutomationWorktrees {
        token: u64,
        scope: Option<AutomationId>,
    },
    /// Measure some of them (`automation.worktreeSizes`).
    LoadAutomationWorktreeSizes {
        token: u64,
        ids: Vec<CheckoutId>,
        scope: Option<AutomationId>,
    },
    /// Remove worktrees. `force` is set only for a worktree the user confirmed by name.
    RemoveAutomationWorktrees {
        token: u64,
        ids: Vec<CheckoutId>,
        force: bool,
        scope: Option<AutomationId>,
    },
    /// Remove every clean worktree (of `scope`'s automation, or of every automation), never one with
    /// uncommitted or unpushed work.
    RemoveCleanAutomationWorktrees {
        token: u64,
        scope: Option<AutomationId>,
    },
    /// Delete merged or empty `automation/...` branches nothing uses.
    PruneAutomationBranches {
        token: u64,
    },
    /// Read the MCP servers and the preset catalog (OT plan c95247a4).
    LoadMcpServers,
    /// Add an MCP server, then save each secret typed with it.
    AddMcpServer {
        new: NewMcpInstance,
        secrets: Vec<(McpField, SecretText)>,
    },
    /// Change an MCP server's allowed tools (or, later, its name or transport).
    UpdateMcpServer {
        instance: McpInstanceId,
        patch: McpInstancePatch,
    },
    /// Turn an MCP server on or off globally or for one repository; `None` clears a repository's
    /// override.
    SetMcpEnabled {
        instance: McpInstanceId,
        scope: McpScope,
        enabled: Option<bool>,
    },
    /// Save one secret field's value. The value is write-only: the answer is a masked hint.
    SaveMcpSecret {
        instance: McpInstanceId,
        field: McpField,
        value: SecretText,
    },
    RemoveMcpServer {
        instance: McpInstanceId,
    },
    /// Start an MCP server's OAuth sign-in; the answer carries the URL the UI opens.
    StartMcpSignIn {
        instance: McpInstanceId,
    },
    /// Forget an MCP server's OAuth tokens.
    SignOutMcp {
        instance: McpInstanceId,
    },
    /// Set (or with `None`, clear) the user's own OAuth client of an MCP server. The secret is
    /// write-only, like [`Effect::SaveMcpSecret`]'s value.
    SaveMcpOAuthClient {
        instance: McpInstanceId,
        client_id: Option<String>,
        client_secret: Option<SecretText>,
    },
    /// A repository's own transport for a server, or with `None` its own again (OT plan
    /// 01a23a7f, `mcp.setRepositoryTransport`).
    SetMcpRepositoryTransport {
        instance: McpInstanceId,
        repository: RepositoryId,
        transport: Option<McpTransport>,
    },
    /// Every skill on this Mac (`skills.catalog`). Reports `skill_library::Event::Catalog`.
    LoadSkillCatalog {
        generation: u64,
    },
    /// Every skill's calls over the last `days` days that `filter` keeps (`usage.skills`).
    LoadSkillUsage {
        days: u32,
        filter: crate::skill_library::SkillFilter,
        generation: u64,
    },
    /// One skill's calls per day over the last `days` days (`usage.skill`).
    LoadSkillDetail {
        skill: String,
        days: u32,
        generation: u64,
    },
    /// A page of one skill's calls in the last `days` days, newest first: the first, or the one
    /// after `after` (`usage.skillCalls`).
    LoadSkillCalls {
        skill: String,
        days: u32,
        after: Option<ot_client::Cursor>,
        generation: u64,
    },
    /// How `file` differs between two copies of a skill, as the change from one folder's to the
    /// other's (`skills.compareCopies`).
    CompareSkillCopies {
        skill: String,
        from: String,
        to: String,
        file: String,
        generation: u64,
    },
    /// Read the hidden skills (`skills.list`, OT plan 01a23a7f).
    LoadSkills,
    /// Hide or show a skill for a scope (`skills.setHidden`).
    SetSkillHidden {
        name: SkillName,
        scope: SkillScope,
        hidden: Option<bool>,
    },
    /// Read a repository's MCP config files for servers to import (`mcp.importScan`).
    ScanMcpImport {
        repository: RepositoryId,
    },
    /// Ask for copies of one server (`mcp.findDuplicates`, OT plan 01a29ee7).
    FindMcpDuplicates,
    /// Merge them (`mcp.mergeDuplicates`).
    MergeMcpDuplicates,
    /// Import the picked servers (`mcp.import`); they come back on for the repository only.
    ImportMcpServers {
        repository: RepositoryId,
        picks: Vec<McpImportPick>,
    },
    /// Drop the connection and keep trying to make a new one.
    Reconnect,
    /// A call timed out: ask the daemon whether it still answers, and send
    /// `ConnectionEvent::Lost` with `reason` only when it does not.
    CheckConnection {
        reason: String,
    },
    /// How often the connection is tried from now on: every
    /// [`STARTING_RETRY`](crate::connection::STARTING_RETRY) while the daemon is starting
    /// (`fast`, and the next try is now), else the usual backoff.
    RetryPace {
        fast: bool,
    },
    /// Send `Event::StartingDeadline` after `after`: a start's grace period.
    StartingDeadline {
        generation: u64,
        after: std::time::Duration,
    },
    /// The effects after this one in the same batch are refresh `generation`'s: send
    /// `Event::RefreshSettled` once they have all finished, and no sooner than
    /// [`REFRESH_MIN_SPIN`](crate::driver::REFRESH_MIN_SPIN) after the refresh began.
    SettleRefresh {
        generation: u64,
    },
    /// The state worth keeping offline changed: write the cache soon (coalesced).
    Persist,

    // ----- pull requests page (plan 01a2a1b0) -----
    /// `pullRequests.get` without the files and `pullRequests.capabilities` for one pull request's page, answered
    /// as `pull_request_detail::Event::Loaded`; `generation` is echoed back.
    LoadPullRequestDetail {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
        generation: u64,
    },
    /// `pullRequests.files`: one page of the files for a pull request's page, answered as
    /// `pull_request_detail::Event::FilesLoaded`; `ask` is echoed back.
    LoadPullRequestFiles {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
        /// None for the first page.
        cursor: Option<String>,
        /// The linked machine the page is read through.
        via: Option<String>,
        ask: u64,
    },
    /// `pullRequests.write` from the pull request's page, answered as
    /// `pull_request_detail::Event::Written`.
    WritePullRequest {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
        write: ot_client::domain::PullRequestWrite,
        /// The linked machine the page goes through (no sign-in on this one): a review action
        /// is done there.
        via: Option<String>,
    },
    /// `pullRequests.ci` for the newest pipeline's jobs, answered as
    /// `pull_request_detail::Event::CiLoaded`.
    LoadPullRequestCi {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
    },
    /// `pullRequests.ci` for the tail of one job's log, after `after_ms` (a running job is read
    /// again as it grows), answered as `pull_request_detail::Event::CiLogLoaded`.
    LoadPullRequestCiLog {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
        job_id: String,
        after_ms: u64,
    },
    /// `pullRequests.ci` to retry one job, answered as `pull_request_detail::Event::CiRetried`.
    RetryPullRequestCiJob {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
        job_id: String,
    },
    /// `pullRequests.revert` from a merged pull request's page, answered as
    /// `pull_request_detail::Event::Reverted`.
    RevertPullRequest {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
    },
    /// `pullRequests.mergeStack` or `pullRequests.rebaseStack` for the stack a pull request is in,
    /// answered as `pull_request_detail::Event::StackDone`.
    RunPullRequestStack {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
        action: crate::client::StackActionKind,
    },
    /// `pullRequests.guide`, answered as `pull_request_detail::Event::GuideLoaded`.
    LoadPullRequestGuide {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
    },
    /// `pullRequests.generateGuide`: the agent writes the review guide, answered as
    /// `pull_request_detail::Event::GuideWritten`.
    GeneratePullRequestGuide {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
    },
    /// `pullRequests.drafts`, answered as `pull_request_detail::Event::DraftsLoaded`.
    LoadPullRequestDrafts {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
    },
    /// `pullRequests.viewed`, answered as `pull_request_detail::Event::ViewedLoaded`.
    LoadPullRequestViewed {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
    },
    /// `pullRequests.markViewed` (otd tells the forge too), then the marks read again.
    MarkPullRequestViewed {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
        path: String,
        hash: String,
    },
    /// `pullRequests.unmarkViewed`, then the marks read again.
    UnmarkPullRequestViewed {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
        path: String,
    },
    /// `pullRequests.addDraft`, then the drafts read again (`DraftsLoaded`).
    AddPullRequestDraft {
        draft: ot_client::domain::NewDraftReviewComment,
    },
    /// `pullRequests.editDraft`, then the drafts read again.
    EditPullRequestDraft {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
        id: ot_client::domain::DraftReviewCommentId,
        body: String,
    },
    /// `pullRequests.deleteDraft`, then the drafts read again.
    DeletePullRequestDraft {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
        id: ot_client::domain::DraftReviewCommentId,
    },
    /// `pullRequests.submitReview`: every current draft as one review, answered as
    /// `pull_request_detail::Event::Written`.
    SubmitPullRequestReview {
        repository_id: ot_client::domain::RepositoryId,
        number: u64,
        verdict: ot_client::domain::ReviewVerdict,
        body: Option<String>,
    },
    /// `pullRequests.search`: one page, answered as `pull_requests_page::Event::Loaded` or
    /// `LoadFailed` with the ask's `generation` and `part`.
    LoadPullRequestsPage(Box<crate::pull_requests_page::PullRequestsAsk>),
    /// Write the pull request writes that wait for the daemon to the queue file.
    SavePullRequestQueue(Vec<crate::pull_request_offline::QueuedWrite>),
    /// Send the pull request writes that waited. Each answer comes back as
    /// `pull_request_detail::Event::QueueAnswered`, the end as `QueueSent`.
    SendPullRequestQueue(Vec<crate::pull_request_offline::QueuedWrite>),
    /// `pullRequests.views`.
    LoadPullRequestViews,
    /// `pullRequests.saveView`: a new view (`id` none) or a replacement of one.
    SavePullRequestView {
        id: Option<ot_client::domain::PullRequestViewId>,
        name: String,
        filter: ot_client::domain::PullRequestFilter,
        sort: ot_client::domain::PullRequestSort,
        order: ot_client::domain::PullRequestSortOrder,
    },
    /// `pullRequests.deleteView`.
    DeletePullRequestView {
        id: ot_client::domain::PullRequestViewId,
    },
    /// `pullRequests.reorderViews`.
    ReorderPullRequestViews {
        ids: Vec<ot_client::domain::PullRequestViewId>,
    },

    // ----- usage (plan ed3dae8b) -----
    /// `usage.summary` for a range and provider. `generation` is echoed back, so an answer to an
    /// older ask is dropped.
    LoadUsage {
        range: UsageRange,
        provider: Option<String>,
        generation: u64,
    },
    /// `usage.consent.get`: answered as `usage_consent::Event::Loaded` or `LoadFailed`.
    LoadUsageConsent,
    /// `usage.consent.set`: answered as `usage_consent::Event::Written` or `WriteFailed`.
    SetUsageConsent {
        agent: String,
        kind: ot_client::domain::UsageConsentKind,
        allowed: bool,
    },
    /// One call about what is left of the subscriptions (`usage.limits.*`): answered as
    /// `subscription_limits::Event::Answered` with the same `ask`.
    AskLimits {
        ask: crate::subscription_limits::Ask,
    },
    /// `usage.sources.list`: answered as `usage_sources::Event::Loaded` or `LoadFailed`.
    LoadUsageSources,
    /// `usage.sources.set`: answered as `usage_sources::Event::Written` or `WriteFailed`.
    SaveUsageSource {
        id: Option<ot_client::domain::UsageSourceId>,
        draft: ot_client::UsageSourceDraft,
    },
    /// `usage.sources.remove`: answered like [`Effect::SaveUsageSource`].
    RemoveUsageSource {
        id: ot_client::domain::UsageSourceId,
    },
    /// `usage.sources.test`: answered as `usage_sources::Event::Tested` with the same `test`.
    TestUsageSource {
        test: u64,
        id: Option<ot_client::domain::UsageSourceId>,
        draft: ot_client::UsageSourceDraft,
    },
    /// `usage.prices.list`: answered as `usage_prices::Event::Loaded` or `LoadFailed`.
    LoadUsagePrices,
    /// `usage.prices.set`, or `remove` for no price: answered as `usage_prices::Event::Written` or
    /// `WriteFailed`.
    SetUsagePrice {
        model: crate::usage_prices::UsageModelRef,
        price: Option<crate::usage_prices::CheckedPrice>,
    },
    /// `usage.mappings.set`, or `remove` for no target: answered like [`Effect::SetUsagePrice`].
    SetUsageMapping {
        model: crate::usage_prices::UsageModelRef,
        target: Option<String>,
    },
    /// `usage.refresh` (scan the transcripts), then the same as [`Effect::LoadUsage`].
    RefreshUsage {
        range: UsageRange,
        provider: Option<String>,
        generation: u64,
    },

    /// `chat.permission.pushHooks` for a prompt that asks to `git push` (plan 01a29438).
    /// Answered as [`Self::LoadAutomationOffer`].
    LoadPushHooks {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    },

    // ----- chat (ADR-24) -----
    /// One `chat.list` page: the first, or the page `after` a cursor. `generation` is echoed back
    /// so a page asked for before a refresh is dropped.
    LoadChats {
        after: Option<Cursor>,
        generation: u64,
        /// The list to read: the chat list, the settled chats or the archived ones. A settled
        /// page is answered as `chat_list::Event::SettledLoaded`, a snoozed one as
        /// `SnoozedLoaded`, the others as `Loaded`.
        view: ot_client::domain::ChatListView,
        /// The tab's state, the title and project filters and the sort: the daemon applies them
        /// (`chat.list`), so a page of a filtered list is the filtered page.
        filter: ot_client::domain::ChatListFilter,
    },
    /// `chat.counts`: how many chats each status tab holds under the title and project filters,
    /// answered as `chat_list::Event::StateCountsLoaded` with the same `token`. A failure is
    /// dropped: the tabs show no counts.
    CountChatStates {
        token: u64,
        title: Option<String>,
        project_id: Option<ProjectId>,
    },
    /// `chat.count`: how many chats the unfiltered Active tab holds, answered as
    /// `chat_list::Event::Counted` with the same `token`. A failure is dropped: the tab shows no
    /// count.
    CountChats {
        token: u64,
    },
    /// After `delay`, follow the sidebar (`chat.subscribeList`), replacing any earlier follow.
    SubscribeChatList {
        generation: u64,
        delay: Duration,
        /// The view the sidebar shows (the stream sends every change either way).
        view: ot_client::domain::ChatListView,
    },
    RenameChat {
        chat_id: ChatId,
        title: String,
    },
    /// Write the chat's title again (`chat.regenerateTitle`).
    RegenerateTitle {
        chat_id: ChatId,
    },
    PinChat {
        chat_id: ChatId,
        pinned: bool,
    },
    /// Unlink a pull request from a thread for good (`chat.unlinkPullRequest`).
    UnlinkPullRequest {
        chat_id: ChatId,
        url: String,
    },
    /// Put the pinned chats in the order of `ids`, pinning `pin` first when it is not pinned yet.
    /// `token` names the optimistic change `chat_list::Event::GroupFailed` rolls back.
    PlacePins {
        token: u64,
        pin: Option<ChatId>,
        ids: Vec<ChatId>,
    },
    /// The undo of an unpin: pin the chat again, then put the pinned chats in the order of `ids`.
    RepinChat {
        chat_id: ChatId,
        ids: Vec<ChatId>,
    },
    /// Fetch the sidebar's groups (`chat.groups`): the answer is `chat_list::Event::GroupsLoaded`.
    LoadChatGroups,
    /// Create a group; with `then_move` the chat goes into it once it exists. `token` names the
    /// optimistic change the answer settles or rolls back (`chat_list::Event::GroupFailed`).
    CreateChatGroup {
        token: u64,
        name: String,
        then_move: Option<ChatId>,
    },
    RenameChatGroup {
        token: u64,
        group_id: ChatGroupId,
        name: String,
    },
    DeleteChatGroup {
        token: u64,
        group_id: ChatGroupId,
    },
    /// Put the groups in the order of `ids`.
    ReorderChatGroups {
        token: u64,
        ids: Vec<ChatGroupId>,
    },
    /// Pin or unpin a group (`chat.groupPin`): answered as `GroupPinned`, or `GroupFailed`.
    PinChatGroup {
        token: u64,
        group_id: ChatGroupId,
        pinned: bool,
    },
    /// Move a chat into a group, or out of its group with `None`.
    SetChatGroup {
        token: u64,
        chat_id: ChatId,
        group_id: Option<ChatGroupId>,
    },
    DeleteChat {
        chat_id: ChatId,
    },
    RestoreChat {
        chat_id: ChatId,
    },
    ArchiveChat {
        chat_id: ChatId,
    },
    UnarchiveChat {
        chat_id: ChatId,
    },
    /// Settle a chat: answered as `chat_list::Event::ChatSettled`.
    SettleChat {
        chat_id: ChatId,
    },
    /// Reactivate a settled chat: answered as `chat_list::Event::ChatUnsettled`.
    UnsettleChat {
        chat_id: ChatId,
    },
    /// Snooze a chat until a time, or with none until something wakes it (`chat.snooze`): answered
    /// as `chat_list::Event::ChatSnoozed`.
    SnoozeChat {
        chat_id: ChatId,
        until: Option<ot_client::domain::UnixMillis>,
    },
    /// Wake a snoozed chat (`chat.wake`): answered as `chat_list::Event::ChatWoken`.
    WakeChat {
        chat_id: ChatId,
    },
    /// Resume a usage-limited chat a minute after its limit resets (`chat.resumeAtReset`):
    /// answered as `chat_list::Event::Updated`, or a toast.
    ResumeChatAtReset {
        chat_id: ChatId,
    },
    /// Drop a chat's pending resume (`chat.cancelResume`): answered as
    /// `chat_list::Event::Updated`, or a toast.
    CancelChatResume {
        chat_id: ChatId,
    },
    /// Turn auto-settle on or off for a chat (`chat.setAutoSettle`): answered as
    /// `chat_list::Event::Updated`.
    SetAutoSettle {
        chat_id: ChatId,
        auto_settle: bool,
    },
    /// Give a thread the browser toolset or take it away (`chat.setBrowser`): answered as
    /// `composer::Event::BrowserSaved` or `BrowserSaveFailed`.
    SetChatBrowser {
        chat_id: ChatId,
        browser: bool,
    },
    /// Let a thread's agent use devices or stop it (`chat.setDevices`): answered as
    /// `composer::Event::DevicesSaved` or `DevicesSaveFailed`.
    SetChatDevices {
        chat_id: ChatId,
        devices: bool,
    },
    /// Pick the browser profile a thread uses, `None` for the default (`chat.setBrowserProfile`):
    /// answered as `composer::Event::BrowserProfileSaved` or `BrowserProfileSaveFailed`.
    SetChatBrowserProfile {
        chat_id: ChatId,
        profile: Option<ot_client::domain::BrowserProfileId>,
    },
    /// Fetch the chats a search found that the list has not loaded (`chat.get`), to tell which
    /// are settled: answered as `chat_list::Event::HitsResolved`. A failure is dropped.
    ResolveChatHits {
        ids: Vec<ChatId>,
    },
    MarkChatRead {
        chat_id: ChatId,
    },
    /// Do one thing to many chats (`chat.bulk`): answered as `chat_list::Event::BulkDone`, or
    /// `BulkFailed` when the call itself fails.
    BulkChats {
        ids: Vec<ChatId>,
        action: ChatBulkAction,
        group_id: Option<ChatGroupId>,
        /// The wake time of a bulk snooze.
        until: Option<ot_client::domain::UnixMillis>,
        /// Take every thread showing in this group in place of `ids`.
        from_group_id: Option<ChatGroupId>,
    },
    /// Undo a batch: each chat's steps in order, one chat after another. Answered once, as
    /// `chat_list::Event::BulkUndone` with `token`.
    RestoreChats {
        token: u64,
        chats: Vec<crate::chat_list::ChatRestore>,
    },
    MarkChatUnread {
        chat_id: ChatId,
    },
    /// Fork a chat: the new chat comes back as `chat_list::Event::Forked`.
    ForkChat {
        chat_id: ChatId,
    },
    /// Clear, compact or restart a chat's agent session; the answer comes back as
    /// `conversation::Event::SessionCommandDone`.
    RunSessionCommand {
        chat_id: ChatId,
        command: SessionCommand,
    },
    /// Change the offline queue: the file, and the other windows (`crate::offline_queue`).
    ChangeOfflineQueue(crate::offline_queue::QueueChange),
    /// Send the offline queue. Each answer comes back as `chat_list::Event::RestSent`, the end as
    /// `chat_list::Event::QueueSent` with `token`.
    SendOfflineQueue {
        token: u64,
    },
    /// After `delay`, report that the undo window `token` is over.
    ExpireUndo {
        token: u64,
        delay: Duration,
    },
    /// A window of a chat's turns: the newest (`before` none, which also reads the chat's row) or
    /// the turns before `before`. `generation` is echoed back.
    LoadConversation {
        chat_id: ChatId,
        before: Option<i64>,
        generation: u64,
    },
    /// A window of at most `limit` turns before `before`, for find loading back to a match (plan
    /// 01a29e9f). It answers as `conversation::Event::Loaded` does for an earlier page.
    LoadConversationPage {
        chat_id: ChatId,
        before: i64,
        limit: u32,
        generation: u64,
    },
    /// After `delay`, report that the pause after the last keystroke in the thread's find bar is
    /// over (`conversation::FindEvent::PauseDue`).
    FindPause {
        generation: u64,
        delay: Duration,
    },
    /// Find `query` in a chat's turns (`chat.find`). `generation` is echoed back, so the answer
    /// for an older query is dropped.
    FindInThread {
        chat_id: ChatId,
        query: String,
        generation: u64,
    },
    /// After `delay`, follow one chat from `since` (`chat.subscribe`), replacing any earlier
    /// follow.
    SubscribeChat {
        chat_id: ChatId,
        since: Option<i64>,
        generation: u64,
        delay: Duration,
    },
    /// Stop following a chat.
    UnsubscribeChat,
    /// Read the chat's session for the drawer (`chat.session`, OT plan 180bae08), after its stream
    /// is accepted. `generation` is the stream's, echoed back.
    LoadChatSession {
        chat_id: ChatId,
        generation: u64,
    },
    /// Read the chats a chat's agent delegated (`chat.children`, plan 01a2344c). `generation` is
    /// the stream's, echoed back.
    LoadChildren {
        chat_id: ChatId,
        generation: u64,
    },
    /// After `delay`, report that the drawer's refresh timer ran out, so running times move.
    TickChat {
        generation: u64,
        delay: Duration,
    },
    /// After `delay`, report that what waits for the thread's live region is due.
    AnnounceChat {
        generation: u64,
        delay: Duration,
    },
    CancelChat {
        chat_id: ChatId,
    },
    /// Read the newest turn of a thread that needs the user, for the Needs-you panel (`chat.turns`
    /// with a window of one). `token` is echoed back, so an older read is dropped.
    LoadNeedsYou {
        chat_id: ChatId,
        token: u64,
    },
    /// Answer a pending permission prompt (`chat.permission.respond`). `message` is the deny
    /// message, already trimmed, and only ever set with a deny.
    RespondPermission {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        choice: PermissionChoice,
        message: Option<String>,
        /// The "always allow" scope the user picked on the card; none for the default rule, and
        /// for allow and deny.
        rule: Option<RuleSpec>,
    },
    /// Read what "Allow on every run of <automation>" offers on a pending permission request
    /// (`chat.permission.automationOffer`, plan 01a2804e). The answer goes to the thread and to the
    /// Needs-you panel, which each keep it only when they asked.
    LoadAutomationOffer {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    },
    /// Read what "Always allow in this repository" offers on a pending permission request
    /// (`chat.permission.repositoryOffer`, plan 01a29438). Answered as [`Self::LoadAutomationOffer`].
    LoadRepositoryOffer {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    },
    /// Read a repository's "always allow" rules (`repository.rules.list`) for Settings.
    LoadRepositoryRules {
        repository_id: RepositoryId,
    },
    /// Revoke one of them (`repository.rules.revoke`).
    RevokeRepositoryRule {
        repository_id: RepositoryId,
        rule_id: RepositoryRuleId,
    },
    /// Read whether pull request activity wakes a thread (`chat.wakeOnPr`).
    LoadWakeOnPr {
        chat_id: ChatId,
    },
    /// Switch that on or off (`chat.setWakeOnPr`).
    SetWakeOnPr {
        chat_id: ChatId,
        on: bool,
    },
    /// Revoke one of a thread's "always allow" rules (`chat.rules.revoke`). The thread's session
    /// arrives again without it.
    RevokeChatRule {
        chat_id: ChatId,
        rule_id: ChatRuleId,
    },
    /// Give or refuse a secret the agent asked for (`chat.secrets.answer`). Sent once and never
    /// queued; the answer prints no value.
    AnswerSecret {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        answer: ot_client::SecretAnswer,
    },
    /// Put the composer's pasted keys `locals` in private files of the thread (`chat.secrets.add`);
    /// reports `composer::Event::KeysSecured`.
    SecureKeys {
        chat_id: ChatId,
        locals: Vec<u64>,
        secrets: Vec<ot_client::NewChatSecret>,
    },
    /// Delete a secret's private file (`chat.secrets.remove`). The thread's session arrives again
    /// without it.
    RemoveSecret {
        secret_id: ot_client::domain::ChatSecretId,
    },
    /// Answer a clarifying question (`chat.question.answer`); `answers` `None` declines it.
    AnswerQuestion {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        answers: Option<QuestionAnswers>,
        /// The uploaded files that go with the answers; empty for none.
        attachments: QuestionAttachments,
    },
    /// `chat.app.resolveMany` for tool calls' MCP Apps (plan 01a2344c), `(turn, call)` each:
    /// one ask however many calls. `generation` is echoed back.
    ResolveApps {
        chat_id: ChatId,
        calls: Vec<(ChatTurnId, String)>,
        generation: u64,
    },
    /// `chat.app.callTool` for an MCP App: the answer goes back to the app as the reply to its
    /// request `request_id`.
    CallAppTool {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        call_id: String,
        request_id: serde_json::Value,
        tool: String,
        arguments: serde_json::Map<String, serde_json::Value>,
    },
    /// Save a file an MCP App or a visual made, once the user allowed it, to the Downloads folder
    /// under a name not taken yet; the outcome goes back to the app as the reply to `request_id`
    /// (a visual's has none).
    SaveAppFile {
        call_id: String,
        request_id: Option<serde_json::Value>,
        name: String,
        bytes: Vec<u8>,
    },
    EditQueuedTurn {
        turn_id: ChatTurnId,
        prompt: String,
    },
    RemoveQueuedTurn {
        turn_id: ChatTurnId,
    },
    SteerQueuedTurn {
        turn_id: ChatTurnId,
    },
    SendQueuedTurnNow {
        turn_id: ChatTurnId,
    },
    /// Find the plan's chat for its chat dock (`chat.forPlan`).
    LoadPlanChat {
        plan_id: PlanId,
    },
    /// Read the drivers' capabilities and the registered checkouts, for the composer.
    LoadChatSetup,
    /// `chat.send`. `token` is echoed back to tell which send finished. With no `chat_id`, a
    /// `settings.plan_id` makes the new chat that plan's chat, in the one call.
    SendChat {
        token: u64,
        chat_id: Option<ChatId>,
        prompt: String,
        driver: Option<String>,
        settings: TurnSettings,
        /// Uploaded images the turn sends (plan b8f7f54e), in the order they were attached.
        attachments: Vec<AttachmentId>,
        /// Keys that go in files of a new thread before its first turn starts (`chat.startWithSecrets`).
        /// Empty for a thread there already is.
        secrets: Vec<ot_client::NewChatSecret>,
        /// A new thread started on this linked environment (plan 01a2a1cb, R12): the driver
        /// sends it over that environment's connection and routes the thread there.
        environment: Option<String>,
    },
    /// Upload a composer attachment: keep an image's bytes in the image cache under the chip's
    /// key first, for the preview, and under its id once stored. A file over 1 MiB goes in
    /// chunks, reporting `composer::Event::AttachmentProgress` after each. Reports
    /// `composer::Event::AttachmentUploaded`, unless [`Self::CancelAttachmentUpload`] stopped it.
    UploadAttachment {
        local: u64,
        file_name: String,
        mime: AttachmentMime,
        bytes: Vec<u8>,
    },
    /// Stop the upload of the chip `local`, which was removed.
    CancelAttachmentUpload {
        local: u64,
    },
    /// Fetch a sent image into the image cache (`attachment.get`), unless it is there; reports
    /// `conversation::Event::AttachmentLoaded`.
    LoadAttachment {
        id: AttachmentId,
    },
    /// Read a whole attachment into the image cache for the Mark up editor (never the scaled copy
    /// `attachment.get` gives).
    LoadMarkupImage {
        id: AttachmentId,
    },
    /// Read an attachment (`attachment.read`), work out its preview and keep it in the cache;
    /// reports `attachment_preview::Event::Loaded`.
    LoadPreview {
        generation: u64,
        id: AttachmentId,
    },
    /// Copy an attachment to a temporary file and open it, or show it in Finder (macOS); reports
    /// `attachment_preview::Event::ExternalFailed` when it cannot.
    OpenAttachment {
        id: AttachmentId,
        reveal: bool,
    },
    /// Fetch the HTML kept as visual `id` (`visual.get`, plan 01a2344c): a `show_visual` call's
    /// HTML with its local images inlined. Reports `conversation::Event::VisualLoaded`.
    LoadVisual {
        id: String,
    },
    /// Read the plans the "Attach to plan…" picker offers, the thread's project's (`project`, its
    /// name) first, then every plan. Reports `attach_visual::Event::PlansLoaded`.
    LoadAttachPlans {
        chat_id: ChatId,
        call_id: String,
        project: Option<String>,
    },
    /// Attach the visual of tool call `call_id` of chat `chat_id` to plan `plan_id` as a design the
    /// plan owns, unless it already has it. Reports `attach_visual::Event::Done`.
    AttachVisual {
        chat_id: ChatId,
        call_id: String,
        plan_id: PlanId,
        plan_title: String,
    },
    /// Read where chat `chat_id` was moved to or came from, and the linked machines
    /// (`chat.continuation`, `machines.list`). Reports `continue_on::Event::Known`.
    LoadContinuation {
        chat_id: ChatId,
    },
    /// Ask each linked machine whether it could take chat `chat_id` (`chat.continueTargets`).
    /// Reports `continue_on::Event::TargetsLoaded`.
    LoadContinueTargets {
        chat_id: ChatId,
    },
    /// Move the idle chat to the linked machine `machine` (`chat.continueOn`). Reports
    /// `continue_on::Event::Moved`.
    ContinueOn {
        chat_id: ChatId,
        machine: String,
    },
    /// Write the composer's remembered choices (the driver's own: a file next to the cache).
    SaveChatPrefs {
        prefs: ChatPrefs,
    },

    // ----- the ⌘K palette (plan e563d222) -----
    /// After `delay`, report the palette's `DebounceElapsed { token }`.
    CommanderDebounce {
        token: u64,
        delay: Duration,
    },
    /// `id.resolve`: plans and tasks whose id matches `query`. `generation` is echoed back so an
    /// answer to an older query is dropped.
    ResolveIds {
        query: String,
        limit: u32,
        generation: u64,
    },
    /// `search.query` for the palette. `generation` is echoed back.
    CommanderSearch {
        query: String,
        generation: u64,
    },
    /// Write the palette's recents (the driver's own: a file beside the chat prefs).
    SaveCommanderPrefs {
        prefs: CommanderPrefs,
    },

    // ----- the chat sidebar's filter -----
    /// After `delay`, report the filter's `FilterDebounceElapsed { token }`.
    ChatFilterDebounce {
        token: u64,
        delay: Duration,
    },
    /// `search.query` over chats only. `generation` and `query` are echoed back so an answer to an
    /// older query is dropped. `archived`: the archived view's search, which asks for archived
    /// chats too (`includeArchived`).
    SearchChats {
        query: String,
        generation: u64,
        archived: bool,
    },

    // ----- the composer's `@` file menu -----
    /// After `delay`, report the composer's `MentionDebounceElapsed { token }`.
    /// The stashed drafts (`composer.stash.list`): reports `composer::Event::StashesListed`.
    ListStashes,
    /// The user's recent prompts across threads (`composer.prompts.recent`): reports
    /// `composer::Event::RecentPromptsLoaded`.
    LoadRecentPrompts,
    /// Ask for the likely next message after a turn that just completed (`composer.suggest`).
    SuggestNextPrompt {
        turn_id: ChatTurnId,
    },
    /// Put a draft away (`composer.stash.add`): reports `composer::Event::StashAdded`.
    AddStash {
        content: ComposerStashContent,
    },
    /// Take a stash back (`composer.stash.take`), its images into the image cache: reports
    /// `composer::Event::StashTaken`.
    TakeStash {
        id: ot_client::domain::ComposerStashId,
        replacement: Option<ComposerStashContent>,
    },
    /// `composer.stash.delete`; a failure reports `composer::Event::StashDeleteFailed`.
    DeleteStash {
        id: ot_client::domain::ComposerStashId,
    },
    /// Send `composer::Event::DraftDebounceElapsed` after `delay`.
    DraftDebounce {
        token: u64,
        delay: Duration,
    },
    /// Send `composer::Event::PrepareDebounceElapsed` after `delay`.
    PrepareDebounce {
        token: u64,
        delay: Duration,
    },
    /// `chat.worktree.prepare` for the unsent message `draft`: make this worktree, or with none
    /// delete the one it has. The first reports `composer::Event::WorktreePrepared`. On the linked
    /// `environment`, as [`Self::SendChat`].
    PrepareWorktree {
        draft: String,
        worktree: Option<ot_client::NewWorktree>,
        environment: Option<String>,
    },
    /// Read a composer's saved draft (`composer.draft.get`), its images into the image cache:
    /// reports `composer::Event::DraftLoaded`. Performed in order with [`Effect::SaveDraft`].
    LoadDraft {
        target: ComposerDraftTarget,
    },
    /// Keep a composer's draft, or delete it when empty (`composer.draft.save`).
    SaveDraft {
        target: ComposerDraftTarget,
        text: String,
        items: Vec<ComposerDraftItem>,
        /// A new thread's worktree choice ([`ot_client::ComposerDraft::worktree`]).
        worktree: Option<Vec<RepositoryId>>,
    },
    /// The threads the `@` menu offers: `chat.list`'s active, snoozed and settled chats.
    LoadMentionThreads,
    /// Every linked machine's threads (`ot_client::machines`), for the `@` menu.
    LoadLinkedThreads,
    FileMentionDebounce {
        token: u64,
        delay: Duration,
    },
    PullRequestDebounce {
        token: u64,
        delay: Duration,
    },
    /// `pullRequests.list`: a repository's pull requests for the `#` menu, or for a pasted URL.
    LoadPullRequests {
        repository_id: RepositoryId,
        query: String,
    },
    /// `files.search` over the checkouts the chat works in. `seq` is echoed back so an answer to
    /// an older query is dropped.
    SearchFiles {
        checkout_ids: Vec<CheckoutId>,
        query: String,
        limit: u32,
        seq: u64,
    },

    // ----- the composer's `/` menu -----
    /// `skills.read` for a `:skill-name` pick; answered with the composer's `SkillTextLoaded`.
    LoadSkillText {
        request: u64,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
        slug: String,
    },
    /// `/fork`: `chat.fork`, the composer's `typed` draft giving way to `draft` in the fork.
    /// Answered with `Event::ForkedFromComposer`.
    ForkFromComposer {
        chat_id: ChatId,
        typed: String,
        draft: String,
    },
    /// `/side` or `/btw` (plan 01a29ab9): `chat.fork`, answered with `Event::SideChatForked`
    /// (which sends `message` to the fork and shows it beside) or `Event::SideChatRefused`.
    ForkSideChat {
        chat_id: ChatId,
        typed: String,
        message: Option<crate::side_chat::SideMessage>,
    },
    /// `chat.get` of a side chat's or subagent's parent the thread list does not hold, to tell
    /// whether Add to chat can reach it: answered with `Event::ParentChatLoaded`.
    LoadParentChat {
        chat_id: ChatId,
    },
    /// `skills.available` for the chat's checkouts and driver; answered with the composer's
    /// `SkillsLoaded`, which echoes both back.
    LoadSlashSkills {
        checkout_ids: Vec<CheckoutId>,
        driver: String,
    },
    /// `commands.available` for the same; answered with the composer's `AgentCommandsLoaded`.
    LoadAgentCommands {
        checkout_ids: Vec<CheckoutId>,
        driver: String,
    },

    /// `chat.goal.control`; answered with `conversation::Event::GoalControlled`.
    ControlGoal {
        chat_id: ChatId,
        action: GoalAction,
    },

    // ----- toasts (plan f0d67eeb) -----
    /// Show a toast. A screen returns it with its other effects and `App` takes it out, so the
    /// driver never sees it.
    Toast(crate::toasts::Toast),
    /// Show a toast for something the daemon did (a run settled, a pull request opened or merged,
    /// an automation run's news): every window's app sees the same event. Alone, `App` takes it as
    /// a toast; in a window group (`AppConfig::window_group`) the driver hands it to the group,
    /// which shows it once, in the front window (plan 01a2785b).
    NewsToast(crate::toasts::Toast),
    /// In a window group: go to what a toast's link opens, in the window and tab that show it,
    /// else in this window. Alone, `App` navigates itself.
    OpenLink(crate::toasts::ToastLink),
    /// In a window group: open a new window with this one tab (Open in New Window, plan
    /// 01a2785b). The launcher opens it; with none, nothing happens.
    OpenWindow(crate::window_tabs_file::SavedTab),
    /// In a window group: this tab left the window (Move Tab to New Window, a tab dragged out
    /// or onto another window's strip), with its back and forward: the group moves it to `to`.
    MoveTab {
        tab: crate::window_tabs_file::SavedTab,
        to: crate::window_group::TabDestination,
    },
    /// In a window group: close this window, whose last tab moved to another.
    CloseWindow,
    /// In a window group: bring this window forward, shown and focused, and the app with it.
    BringForward,
    /// In a window group: bring `window` forward on the tab that shows `target` (a commander
    /// result already open in another window).
    ShowInWindow {
        window: u64,
        target: crate::app::TabTarget,
    },
    /// After `after`, report `Event::ToastExpired { toast_id, generation }`: the queue's timer for
    /// one toast. A timer whose generation is stale is a no-op when it fires, so none is ever
    /// cancelled.
    ToastTimer {
        toast_id: u64,
        generation: u64,
        after: Duration,
    },
    /// Put `text` on the system clipboard (`Platform::copy_text`).
    CopyText {
        text: String,
    },
    /// Save `text` where the platform's save panel says, as `DownloadChatFile` does with a file of a
    /// checkout.
    SaveTextFile {
        name: String,
        text: String,
    },
    /// Put a PNG on the system clipboard (`Platform::copy_image`), which answers with
    /// `Intent::ImageCopied`.
    CopyImage {
        png: Vec<u8>,
    },
    /// Save a copy of `path` of a thread's checkout: ask the platform where (a save panel, with
    /// `name` as the file's name), then stream the bytes from otd to it. A panel that is
    /// cancelled does nothing; a failure or a save raises a toast.
    DownloadChatFile {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        name: String,
    },
    /// Reveal `path` in the file manager (Finder). The driver does it on macOS and ignores it
    /// elsewhere.
    RevealPath {
        path: String,
    },
    /// Open `path` in the user's editor (the default app for the file). The driver does it on
    /// macOS and ignores it elsewhere.
    OpenInEditor {
        path: String,
    },
    /// Open `url` in the default browser (`Platform::open_url`). Only a link
    /// `ot_markdown::is_safe_link` accepts is ever asked for.
    OpenUrl {
        url: String,
    },
    /// Open `url` in the browser that was the default before OpenThrottle
    /// (`Platform::open_in_previous_browser`, plan 01a27bad): a scheme the app does not handle.
    /// Only a link `ot_markdown::is_safe_link` accepts is ever asked for.
    OpenInPreviousBrowser {
        url: String,
    },
    /// Change this device's color scheme to the next one (`Platform::cycle_appearance`): the UI
    /// keeps it.
    CycleAppearance,
    /// Turn broadcast mode on this device on or off (`Platform::toggle_broadcast_mode`): the UI keeps
    /// it.
    ToggleBroadcastMode,
    // ----- automation runs (plan 9be2c046) -----
    /// Tell the user an automation run settled or asks a question: the shell posts a local notification (or the driver
    /// logs it) and, when it is tapped, sends `Intent::OpenChat` with `chat_id`. `id` names
    /// the notification, so posting it again replaces it.
    Notify {
        id: String,
        title: String,
        body: String,
        chat_id: Option<ChatId>,
    },
    /// Notifications were turned on: let the platform ask for permission now.
    PrepareNotifications,
    /// Send every call for the thread `chat_id` to the linked environment `environment_id` (plan
    /// 01a2a1cb, R12): a link named its machine and that machine is connected.
    RouteChat {
        chat_id: ChatId,
        environment_id: String,
    },
    /// Write this device's favorite environments (the driver's own, beside the link prefs).
    SaveEnvironmentPrefs {
        prefs: crate::environment_prefs::EnvironmentPrefs,
    },
    /// Write where web links open (the driver's own: a file beside the chat prefs).
    SaveLinkPrefs {
        prefs: crate::link_prefs::LinkPrefs,
    },
    /// Write the notification setting (the driver's own: a file beside the chat prefs).
    SaveNotifyPrefs {
        prefs: NotifyPrefs,
    },
    /// `automation.list`. `generation` is echoed back so an answer to an older load is dropped.
    LoadAutomations {
        generation: u64,
    },
    /// After `delay`, follow the automations list (`automation.subscribeList`), replacing any earlier
    /// follow.
    SubscribeAutomationList {
        generation: u64,
        delay: Duration,
    },
    /// One automation (`automation.get`).
    LoadAutomation {
        automation_id: AutomationId,
    },
    /// A page of an automation's runs: the newest, or the page `after` a cursor. `generation` is
    /// echoed back.
    LoadAutomationRuns {
        automation_id: AutomationId,
        after: Option<Cursor>,
        generation: u64,
    },
    /// A page of every automation's runs that `query` names; the other fields are echoed back.
    LoadRunsWhere {
        reader: crate::automation_runs::AutomationRunsReader,
        query: crate::automation_runs::AutomationRunsQuery,
        after: Option<Cursor>,
        limit: u32,
        generation: u64,
    },
    /// Every tag a run has, for the Runs view's menu.
    LoadAutomationRunTags,
    /// The issues or pull requests `automation_id`'s Run now offers, after `delay`.
    LoadAutomationItems {
        automation_id: AutomationId,
        query: crate::automation_item_picker::AutomationItemsQuery,
        delay: Duration,
    },
    /// After `delay`, read an automation again: its watch checks every minute, and says so only
    /// when asked.
    TickAutomation {
        automation_id: AutomationId,
        token: u64,
        delay: Duration,
    },
    /// One command run, whole (`commandRuns.get`, plan 735b50a9).
    LoadCommandRun {
        run_id: AutomationRunId,
    },
    /// What started it (`commandRuns.event`).
    LoadCommandRunEvent {
        run_id: AutomationRunId,
    },
    /// What its finished step `name` printed (`commandRuns.stepOutput`).
    LoadStepOutput {
        run_id: AutomationRunId,
        name: String,
    },
    /// The page of its log that ends at `before` (`commandRuns.log`).
    LoadRunLogBefore {
        run_id: AutomationRunId,
        before: u64,
    },
    /// After `delay`, follow its log from the offset `from` (`commandRuns.subscribeLog`),
    /// replacing any earlier follow. `token` is echoed with every message.
    FollowRunLog {
        run_id: AutomationRunId,
        from: Option<u64>,
        token: u64,
        delay: Duration,
    },
    UnfollowRunLog,
    /// Cancel it, resume it or start it over.
    WriteCommandRun {
        run_id: AutomationRunId,
        write: crate::automation_detail::CommandRunWrite,
    },
    /// After `delay`, report that an open run's duration has moved.
    TickCommandRun {
        run_id: AutomationRunId,
        token: u64,
        delay: Duration,
    },
    /// Answer a run's question (`commandRuns.answer`).
    AnswerCommandQuestion {
        run_id: AutomationRunId,
        name: String,
        choice: String,
        note: Option<String>,
    },
    /// The drivers' capabilities and every registered checkout, for the automation screens.
    LoadAutomationSetup,
    WriteAutomation {
        automation_id: AutomationId,
        write: AutomationWrite,
    },
    /// `automation.preview`. `generation` is echoed back so a stale answer is ignored.
    PreviewAutomation {
        spec: AutomationSpec,
        timezone: String,
        generation: u64,
    },
    /// `automation.allowedCommandForms` for the automation editor (plan 01a2804e): what each typed
    /// allowed command grants on `driver`. `generation` is echoed back so a stale answer is ignored.
    AllowedCommandForms {
        driver: String,
        commands: Vec<String>,
        generation: u64,
    },
    /// `automation.preview` for a saved automation's detail: its next runs. The answer echoes
    /// `spec` and `timezone`, so one for a timing the automation no longer has is ignored.
    PreviewAutomationRuns {
        automation_id: AutomationId,
        spec: AutomationSpec,
        timezone: String,
    },
    /// A webhook automation's endpoint and the relay's state for the editor (`automation.webhook`
    /// and `webhookRelay.get`); the endpoint only for a saved automation.
    LoadWebhookEditor {
        automation_id: Option<AutomationId>,
    },
    /// What an automation that `trigger` starts would watch in a repository, for the editor
    /// (`automation.itemSource`); `generation` is echoed so a stale answer is dropped.
    LoadItemSource {
        repository_id: RepositoryId,
        trigger: ot_client::domain::AutomationRunTrigger,
        generation: u64,
    },
    /// Rotate a webhook automation's URL token or HMAC secret (`automation.rotateWebhook*`).
    RotateWebhook {
        automation_id: AutomationId,
        rotation: crate::automation_editor::WebhookRotation,
    },
    /// Render a sample request through the automation's filters and template
    /// (`automation.testDelivery`); `generation` is echoed so a stale answer is dropped.
    TestWebhookDelivery {
        automation_id: AutomationId,
        headers: Vec<(String, String)>,
        payload: String,
        generation: u64,
    },
    /// Read a webhook automation's deliveries (`automation.deliveries`).
    LoadDeliveries {
        automation_id: AutomationId,
    },
    /// Follow a webhook automation's deliveries (`automation.subscribeDeliveries`), replacing any
    /// earlier follow; each change is a [`crate::automation_detail::Event::DeliveriesChanged`].
    SubscribeDeliveries {
        automation_id: AutomationId,
    },
    /// What an automation's scripts keep between runs, without the values (`automation.state.list`).
    /// `token` is echoed, so that a late answer is dropped.
    LoadSavedState {
        automation_id: AutomationId,
        token: u64,
    },
    /// One key's value (`automation.state.get`).
    LoadSavedValue {
        automation_id: AutomationId,
        key: String,
        token: u64,
    },
    /// Delete one key or all of them (`automation.state.delete`, `automation.state.clear`).
    WriteSavedState {
        automation_id: AutomationId,
        write: crate::automation_detail::SavedStateWrite,
    },
    /// Create or update an automation (and, for an update, switch it on or off).
    SaveAutomation {
        save: AutomationSave,
    },
    // ----- project actions and their terminals (plan 69db36ec) -----
    /// `actions.list` for a repository. Reports `actions::Event::Loaded`.
    LoadProjectActions {
        repository_id: RepositoryId,
    },
    /// `actions.suggest`: candidate actions from the repository's `package.json`, read again on
    /// every ask. Reports `actions::Event::SuggestionsLoaded` or `SuggestionsFailed`.
    LoadActionSuggestions {
        repository_id: RepositoryId,
    },
    /// Every registered checkout (`checkout.list`), which an action runs in.
    LoadActionCheckouts,
    /// Create, update, delete or reorder a repository's actions, then read its list again.
    WriteProjectAction {
        repository_id: RepositoryId,
        write: ActionWrite,
    },
    /// `actions.run`: the running terminal for the action in this checkout, or a new one. `chat_id`
    /// is the thread it is run from. A shared action the daemon finds unapproved reports
    /// `actions::Event::RunRefused`.
    RunProjectAction {
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
        chat_id: Option<ChatId>,
    },
    /// `projectConfig.get`: what a repository's `.openthrottle/project.json` says now. Reports
    /// `actions::Event::ConfigLoaded`.
    LoadProjectConfig {
        repository_id: RepositoryId,
    },
    /// Approve, revoke, hide or show a shared action, or set its shortcut. Reports
    /// `actions::Event::SharedWritten`.
    WriteSharedAction {
        repository_id: RepositoryId,
        write: SharedActionWrite,
    },
    /// The thread's Browser pane (plan 01a27bad): follow its tabs, stream one, change them or
    /// open the sign-in window. Answers come back as `Event::BrowserPane`.
    BrowserPane(crate::browser_pane::BrowserPaneCommand),
    /// The thread's Devices pane (plan 01a2a1bd): follow its tabs, list, start and stream devices,
    /// and send them input. Answers come back as `Event::DevicesPane`.
    DevicesPane(crate::devices_pane::DevicesPaneCommand),
    /// Watch an agent's browser tabs (plan 01a27bad): follow a thread's or run's list, stream
    /// one. Answers come back as `Event::AgentTabs` for the same slot.
    AgentTabs {
        slot: crate::agent_preview::AgentTabsSlot,
        command: crate::agent_preview::AgentTabsCommand,
    },
    /// `terminals.open`: the login shell in this checkout's folder, or the home folder, opened
    /// from this thread.
    OpenTerminal {
        checkout_id: Option<CheckoutId>,
        chat_id: Option<ChatId>,
    },
    /// A command in a terminal opened a page (`crate::app::CommandPage`): in a window group the
    /// driver hands it to the group, which gives it to one window as `WindowEvent::CommandPage`.
    RouteCommandPage(crate::app::CommandPage),
    /// Read the tabs of the page's thread, answered as `Event::CommandPageFound`.
    FindCommandPage {
        page: crate::app::CommandPage,
        /// The user asked to see it (the toast's Open).
        asked: bool,
    },
    /// `terminals.list`.
    LoadTerminals,
    /// After `delay`, follow the terminal list (`terminals.subscribe`), replacing any earlier
    /// follow.
    SubscribeTerminals {
        generation: u64,
        delay: Duration,
    },
    /// Follow one terminal's output (`terminals.subscribeOutput`), replacing any earlier follow.
    /// `generation` is echoed back with every item.
    SubscribeTerminalOutput {
        terminal_id: TerminalId,
        generation: u64,
        /// How much of the output the client's buffer has seen (plan 01a2445b): the daemon sends
        /// what followed instead of the rendered screen while it still can. `None`: nothing held.
        from: Option<u64>,
    },
    UnsubscribeTerminalOutput,
    /// Keystrokes or a paste for a running terminal.
    TerminalInput {
        terminal_id: TerminalId,
        data: Vec<u8>,
    },
    ResizeTerminal {
        terminal_id: TerminalId,
        rows: u16,
        cols: u16,
    },
    /// `terminals.clear`: drop the terminal's scrollback and the lines above its cursor.
    ClearTerminal {
        terminal_id: TerminalId,
    },
    StopTerminal {
        terminal_id: TerminalId,
    },
    RestartTerminal {
        terminal_id: TerminalId,
    },
    DismissTerminal {
        terminal_id: TerminalId,
    },
    /// `terminals.foreground`: whether closing running shell `terminal_id` would end a job, so the
    /// app asks first (plan 01a2445b). Answers `terminal::Event::Foreground`.
    CheckTerminalForeground {
        terminal_id: TerminalId,
    },
    /// After `delay`, report the find bar's `SearchDebounced { token }`.
    TerminalSearchDebounce {
        token: u64,
        delay: Duration,
    },
    /// `terminals.search` with `query`, a regex. `generation` is echoed back so an answer to an
    /// older search is dropped.
    SearchTerminal {
        terminal_id: TerminalId,
        query: String,
        case_sensitive: bool,
        generation: u64,
    },
    /// Read `terminal.shell` and `terminal.shellArgs` (global) for Settings › Terminal.
    LoadTerminalSettings,
    /// Override (`Some`) or clear (`None`) one of them, globally.
    WriteTerminalSetting {
        key: SettingKey,
        value: Option<serde_json::Value>,
    },
    // ----- project context (plan 3ec070a7) -----
    /// `project.context.list`; `generation` is echoed back, so an older answer is dropped.
    LoadProjectContext {
        project_id: ProjectId,
        generation: u64,
    },
    /// `plan.context.effective`, then the project's items it chooses from; `generation` as above.
    /// A plan without a project reads only its own items.
    LoadPlanContext {
        plan_id: PlanId,
        project_id: Option<ProjectId>,
        generation: u64,
    },
    /// Move a plan's own item to its project (`plan.context.promote`).
    PromotePlanContext {
        plan_id: PlanId,
        item_id: ContextItemId,
        seq: u64,
    },
    /// Fetch what an item shows: a visual's HTML (`visual.get`) or a design's image
    /// (`project.context.image`, into the image cache under `context_media::image_key`).
    LoadContextMedia {
        target: crate::context_media::MediaTarget,
        item_id: ContextItemId,
        updated_at: ot_client::domain::UnixMillis,
        visual_id: Option<String>,
    },
    /// Set or (`None`) clear a plan's override of an item.
    SetPlanContext {
        plan_id: PlanId,
        item_id: ContextItemId,
        mode: Option<ContextOverrideMode>,
        seq: u64,
    },
    /// `project.context.get`, for the sheet `seq` that edits the item.
    LoadContextItem {
        project_id: ProjectId,
        item_id: ContextItemId,
        seq: u64,
    },
    /// `files.search` for the path being typed in the sheet.
    SearchContextFiles {
        project_id: ProjectId,
        checkout_id: CheckoutId,
        query: String,
        generation: u64,
    },
    /// The threads whose title contains `title`, for the sheet's picker.
    SearchContextChats {
        project_id: ProjectId,
        title: String,
        generation: u64,
    },
    /// `project.context.create` or `.update`, then `.setImage` or `.clearImage`.
    SaveContextItem {
        project_id: ProjectId,
        seq: u64,
        save: Box<ContextSave>,
        image: ContextImageChange,
    },
    /// A write made from a row.
    WriteProjectContext {
        project_id: ProjectId,
        write: ContextWrite,
    },
    /// Add a thread to the project `item` names ("Add to project context…").
    AttachContextThread {
        item: Box<NewContextItem>,
    },
    // ----- project folders, per-repository changes, rewind (OT plan a2a61f62) -----
    /// A project's folders (`project.listFolders`) and the checkouts, which say what is missing.
    /// Reports `project_folders::Event::Loaded`.
    LoadProjectFolders {
        project_id: ProjectId,
    },
    /// `project.addFolder` (the repository counts before and after come from `project.list`).
    AddProjectFolder {
        project_id: ProjectId,
        path: String,
    },
    /// `project.importWorkspace` for a `.code-workspace` file.
    ImportProjectWorkspace {
        project_id: ProjectId,
        path: String,
    },
    /// `project.removeFolder`.
    RemoveProjectFolder {
        project_id: ProjectId,
        folder_id: ProjectFolderId,
        path: String,
    },
    /// `project.rescanFolders`.
    RescanProjectFolders {
        project_id: ProjectId,
    },
    /// `chat.changes`: `generation` is echoed back so an older answer is dropped.
    LoadChatChanges {
        chat_id: ChatId,
        base: ChangesBase,
        /// Leave whitespace-only changes out (`git diff -w`).
        ignore_whitespace: bool,
        generation: u64,
    },
    /// `chat.files.list`: one folder of a checkout (the Files view's tree). `generation` is
    /// echoed back so a list of an earlier tree is dropped.
    LoadChatFileList {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        dir: String,
        show_ignored: bool,
        generation: u64,
    },
    /// `chat.files.read`: the file the Files view opens.
    ReadChatFile {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        generation: u64,
    },
    /// `chat.files.write`: save the Files view's edit over the file read at `fingerprint`.
    WriteChatFile {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        text: String,
        fingerprint: String,
        overwrite: bool,
        generation: u64,
    },
    /// Open a file of a checkout in the attachment previewer (an image of the Files view).
    PreviewChatFile {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    },
    /// Read the file (`chat.files.bytes`) for the previewer's cache under `key`.
    LoadFilePreview {
        generation: u64,
        key: String,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    },
    /// `chat.commits` for one checkout: `generation` is echoed back so an older answer is dropped.
    LoadChatCommits {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        generation: u64,
    },
    /// `chat.commitChanges`: what the commit `sha` changed.
    LoadChatCommit {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        sha: String,
        ignore_whitespace: bool,
        generation: u64,
    },
    /// `chat.changes.mark`: the file looked at, at the version `fingerprint` names.
    MarkChatFile {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        fingerprint: String,
    },
    /// `chat.changes.unmark`.
    UnmarkChatFile {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    },
    /// `chat.commit` for one checkout; no message lets otd write it.
    CommitChat {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        message: Option<String>,
    },
    /// `chat.push` for one checkout.
    PushChat {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        confirm_hooks: bool,
    },
    /// `chat.openPullRequest` for one checkout; no `draft` uses the repository's default.
    OpenChatPullRequest {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        draft: Option<bool>,
        confirm_hooks: bool,
    },
    /// `chat.shipAll`.
    ShipChat {
        chat_id: ChatId,
        messages: ShipMessages,
        draft: Option<bool>,
        confirm_hooks: bool,
    },
    /// `chat.addRepositories`.
    AddChatRepositories {
        chat_id: ChatId,
        repository_ids: Vec<RepositoryId>,
        base: Option<String>,
    },
    /// `chat.removePendingRepository`.
    RemovePendingChatRepository {
        chat_id: ChatId,
        repository_id: RepositoryId,
    },
    /// `chat.rewindPreview`.
    PreviewRewind {
        chat_id: ChatId,
        turn_id: ChatTurnId,
    },
    /// `chat.editFrom`: the answer goes to the conversation and the composer.
    EditFrom {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        stash: Option<ComposerStashContent>,
        restore: Option<RewindConfirm>,
    },
    /// `chat.undoEdit`.
    UndoEdit {
        chat_id: ChatId,
    },
    /// `composer.sent.save`.
    SaveSentDraft {
        turn_id: ChatTurnId,
        content: ComposerStashContent,
    },
    /// `chat.rewind`.
    RewindChat {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        confirm: RewindConfirm,
    },
    /// `browser.sites` and `browser.status` for a repository's Browser sites block.
    LoadRepositoryBrowser {
        repository_id: RepositoryId,
    },
    /// `browser.approveSites`: `hash` is the list the user saw.
    ApproveBrowserSites {
        repository_id: RepositoryId,
        hash: String,
    },
    /// `browser.revokeSites`.
    RevokeBrowserSites {
        repository_id: RepositoryId,
    },
    /// `loopCommands.get` for a repository.
    LoadLoopCommands {
        repository_id: RepositoryId,
    },
    /// `loopCommands.set`: replace the repository's setting.
    SetLoopCommands {
        repository_id: RepositoryId,
        setting: LoopCommandsSetting,
    },
    /// `loopCommands.approve`: `hash` is the text the user saw.
    ApproveLoopCommands {
        repository_id: RepositoryId,
        list: LoopListKind,
        hash: String,
    },
    /// `loopCommands.withdraw`.
    WithdrawLoopCommands {
        repository_id: RepositoryId,
        list: LoopListKind,
    },
    /// `loopCommands.approveVerify`: `hash` is the block the user saw.
    ApproveLoopVerify {
        repository_id: RepositoryId,
        hash: String,
    },
    /// `loopCommands.withdrawVerify`.
    WithdrawLoopVerify {
        repository_id: RepositoryId,
    },
    /// `worktree.commands` for a repository.
    LoadWorktreeCommands {
        repository_id: RepositoryId,
    },
    /// `worktree.approveCommand`: `hash` is the text the user saw.
    ApproveWorktreeCommand {
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
        hash: String,
    },
    /// `worktree.revokeCommand`.
    RevokeWorktreeCommand {
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
    },
    // ----- dictation -----
    /// Tell the dictation engine to start listening for `session`. The driver's own: the engine
    /// reports back with `dictation::Event`s.
    StartDictation {
        session: u64,
    },
    /// Tell the engine to stop and deliver the final transcript.
    StopDictation {
        session: u64,
    },
    /// Tell the engine to discard `session`.
    CancelDictation {
        session: u64,
    },
    /// Ask the dictation engine where its speech model stands. The driver's own: the engine
    /// reports back with `dictation_model::ModelEvent`s.
    CheckDictationModel {
        request: u64,
    },
    /// Tell the dictation engine to download and install its speech model.
    InstallDictationModel {
        request: u64,
    },
    /// A dictation session is settled: log it and append it to the local usage file. The driver's
    /// own; the record holds no transcript text.
    RecordDictation {
        record: DictationRecord,
    },
    // ----- SnapShots: the driver's own, the engine reports back with `snap_shot::Event`s -----
    /// Watch `shortcut` from now on, or stop listening with `None`. In a window group the group's
    /// newest settings decide.
    WatchSnapShots {
        shortcut: Option<crate::snap_shot::SnapShotShortcut>,
    },
    /// Watch nothing while the user records a shortcut, or go on: with `shortcut`, or in a window
    /// group with the one that was watched.
    PauseSnapShots {
        on: bool,
        shortcut: Option<crate::snap_shot::SnapShotShortcut>,
    },
    /// Capture the window in front, or the one behind this app's.
    CaptureSnapShot {
        request: crate::snap_shot::CaptureRequest,
    },
    /// Capture the window behind this app's for the settings page, whose window alone hears of it.
    TestSnapShot {
        request: crate::snap_shot::CaptureRequest,
    },
    /// Open the system's settings where a permission is switched on.
    OpenSnapShotSettings {
        permission: crate::snap_shot::SnapShotPermission,
    },
    /// Say where a permission stands, asking the user nothing.
    CheckSnapShotPermission {
        permission: crate::snap_shot::SnapShotPermission,
    },
    /// Have the system ask the user for a permission.
    AskSnapShotPermission {
        permission: crate::snap_shot::SnapShotPermission,
    },
    /// Clear this app's Screen Recording entry and have the system ask again.
    ResetSnapShotScreenRecording,
}

impl Effect {
    /// The thread this effect is about, when it names one: the driver sends it to the environment
    /// that thread lives on (plan 01a2a1cb, R12). Generated from the variants that carry a
    /// `chat_id`; a new variant that does is added here, or it goes to this device's own daemon.
    #[must_use]
    pub(crate) fn chat_id(&self) -> Option<ChatId> {
        match self {
            Self::LoadChatIssueLinks { chat_id, .. } => Some(*chat_id),
            Self::AskLimits { ask } => match &ask.asker {
                crate::subscription_limits::Asker::Thread { chat_id } => *chat_id,
                crate::subscription_limits::Asker::Page { .. } => None,
            },
            Self::LoadRemovedCaptures { chat_id, .. } => Some(*chat_id),
            Self::LinkChatIssue { chat_id, .. } => Some(*chat_id),
            Self::UnlinkChatIssue { chat_id, .. } => Some(*chat_id),
            Self::LinkIssueToChat { chat_id, .. } => Some(*chat_id),
            Self::LoadPushHooks { chat_id, .. } => Some(*chat_id),
            Self::RenameChat { chat_id, .. } => Some(*chat_id),
            Self::RegenerateTitle { chat_id, .. } => Some(*chat_id),
            Self::PinChat { chat_id, .. } => Some(*chat_id),
            Self::RepinChat { chat_id, .. } => Some(*chat_id),
            Self::SetChatGroup { chat_id, .. } => Some(*chat_id),
            Self::DeleteChat { chat_id, .. } => Some(*chat_id),
            Self::RestoreChat { chat_id, .. } => Some(*chat_id),
            Self::ArchiveChat { chat_id, .. } => Some(*chat_id),
            Self::UnarchiveChat { chat_id, .. } => Some(*chat_id),
            Self::SettleChat { chat_id, .. } => Some(*chat_id),
            Self::UnsettleChat { chat_id, .. } => Some(*chat_id),
            Self::SnoozeChat { chat_id, .. } => Some(*chat_id),
            Self::WakeChat { chat_id, .. } => Some(*chat_id),
            Self::ResumeChatAtReset { chat_id, .. } => Some(*chat_id),
            Self::CancelChatResume { chat_id, .. } => Some(*chat_id),
            Self::SetAutoSettle { chat_id, .. } => Some(*chat_id),
            Self::SetChatBrowser { chat_id, .. } => Some(*chat_id),
            Self::SetChatDevices { chat_id, .. } => Some(*chat_id),
            Self::SetChatBrowserProfile { chat_id, .. } => Some(*chat_id),
            Self::MarkChatRead { chat_id, .. } => Some(*chat_id),
            Self::MarkChatUnread { chat_id, .. } => Some(*chat_id),
            Self::ForkChat { chat_id, .. } => Some(*chat_id),
            Self::RunSessionCommand { chat_id, .. } => Some(*chat_id),
            Self::LoadConversation { chat_id, .. } => Some(*chat_id),
            Self::LoadConversationPage { chat_id, .. } => Some(*chat_id),
            Self::FindInThread { chat_id, .. } => Some(*chat_id),
            Self::SubscribeChat { chat_id, .. } => Some(*chat_id),
            Self::LoadChatSession { chat_id, .. } => Some(*chat_id),
            Self::LoadChildren { chat_id, .. } => Some(*chat_id),
            Self::CancelChat { chat_id, .. } => Some(*chat_id),
            Self::LoadNeedsYou { chat_id, .. } => Some(*chat_id),
            Self::RespondPermission { chat_id, .. } => Some(*chat_id),
            Self::LoadAutomationOffer { chat_id, .. } => Some(*chat_id),
            Self::LoadRepositoryOffer { chat_id, .. } => Some(*chat_id),
            Self::RevokeChatRule { chat_id, .. } => Some(*chat_id),
            Self::LoadWakeOnPr { chat_id } => Some(*chat_id),
            Self::SetWakeOnPr { chat_id, .. } => Some(*chat_id),
            Self::AnswerQuestion { chat_id, .. } => Some(*chat_id),
            Self::AnswerSecret { chat_id, .. } => Some(*chat_id),
            Self::SecureKeys { chat_id, .. } => Some(*chat_id),
            Self::ResolveApps { chat_id, .. } => Some(*chat_id),
            Self::CallAppTool { chat_id, .. } => Some(*chat_id),
            Self::LoadAttachPlans { chat_id, .. } => Some(*chat_id),
            Self::AttachVisual { chat_id, .. } => Some(*chat_id),
            Self::LoadContinuation { chat_id } => Some(*chat_id),
            Self::LoadContinueTargets { chat_id } => Some(*chat_id),
            Self::ContinueOn { chat_id, .. } => Some(*chat_id),
            Self::ForkFromComposer { chat_id, .. } => Some(*chat_id),
            Self::ForkSideChat { chat_id, .. } => Some(*chat_id),
            Self::LoadParentChat { chat_id, .. } => Some(*chat_id),
            Self::ControlGoal { chat_id, .. } => Some(*chat_id),
            Self::DownloadChatFile { chat_id, .. } => Some(*chat_id),
            Self::LoadChatChanges { chat_id, .. } => Some(*chat_id),
            Self::LoadChatFileList { chat_id, .. } => Some(*chat_id),
            Self::ReadChatFile { chat_id, .. } => Some(*chat_id),
            Self::WriteChatFile { chat_id, .. } => Some(*chat_id),
            Self::PreviewChatFile { chat_id, .. } => Some(*chat_id),
            Self::LoadFilePreview { chat_id, .. } => Some(*chat_id),
            Self::LoadChatCommits { chat_id, .. } => Some(*chat_id),
            Self::LoadChatCommit { chat_id, .. } => Some(*chat_id),
            Self::MarkChatFile { chat_id, .. } => Some(*chat_id),
            Self::UnmarkChatFile { chat_id, .. } => Some(*chat_id),
            Self::CommitChat { chat_id, .. } => Some(*chat_id),
            Self::PushChat { chat_id, .. } => Some(*chat_id),
            Self::OpenChatPullRequest { chat_id, .. } => Some(*chat_id),
            Self::ShipChat { chat_id, .. } => Some(*chat_id),
            Self::AddChatRepositories { chat_id, .. } => Some(*chat_id),
            Self::RemovePendingChatRepository { chat_id, .. } => Some(*chat_id),
            Self::PreviewRewind { chat_id, .. } => Some(*chat_id),
            Self::EditFrom { chat_id, .. } => Some(*chat_id),
            Self::UndoEdit { chat_id, .. } => Some(*chat_id),
            Self::RewindChat { chat_id, .. } => Some(*chat_id),
            Self::AskAgentAboutIssue { chat_id, .. } => *chat_id,
            Self::SendChat { chat_id, .. } => *chat_id,
            Self::Notify { chat_id, .. } => *chat_id,
            _ => None,
        }
    }
}
