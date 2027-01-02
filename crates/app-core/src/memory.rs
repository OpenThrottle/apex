//! An in-memory daemon: realistic fake data for every screen, a simulated plan run that streams
//! output, and switches to make it unreachable. It implements [`AppClient`], so it is the demo
//! source for the UIs and the benchmark, and the fake the headless tests run the app against.

use ot_client::domain::{ChatGoal, GoalAction};
use ot_client::{
    ComposerDraft, ComposerDraftItem, ComposerDraftTarget, ComposerStash, ComposerStashContent,
};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ot_client::domain::secret_reference::is_reference;
use ot_client::domain::{
    AddedFolder, AgentAccountId, AgentAccountRecord, AgentSessionEnd, AgentStatus, Attachment,
    AttachmentId, AutomationDraft, AutomationId, AutomationRun, AutomationRunId, AutomationSpec,
    AvatarMime, Chat, ChatBulkAction, ChatBulkFailure, ChatBulkResult, ChatChild, ChatCounts,
    ChatGroup, ChatGroupId, ChatId, ChatListFilter, ChatListItem, ChatListView as ChatListKind,
    ChatRuleId, ChatTurn, ChatTurnId, Checkout, CheckoutId, CheckoutKind, CloneStart, CloneStatus,
    ContextItem, ContextItemId, ContextItemPatch, CreatedRepository, Device, DeviceId,
    DevicePreset, DiscoveryReport, DriverCapabilities, ForgeKind, IdQuery, JobId, LoopCommands,
    LoopCommandsSetting, LoopListKind, MAX_AVATAR_BYTES, McpField, McpScope, NewAutomation,
    NewContextItem, NewPlan, NewProject, NewProjectRemote, NewTaskReviewComment, Note, NoteId,
    OutputChunk, Patch, PermissionChoice, Plan, PlanId, PlanIssueLink, PlanLatestRun, PlanListItem,
    PlanMessage, PlanPatch, PlanRun, PlanSort, Project, ProjectFolder, ProjectFolderId, ProjectId,
    ProjectPatch, PublishedRepository, QuestionAnswers, QuestionAttachments, RemoteOwner,
    RemoteRepository, Repository, RepositoryId, RepositoryPatch, RepositoryRule, RepositoryRuleId,
    RuleSpec, RunId, RunStatus, SearchHit, SearchMode, SearchResults, SearchSource, SettingsScope,
    Task, TaskId, TaskReviewComment, TaskReviewCommentId, TaskReviewRound, TurnEdit, UnixMillis,
    UsageEntry, UsageRange, WorkStatus, WorkspaceImport, WorktreeCommandKind, WorktreeCommands,
    WorktreeLayers, WorktreeOverrides, WorktreeSettings, WorktreeSettingsPatch, project_color_for,
    resolve_worktree_settings,
};
use ot_client::domain::{ArtifactId, WorkArtifact};
use ot_client::{
    AgentSessionChange, AttachmentData, AutomationListItem, AutomationPreview,
    AutomationRunStarted, Base64Bytes, Change, ChangesBase, ChatChanges, ChatSent, ChatSession,
    ChatTurnsPage, Conflict, Cursor, DirectoryListing, EntityChanged, FileKind, FileMatch,
    FileSearchParams, FileSearchResult, IdMatch, KeepAwakeSetting, KeepAwakeSettingUpdate,
    McpCatalogEntry, McpDuplicates, McpImportPick, McpImportScan, McpImported, McpInstancePatch,
    McpInstanceRef, McpInstanceState, McpOAuthStarted, McpSecretSaved, ModelFetchStart,
    ModelStatus, NewMcpInstance, Page, Permission, PermissionState, PermissionStatus, PhoneAccess,
    PhoneAccessUpdate, PlanPage, PowerStatus, ProjectAvatar, ProjectSummary, RepoActionResult,
    ResolvedItem, ResolvedKind, RewindConfirm, RewindPreview, RewindResult, RunSettled,
    ShipMessages, SkillEntry, SkillUsageSummary, TaskStatusChanged, TurnSettings, UsageSummary,
    WakeSetting, WakeSettingUpdate, WorktreeCleanupEntry, WorktreeCleanupEvent,
    WorktreeSettingsState, cleanup_log_limit, id_resolve_limit, plan_page_limit,
};
use ot_client::{ScreenshotData, TaskChanges, TaskReview};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::client::{
    AppClient, AutomationListStream, ChatListStream, ChatStream, ClientFailure, CloneSource,
    CloneStream, Connector, EntityStream, FailureKind, Fallible, ModelFetchStream, PublishTarget,
    StatusStream, TerminalEventStream, TerminalOutputStream,
};
use crate::offline_queue::RestAction;

mod actions;
mod chat;
mod issues;
pub use issues::DEMO_ISSUE_LOGIN;
mod browser_sites;
mod loop_commands;
mod loops;
mod mcp;
mod model;
mod multi_repo;
mod onboarding;
mod project_context;
pub use onboarding::DemoOnboarding;
mod automations;
mod skills;
mod source_control;
mod task_review;
mod themes;
mod usage;
mod usage_prices;

/// The simulated run of the demo's benchmark plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Demo {
    /// Tasks in the benchmark plan.
    pub tasks: usize,
    /// Log lines per second while a task runs.
    pub lines_per_second: u32,
    pub task_duration: Duration,
    /// Start the benchmark plan's run as soon as the demo daemon exists.
    pub autostart: bool,
    /// Open the benchmark plan's live run screen at startup, instead of the plans list.
    pub start_on_run: bool,
    /// Staged states of the repository onboarding screens, for screenshots.
    pub onboarding: onboarding::DemoOnboarding,
}

impl Default for Demo {
    fn default() -> Self {
        Self {
            tasks: 7,
            lines_per_second: 200,
            task_duration: Duration::from_secs(3),
            autostart: false,
            start_on_run: false,
            onboarding: onboarding::DemoOnboarding::default(),
        }
    }
}

#[derive(Debug)]
struct State {
    /// What `pullRequests.list` answers per repository; nothing when unset.
    pull_requests: std::collections::HashMap<
        RepositoryId,
        Result<Vec<ot_client::domain::RepositoryPullRequest>, String>,
    >,
    plans: Vec<Plan>,
    /// Agents' reports, newest first.
    agent_feedback: Vec<ot_client::domain::AgentFeedback>,
    /// Why filing fails, until cleared.
    agent_feedback_failure: Option<String>,
    tasks: Vec<Task>,
    runs: Vec<PlanRun>,
    output: Vec<OutputChunk>,
    messages: Vec<PlanMessage>,
    /// The review comments on tasks' commits.
    task_comments: Vec<TaskReviewComment>,
    task_rounds: Vec<TaskReviewRound>,
    notes: Vec<Note>,
    events: Vec<TaskStatusChanged>,
    /// Events up to this id were dropped: a cursor below it is too old.
    compacted_through: i64,
    next_event: i64,
    next_output: i64,
    watchers: Vec<mpsc::UnboundedSender<TaskStatusChanged>>,
    subscriptions: Vec<Option<i64>>,
    /// Project and repository changes: the same event log (and ids) as the task statuses.
    entity_events: Vec<EntityChanged>,
    entity_watchers: Vec<mpsc::UnboundedSender<EntityChanged>>,
    entity_subscriptions: Vec<Option<i64>>,
    projects: Vec<Project>,
    /// Linked repositories per project, in link order.
    links: Vec<(ProjectId, RepositoryId)>,
    repositories: Vec<Repository>,
    checkouts: Vec<Checkout>,
    /// Work-ledger rows per repository: history that forbids deleting it.
    ledger_rows: Vec<(RepositoryId, u32)>,
    /// The screenshots recorded for tasks, with their images.
    screenshots: Vec<ScreenshotData>,
    avatars: Vec<(ProjectId, ProjectAvatar)>,
    /// Versions never repeat, even across a clear.
    next_avatar_version: u32,
    avatar_fetches: usize,
    lexical_reason: Option<String>,
    /// Plans whose task list fails, with the message, as a row the daemon cannot decode would.
    refused_task_lists: Vec<(PlanId, String)>,
    /// `run.start` refused per plan with this conflict, as the daemon does for a plan with no
    /// repository to run in (`runTargetNone`) or several (`runTargetAmbiguous`).
    refused_starts: Vec<(PlanId, Conflict)>,
    devices: Vec<Device>,
    /// The name the user gave the daemon, if they did.
    environment_name: Option<String>,
    /// Phone access, as the daemon would report it; pairing works only while it is listening.
    phone: PhoneAccess,
    relay: ot_client::RelayAccess,
    /// Why the next change to phone access is refused, when it is (a phone, or `--tcp`).
    phone_refusal: Option<String>,
    /// The wake setting, as the daemon would report it, and what refuses a wake (no admin rights).
    wake: WakeSetting,
    wake_refusal: Option<String>,
    /// The keep-awake setting, as the daemon would report it, and why the next change is refused.
    keep_awake: KeepAwakeSetting,
    keep_awake_refusal: Option<String>,
    power: PowerStatus,
    /// The chats with "Wake on PR activity" switched off.
    wake_off: std::collections::HashSet<ChatId>,
    /// Screen Recording as otd reports it, and what it becomes once asked.
    screen_recording: PermissionState,
    screen_recording_after_ask: PermissionState,
    /// Background text generation, as the daemon would report it (no generator runs here).
    textgen: ot_client::TextGenState,
    /// The local models endpoint, as the daemon would report it (no server is asked here).
    local_models: ot_client::LocalEndpointState,
    /// The demo's browser: installed or not, and running or not (nothing is ever launched).
    browser: DemoBrowser,
    /// The browser profiles (plan 01a27bad-f70c): the original one first, whose browser is
    /// `browser.running`.
    browser_profiles: Vec<DemoProfile>,
    /// Every thread's browser tabs, in order (plan 01a27bad).
    browser_tabs: Vec<ot_client::BrowserTab>,
    /// The outside agents connected to the demo daemon (no `ot-mcp` ever signs in here).
    agent_clients: Vec<ot_client::domain::AgentClient>,
    /// The PATH the daemon reports, with the `extra_path` the demo lets the user edit.
    path: ot_client::PathInfo,
    pairing_codes: u32,
    /// Devices waiting to be let in, for the access-request tests.
    access_requests: Vec<ot_client::AccessRequest>,
    machines: Vec<ot_client::LinkedMachine>,
    /// Why changes of settings are refused, when they are.
    setting_refusal: Option<String>,
    /// Where each moved chat went, and what the machines answer to the picker's check.
    continuations: Vec<ot_client::ChatContinuation>,
    continue_blockers: Vec<(String, String)>,
    /// Linked machines on offer to this device.
    offers: Vec<ot_client::MachineOffer>,
    /// The global worktree settings row, and each repository's overrides (OT plan 4ae66d2c).
    worktree_global: WorktreeOverrides,
    worktree_repositories: Vec<(RepositoryId, WorktreeOverrides)>,
    worktree_projects: Vec<(ProjectId, WorktreeOverrides)>,
    /// What a cleanup preview returns.
    cleanup_preview: Vec<WorktreeCleanupEntry>,
    /// What "Clean up now" returns; each entry is also recorded in `cleanup_log`.
    cleanup_result: Vec<WorktreeCleanupEntry>,
    /// The recorded cleanup decisions, oldest first.
    cleanup_log: Vec<WorktreeCleanupEvent>,
    /// How many `settings.worktrees.set` and `reset` calls were answered.
    worktree_writes: usize,
    chat: chat::ChatState,
    /// Project folders, per-repository changes, worktree commands and rewind (OT plan a2a61f62).
    multi: multi_repo::MultiRepoState,
    /// Each repository's loop commands: the setting, the file and its approvals.
    loop_commands: loop_commands::LoopCommandsState,
    browser_sites: browser_sites::BrowserSitesState,
    /// The projects' context items (plan 3ec070a7).
    project_context: Vec<ContextItem>,
    /// The plans' exceptions to it.
    plan_context: Vec<(PlanId, ot_client::domain::PlanContextOverride)>,
    automation: automations::AutomationState,
    /// Project actions and their terminals (plan 69db36ec).
    actions_state: actions::ActionState,
    /// The loops and chains.
    loops: loops::LoopsFake,
    /// MCP servers (OT plan c95247a4).
    mcp: mcp::McpState,
    /// Source control settings and forge logins.
    source_control: source_control::SourceControlState,
    /// Issue trackers: seeded boards per repository and the Linear and Jira logins.
    issues: issues::IssuesState,
    /// The host folder browser, forge pickers, clone jobs and publishing.
    onboarding: onboarding::OnboardingState,
    /// The embedding model and its download.
    model: model::ModelState,
    /// Agent usage, one entry per model call (plan ed3dae8b).
    usage: Vec<UsageEntry>,
    /// Skill calls (plan 01a256a6).
    skill_calls: Vec<usage::DemoSkillCall>,
    usage_scanned_at: Option<UnixMillis>,
    usage_consents: Vec<ot_client::domain::UsageConsent>,
    usage_sources: Vec<ot_client::domain::UsageSource>,
    usage_prices: usage_prices::ModelPrices,
    usage_limits: ot_client::UsageLimits,
    usage_refreshes: usize,
    usage_summaries: usize,
}

#[derive(Debug)]
struct Inner {
    state: Mutex<State>,
    reachable: AtomicBool,
    /// `agents.list` times out, as when the daemon never answers that one call.
    agents_time_out: AtomicBool,
    /// What `storage.summary` answers next; while there is any, `storage.reclaim` times out.
    storage_summaries: Mutex<VecDeque<Fallible<ot_client::StorageSummary>>>,
    /// Pings asked for, and what the next ones fail with.
    pings: AtomicUsize,
    ping_failure: Mutex<Option<FailureKind>>,
    /// `plan.page` calls answered, for tests that count round trips.
    plan_pages: AtomicUsize,
    /// `item.resolve` calls answered, for the same reason.
    resolves: AtomicUsize,
    /// How long the simulated chat turn waits between steps, in milliseconds.
    chat_step_ms: AtomicU64,
    /// The next settle, reactivate, snooze or wake is done, but its answer is lost with the
    /// connection ([`MemoryDaemon::lose_next_rest_answer`]).
    lose_rest_answer: AtomicBool,
    /// Every settle, reactivate, snooze and wake that arrived, refused ones too.
    rests: Mutex<Vec<(ChatId, RestAction)>>,
    /// The paths `files.search` serves, per checkout (a trailing `/` marks a folder).
    files: Mutex<HashMap<CheckoutId, Vec<String>>>,
    /// The bytes `chat.files.bytes` serves, per checkout and path.
    file_bytes: Mutex<HashMap<(CheckoutId, String), Vec<u8>>>,
    /// What `linked_threads` answers.
    linked_threads: Mutex<Vec<crate::composer::LinkedThreads>>,
    /// The daemons behind its linked machines, by name (`link_daemon`).
    linked_daemons: Mutex<HashMap<String, MemoryDaemon>>,
    /// The themes it publishes ([`MemoryDaemon::publish_theme`]).
    themes: Mutex<themes::Themes>,
    /// Every `files.search` answered: the checkouts and the query.
    file_searches: Mutex<Vec<(Vec<CheckoutId>, String)>>,
    /// The commands `commands.available` serves, for any checkouts and driver.
    agent_commands: Mutex<Vec<ot_client::domain::AgentCommand>>,
    /// The skills `skills.available` serves, for any checkouts and driver.
    skills: Mutex<Vec<SkillEntry>>,
    /// Every `skills.available` answered: the checkouts and the driver.
    skill_lookups: Mutex<Vec<(Vec<CheckoutId>, String)>>,
    demo: Demo,
}

/// See the module docs. Cloning shares the same daemon.
#[derive(Clone, Debug)]
pub struct MemoryDaemon {
    inner: Arc<Inner>,
}

/// The updater status the demo daemon answers: up to date.
fn fixture_update_status() -> ot_client::UpdateStatus {
    // Staged for a screenshot: a real one needs a signed release to install.
    let waits = std::env::var("OT_DEMO_UPDATE").is_ok_and(|stage| stage == "waiting");
    ot_client::UpdateStatus {
        state: if waits {
            ot_client::UpdateState::Installing {
                version: "1.1.0".to_owned(),
                message: "Waiting for Nightly build and Sync mirrors to finish".to_owned(),
            }
        } else {
            ot_client::UpdateState::UpToDate
        },
        current_version: "1.0.0".to_owned(),
        track: "stable".to_owned(),
        install_method: ot_client::version::InstallMethod::Dmg,
        check_automatically: true,
        checked_at: None,
        command: None,
        waiting_for: if waits {
            vec!["Nightly build".to_owned(), "Sync mirrors".to_owned()]
        } else {
            Vec::new()
        },
    }
}

/// The account the demo's agent work is billed to.
fn demo_account() -> AgentAccountRecord {
    AgentAccountRecord {
        id: AgentAccountId::from(id(0xA11C)),
        provider: "claude".to_owned(),
        external_account_id: "demo-org:you@example.com".to_owned(),
        credential_kind: ot_client::domain::CredentialKind::Subscription,
        email: Some("you@example.com".to_owned()),
        org_id: Some("demo-org".to_owned()),
        org_name: Some("Demo".to_owned()),
        plan: Some("max".to_owned()),
        first_seen_at: UnixMillis(0),
        last_seen_at: UnixMillis(0),
    }
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0000 + n)
}

/// Older plans behind the seeds, so the demo's list runs to several pages (`plan.page` serves 100
/// at a time) and paging can be tried by hand: 350 plans in all.
const ARCHIVE_PLANS: usize = 344;

const ARCHIVE_TOPICS: &[&str] = &[
    "Dependency bumps",
    "Flaky test sweep",
    "Docs touch-ups",
    "Clippy lint pass",
    "Log noise cleanup",
    "Schema tidy-up",
];

const BENCH_TITLES: &[&str] = &[
    "Spike: vertical backend slice on SQLite",
    "Spike: search on FTS5 + sqlite-vec",
    "Spike: the live plan-run screen",
    "Spike: typed agent CLI driver",
    "Spike review: go/no-go",
    "Core loop in the daemon",
    "ot-mcp in Rust with tool parity",
];

/// The first demo plan's description uses every Markdown construct the apps render, so both UIs
/// can be checked against it (ADR-23), and references two other demo plans by id and one id that
/// names nothing (OT plan 2472466d).
const SCREENS_DESCRIPTION: &str = r#"The plans list, plan detail, live run view, search and settings, **shared by both UIs**.

## Goal

Every screen is a typed `app-core` model first; the two view layers *render it and decide
nothing*. See [ADR-22](https://github.com/OpenThrottle/apex/blob/main/docs/decisions/0022-swiftui-and-dioxus-both-kept.md)
and https://dioxuslabs.com for the cross-platform side. ~~One framework~~ Two frameworks.

Builds on the spikes, `00000000-0000-7000-8000-000000000001`, and comes before
00000000-0000-7000-8000-000000000003. An id that names nothing stays text:
00000000-0000-7000-8000-0000000fffff.

### Checklist

- [x] Shared screen models in `app-core`
- [ ] SwiftUI screens
- [ ] Dioxus screens
  - plain nested item
  - another, with a [link](https://example.com)

1. Load the plan
2. Render the tree
3. Ship

> Views never re-derive anything.
> They render the view they are given.

| Screen | SwiftUI | Dioxus |
| :--- | :-: | --: |
| Plans | done | done |
| Detail | **in progress** | `pending` |

```rust
fn view(&self) -> PlanDetailView {
    // flatten the state; decide nothing in the view
}
```

---

Raw HTML such as <b>this</b> stays literal, and an image becomes a link:
![the app icon](https://example.com/icon.png)
Line one ends with a hard break  
and line two follows it."#;

struct SeedPlan {
    title: &'static str,
    description: &'static str,
    status: WorkStatus,
    category: &'static str,
    tasks: &'static [(&'static str, WorkStatus)],
    /// Status, settled reason, pull request.
    runs: &'static [(RunStatus, Option<&'static str>, Option<i64>)],
}

const SEEDS: &[SeedPlan] = &[
    SeedPlan {
        title: "App screens on macOS and iOS",
        description: SCREENS_DESCRIPTION,
        status: WorkStatus::InProgress,
        category: "feature",
        tasks: &[
            ("Shared screen models in app-core", WorkStatus::Completed),
            ("SwiftUI screens", WorkStatus::InProgress),
            ("Dioxus screens", WorkStatus::Pending),
            ("Offline cache on the phone", WorkStatus::Pending),
        ],
        runs: &[(
            RunStatus::Failed,
            Some("clippy failed on crates/app-core"),
            None,
        )],
    },
    SeedPlan {
        title: "Search quality pass",
        description: "Tune the fusion of full-text and vector rankings and the snippet length.",
        status: WorkStatus::Completed,
        category: "improvement",
        tasks: &[
            ("Measure recall on the v1 corpus", WorkStatus::Completed),
            ("Cut snippets at sentence boundaries", WorkStatus::Completed),
        ],
        runs: &[(RunStatus::Completed, None, Some(42))],
    },
    SeedPlan {
        title: "Import v1 data",
        description: "Bring plans, tasks and notes over from the v1 Postgres database.",
        status: WorkStatus::Blocked,
        category: "migration",
        tasks: &[
            ("Map v1 enums to the new statuses", WorkStatus::Completed),
            ("Import plan output in batches", WorkStatus::Blocked),
            ("Verify row counts", WorkStatus::Pending),
        ],
        runs: &[
            (RunStatus::Cancelled, None, None),
            (
                RunStatus::Stale,
                Some("the runner stopped heartbeating"),
                None,
            ),
        ],
    },
    SeedPlan {
        title: "Phone pairing",
        description: "Pair a phone with the daemon over TCP and TLS, with a one-time code.",
        status: WorkStatus::Backlog,
        category: "feature",
        tasks: &[
            ("Pairing code and certificate pinning", WorkStatus::Backlog),
            ("Paired devices screen", WorkStatus::Backlog),
        ],
        runs: &[],
    },
    SeedPlan {
        title: "Refresh the docs",
        description: "Rewrite the getting-started guide for the Rust daemon.",
        status: WorkStatus::Canceled,
        category: "docs",
        tasks: &[("Getting started", WorkStatus::Canceled)],
        runs: &[],
    },
];

impl MemoryDaemon {
    /// A daemon with nothing in it.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            inner: Arc::new(Inner {
                storage_summaries: Mutex::default(),
                state: Mutex::new(State {
                    pull_requests: std::collections::HashMap::new(),
                    plans: Vec::new(),
                    agent_feedback: Vec::new(),
                    agent_feedback_failure: None,
                    tasks: Vec::new(),
                    runs: Vec::new(),
                    output: Vec::new(),
                    messages: Vec::new(),
                    task_comments: Vec::new(),
                    task_rounds: Vec::new(),
                    notes: Vec::new(),
                    events: Vec::new(),
                    compacted_through: 0,
                    next_event: 1,
                    next_output: 1,
                    watchers: Vec::new(),
                    subscriptions: Vec::new(),
                    entity_events: Vec::new(),
                    entity_watchers: Vec::new(),
                    entity_subscriptions: Vec::new(),
                    projects: Vec::new(),
                    project_context: Vec::new(),
                    plan_context: Vec::new(),
                    links: Vec::new(),
                    repositories: Vec::new(),
                    checkouts: Vec::new(),
                    ledger_rows: Vec::new(),
                    screenshots: Vec::new(),
                    avatars: Vec::new(),
                    next_avatar_version: 1,
                    avatar_fetches: 0,
                    lexical_reason: None,
                    refused_task_lists: Vec::new(),
                    refused_starts: Vec::new(),
                    devices: Vec::new(),
                    environment_name: None,
                    relay: ot_client::RelayAccess::default(),
                    phone: PhoneAccess {
                        enabled: true,
                        bind: "0.0.0.0:7420".to_owned(),
                        listening: Some("0.0.0.0:7420".to_owned()),
                        addresses: vec!["192.168.1.20:7420".to_owned()],
                        fingerprint: Some("ab".repeat(32)),
                        ..PhoneAccess::default()
                    },
                    phone_refusal: None,
                    wake: WakeSetting {
                        supported: true,
                        ..WakeSetting::default()
                    },
                    wake_refusal: None,
                    keep_awake: KeepAwakeSetting {
                        during_turns: true,
                        supported: true,
                        ..KeepAwakeSetting::default()
                    },
                    keep_awake_refusal: None,
                    power: PowerStatus {
                        profile: "balanced".to_owned(),
                        supported: true,
                        on_battery: Some(false),
                        low_power: Some(false),
                        locked: Some(false),
                        ..PowerStatus::default()
                    },
                    wake_off: Default::default(),
                    screen_recording: PermissionState::NotGranted,
                    screen_recording_after_ask: PermissionState::Granted,
                    textgen: demo_textgen(),
                    local_models: demo_local_models(),
                    browser: DemoBrowser::default(),
                    browser_profiles: vec![DemoProfile {
                        id: ot_client::domain::BrowserProfileId::new_v7(),
                        name: "Default".to_owned(),
                        is_default: true,
                        original: true,
                        running: false,
                    }],
                    browser_tabs: Vec::new(),
                    agent_clients: demo_agent_clients(),
                    path: ot_client::PathInfo {
                        effective: "/usr/bin:/bin".to_owned(),
                        ..ot_client::PathInfo::default()
                    },
                    pairing_codes: 0,
                    access_requests: Vec::new(),
                    machines: Vec::new(),
                    setting_refusal: None,
                    continuations: Vec::new(),
                    continue_blockers: Vec::new(),
                    offers: Vec::new(),
                    worktree_global: WorktreeOverrides::default(),
                    worktree_repositories: Vec::new(),
                    worktree_projects: Vec::new(),
                    cleanup_preview: Vec::new(),
                    cleanup_result: Vec::new(),
                    cleanup_log: Vec::new(),
                    worktree_writes: 0,
                    chat: chat::ChatState::default(),
                    multi: multi_repo::MultiRepoState::default(),
                    loop_commands: loop_commands::LoopCommandsState::default(),
                    browser_sites: browser_sites::BrowserSitesState::default(),
                    automation: automations::AutomationState::default(),
                    actions_state: actions::ActionState::default(),
                    loops: loops::LoopsFake::default(),
                    mcp: mcp::McpState::default(),
                    source_control: source_control::SourceControlState::default(),
                    issues: issues::IssuesState::default(),
                    onboarding: onboarding::OnboardingState::default(),
                    model: model::ModelState::default(),
                    usage: Vec::new(),
                    skill_calls: Vec::new(),
                    usage_scanned_at: None,
                    usage_consents: usage::consents(true),
                    usage_sources: Vec::new(),
                    usage_prices: usage_prices::ModelPrices::default(),
                    usage_limits: usage::demo_limits(UnixMillis::now()),
                    usage_refreshes: 0,
                    usage_summaries: 0,
                }),
                reachable: AtomicBool::new(true),
                agents_time_out: AtomicBool::new(false),
                pings: AtomicUsize::new(0),
                ping_failure: Mutex::new(None),
                plan_pages: AtomicUsize::new(0),
                resolves: AtomicUsize::new(0),
                chat_step_ms: AtomicU64::new(40),
                lose_rest_answer: AtomicBool::new(false),
                rests: Mutex::new(Vec::new()),
                files: Mutex::new(HashMap::new()),
                file_bytes: Mutex::new(HashMap::new()),
                linked_threads: Mutex::new(Vec::new()),
                linked_daemons: Mutex::default(),
                themes: Mutex::default(),
                file_searches: Mutex::new(Vec::new()),
                skills: Mutex::new(Vec::new()),
                skill_lookups: Mutex::new(Vec::new()),
                agent_commands: Mutex::new(Vec::new()),
                demo: Demo::default(),
            }),
        }
    }

    /// A daemon with a benchmark plan and a handful of other plans, runs and notes. Must be
    /// called on a tokio runtime when `demo.autostart` is set.
    #[must_use]
    pub fn new(demo: Demo) -> Self {
        let mut daemon = Self::empty();
        if let Some(inner) = Arc::get_mut(&mut daemon.inner) {
            inner.demo = demo.clone();
        }
        daemon.seed(&demo);
        daemon.seed_chats();
        daemon.seed_multi_repo_chat();
        multi_repo::seed(&mut daemon.state());
        loop_commands::seed(&mut daemon.state());
        browser_sites::seed(&mut daemon.state());
        project_context::seed(&mut daemon.state());
        skills::seed(&mut daemon.state());
        daemon.seed_automations();
        daemon.seed_mcp();
        onboarding::seed(&mut daemon.state());
        onboarding::stage(&mut daemon.state(), &demo.onboarding);
        {
            let now = UnixMillis::now();
            let mut state = daemon.state();
            state.usage = usage::demo_entries(now);
            state.skill_calls = usage::demo_skill_calls(now);
            state.usage_scanned_at = Some(now);
        }
        if demo.autostart {
            daemon.start_simulated_run(daemon.bench_plan_id(), None, None);
        }
        daemon.stage_model(std::env::var("OT_DEMO_MODEL").ok().as_deref());
        if std::env::var_os("OT_DEMO_LOOPS").is_some() {
            daemon.seed_demo_loops();
        }
        daemon
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Set what `pullRequests.list` answers for a repository: its pull requests, or why its
    /// forge cannot be asked.
    pub fn set_pull_requests(
        &self,
        repository_id: RepositoryId,
        answer: Result<Vec<ot_client::domain::RepositoryPullRequest>, String>,
    ) {
        self.state().pull_requests.insert(repository_id, answer);
    }

    fn pull_requests_now(
        &self,
        repository_id: RepositoryId,
        query: &str,
    ) -> Fallible<Vec<ot_client::domain::RepositoryPullRequest>> {
        let answer = self.state().pull_requests.get(&repository_id).cloned();
        let mut found = answer
            .unwrap_or_else(|| Ok(Vec::new()))
            .map_err(|why| ClientFailure::new(FailureKind::Invalid, why))?;
        found.retain(|pull| ot_client::domain::pull_request_rank(pull, query).is_some());
        Ok(found)
    }

    fn reach(&self) -> Fallible<()> {
        if self.inner.reachable.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(ClientFailure::unreachable("the daemon is not reachable"))
        }
    }

    fn storage_summaries(
        &self,
    ) -> std::sync::MutexGuard<'_, VecDeque<Fallible<ot_client::StorageSummary>>> {
        let queue = self.inner.storage_summaries.lock();
        queue.unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Have the next `storage.reclaim` time out, and `storage.summary` then answer each of `then`.
    pub fn time_out_reclaim(&self, then: Vec<Fallible<ot_client::StorageSummary>>) {
        *self.storage_summaries() = then.into();
    }

    /// Lose the connection inside the next settle, reactivate, snooze or wake: it is done, and
    /// its caller never hears so.
    pub fn lose_next_rest_answer(&self) {
        self.inner.lose_rest_answer.store(true, Ordering::SeqCst);
    }

    /// A turn of the chat `id` just ended, as from another client. Works while unreachable.
    pub fn touch_chat(&self, id: ChatId) {
        self.touch_chat_now(id);
    }

    /// Every settle, reactivate, snooze and wake that arrived, in order, refused ones too.
    #[must_use]
    pub fn rests(&self) -> Vec<(ChatId, RestAction)> {
        self.inner
            .rests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn chat_rest(
        &self,
        id: ChatId,
        action: RestAction,
        since: Option<UnixMillis>,
    ) -> Fallible<Chat> {
        self.reach()?;
        self.inner
            .rests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((id, action));
        let answer = self.chat_rest_since_now(id, action, since);
        if self.inner.lose_rest_answer.swap(false, Ordering::SeqCst) {
            self.set_reachable(false);
            self.reach()?;
        }
        answer
    }

    /// The plan the demo's simulated run belongs to.
    #[must_use]
    pub fn bench_plan_id(&self) -> PlanId {
        PlanId::from(id(1))
    }

    fn seed(&self, demo: &Demo) {
        let now = UnixMillis::now().0;
        let hour = 3_600_000;
        let mut state = self.state();
        let mut n = 100_u128;
        let mut add = |state: &mut State,
                       plan_id: PlanId,
                       title: &str,
                       description: &str,
                       status: WorkStatus,
                       category: &str,
                       age: i64,
                       tasks: &[(&str, WorkStatus)],
                       runs: &[(RunStatus, Option<&str>, Option<i64>)]| {
            let created = now - age * hour;
            state.plans.push(Plan {
                id: plan_id,
                title: title.to_owned(),
                description: Some(description.to_owned()),
                status,
                author: "matt".to_owned(),
                category: category.to_owned(),
                summary: None,
                created_at: UnixMillis(created),
                updated_at: UnixMillis(created + hour),
                completed_at: (status == WorkStatus::Completed)
                    .then_some(UnixMillis(created + hour)),
                assignee: Some("matt".to_owned()),
                run_config: None,
                job_run_hooks: None,
                repository_id: None,
                project_id: None,
            });
            for (order, (task_title, task_status)) in tasks.iter().enumerate() {
                n += 1;
                state.tasks.push(Task {
                    id: TaskId::from(id(n)),
                    plan_id,
                    title: (*task_title).to_owned(),
                    description: Some(format!(
                        "**{task_title}**. Done when `cargo xtask ci` passes.\n\n- [ ] Code\n- [ ] Tests"
                    )),
                    category: Some(category.to_owned()),
                    status: *task_status,
                    summary: None,
                    sort_order: (order as i64 + 1) * 1000,
                    created_at: UnixMillis(created),
                    updated_at: UnixMillis(created),
                    completed_at: None,
                    assignee: None,
                    requirements: vec!["cargo xtask ci passes".into()],
                    wave: Some(order as i64 / 2 + 1),
                    parent_task_id: None,
                    skill_slug: None,
                    review: None,
                    caveats: None,
                });
            }
            for (index, (status, reason, pr)) in runs.iter().enumerate() {
                n += 1;
                let started = created + (index as i64 + 1) * hour;
                state.runs.push(PlanRun {
                    id: RunId::from(id(n)),
                    plan_id,
                    driver: "claude".to_owned(),
                    model: Some("opus".to_owned()),
                    branch: Some(format!("ot/{}", title.to_lowercase().replace(' ', "-"))),
                    checkout: None,
                    checkout_id: None,
                    status: *status,
                    attempts: 1,
                    cancel_requested_at: None,
                    last_heartbeat_at: None,
                    created_at: UnixMillis(started),
                    updated_at: UnixMillis(started + hour / 2),
                    settled_at: status
                        .is_settled()
                        .then_some(UnixMillis(started + hour / 2)),
                    head_sha: None,
                    pr_number: *pr,
                    pr_url: None,
                    pr_merged_at: None,
                    settled_reason: reason.map(str::to_owned),
                    base_branch: None,
                    base_sha: None,
                    recovered_at: None,
                    loop_id: None,
                    job_id: None,
                    agent_account: Some(demo_account()),
                    session_models: Vec::new(),
                    gate: None,
                });
            }
        };
        let bench_tasks: Vec<(&str, WorkStatus)> = (0..demo.tasks)
            .map(|k| (BENCH_TITLES[k % BENCH_TITLES.len()], WorkStatus::Pending))
            .collect();
        add(
            &mut state,
            self.bench_plan_id(),
            "Rust-native rebuild: spikes",
            "The spikes that decide the backend, search, agent driver and UI shape.",
            WorkStatus::Pending,
            "spike",
            1,
            &bench_tasks,
            &[],
        );
        for (index, seed) in SEEDS.iter().enumerate() {
            add(
                &mut state,
                PlanId::from(id(2 + index as u128)),
                seed.title,
                seed.description,
                seed.status,
                seed.category,
                3 + 10 * index as i64,
                seed.tasks,
                seed.runs,
            );
        }
        for k in 0..ARCHIVE_PLANS {
            let status = match k % 4 {
                0 | 1 => WorkStatus::Completed,
                2 => WorkStatus::Canceled,
                _ => WorkStatus::Skipped,
            };
            let title = format!(
                "{} #{}",
                ARCHIVE_TOPICS[k % ARCHIVE_TOPICS.len()],
                ARCHIVE_PLANS - k
            );
            add(
                &mut state,
                PlanId::from(id(1_000_000 + k as u128)),
                &title,
                "Routine upkeep, kept for the record.",
                status,
                "chore",
                48 + 6 * k as i64,
                &[("Do it", status)],
                &[],
            );
        }
        state.plans.sort_by_key(|p| std::cmp::Reverse(p.created_at));
        for (index, text) in [
            "Pairing: pin the daemon certificate on first connect, ask again if it changes.",
            "The embedding model loads lazily; search is keyword-only until it has.",
            "Run output is per plan, not per run: the run screen shows the plan's stream.",
        ]
        .into_iter()
        .enumerate()
        {
            state.notes.push(Note {
                id: NoteId::from(id(900 + index as u128)),
                content: text.to_owned(),
                author: Some("matt".to_owned()),
                tags: vec!["design".to_owned()],
                created_at: UnixMillis(now - (index as i64 + 1) * hour),
                updated_at: UnixMillis(now - (index as i64 + 1) * hour),
            });
        }
        seed_projects(&mut state, now);
        drop(state);
        self.seed_task_comments();
        self.seed_screenshots();
    }

    /// A screenshot on the first task that is done, so the demo's Summary tab shows one.
    fn seed_screenshots(&self) {
        const IMAGE: &[u8] = include_bytes!("memory/demo-screenshot.png");
        let mut state = self.state();
        let Some(task) = state
            .tasks
            .iter()
            .find(|t| t.status == WorkStatus::Completed)
            .cloned()
        else {
            return;
        };
        let path = format!(
            "/Users/demo/.openthrottle/apex/runs/{}/{}-task-screen.png",
            RunId::from(id(0x5c5c)),
            task.id
        );
        state.screenshots.push(ScreenshotData {
            artifact: WorkArtifact {
                id: ArtifactId::from(id(0x5c5c)),
                kind: ot_client::domain::ArtifactKind::Screenshot,
                repository_id: RepositoryId::from(id(0x5c5d)),
                external_key: path.clone(),
                sha: None,
                pr_number: None,
                path: Some(path),
                plan_id: task.plan_id,
                task_id: Some(task.id),
                run_id: None,
                created_at: task.completed_at.unwrap_or(task.updated_at),
            },
            mime: ot_client::domain::AttachmentMime::Png,
            data: Base64Bytes(IMAGE.to_vec()),
        });
    }

    // ----- switches for demos and tests -----

    /// Replace the agent usage with `entries`.
    pub fn set_usage(&self, entries: Vec<UsageEntry>) {
        let mut state = self.state();
        state.usage = entries;
        state.usage_scanned_at = Some(UnixMillis::now());
    }

    /// Nobody was asked yet about reading any agent's usage. By default its history is allowed.
    pub fn forget_usage_consents(&self) {
        self.state().usage_consents = usage::consents(false);
    }

    /// How many `usage.summary` calls were answered.
    #[must_use]
    pub fn usage_summaries(&self) -> usize {
        self.state().usage_summaries
    }

    /// How many `usage.refresh` calls were answered.
    #[must_use]
    pub fn usage_refreshes(&self) -> usize {
        self.state().usage_refreshes
    }

    /// Make `agents.list` and `agents.refresh` time out (or work again), and nothing else.
    pub fn set_agents_time_out(&self, on: bool) {
        self.inner.agents_time_out.store(on, Ordering::SeqCst);
    }

    /// Make every ping fail with `kind`; `None` answers them again.
    pub fn set_ping_failure(&self, kind: Option<FailureKind>) {
        *self
            .inner
            .ping_failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = kind;
    }

    /// How many pings were asked for.
    #[must_use]
    pub fn pings(&self) -> usize {
        self.inner.pings.load(Ordering::SeqCst)
    }

    fn agents_answer(&self) -> Fallible<()> {
        self.reach()?;
        if self.inner.agents_time_out.load(Ordering::SeqCst) {
            return Err(ClientFailure::new(FailureKind::TimedOut, "took too long"));
        }
        Ok(())
    }

    /// Link this daemon to `there` as the machine `name`, as Settings › Machines does.
    pub fn link_daemon(&self, name: &str, there: &Self) {
        self.state().machines.push(ot_client::LinkedMachine {
            name: name.to_owned(),
            addresses: Vec::new(),
            route: ot_client::EndpointKind::Lan,
            scopes: None,
            linked_at: UnixMillis::now(),
            last_seen_at: None,
        });
        let linked = self.inner.linked_daemons.lock();
        linked
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name.to_owned(), there.clone());
    }

    /// Refuse every change of a setting for `reason`, as an otd does to a device it does not let
    /// write; `None` allows them again.
    pub fn refuse_setting_writes(&self, reason: Option<String>) {
        self.state().setting_refusal = reason;
    }

    fn may_write_settings(&self) -> Fallible<()> {
        match self.state().setting_refusal.clone() {
            Some(reason) => Err(ClientFailure::new(FailureKind::Forbidden, reason)),
            None => Ok(()),
        }
    }

    /// Make every call fail as unreachable (or work again), and end live event streams when
    /// turning it off.
    pub fn set_reachable(&self, reachable: bool) {
        self.inner.reachable.store(reachable, Ordering::SeqCst);
        if !reachable {
            {
                let mut state = self.state();
                state.watchers.clear();
                state.entity_watchers.clear();
            }
            self.drop_chat_watchers();
            self.drop_automation_watchers();
            self.drop_action_watchers();
        }
    }

    /// How long the simulated chat turn waits between its steps (40 ms by default).
    pub fn set_chat_step(&self, step: Duration) {
        self.inner.chat_step_ms.store(
            u64::try_from(step.as_millis()).unwrap_or(u64::MAX),
            Ordering::SeqCst,
        );
    }

    /// The paths `files.search` serves for a checkout; a trailing `/` marks a folder.
    pub fn set_files(&self, checkout_id: CheckoutId, paths: &[&str]) {
        let paths = paths.iter().map(|p| (*p).to_owned()).collect();
        self.inner
            .files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(checkout_id, paths);
    }

    /// The bytes `chat.files.bytes` serves for `path` of a checkout.
    pub fn set_file_bytes(&self, checkout_id: CheckoutId, path: &str, bytes: Vec<u8>) {
        self.inner
            .file_bytes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((checkout_id, path.to_owned()), bytes);
    }

    /// The `files.search` calls answered so far, oldest first: the checkouts and the query.
    #[must_use]
    pub fn file_searches(&self) -> Vec<(Vec<CheckoutId>, String)> {
        self.inner
            .file_searches
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Serve `commands` from `commands.available`, whatever the checkouts and driver.
    pub fn set_agent_commands(&self, commands: Vec<ot_client::domain::AgentCommand>) {
        *self
            .inner
            .agent_commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = commands;
    }

    /// Serve `skills` from `skills.available`, whatever the checkouts and driver.
    pub fn set_skills(&self, skills: Vec<SkillEntry>) {
        *self
            .inner
            .skills
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = skills;
    }

    /// Files in every checkout and a few skills for the composer's `@` and `/` menus: the demo app's
    /// own data (tests start with none, and set their own).
    pub fn seed_composer_menus(&self) {
        const PATHS: &[&str] = &[
            "src/",
            "src/lib.rs",
            "src/main.rs",
            "src/composer.rs",
            "src/composer_popover.rs",
            "src/slash_commands.rs",
            "assets/app.css",
            "docs/",
            "docs/decisions/README.md",
            "Cargo.toml",
            "README.md",
        ];
        for checkout in self.checkouts_now() {
            self.set_files(checkout.id, PATHS);
        }
        let skill = |slug: &str, description: &str, source| SkillEntry {
            slug: slug.to_owned(),
            description: Some(description.to_owned()),
            source,
            hidden: false,
        };
        self.set_skills(vec![
            skill(
                "github-commit",
                "Stage changes and create a conventional commit from the current diff.",
                ot_client::SkillSource::Repository,
            ),
            skill(
                "github-pull-request",
                "Open or update a pull request with a template-compliant title and body.",
                ot_client::SkillSource::Repository,
            ),
            skill(
                "grilling",
                "Grill the user relentlessly about a plan, decision, or idea.",
                ot_client::SkillSource::Mac,
            ),
            skill(
                "ot-plans",
                "OpenThrottle plans and tasks through the OT MCP server.",
                ot_client::SkillSource::Repository,
            ),
            skill(
                "review:security",
                "A security review of the pending changes on the current branch.",
                ot_client::SkillSource::Plugin,
            ),
        ]);
    }

    /// The `skills.available` calls answered so far, oldest first: the checkouts and the driver.
    #[must_use]
    pub fn skill_lookups(&self) -> Vec<(Vec<CheckoutId>, String)> {
        self.inner
            .skill_lookups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Pair a phone as the real flow ends: the device appears in the list.
    pub fn add_device(&self, name: &str) -> DeviceId {
        let id = DeviceId::new_v7();
        self.state().devices.push(Device {
            id,
            name: name.to_owned(),
            created_at: UnixMillis::now(),
            last_seen_at: None,
            scopes: DevicePreset::Full.scopes(),
        });
        id
    }

    /// Switch pairing on or off, as `--tcp` does on the real daemon.
    pub fn set_pairing_on(&self, on: bool) {
        let mut state = self.state();
        apply_phone_access(
            &mut state.phone,
            &PhoneAccessUpdate {
                enabled: Some(on),
                ..PhoneAccessUpdate::default()
            },
        );
    }

    /// Refuse every change to phone access for `reason` (a phone asking, or `--tcp` deciding the
    /// run), as the daemon would; `None` allows changes again.
    pub fn refuse_phone_access_changes(&self, reason: Option<String>) {
        self.state().phone_refusal = reason;
    }

    /// Make the next "wake" the user turns on come back with this error, as a non-root `otd` does.
    pub fn refuse_wake(&self, reason: Option<String>) {
        self.state().wake_refusal = reason;
    }

    /// Refuse the changes to the keep-awake setting that follow, with this reason.
    pub fn refuse_keep_awake(&self, reason: Option<String>) {
        self.state().keep_awake_refusal = reason;
    }

    /// An agent wrote this report.
    pub fn add_agent_feedback(&self, report: ot_client::domain::AgentFeedback) {
        let mut state = self.state();
        state.agent_feedback.insert(0, report);
        Self::publish(&mut state, Change::AgentFeedbackChanged);
    }

    /// Fail the filings that follow, with this reason.
    pub fn fail_agent_feedback(&self, reason: Option<String>) {
        self.state().agent_feedback_failure = reason;
    }

    /// What `agentFeedback.approve` (`file`) or `.decline` does to a report that waits.
    fn answer_agent_feedback(
        &self,
        id: ot_client::domain::AgentFeedbackId,
        file: bool,
    ) -> Fallible<ot_client::domain::AgentFeedback> {
        use ot_client::domain::AgentFeedbackState as State;
        self.reach()?;
        let mut state = self.state();
        let failure = state.agent_feedback_failure.clone();
        let report = state
            .agent_feedback
            .iter_mut()
            .find(|report| {
                report.id == id && matches!(report.state, State::Pending | State::Failed { .. })
            })
            .ok_or_else(|| {
                ClientFailure::new(FailureKind::Invalid, "that report was answered already")
            })?;
        report.state = match (file, failure) {
            (false, _) => State::Declined,
            (true, Some(reason)) => State::Failed { reason },
            (true, None) => State::Filed {
                number: 1,
                url: "https://github.com/OpenThrottle/apex/issues/1".to_owned(),
            },
        };
        let answered = report.clone();
        Self::publish(&mut state, Change::AgentFeedbackChanged);
        Ok(answered)
    }

    /// What the daemon's machine reports about its power from now on.
    pub fn set_power_status(&self, status: PowerStatus) {
        self.state().power = status;
    }

    /// The power state as `power.get` answers it.
    #[must_use]
    pub fn power_now(&self) -> PowerStatus {
        let state = self.state();
        PowerStatus {
            during_turns: state.keep_awake.during_turns,
            ..state.power.clone()
        }
    }

    /// The keep-awake setting as the daemon holds it now.
    #[must_use]
    pub fn keep_awake_now(&self) -> KeepAwakeSetting {
        self.state().keep_awake.clone()
    }

    /// Set Screen Recording as otd reports it, and what asking for it turns it into.
    pub fn set_screen_recording(&self, now: PermissionState, after_ask: PermissionState) {
        let mut state = self.state();
        state.screen_recording = now;
        state.screen_recording_after_ask = after_ask;
    }

    /// The wake setting as the daemon holds it now.
    #[must_use]
    pub fn wake_now(&self) -> WakeSetting {
        self.state().wake.clone()
    }

    /// Phone access as the daemon reports it now.
    #[must_use]
    pub fn phone_access_now(&self) -> PhoneAccess {
        self.state().phone.clone()
    }

    /// Fail `task.listByPlan` for `plan_id` with `message`, as the daemon does when one of the
    /// plan's rows will not decode.
    pub fn refuse_task_list(&self, plan_id: PlanId, message: &str) {
        self.state()
            .refused_task_lists
            .push((plan_id, message.to_owned()));
    }

    /// Record a screenshot on its task, image and all, as `ledger.recordArtifact` would.
    pub fn add_screenshot(&self, screenshot: ScreenshotData) {
        self.state().screenshots.push(screenshot);
    }

    /// Refuse `run.start` for `plan_id` with `conflict`, writing no run, as the daemon does when
    /// the plan's run target does not resolve.
    pub fn refuse_start(&self, plan_id: PlanId, conflict: Conflict) {
        self.state().refused_starts.push((plan_id, conflict));
    }

    /// Answer searches full-text only, for `reason`; `None` for hybrid.
    pub fn set_lexical(&self, reason: Option<String>) {
        self.state().lexical_reason = reason;
    }

    /// Forget every event so far: a subscriber resuming from before now gets `CursorTooOld`.
    pub fn compact_events(&self) {
        let mut state = self.state();
        state.compacted_through = state.next_event - 1;
        state.events.clear();
        state.entity_events.clear();
    }

    /// The `since` of every subscription made so far.
    #[must_use]
    pub fn subscriptions(&self) -> Vec<Option<i64>> {
        self.state().subscriptions.clone()
    }

    /// The `since` of every `entity.subscribeChanges` made so far.
    #[must_use]
    pub fn entity_subscriptions(&self) -> Vec<Option<i64>> {
        self.state().entity_subscriptions.clone()
    }

    /// How many avatar images have been fetched (`project.avatar` calls that found one).
    #[must_use]
    pub fn avatar_fetches(&self) -> usize {
        self.state().avatar_fetches
    }

    fn environment_of(state: &State) -> ot_client::Environment {
        let host_name = "Studio".to_owned();
        ot_client::Environment {
            name: state
                .environment_name
                .clone()
                .unwrap_or_else(|| host_name.clone()),
            host_name,
        }
    }

    /// Record `change` in the event log and tell every watcher, as the daemon does in the
    /// transaction of the write.
    fn publish(state: &mut State, change: Change) {
        let event = EntityChanged {
            event_id: state.next_event,
            change,
            at: UnixMillis::now(),
        };
        state.next_event += 1;
        state.entity_events.push(event);
        state.entity_watchers.retain(|w| w.send(event).is_ok());
    }

    /// A scope's worktree settings as the daemon has them.
    ///
    /// # Errors
    ///
    /// `NotFound` for a repository that does not exist.
    pub fn worktree_settings_now(&self, scope: SettingsScope) -> Fallible<WorktreeSettingsState> {
        worktree_state(&self.state(), scope)
    }

    /// Change a scope's worktree settings as another client (`ot`, another app) would: the same
    /// validation as the RPC, and a change event.
    ///
    /// # Errors
    ///
    /// `Invalid` for a value the daemon refuses, `NotFound` for a repository that does not exist.
    pub fn edit_worktree_settings(
        &self,
        scope: SettingsScope,
        patch: WorktreeSettingsPatch,
    ) -> Fallible<WorktreeSettingsState> {
        let mut state = self.state();
        let patch = patch
            .normalized()
            .map_err(|err| ClientFailure::new(FailureKind::Invalid, err.to_string()))?;
        worktree_state(&state, scope)?;
        match scope {
            SettingsScope::Global => state.worktree_global.apply(&patch),
            SettingsScope::Project(id) => own_row(&mut state.worktree_projects, id).apply(&patch),
            SettingsScope::Repository(id) => {
                own_row(&mut state.worktree_repositories, id).apply(&patch);
            }
        }
        state.worktree_writes += 1;
        Self::publish(&mut state, Change::WorktreeSettingsChanged(scope));
        worktree_state(&state, scope)
    }

    /// Clear a scope's worktree overrides as `settings.worktrees.reset` does.
    ///
    /// # Errors
    ///
    /// `NotFound` for a repository that does not exist.
    pub fn clear_worktree_settings(&self, scope: SettingsScope) -> Fallible<WorktreeSettingsState> {
        let mut state = self.state();
        worktree_state(&state, scope)?;
        match scope {
            SettingsScope::Global => state.worktree_global = WorktreeOverrides::default(),
            SettingsScope::Project(id) => state.worktree_projects.retain(|(p, _)| *p != id),
            SettingsScope::Repository(id) => {
                state.worktree_repositories.retain(|(r, _)| *r != id);
            }
        }
        state.worktree_writes += 1;
        Self::publish(&mut state, Change::WorktreeSettingsChanged(scope));
        worktree_state(&state, scope)
    }

    /// What the next cleanup previews will return.
    pub fn set_cleanup_preview(&self, entries: Vec<WorktreeCleanupEntry>) {
        self.state().cleanup_preview = entries;
    }

    /// What the next "Clean up now" passes return (and record in the log).
    pub fn set_cleanup_result(&self, entries: Vec<WorktreeCleanupEntry>) {
        self.state().cleanup_result = entries;
    }

    /// Seed the recorded cleanup decisions; `events` are in any order, ids are theirs.
    pub fn set_cleanup_log(&self, events: Vec<WorktreeCleanupEvent>) {
        let mut events = events;
        events.sort_by_key(|event| event.event_id);
        self.state().cleanup_log = events;
    }

    /// Run a cleanup pass for `scope`: the seeded result, recorded in the log.
    pub fn cleanup_now_now(&self, scope: SettingsScope) -> Fallible<Vec<WorktreeCleanupEntry>> {
        self.reach()?;
        let mut state = self.state();
        worktree_state(&state, scope)?;
        let entries: Vec<WorktreeCleanupEntry> = state
            .cleanup_result
            .iter()
            .filter(|entry| in_scope(&state, scope, entry))
            .cloned()
            .collect();
        for entry in &entries {
            let event_id = state.cleanup_log.last().map_or(1, |last| last.event_id + 1);
            state.cleanup_log.push(WorktreeCleanupEvent {
                event_id,
                at: UnixMillis::now(),
                entry: entry.clone(),
            });
        }
        Ok(entries)
    }

    /// A page of the recorded cleanup decisions, newest first.
    pub fn cleanup_log_now(
        &self,
        scope: SettingsScope,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> Fallible<Page<WorktreeCleanupEvent>> {
        self.reach()?;
        let before = after
            .map(|cursor| cursor.decode::<i64>().map(|(_, id)| id))
            .transpose()
            .map_err(|err| ClientFailure::new(FailureKind::Other, err.to_string()))?;
        let limit = cleanup_log_limit(limit) as usize;
        let state = self.state();
        worktree_state(&state, scope)?;
        let mut items: Vec<WorktreeCleanupEvent> = state
            .cleanup_log
            .iter()
            .rev()
            .filter(|event| in_scope(&state, scope, &event.entry))
            .filter(|event| before.is_none_or(|id| event.event_id < id))
            .take(limit + 1)
            .cloned()
            .collect();
        let next = (items.len() > limit).then(|| {
            items.truncate(limit);
            items.last().map(|last| Cursor::new(last.at, last.event_id))
        });
        Ok(Page {
            items,
            next: next.flatten(),
        })
    }

    /// How many worktree settings writes (`set` and `reset`) the daemon has answered.
    #[must_use]
    pub fn worktree_writes(&self) -> usize {
        self.state().worktree_writes
    }

    /// Register a repository, as `ot` or an agent would.
    pub fn add_repository(&self, name: &str, remote_url: Option<&str>) -> RepositoryId {
        let mut state = self.state();
        let repository = Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: remote_url.map(str::to_owned),
            default_branch: Some("main".to_owned()),
            created_at: UnixMillis::now(),
            updated_at: UnixMillis::now(),
            archived_at: None,
        };
        let id = repository.id;
        state.repositories.push(repository);
        Self::publish(&mut state, Change::RepositoryChanged(id));
        id
    }

    /// Register a primary checkout of `repository`.
    pub fn add_checkout(&self, repository_id: RepositoryId, path: &str, busy: bool) {
        self.add_checkout_of_kind(repository_id, CheckoutKind::Primary, path, busy);
    }

    /// Register a checkout of `repository` of `kind`, and return its id.
    pub fn add_checkout_of_kind(
        &self,
        repository_id: RepositoryId,
        kind: CheckoutKind,
        path: &str,
        busy: bool,
    ) -> CheckoutId {
        let mut state = self.state();
        let id = CheckoutId::new_v7();
        state.checkouts.push(Checkout {
            id,
            repository_id,
            kind,
            path: path.to_owned(),
            branch: Some("main".to_owned()),
            display_name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy,
            missing_since: None,
            created_at: UnixMillis::now(),
            updated_at: UnixMillis::now(),
        });
        Self::publish(&mut state, Change::RepositoryChanged(repository_id));
        id
    }

    /// Give `repository` `rows` rows of work-ledger history: it can only be archived.
    pub fn add_ledger_rows(&self, repository_id: RepositoryId, rows: u32) {
        self.state().ledger_rows.push((repository_id, rows));
    }

    /// Create a project linked to `repositories`, as `project.create` and `linkRepository` would.
    pub fn add_project(&self, name: &str, repositories: &[RepositoryId]) -> ProjectId {
        let mut state = self.state();
        let project = new_project(
            NewProject {
                name: name.to_owned(),
                ..NewProject::default()
            },
            ProjectId::new_v7(),
        );
        let id = project.id;
        state.projects.push(project);
        state
            .links
            .extend(repositories.iter().map(|repository| (id, *repository)));
        Self::publish(&mut state, Change::ProjectChanged(id));
        id
    }

    /// Point a plan at a project and repository directly, as an import would.
    pub fn set_plan_project(
        &self,
        plan_id: PlanId,
        project_id: Option<ProjectId>,
        repository_id: Option<RepositoryId>,
    ) {
        let mut state = self.state();
        if let Some(plan) = state.plans.iter_mut().find(|p| p.id == plan_id) {
            plan.project_id = project_id;
            plan.repository_id = repository_id.map(|r| r.to_string());
        }
    }

    /// The plan as the daemon has it.
    #[must_use]
    pub fn plan_now(&self, plan_id: PlanId) -> Option<Plan> {
        self.state().plans.iter().find(|p| p.id == plan_id).cloned()
    }

    /// The project as the daemon has it.
    #[must_use]
    pub fn project_now(&self, project_id: ProjectId) -> Option<ProjectSummary> {
        let state = self.state();
        summarize(&state, state.projects.iter().find(|p| p.id == project_id)?)
    }

    /// The repository as the daemon has it.
    #[must_use]
    pub fn repository_now(&self, repository_id: RepositoryId) -> Option<Repository> {
        self.state()
            .repositories
            .iter()
            .find(|r| r.id == repository_id)
            .cloned()
    }

    /// How many `plan.page` calls this daemon has answered.
    #[must_use]
    pub fn plan_page_calls(&self) -> usize {
        self.inner.plan_pages.load(Ordering::SeqCst)
    }

    /// How many `item.resolve` calls this daemon has answered.
    #[must_use]
    pub fn resolve_calls(&self) -> usize {
        self.inner.resolves.load(Ordering::SeqCst)
    }

    pub fn insert_plan(&self, plan: Plan, tasks: Vec<Task>) {
        let mut state = self.state();
        state.plans.push(plan);
        state.tasks.extend(tasks);
        state.plans.sort_by_key(|p| std::cmp::Reverse(p.created_at));
    }

    pub fn add_run(&self, run: PlanRun) {
        self.state().runs.insert(0, run);
    }

    /// Move a task to `status` and publish the change.
    pub fn set_task_status(&self, task_id: TaskId, status: WorkStatus) {
        let mut state = self.state();
        Self::move_task(&mut state, task_id, status);
    }

    fn move_task(state: &mut State, task_id: TaskId, status: WorkStatus) {
        let Some(task) = state.tasks.iter_mut().find(|t| t.id == task_id) else {
            return;
        };
        task.status = status;
        let event = TaskStatusChanged {
            event_id: state.next_event,
            task_id,
            plan_id: task.plan_id,
            status,
            at: UnixMillis::now(),
        };
        state.next_event += 1;
        state.events.push(event.clone());
        state.watchers.retain(|w| w.send(event.clone()).is_ok());
    }

    /// Leave a message on a plan, as the daemon has it (for tests and the demo).
    pub fn add_message(&self, message: PlanMessage) {
        self.state().messages.push(message);
    }

    /// Append one chunk of output to a plan.
    pub fn append_output(&self, plan_id: PlanId, task_id: Option<TaskId>, content: &str) {
        let mut state = self.state();
        Self::push_output(&mut state, plan_id, task_id, content);
    }

    fn push_output(state: &mut State, plan_id: PlanId, task_id: Option<TaskId>, content: &str) {
        let chunk = OutputChunk {
            id: state.next_output,
            plan_id,
            task_id,
            iteration: None,
            content: content.to_owned(),
            created_at: UnixMillis::now(),
        };
        state.next_output += 1;
        state.output.push(chunk);
    }

    /// Mark the chat's pull request at `url` merged, as otd's `pr_watch` does when the forge says
    /// so, and send the chat on the list stream (OT plan 700f39eb). A pull request already merged,
    /// or one the chat does not have, changes nothing.
    pub fn merge_chat_pull_request(&self, chat_id: ChatId, url: &str) {
        self.state().chat.mark_pull_request_merged(chat_id, url);
    }

    /// Mark a settled run's pull request merged at `url`, as otd's `pr_watch` does, and publish
    /// `PlanRunsChanged` for its plan. A run with no pull request number, or already merged,
    /// changes nothing.
    pub fn merge_run_pull_request(&self, run_id: RunId, url: &str) {
        let mut state = self.state();
        let Some(run) = state
            .runs
            .iter_mut()
            .find(|r| r.id == run_id && r.pr_number.is_some() && r.pr_merged_at.is_none())
        else {
            return;
        };
        run.pr_url = Some(url.to_owned());
        run.pr_merged_at = Some(UnixMillis::now());
        let plan_id = run.plan_id;
        Self::publish(&mut state, Change::PlanRunsChanged(plan_id));
    }

    /// End a run, as the executor would.
    pub fn settle_run(&self, run_id: RunId, status: RunStatus, reason: Option<&str>) {
        let mut state = self.state();
        Self::settle(&mut state, run_id, status, reason);
    }

    fn settle(state: &mut State, run_id: RunId, status: RunStatus, reason: Option<&str>) {
        let now = UnixMillis::now();
        if let Some(run) = state.runs.iter_mut().find(|r| r.id == run_id)
            && !run.status.is_settled()
        {
            run.status = status;
            run.settled_at = Some(now);
            run.updated_at = now;
            run.settled_reason = reason.map(str::to_owned);
            let plan_id = run.plan_id;
            if let Some(plan) = state.plans.iter_mut().find(|p| p.id == plan_id) {
                plan.status = match status {
                    RunStatus::Completed => WorkStatus::Completed,
                    _ => WorkStatus::Blocked,
                };
                plan.updated_at = now;
            }
        }
    }

    // ----- the simulated run -----

    fn start_simulated_run(
        &self,
        plan_id: PlanId,
        model: Option<String>,
        driver: Option<String>,
    ) -> Option<PlanRun> {
        let now = UnixMillis::now();
        let (run, tasks) = {
            let mut state = self.state();
            let plan = state.plans.iter_mut().find(|p| p.id == plan_id)?;
            plan.status = WorkStatus::InProgress;
            let title = plan.title.to_lowercase().replace(' ', "-");
            let run = PlanRun {
                id: RunId::new_v7(),
                plan_id,
                driver: driver.unwrap_or_else(|| "stub".to_owned()),
                model: model.or_else(|| Some("demo".to_owned())),
                branch: Some(format!("ot/{title}")),
                checkout: None,
                checkout_id: None,
                status: RunStatus::InProgress,
                attempts: 1,
                cancel_requested_at: None,
                last_heartbeat_at: Some(now),
                created_at: now,
                updated_at: now,
                settled_at: None,
                head_sha: None,
                pr_number: None,
                pr_url: None,
                pr_merged_at: None,
                settled_reason: None,
                base_branch: None,
                base_sha: None,
                recovered_at: None,
                loop_id: None,
                job_id: None,
                agent_account: None,
                session_models: Vec::new(),
                gate: None,
            };
            state.runs.insert(0, run.clone());
            let mut tasks: Vec<Task> = state
                .tasks
                .iter()
                .filter(|t| t.plan_id == plan_id)
                .cloned()
                .collect();
            tasks.sort_by_key(|t| t.sort_order);
            (run, tasks)
        };
        let daemon = self.clone();
        let handle = run.clone();
        tokio::spawn(async move { daemon.simulate(handle, tasks).await });
        Some(run)
    }

    async fn simulate(self, run: PlanRun, tasks: Vec<Task>) {
        let demo = self.inner.demo.clone();
        let per_batch = (demo.lines_per_second / 50).max(1);
        let batches = (demo.task_duration.as_millis() / 20).max(1);
        let mut line = 0_u64;
        for task in tasks.into_iter().filter(|t| !t.status.is_resolved()) {
            self.set_task_status(task.id, WorkStatus::InProgress);
            for _ in 0..batches {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let mut state = self.state();
                let cancelled = state
                    .runs
                    .iter()
                    .find(|r| r.id == run.id)
                    .is_some_and(|r| r.cancel_requested_at.is_some());
                if cancelled {
                    Self::move_task(&mut state, task.id, WorkStatus::Pending);
                    Self::settle(&mut state, run.id, RunStatus::Cancelled, None);
                    return;
                }
                for _ in 0..per_batch {
                    line += 1;
                    Self::push_output(&mut state, run.plan_id, Some(task.id), &demo_line(line));
                }
            }
            self.set_task_status(task.id, WorkStatus::Completed);
        }
        self.settle_run(run.id, RunStatus::Completed, None);
    }
}

fn demo_line(n: u64) -> String {
    const TOOLS: &[&str] = &["Read", "Edit", "Bash", "Grep", "Write"];
    let tool = TOOLS[usize::try_from(n % 5).unwrap_or(0)];
    format!(
        "{n:>6}  {tool:<5} crates/app-core/src/run_screen.rs — ok ({} ms)",
        n % 97
    )
}

/// The first 160 characters of a description, without its Markdown.
fn snippet(text: &str) -> String {
    ot_markdown::to_plain_text(&ot_markdown::parse(text))
        .replace('\n', " ")
        .chars()
        .take(160)
        .collect()
}

fn no_command_run() -> ClientFailure {
    ClientFailure::new(FailureKind::NotFound, "command run not found")
}

impl MemoryDaemon {
    /// Pin or archive a project through `mark`, and answer with it as the daemon does.
    fn mark_project(
        &self,
        id: ProjectId,
        mark: impl FnOnce(&mut Project),
    ) -> Fallible<ProjectSummary> {
        self.reach()?;
        let mut state = self.state();
        let project = state
            .projects
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| not_found("project"))?;
        mark(project);
        Self::publish(&mut state, Change::ProjectChanged(id));
        let state = &*state;
        state
            .projects
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| summarize(state, p))
            .ok_or_else(|| not_found("project"))
    }
}

impl AppClient for MemoryDaemon {
    async fn ping(&self) -> Fallible<()> {
        self.inner.pings.fetch_add(1, Ordering::SeqCst);
        self.reach()?;
        let failure = *self
            .inner
            .ping_failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        failure.map_or(Ok(()), |kind| Err(ClientFailure::new(kind, "no ping")))
    }

    async fn model_status(&self) -> Fallible<ModelStatus> {
        self.reach()?;
        Ok(self.state().model.status.clone())
    }

    async fn model_fetch(&self) -> Fallible<ModelFetchStart> {
        self.reach()?;
        self.model_fetch_now()
    }

    async fn model_fetch_cancel(&self) -> Fallible<ModelStatus> {
        self.reach()?;
        Ok(self.model_cancel_now())
    }

    async fn subscribe_model_fetch(&self) -> Fallible<ModelFetchStream> {
        self.reach()?;
        Ok(self.model_subscribe_now())
    }

    #[allow(clippy::too_many_arguments)]
    async fn plan_page(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        statuses: Option<Vec<WorkStatus>>,
        project_id: Option<ProjectId>,
        title: Option<String>,
        sort: Option<PlanSort>,
        no_project: bool,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<PlanPage> {
        self.reach()?;
        self.inner.plan_pages.fetch_add(1, Ordering::SeqCst);
        let sort = sort.unwrap_or_default();
        fn bad(err: impl std::fmt::Display) -> ClientFailure {
            ClientFailure::new(FailureKind::Other, err.to_string())
        }
        let limit = plan_page_limit(limit) as usize;
        let state = self.state();
        let needle = title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_lowercase);
        let matching: Vec<&Plan> = state
            .plans
            .iter()
            .filter(|p| project_id.is_none_or(|id| p.project_id == Some(id)))
            .filter(|p| !no_project || p.project_id.is_none())
            .filter(|p| {
                repository_id
                    .is_none_or(|id| p.repository_id.as_deref() == Some(id.to_string().as_str()))
            })
            .filter(|p| {
                needle
                    .as_ref()
                    .is_none_or(|n| p.title.to_lowercase().contains(n))
            })
            .collect();
        // The sort key of a plan, ascending for a title and descending for the times.
        let key = |p: &Plan| -> (String, i64, PlanId) {
            match sort {
                PlanSort::Created => (String::new(), p.created_at.0, p.id),
                PlanSort::Updated => (String::new(), p.updated_at.0, p.id),
                PlanSort::Title => (p.title.to_lowercase(), 0, p.id),
            }
        };
        let mut plans: Vec<&Plan> = matching
            .iter()
            .copied()
            .filter(|p| statuses.as_ref().is_none_or(|s| s.contains(&p.status)))
            .collect();
        match sort {
            PlanSort::Title => plans.sort_by_key(|p| key(p)),
            _ => plans.sort_by_key(|p| std::cmp::Reverse(key(p))),
        }
        if let Some(cursor) = after {
            let past: Box<dyn Fn(&Plan) -> bool> = match sort {
                PlanSort::Title => {
                    let (title, id) = cursor.decode_title::<PlanId>().map_err(bad)?;
                    let at = (title.to_lowercase(), 0, id);
                    Box::new(move |p| key(p) > at)
                }
                _ => {
                    let (at, id) = cursor.decode::<PlanId>().map_err(bad)?;
                    let at = (String::new(), at.0, id);
                    Box::new(move |p| key(p) < at)
                }
            };
            plans.retain(|p| past(p));
        }
        let next = (plans.len() > limit)
            .then(|| plans[limit - 1])
            .map(|p| match sort {
                PlanSort::Title => Cursor::for_title(&p.title, p.id),
                PlanSort::Created => Cursor::new(p.created_at, p.id),
                PlanSort::Updated => Cursor::new(p.updated_at, p.id),
            });
        plans.truncate(limit);
        let items = plans
            .into_iter()
            .map(|plan| {
                let mut tasks: Vec<&Task> = state
                    .tasks
                    .iter()
                    .filter(|t| t.plan_id == plan.id)
                    .collect();
                tasks.sort_by_key(|t| (t.sort_order, t.created_at, t.id));
                let latest_run = state
                    .runs
                    .iter()
                    .filter(|r| r.plan_id == plan.id)
                    .max_by_key(|r| (r.created_at, r.id))
                    .map(|r| PlanLatestRun {
                        status: r.status,
                        branch: r.branch.clone(),
                    });
                PlanListItem {
                    plan: plan.clone(),
                    tasks: tasks.iter().map(|t| (t.id, t.status)).collect(),
                    task_titles: tasks.iter().map(|t| t.title.clone()).collect(),
                    in_review: tasks
                        .iter()
                        .filter(|t| t.in_review())
                        .map(|t| t.id)
                        .collect(),
                    queued: None,
                    latest_run,
                }
            })
            .collect();
        let mut counts: Vec<(WorkStatus, u32)> = Vec::new();
        for plan in matching {
            match counts.iter_mut().find(|(s, _)| *s == plan.status) {
                Some((_, n)) => *n += 1,
                None => counts.push((plan.status, 1)),
            }
        }
        counts.sort_by_key(|(s, _)| s.as_str());
        Ok(PlanPage {
            page: Page { items, next },
            counts,
        })
    }

    async fn plan_get(&self, id: PlanId) -> Fallible<Option<Plan>> {
        self.reach()?;
        Ok(self.state().plans.iter().find(|p| p.id == id).cloned())
    }

    async fn resolve_items(&self, ids: Vec<Uuid>) -> Fallible<Vec<ResolvedItem>> {
        self.reach()?;
        self.inner.resolves.fetch_add(1, Ordering::SeqCst);
        let state = self.state();
        let mut seen = Vec::new();
        Ok(ids
            .into_iter()
            .filter(|id| {
                let fresh = !seen.contains(id);
                seen.push(*id);
                fresh
            })
            .filter_map(|id| {
                let kind = if let Some(plan) = state.plans.iter().find(|p| p.id.as_uuid() == id) {
                    ResolvedKind::Plan {
                        title: plan.title.clone(),
                        status: plan.status,
                    }
                } else {
                    let task = state.tasks.iter().find(|t| t.id.as_uuid() == id)?;
                    ResolvedKind::Task {
                        plan_id: task.plan_id,
                        title: task.title.clone(),
                        status: task.status,
                    }
                };
                Some(ResolvedItem { id, kind })
            })
            .collect())
    }

    async fn task_list_by_plan(&self, plan_id: PlanId) -> Fallible<Vec<Task>> {
        self.reach()?;
        if let Some((_, message)) = self
            .state()
            .refused_task_lists
            .iter()
            .find(|(id, _)| *id == plan_id)
        {
            return Err(ClientFailure::new(FailureKind::Other, message.clone()));
        }
        let mut tasks: Vec<Task> = self
            .state()
            .tasks
            .iter()
            .filter(|t| t.plan_id == plan_id)
            .cloned()
            .collect();
        tasks.sort_by_key(|t| (t.sort_order, t.created_at));
        Ok(tasks)
    }

    async fn run_list(&self, plan_id: PlanId) -> Fallible<Vec<PlanRun>> {
        self.reach()?;
        let mut runs: Vec<PlanRun> = self
            .state()
            .runs
            .iter()
            .filter(|r| r.plan_id == plan_id)
            .cloned()
            .collect();
        runs.sort_by_key(|r| std::cmp::Reverse(r.created_at));
        Ok(runs)
    }

    async fn run_get(&self, id: RunId) -> Fallible<Option<PlanRun>> {
        self.reach()?;
        Ok(self.state().runs.iter().find(|r| r.id == id).cloned())
    }

    async fn run_start(
        &self,
        plan_id: PlanId,
        model: Option<String>,
        driver: Option<String>,
    ) -> Fallible<PlanRun> {
        self.reach()?;
        {
            let state = self.state();
            if !state.plans.iter().any(|p| p.id == plan_id) {
                return Err(ClientFailure::new(FailureKind::NotFound, "plan not found"));
            }
            if let Some((_, conflict)) = state.refused_starts.iter().find(|(id, _)| *id == plan_id)
            {
                return Err(ClientFailure::conflict(conflict.clone()));
            }
            if state
                .runs
                .iter()
                .any(|r| r.plan_id == plan_id && !r.status.is_settled())
            {
                return Err(ClientFailure::new(
                    FailureKind::Other,
                    "a run of this plan is already in progress",
                ));
            }
        }
        self.start_simulated_run(plan_id, model, driver)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "plan not found"))
    }

    async fn run_request_cancel(&self, id: RunId) -> Fallible<PlanRun> {
        self.reach()?;
        let mut state = self.state();
        let run = state
            .runs
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "run not found"))?;
        if !run.status.is_settled() && run.cancel_requested_at.is_none() {
            run.cancel_requested_at = Some(UnixMillis::now());
        }
        Ok(run.clone())
    }

    async fn run_settle(
        &self,
        id: RunId,
        status: RunStatus,
        reason: Option<String>,
    ) -> Fallible<PlanRun> {
        self.reach()?;
        let mut state = self.state();
        Self::settle(&mut state, id, status, reason.as_deref());
        state
            .runs
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "run not found"))
    }

    async fn run_mark_recovered(&self, id: RunId, pr_number: i64) -> Fallible<RunSettled> {
        self.reach()?;
        let mut state = self.state();
        let now = UnixMillis::now();
        let run = state
            .runs
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "run not found"))?;
        let changed = run.status == RunStatus::Failed;
        if changed {
            // The failure stays as the reason; the run is completed with its pull request.
            run.status = RunStatus::Completed;
            run.pr_number = Some(pr_number);
            run.recovered_at = Some(now);
            run.updated_at = now;
        }
        let run = run.clone();
        if changed && let Some(plan) = state.plans.iter_mut().find(|p| p.id == run.plan_id) {
            plan.status = WorkStatus::Completed;
            plan.updated_at = now;
        }
        Ok(RunSettled { run, changed })
    }

    async fn output_list(
        &self,
        plan_id: PlanId,
        after: Option<i64>,
        limit: i64,
    ) -> Fallible<Vec<OutputChunk>> {
        self.reach()?;
        let after = after.unwrap_or(0);
        Ok(self
            .state()
            .output
            .iter()
            .filter(|c| c.plan_id == plan_id && c.id > after)
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    async fn task_screenshots(&self, task_id: TaskId) -> Fallible<Vec<WorkArtifact>> {
        self.reach()?;
        Ok(self
            .state()
            .screenshots
            .iter()
            .filter(|shot| shot.artifact.task_id == Some(task_id))
            .map(|shot| shot.artifact.clone())
            .collect())
    }

    async fn screenshot_get(&self, id: ArtifactId) -> Fallible<ScreenshotData> {
        self.reach()?;
        self.state()
            .screenshots
            .iter()
            .find(|shot| shot.artifact.id == id)
            .cloned()
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "no such screenshot"))
    }

    async fn task_output_list(
        &self,
        plan_id: PlanId,
        task_id: TaskId,
        limit: i64,
    ) -> Fallible<Vec<OutputChunk>> {
        self.reach()?;
        Ok(self
            .state()
            .output
            .iter()
            .filter(|c| c.plan_id == plan_id && c.task_id == Some(task_id))
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    async fn message_list(&self, plan_id: PlanId) -> Fallible<Vec<PlanMessage>> {
        self.reach()?;
        Ok(self
            .state()
            .messages
            .iter()
            .filter(|m| m.plan_id == plan_id)
            .cloned()
            .collect())
    }

    async fn task_changes(
        &self,
        id: TaskId,
        sha: Option<String>,
        _ignore_whitespace: bool,
    ) -> Fallible<TaskChanges> {
        self.reach()?;
        self.task_changes_now(id, sha)
    }

    async fn task_review_get(&self, id: TaskId) -> Fallible<TaskReview> {
        self.reach()?;
        let state = self.state();
        let mut comments = state.task_comments.clone();
        comments.retain(|c| c.task_id == id);
        Ok(TaskReview {
            comments,
            rounds: state
                .task_rounds
                .iter()
                .filter(|round| round.task_id == id)
                .cloned()
                .collect(),
            send_refusal: None,
        })
    }

    async fn task_review_add_comment(
        &self,
        id: TaskId,
        comment: NewTaskReviewComment,
    ) -> Fallible<TaskReviewComment> {
        self.reach()?;
        Ok(self.add_task_comment(id, comment))
    }

    async fn task_review_update_comment(
        &self,
        id: TaskReviewCommentId,
        body: String,
    ) -> Fallible<TaskReviewComment> {
        self.reach()?;
        let mut state = self.state();
        let comment = state
            .task_comments
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "comment not found"))?;
        comment.body = body;
        comment.updated_at = UnixMillis::now();
        let comment = comment.clone();
        Self::publish(&mut state, Change::TaskReviewChanged(comment.task_id));
        Ok(comment)
    }

    async fn task_review_delete_comment(&self, id: TaskReviewCommentId) -> Fallible<()> {
        self.reach()?;
        let mut state = self.state();
        let at = state
            .task_comments
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "comment not found"))?;
        let comment = state.task_comments.remove(at);
        Self::publish(&mut state, Change::TaskReviewChanged(comment.task_id));
        Ok(())
    }

    async fn task_review_send(&self, id: TaskId) -> Fallible<TaskReviewRound> {
        self.reach()?;
        self.send_task_review(id)
    }

    async fn task_review_approve(&self, id: TaskId) -> Fallible<Task> {
        self.reach()?;
        self.approve_task_review(id)
    }

    async fn task_set_status(&self, id: TaskId, status: WorkStatus) -> Fallible<Task> {
        self.reach()?;
        let mut state = self.state();
        Self::move_task(&mut state, id, status);
        state
            .tasks
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "task not found"))
    }

    async fn resolve_ids(&self, query: String, limit: Option<u32>) -> Fallible<Vec<IdMatch>> {
        self.reach()?;
        let Some(query) = IdQuery::parse(&query) else {
            return Ok(Vec::new());
        };
        let limit = usize::try_from(id_resolve_limit(limit)).unwrap_or(usize::MAX);
        let state = self.state();
        let mut plans: Vec<&Plan> = state.plans.iter().collect();
        plans.sort_by_key(|plan| std::cmp::Reverse(plan.updated_at));
        let mut tasks: Vec<&Task> = state.tasks.iter().collect();
        tasks.sort_by_key(|task| std::cmp::Reverse(task.updated_at));
        let plan_matches = plans.into_iter().filter_map(|plan| {
            Some(IdMatch::Plan {
                id: plan.id,
                title: plan.title.clone(),
                status: plan.status,
                matched: query.range_in(&plan.id.as_uuid())?,
            })
        });
        let task_matches = tasks.into_iter().filter_map(|task| {
            let plan = state.plans.iter().find(|plan| plan.id == task.plan_id)?;
            Some(IdMatch::Task {
                id: task.id,
                plan_id: task.plan_id,
                plan_title: plan.title.clone(),
                title: task.title.clone(),
                status: task.status,
                matched: query.range_in(&task.id.as_uuid())?,
            })
        });
        Ok(plan_matches.chain(task_matches).take(limit).collect())
    }

    async fn search_chats(
        &self,
        query: String,
        wait_for_model: bool,
        include_archived: bool,
    ) -> Fallible<SearchResults> {
        let mut results = self
            .search_query(query, wait_for_model, include_archived)
            .await?;
        results.hits.retain(|hit| hit.source == SearchSource::Chat);
        Ok(results)
    }

    async fn search_query(
        &self,
        query: String,
        _wait_for_model: bool,
        include_archived: bool,
    ) -> Fallible<SearchResults> {
        self.reach()?;
        let state = self.state();
        let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let matches = |text: &str| {
            let text = text.to_lowercase();
            !terms.is_empty() && terms.iter().all(|t| text.contains(t))
        };
        let mut hits = Vec::new();
        for plan in &state.plans {
            let description = plan.description.clone().unwrap_or_default();
            if matches(&format!("{} {description}", plan.title)) {
                hits.push((
                    SearchSource::Plan,
                    plan.id.to_string(),
                    Some(plan.id),
                    None,
                    plan.title.clone(),
                    snippet(&description),
                    false,
                ));
            }
        }
        for task in &state.tasks {
            let description = task.description.clone().unwrap_or_default();
            if matches(&format!("{} {description}", task.title)) {
                hits.push((
                    SearchSource::Task,
                    task.id.to_string(),
                    Some(task.plan_id),
                    Some(task.id),
                    task.title.clone(),
                    snippet(&description),
                    false,
                ));
            }
        }
        for note in &state.notes {
            if matches(&note.content) {
                hits.push((
                    SearchSource::Note,
                    note.id.to_string(),
                    None,
                    None,
                    snippet(&note.content),
                    snippet(&note.content),
                    false,
                ));
            }
        }
        for chat in state
            .chat
            .chats()
            .iter()
            .filter(|c| c.deleted_at.is_none() && (include_archived || c.archived_at.is_none()))
        {
            let prompts = state
                .chat
                .turns()
                .iter()
                .filter(|t| t.chat_id == chat.id)
                .map(|t| t.prompt.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            if matches(&format!("{} {prompts}", chat.title)) {
                hits.push((
                    SearchSource::Chat,
                    chat.id.to_string(),
                    None,
                    None,
                    chat.title.clone(),
                    snippet(&prompts),
                    chat.archived_at.is_some(),
                ));
            }
        }
        let hits = hits
            .into_iter()
            .enumerate()
            .map(
                |(rank, (source, id, plan_id, task_id, title, snippet, archived))| SearchHit {
                    source,
                    id,
                    plan_id,
                    task_id,
                    project_id: None,
                    title,
                    snippet,
                    matched: None,
                    archived,
                    score: 1.0 / (60.0 + rank as f64 + 1.0),
                    similarity: None,
                    text_rank: Some(rank as u32 + 1),
                    vector_rank: None,
                },
            )
            .collect();
        Ok(match &state.lexical_reason {
            Some(reason) => SearchResults {
                mode: SearchMode::Lexical,
                reason: Some(reason.clone()),
                model_loading: false,
                hits,
            },
            None => SearchResults {
                mode: SearchMode::Hybrid,
                reason: None,
                model_loading: false,
                hits,
            },
        })
    }

    async fn device_list(&self) -> Fallible<Vec<Device>> {
        self.reach()?;
        Ok(self.state().devices.clone())
    }

    async fn device_set_access(&self, id: DeviceId, preset: DevicePreset) -> Fallible<Device> {
        self.reach()?;
        let mut state = self.state();
        let device = state
            .devices
            .iter_mut()
            .find(|device| device.id == id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "device not found"))?;
        device.scopes = preset.scopes();
        Ok(device.clone())
    }

    async fn pairing_begin(&self, _preset: DevicePreset) -> Fallible<ot_client::PairingInvite> {
        self.reach()?;
        let mut state = self.state();
        if state.phone.listening.is_none() {
            return Err(ClientFailure::new(
                FailureKind::Other,
                "phone access is off: turn it on (`ot phone-access on`, or Settings) to pair phones",
            ));
        }
        state.pairing_codes += 1;
        let secret = format!("{:064x}", u128::from(state.pairing_codes));
        let fingerprint = "ab".repeat(32);
        Ok(ot_client::PairingInvite {
            payload: format!("ot-pair://{secret}/{fingerprint}?addr=192.168.1.20:7420"),
            expires_at: UnixMillis::now().plus_millis(5 * 60 * 1_000),
            fingerprint,
            addresses: vec!["192.168.1.20:7420".to_owned()],
        })
    }

    async fn worktree_settings(&self, scope: SettingsScope) -> Fallible<WorktreeSettingsState> {
        self.reach()?;
        self.worktree_settings_now(scope)
    }

    async fn set_worktree_settings(
        &self,
        scope: SettingsScope,
        patch: WorktreeSettingsPatch,
    ) -> Fallible<WorktreeSettingsState> {
        self.reach()?;
        self.edit_worktree_settings(scope, patch)
    }

    async fn reset_worktree_settings(
        &self,
        scope: SettingsScope,
    ) -> Fallible<WorktreeSettingsState> {
        self.reach()?;
        self.clear_worktree_settings(scope)
    }

    async fn worktree_cleanup_preview(
        &self,
        scope: SettingsScope,
    ) -> Fallible<Vec<WorktreeCleanupEntry>> {
        self.reach()?;
        let state = self.state();
        worktree_state(&state, scope)?;
        Ok(state.cleanup_preview.clone())
    }

    async fn worktree_cleanup_now(
        &self,
        scope: SettingsScope,
    ) -> Fallible<Vec<WorktreeCleanupEntry>> {
        self.cleanup_now_now(scope)
    }

    async fn worktree_cleanup_log(
        &self,
        scope: SettingsScope,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> Fallible<Page<WorktreeCleanupEvent>> {
        self.cleanup_log_now(scope, after, limit)
    }

    async fn pull_requests(
        &self,
        repository_id: RepositoryId,
        query: String,
    ) -> Fallible<Vec<ot_client::domain::RepositoryPullRequest>> {
        self.reach()?;
        self.pull_requests_now(repository_id, &query)
    }

    async fn pull_request_search(
        &self,
        _filter: ot_client::domain::PullRequestFilter,
        _sort: ot_client::domain::PullRequestSort,
        _order: ot_client::domain::PullRequestSortOrder,
        _cursor: Option<String>,
        _refresh: bool,
    ) -> Fallible<ot_client::domain::PullRequestSearch> {
        self.reach()?;
        Ok(ot_client::domain::PullRequestSearch::default())
    }

    async fn pull_request_detail(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
    ) -> Fallible<ot_client::domain::PullRequestDetail> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn pull_request_files(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
        _cursor: Option<String>,
    ) -> Fallible<ot_client::domain::PullRequestFilesPage> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn linked_pull_request_files(
        &self,
        _machine: String,
        _repository_id: RepositoryId,
        _number: u64,
        _cursor: Option<String>,
    ) -> Fallible<ot_client::domain::PullRequestFilesPage> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn pull_request_access(
        &self,
        _repository_id: RepositoryId,
    ) -> Fallible<ot_client::domain::ForgeAccess> {
        self.reach()?;
        Ok(ot_client::domain::ForgeAccess {
            signed_in: true,
            hint: None,
        })
    }

    async fn linked_pull_request(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
    ) -> Fallible<Option<crate::pull_request_route::LinkedPullRequest>> {
        Ok(None)
    }

    async fn linked_pull_request_write(
        &self,
        _machine: String,
        _repository_id: RepositoryId,
        _number: u64,
        _write: ot_client::domain::PullRequestWrite,
    ) -> Fallible<()> {
        Err(pull_pages_not_modelled())
    }

    async fn pull_request_capabilities(
        &self,
        _repository_id: RepositoryId,
    ) -> Fallible<ot_client::domain::PullRequestCapabilities> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn pull_request_ci(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
        _action: ot_client::domain::CiAction,
    ) -> Fallible<ot_client::domain::CiOutcome> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn pull_request_revert(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
    ) -> Fallible<ot_client::domain::RevertedPullRequest> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn pull_request_write(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
        _write: ot_client::domain::PullRequestWrite,
    ) -> Fallible<()> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn pull_request_guide(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
    ) -> Fallible<Option<ot_client::domain::ReviewGuide>> {
        self.reach()?;
        Ok(None)
    }

    async fn generate_pull_request_guide(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
    ) -> Fallible<ot_client::domain::ReviewGuide> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn pull_request_stack(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
    ) -> Fallible<Option<ot_client::domain::PullRequestStack>> {
        self.reach()?;
        Ok(None)
    }

    async fn pull_request_stack_action(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
        _action: crate::client::StackActionKind,
    ) -> Fallible<ot_client::domain::StackActionResult> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn pull_request_submit_review(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
        _verdict: ot_client::domain::ReviewVerdict,
        _body: Option<String>,
    ) -> Fallible<()> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn pull_request_views(&self) -> Fallible<Vec<ot_client::domain::SavedPullRequestView>> {
        self.reach()?;
        Ok(Vec::new())
    }

    async fn save_pull_request_view(
        &self,
        _id: Option<ot_client::domain::PullRequestViewId>,
        _name: String,
        _filter: ot_client::domain::PullRequestFilter,
        _sort: ot_client::domain::PullRequestSort,
        _order: ot_client::domain::PullRequestSortOrder,
    ) -> Fallible<ot_client::domain::SavedPullRequestView> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn delete_pull_request_view(
        &self,
        _id: ot_client::domain::PullRequestViewId,
    ) -> Fallible<()> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn reorder_pull_request_views(
        &self,
        _ids: Vec<ot_client::domain::PullRequestViewId>,
    ) -> Fallible<Vec<ot_client::domain::SavedPullRequestView>> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn pull_request_drafts(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
    ) -> Fallible<Vec<ot_client::domain::DraftReviewComment>> {
        self.reach()?;
        Ok(Vec::new())
    }

    async fn add_pull_request_draft(
        &self,
        _draft: ot_client::domain::NewDraftReviewComment,
    ) -> Fallible<ot_client::domain::DraftReviewComment> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn edit_pull_request_draft(
        &self,
        _id: ot_client::domain::DraftReviewCommentId,
        _body: String,
    ) -> Fallible<()> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn delete_pull_request_draft(
        &self,
        _id: ot_client::domain::DraftReviewCommentId,
    ) -> Fallible<()> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn pull_request_viewed(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
    ) -> Fallible<Vec<ot_client::domain::ViewedFile>> {
        self.reach()?;
        Ok(Vec::new())
    }

    async fn mark_pull_request_viewed(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
        _path: String,
        _hash: String,
    ) -> Fallible<ot_client::domain::ViewedFile> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn unmark_pull_request_viewed(
        &self,
        _repository_id: RepositoryId,
        _number: u64,
        _path: String,
    ) -> Fallible<bool> {
        self.reach()?;
        Err(pull_pages_not_modelled())
    }

    async fn issues_list(
        &self,
        repository_id: RepositoryId,
        filter: ot_client::domain::IssueFilter,
    ) -> Fallible<ot_client::IssueList> {
        self.reach()?;
        self.issues_list_now(repository_id, &filter)
    }

    async fn issues_get(
        &self,
        repository_id: RepositoryId,
        key: String,
    ) -> Fallible<ot_client::domain::Issue> {
        self.reach()?;
        self.issues_get_now(repository_id, &key)
    }

    async fn issues_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        body: String,
    ) -> Fallible<ot_client::domain::IssueComment> {
        self.reach()?;
        self.issues_comment_now(repository_id, &key, &body)
    }

    async fn issues_update(
        &self,
        repository_id: RepositoryId,
        key: String,
        title: Option<String>,
        body: Option<String>,
    ) -> Fallible<ot_client::domain::Issue> {
        self.reach()?;
        self.issues_update_now(repository_id, &key, title.as_deref(), body.as_deref())
    }

    async fn issues_update_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
        body: String,
    ) -> Fallible<ot_client::domain::IssueComment> {
        self.reach()?;
        self.issues_update_comment_now(repository_id, &key, &comment_id, &body)
    }

    async fn issues_delete_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
    ) -> Fallible<()> {
        self.reach()?;
        self.issues_delete_comment_now(repository_id, &key, &comment_id)
    }

    async fn issues_hide_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
        reason: ot_client::domain::HideReason,
    ) -> Fallible<ot_client::domain::IssueComment> {
        self.reach()?;
        self.issues_hide_comment_now(repository_id, &key, &comment_id, Some(reason))
    }

    async fn issues_unhide_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
    ) -> Fallible<ot_client::domain::IssueComment> {
        self.reach()?;
        self.issues_hide_comment_now(repository_id, &key, &comment_id, None)
    }

    async fn issues_pin(
        &self,
        repository_id: RepositoryId,
        key: String,
    ) -> Fallible<ot_client::domain::Issue> {
        self.reach()?;
        self.issues_pin_now(repository_id, &key, true)
    }

    async fn issues_unpin(
        &self,
        repository_id: RepositoryId,
        key: String,
    ) -> Fallible<ot_client::domain::Issue> {
        self.reach()?;
        self.issues_pin_now(repository_id, &key, false)
    }

    async fn issues_delete(&self, repository_id: RepositoryId, key: String) -> Fallible<()> {
        self.reach()?;
        self.issues_delete_now(repository_id, &key)
    }

    async fn issues_transitions(
        &self,
        repository_id: RepositoryId,
        key: String,
    ) -> Fallible<Vec<ot_client::domain::IssueTransition>> {
        self.reach()?;
        self.issues_transitions_now(repository_id, &key)
    }

    async fn issues_transition(
        &self,
        repository_id: RepositoryId,
        key: String,
        transition: String,
        reason: Option<ot_client::domain::IssueStateReason>,
        duplicate_of: Option<String>,
    ) -> Fallible<ot_client::domain::IssueSummary> {
        self.reach()?;
        self.issues_transition_now(
            repository_id,
            &key,
            &transition,
            reason,
            duplicate_of.as_deref(),
        )
    }

    async fn issues_labels(
        &self,
        repository_id: RepositoryId,
        _refresh: bool,
    ) -> Fallible<Vec<ot_client::domain::IssueLabel>> {
        self.reach()?;
        self.issues_labels_now(repository_id)
    }

    async fn issues_assignable_users(
        &self,
        repository_id: RepositoryId,
        _refresh: bool,
    ) -> Fallible<Vec<ot_client::domain::IssueUser>> {
        self.reach()?;
        self.issues_assignable_users_now(repository_id)
    }

    async fn issues_milestones(
        &self,
        repository_id: RepositoryId,
        _refresh: bool,
    ) -> Fallible<Vec<ot_client::domain::IssueMilestone>> {
        self.reach()?;
        self.issues_milestones_now(repository_id)
    }

    async fn issues_types(
        &self,
        repository_id: RepositoryId,
        _refresh: bool,
    ) -> Fallible<Vec<ot_client::domain::IssueType>> {
        self.reach()?;
        self.issues_types_now(repository_id)
    }

    async fn issues_set_assignees(
        &self,
        repository_id: RepositoryId,
        key: String,
        assignees: Vec<String>,
    ) -> Fallible<ot_client::domain::Issue> {
        self.reach()?;
        self.issues_set_assignees_now(repository_id, &key, &assignees)
    }

    async fn issues_set_labels(
        &self,
        repository_id: RepositoryId,
        key: String,
        labels: Vec<String>,
    ) -> Fallible<ot_client::domain::Issue> {
        self.reach()?;
        self.issues_set_labels_now(repository_id, &key, &labels)
    }

    async fn issues_set_type(
        &self,
        repository_id: RepositoryId,
        key: String,
        type_id: Option<String>,
    ) -> Fallible<ot_client::domain::Issue> {
        self.reach()?;
        self.issues_set_type_now(repository_id, &key, type_id.as_deref())
    }

    async fn issues_set_milestone(
        &self,
        repository_id: RepositoryId,
        key: String,
        milestone_id: Option<String>,
    ) -> Fallible<ot_client::domain::Issue> {
        self.reach()?;
        self.issues_set_milestone_now(repository_id, &key, milestone_id.as_deref())
    }

    async fn issues_priorities(
        &self,
        repository_id: RepositoryId,
        _refresh: bool,
    ) -> Fallible<Vec<ot_client::domain::IssuePriority>> {
        self.reach()?;
        self.issues_priorities_now(repository_id)
    }

    async fn issues_set_priority(
        &self,
        repository_id: RepositoryId,
        key: String,
        priority_id: Option<String>,
    ) -> Fallible<ot_client::domain::Issue> {
        self.reach()?;
        self.issues_set_priority_now(repository_id, &key, priority_id.as_deref())
    }

    async fn issues_counts(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::domain::IssueCounts> {
        self.reach()?;
        self.issues_counts_now(repository_id)
    }

    async fn issues_linked_work(
        &self,
        repository_id: RepositoryId,
        keys: Vec<String>,
    ) -> Fallible<Vec<ot_client::domain::LinkedWork>> {
        self.reach()?;
        self.issues_linked_work_now(repository_id, &keys)
    }

    async fn feedback_file(
        &self,
        feedback: ot_client::domain::NewFeedback,
    ) -> Fallible<ot_client::domain::FiledFeedback> {
        self.reach()?;
        if feedback.title.trim().is_empty() {
            return Err(ClientFailure::new(
                FailureKind::Invalid,
                "feedback needs a title",
            ));
        }
        Ok(ot_client::domain::FiledFeedback {
            number: 1,
            url: "https://github.com/OpenThrottle/apex/issues/1".to_owned(),
        })
    }

    async fn triage_prepare(
        &self,
        title: String,
        body: String,
        _driver: Option<String>,
    ) -> Fallible<ot_client::TriagePrepared> {
        self.reach()?;
        self.triage_prepare_now(&title, &body)
    }

    async fn issues_create(
        &self,
        repository_id: RepositoryId,
        issue: ot_client::domain::NewIssue,
    ) -> Fallible<ot_client::domain::IssueSummary> {
        self.reach()?;
        self.issues_create_now(repository_id, issue)
    }

    async fn issues_status(&self, scope: SettingsScope) -> Fallible<ot_client::IssuesStatus> {
        self.reach()?;
        self.issues_status_now(scope)
    }

    async fn issues_set_credential(
        &self,
        update: ot_client::IssueCredentialUpdate,
    ) -> Fallible<ot_client::IssueCredentialStatus> {
        self.reach()?;
        self.issues_set_credential_now(update)
    }

    async fn issues_clear_credential(
        &self,
        kind: ot_client::domain::IssueTrackerKind,
        site: Option<String>,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<ot_client::IssueCredentialStatus> {
        self.reach()?;
        self.issues_clear_credential_now(kind, site.as_deref(), repository_id)
    }

    async fn issues_linear_teams(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<Vec<ot_client::domain::LinearTeam>> {
        self.reach()?;
        self.issues_linear_teams_now(repository_id)
    }

    async fn issues_jira_projects(
        &self,
        scope: SettingsScope,
    ) -> Fallible<Vec<ot_client::domain::JiraProject>> {
        self.reach()?;
        self.issues_jira_projects_now(scope)
    }

    async fn source_control_status(
        &self,
        scope: SettingsScope,
        refresh: bool,
    ) -> Fallible<ot_client::SourceControlStatus> {
        self.reach()?;
        self.source_control_status_now(scope, refresh)
    }

    async fn settings_overrides(&self) -> Fallible<ot_client::SettingsOverrides> {
        self.reach()?;
        Ok(self.settings_overrides_now())
    }

    async fn inspect_setting(
        &self,
        setting: ot_client::domain::ScopedSetting,
        scope: SettingsScope,
    ) -> Fallible<ot_client::domain::SettingInspection> {
        self.reach()?;
        self.inspect_setting_now(setting, scope)
    }

    async fn clear_setting_overrides(
        &self,
        setting: ot_client::domain::ScopedSetting,
    ) -> Fallible<u32> {
        self.reach()?;
        Ok(self.clear_setting_overrides_now(setting))
    }

    async fn resolve_repository_setting(
        &self,
        repository_id: RepositoryId,
        key: ot_client::domain::SettingKey,
    ) -> Fallible<ot_client::domain::ResolvedSetting> {
        self.reach()?;
        self.resolve_repository_setting_now(repository_id, key)
    }

    async fn get_setting(
        &self,
        scope: SettingsScope,
        key: ot_client::domain::SettingKey,
    ) -> Fallible<ot_client::SettingEntry> {
        self.reach()?;
        self.get_setting_now(scope, key)
    }

    async fn login_shell(&self) -> Fallible<Option<String>> {
        self.reach()?;
        Ok(Some("/bin/zsh".to_owned()))
    }

    async fn set_setting(
        &self,
        scope: SettingsScope,
        key: ot_client::domain::SettingKey,
        value: serde_json::Value,
    ) -> Fallible<ot_client::SettingEntry> {
        self.reach()?;
        self.may_write_settings()?;
        self.set_setting_now(scope, key, &value)
    }

    async fn clear_setting(
        &self,
        scope: SettingsScope,
        key: ot_client::domain::SettingKey,
    ) -> Fallible<ot_client::SettingEntry> {
        self.reach()?;
        self.clear_setting_now(scope, key)
    }

    async fn set_forge_credential(
        &self,
        update: ot_client::ForgeCredentialUpdate,
    ) -> Fallible<ot_client::ForgeCredentialStatus> {
        self.reach()?;
        self.set_forge_credential_now(update)
    }

    async fn clear_forge_credential(
        &self,
        kind: ot_client::domain::ForgeKind,
        host: String,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<ot_client::ForgeCredentialStatus> {
        self.reach()?;
        self.clear_forge_credential_now(kind, host, repository_id)
    }

    async fn storage_summary(&self) -> Fallible<ot_client::StorageSummary> {
        self.reach()?;
        if let Some(next) = self.storage_summaries().pop_front() {
            return next;
        }
        let usage = ot_client::StorageUsage {
            worktree_bytes: 0,
            log_bytes: 0,
            capture_bytes: 0,
            ..AppClient::storage_usage(self).await?
        };
        Ok(ot_client::StorageSummary {
            usage,
            reclaim: None,
        })
    }

    async fn storage_usage(&self) -> Fallible<ot_client::StorageUsage> {
        self.reach()?;
        Ok(ot_client::StorageUsage {
            database_bytes: 48_234_496,
            wal_bytes: 4_194_304,
            free_bytes: 18_874_368,
            snapshot_bytes: 1_310_720,
            snapshot_count: 212,
            attachment_bytes: 9_437_184,
            worktree_bytes: 734_003_200,
            worktrees_capped: false,
            worktree_cache_bytes: 0,
            worktree_cache_capped: false,
            log_bytes: 2_202_010,
            capture_bytes: 41_943_040,
            captures_capped: false,
            retention: Some(self.retention_now()),
        })
    }

    async fn update_machine(
        &self,
        _machine: String,
        _track: String,
        report: Box<dyn Fn(crate::update_everything::MachineProgress) + Send + Sync>,
    ) {
        report(crate::update_everything::MachineProgress::Done(
            "Up to date".to_owned(),
        ));
    }

    async fn connect_machine(&self, machine: String) -> Fallible<Arc<Self>> {
        self.reach()?;
        let linked = self.inner.linked_daemons.lock();
        let linked = linked.unwrap_or_else(PoisonError::into_inner);
        let there = linked.get(&machine).cloned();
        let there = there.filter(|daemon| daemon.reach().is_ok());
        there
            .map(Arc::new)
            .ok_or_else(|| ClientFailure::unreachable(format!("{machine} did not answer")))
    }

    async fn push_update_track(&self, _machine: String, _track: String) -> Fallible<()> {
        self.reach()
    }

    async fn updates_status(&self) -> Fallible<ot_client::UpdateStatus> {
        self.reach()?;
        Ok(fixture_update_status())
    }

    async fn updates_check(&self, _track: Option<String>) -> Fallible<ot_client::UpdateStatus> {
        self.reach()?;
        Ok(fixture_update_status())
    }

    async fn updates_apply(&self, _now: bool) -> Fallible<ot_client::UpdateStatus> {
        self.reach()?;
        Ok(fixture_update_status())
    }

    async fn subscribe_host(&self) -> Fallible<crate::client::HostStream> {
        self.reach()?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let gb = 1024 * 1024 * 1024;
        let _ = tx.send(ot_client::HostStats {
            sampled_at: ot_client::domain::UnixMillis(0),
            memory: ot_client::HostMemory {
                total_bytes: 32 * gb,
                used_bytes: 20 * gb,
                available_bytes: 12 * gb,
                pressure: ot_client::MemoryPressure::Normal,
            },
            cpu: ot_client::HostCpu {
                cores: 10,
                usage_percent: 23.0,
                load1: 3.2,
                load5: 2.8,
                load15: 2.5,
            },
            disks: Vec::new(),
            runs: Vec::new(),
            gates: 0,
        });
        // Held open, as the daemon's stream is.
        std::mem::forget(tx);
        Ok(rx)
    }

    async fn subscribe_host_notices(&self) -> Fallible<crate::client::HostNoticesStream> {
        self.reach()?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        // Held open, as the daemon's stream is; the demo's machine is well.
        std::mem::forget(tx);
        Ok(rx)
    }

    async fn stop_host_run(&self, _pid: u32) -> Fallible<()> {
        self.reach()
    }

    async fn subscribe_updates(&self) -> Fallible<crate::client::UpdatesStream> {
        self.reach()?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = tx.send(fixture_update_status());
        // Held open, as the daemon's stream is.
        std::mem::forget(tx);
        Ok(rx)
    }

    async fn subscribe_themes(&self) -> Fallible<crate::client::ThemesStream> {
        self.reach()?;
        Ok(self.subscribe_themes_now())
    }

    async fn theme_read(&self, id: String) -> Fallible<ot_client::PublishedThemeFile> {
        self.reach()?;
        self.theme_read_now(&id)
    }

    async fn theme_image(&self, id: String, offset: u64) -> Fallible<ot_client::ThemeImageChunk> {
        self.reach()?;
        self.theme_image_now(&id, offset)
    }

    async fn log_dir(&self) -> Fallible<Option<String>> {
        self.reach()?;
        Ok(None)
    }

    // The demo daemon keeps no log, traces or processes of its own.
    async fn diagnostics_logs(&self, _query: ot_client::LogQuery) -> Fallible<ot_client::LogPage> {
        self.reach()?;
        Ok(ot_client::LogPage::default())
    }

    async fn subscribe_diagnostics_logs(
        &self,
        _follow: ot_client::LogFollow,
    ) -> Fallible<crate::client::LogStream> {
        self.reach()?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        // Held open, as the daemon's stream is.
        std::mem::forget(tx);
        Ok(rx)
    }

    async fn diagnostics_failures(
        &self,
        _range: ot_client::TimeRange,
    ) -> Fallible<ot_client::Failures> {
        self.reach()?;
        Ok(ot_client::Failures::default())
    }

    async fn diagnostics_traces(
        &self,
        _range: ot_client::TimeRange,
    ) -> Fallible<ot_client::TraceReport> {
        self.reach()?;
        Ok(ot_client::TraceReport::default())
    }

    async fn diagnostics_history(
        &self,
        _range: ot_client::TimeRange,
    ) -> Fallible<ot_client::ResourceHistory> {
        self.reach()?;
        Ok(ot_client::ResourceHistory::default())
    }

    async fn diagnostics_processes(&self) -> Fallible<ot_client::ProcessList> {
        self.reach()?;
        Ok(ot_client::ProcessList::default())
    }

    async fn diagnostics_stop_process(&self, _pid: u32, _started_at_ms: u64) -> Fallible<()> {
        self.reach()
    }

    async fn diagnostics_export_state(&self) -> Fallible<ot_client::TraceExportState> {
        self.reach()?;
        Ok(ot_client::TraceExportState::default())
    }

    async fn diagnostics_export_test(&self) -> Fallible<ot_client::TraceExportTest> {
        self.reach()?;
        Ok(ot_client::TraceExportTest::default())
    }

    async fn storage_retention_preview(
        &self,
        _key: ot_client::domain::SettingKey,
        value: serde_json::Value,
    ) -> Fallible<ot_client::RetentionPreview> {
        self.reach()?;
        // The demo's three recordings are 40 days old.
        let old = value.as_u64().is_some_and(|days| days < 40);
        Ok(ot_client::RetentionPreview {
            files: if old { 3 } else { 0 },
            bytes: if old { 41_943_040 } else { 0 },
        })
    }

    async fn storage_reclaim(&self) -> Fallible<ot_client::StorageReclaimed> {
        self.reach()?;
        if !self.storage_summaries().is_empty() {
            return Err(ClientFailure::new(FailureKind::TimedOut, "no answer"));
        }
        Ok(ot_client::StorageReclaimed {
            bytes_before: 52_428_800,
            bytes_after: 29_360_128,
            events_pruned: 120,
            attachments_deleted: 2,
        })
    }

    async fn automation_worktrees(&self) -> Fallible<Vec<ot_client::AutomationWorktree>> {
        self.reach()?;
        Ok(self.automation_worktrees_now())
    }

    async fn automation_worktree_sizes(
        &self,
        ids: Vec<ot_client::domain::CheckoutId>,
    ) -> Fallible<Vec<ot_client::AutomationWorktreeSize>> {
        self.reach()?;
        Ok(self.automation_worktree_sizes_now(&ids))
    }

    async fn remove_automation_worktrees(
        &self,
        ids: Vec<ot_client::domain::CheckoutId>,
        force: bool,
    ) -> Fallible<ot_client::WorktreeRemoval> {
        self.reach()?;
        Ok(self.remove_automation_worktrees_now(&ids, force))
    }

    async fn remove_clean_automation_worktrees(
        &self,
        automation: Option<ot_client::domain::AutomationId>,
    ) -> Fallible<ot_client::WorktreeRemoval> {
        self.reach()?;
        Ok(self.remove_clean_automation_worktrees_now(automation))
    }

    async fn prune_automation_branches(&self) -> Fallible<Vec<ot_client::PrunedBranch>> {
        self.reach()?;
        Ok(self.prune_automation_branches_now())
    }

    async fn mcp_list_servers(&self) -> Fallible<Vec<McpInstanceState>> {
        self.reach()?;
        Ok(self.mcp_list_now())
    }

    async fn mcp_list_catalog(&self) -> Fallible<Vec<McpCatalogEntry>> {
        self.reach()?;
        Ok(self.mcp_catalog_now())
    }

    async fn mcp_add_server(&self, instance: NewMcpInstance) -> Fallible<McpInstanceState> {
        self.reach()?;
        self.mcp_add_now(instance)
    }

    async fn mcp_update_server(
        &self,
        instance: McpInstanceRef,
        patch: McpInstancePatch,
    ) -> Fallible<McpInstanceState> {
        self.reach()?;
        self.mcp_update_now(instance, patch)
    }

    async fn mcp_save_secret(
        &self,
        instance: McpInstanceRef,
        field: McpField,
        value: String,
    ) -> Fallible<McpSecretSaved> {
        self.reach()?;
        self.mcp_set_secret_now(instance, field, &value)
    }

    async fn mcp_remove_server(&self, instance: McpInstanceRef) -> Fallible<()> {
        self.reach()?;
        self.mcp_remove_now(instance)
    }

    async fn mcp_set_server_enabled(
        &self,
        instance: McpInstanceRef,
        scope: McpScope,
        enabled: Option<bool>,
    ) -> Fallible<McpInstanceState> {
        self.reach()?;
        self.mcp_set_enabled_now(instance, scope, enabled)
    }

    async fn mcp_start_sign_in(&self, instance: McpInstanceRef) -> Fallible<McpOAuthStarted> {
        self.reach()?;
        self.mcp_oauth_start_now(instance)
    }

    async fn mcp_sign_out(&self, instance: McpInstanceRef) -> Fallible<McpInstanceState> {
        self.reach()?;
        self.mcp_oauth_sign_out_now(instance)
    }

    async fn mcp_set_oauth_client(
        &self,
        instance: McpInstanceRef,
        client_id: Option<String>,
        client_secret: Option<String>,
    ) -> Fallible<McpInstanceState> {
        self.reach()?;
        self.mcp_oauth_client_now(instance, client_id, client_secret.as_deref())
    }

    async fn mcp_import_scan(&self, repository: RepositoryId) -> Fallible<McpImportScan> {
        self.reach()?;
        self.mcp_import_scan_now(repository)
    }

    async fn mcp_find_duplicates(&self) -> Fallible<McpDuplicates> {
        self.reach()?;
        // The pretend machine never has copies.
        Ok(McpDuplicates::default())
    }

    async fn mcp_merge_duplicates(&self) -> Fallible<McpDuplicates> {
        self.reach()?;
        Ok(McpDuplicates::default())
    }

    async fn mcp_import_servers(
        &self,
        repository: RepositoryId,
        picks: Vec<McpImportPick>,
    ) -> Fallible<Vec<McpImported>> {
        self.reach()?;
        self.mcp_import_now(repository, picks)
    }

    async fn mcp_set_repository_transport(
        &self,
        instance: McpInstanceRef,
        repository: RepositoryId,
        transport: Option<ot_client::domain::McpTransport>,
    ) -> Fallible<McpInstanceState> {
        self.reach()?;
        self.mcp_set_repository_transport_now(instance, repository, transport)
    }

    async fn skills_list(&self) -> Fallible<Vec<ot_client::domain::SkillVisibility>> {
        self.reach()?;
        Ok(self.skills_now())
    }

    async fn skills_catalog(&self) -> Fallible<ot_client::SkillCatalog> {
        self.reach()?;
        Ok(self.skill_catalog_now())
    }

    async fn skills_compare_copies(
        &self,
        name: String,
        from: String,
        to: String,
        file: String,
    ) -> Fallible<ot_client::SkillFileComparison> {
        self.reach()?;
        skills::compare_copies(name, from, to, file)
    }

    async fn skills_set_hidden(
        &self,
        name: ot_client::domain::SkillName,
        scope: ot_client::domain::SkillScope,
        hidden: Option<bool>,
    ) -> Fallible<Vec<ot_client::domain::SkillVisibility>> {
        self.reach()?;
        self.skills_set_hidden_now(name, scope, hidden)
    }

    async fn phone_access(&self) -> Fallible<PhoneAccess> {
        self.reach()?;
        Ok(self.state().phone.clone())
    }

    async fn relay_access(&self) -> Fallible<ot_client::RelayAccess> {
        self.reach()?;
        Ok(self.state().relay.clone())
    }

    async fn set_relay(&self, update: ot_client::RelayUpdate) -> Fallible<ot_client::RelayAccess> {
        self.reach()?;
        let mut state = self.state();
        if let Some(url) = update.url {
            state.relay.url = url;
        }
        if let Some(enabled) = update.enabled {
            state.relay.enabled = enabled;
        }
        state.relay.connected = state.relay.enabled;
        Ok(state.relay.clone())
    }

    async fn set_phone_access(&self, update: PhoneAccessUpdate) -> Fallible<PhoneAccess> {
        self.reach()?;
        let mut state = self.state();
        if let Some(reason) = state.phone_refusal.clone() {
            return Err(ClientFailure::new(FailureKind::Forbidden, reason));
        }
        apply_phone_access(&mut state.phone, &update);
        Ok(state.phone.clone())
    }

    // The demo daemon has no agent CLIs whose lists could be changed.
    async fn agent_models(&self) -> Fallible<Vec<ot_client::domain::AgentModels>> {
        Ok(Vec::new())
    }

    async fn save_agent_model(
        &self,
        _driver: String,
        _id: String,
        _name: Option<String>,
        _context_window: Option<u64>,
    ) -> Fallible<Vec<ot_client::domain::AgentModels>> {
        Ok(Vec::new())
    }

    async fn remove_agent_model(
        &self,
        _driver: String,
        _id: String,
    ) -> Fallible<Vec<ot_client::domain::AgentModels>> {
        Ok(Vec::new())
    }

    async fn textgen(&self) -> Fallible<ot_client::TextGenState> {
        self.reach()?;
        Ok(self.state().textgen.clone())
    }

    async fn set_textgen(
        &self,
        update: ot_client::TextGenUpdate,
    ) -> Fallible<ot_client::TextGenState> {
        self.reach()?;
        let mut state = self.state();
        if let Some(key) = update.key
            && let Some(provider) = state
                .textgen
                .providers
                .iter_mut()
                .find(|p| p.id == key.provider)
        {
            provider.key_reference = key.key.clone().filter(|key| is_reference(key));
            provider.has_key = key.key.is_some_and(|k| !k.trim().is_empty());
        }
        if let Some(config) = update.config {
            state.textgen.active = match config.mode {
                ot_client::TextGenMode::Off => None,
                _ => Some("demo · fast".to_owned()),
            };
            state.textgen.config = config;
        }
        Ok(state.textgen.clone())
    }

    async fn test_textgen(
        &self,
        config: ot_client::TextGenConfig,
    ) -> Fallible<ot_client::TextGenTest> {
        self.reach()?;
        Ok(match config.mode {
            ot_client::TextGenMode::Off => ot_client::TextGenTest {
                error: Some("text generation is off".to_owned()),
                ..ot_client::TextGenTest::default()
            },
            _ => ot_client::TextGenTest {
                generator: "demo · fast".to_owned(),
                output: Some("Moved data folder".to_owned()),
                error: None,
                elapsed_ms: 400,
            },
        })
    }

    async fn agent_clients(&self) -> Fallible<Vec<ot_client::domain::AgentClient>> {
        self.reach()?;
        Ok(self.state().agent_clients.clone())
    }

    async fn agent_client_issuer(&self) -> Fallible<Option<String>> {
        self.reach()?;
        Ok(Some("http://127.0.0.1:7421".to_owned()))
    }

    async fn issue_agent_client(
        &self,
        client: ot_client::NewAgentClient,
    ) -> Fallible<ot_client::IssuedAgentClient> {
        self.reach()?;
        let now = UnixMillis::now();
        let made = ot_client::domain::AgentClient {
            id: ot_client::domain::AgentClientId::new_v7(),
            name: client.name,
            kind: client.kind,
            tier: client.tier,
            created_at: now,
            issued_at: now,
            last_used_at: None,
            expires_at: ot_client::domain::AgentClient::expiry(now, None),
        };
        self.state().agent_clients.push(made.clone());
        Ok(ot_client::IssuedAgentClient {
            token: demo_agent_token(made.id),
            client: made,
        })
    }

    async fn set_agent_client_tier(
        &self,
        id: ot_client::domain::AgentClientId,
        tier: ot_client::domain::AgentTier,
    ) -> Fallible<ot_client::domain::AgentClient> {
        self.reach()?;
        let mut state = self.state();
        let client = state
            .agent_clients
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "agent client not found"))?;
        client.tier = tier;
        Ok(client.clone())
    }

    async fn renew_agent_client(
        &self,
        id: ot_client::domain::AgentClientId,
    ) -> Fallible<ot_client::IssuedAgentClient> {
        self.reach()?;
        let mut state = self.state();
        let client = state
            .agent_clients
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "agent client not found"))?;
        let now = UnixMillis::now();
        client.issued_at = now;
        client.last_used_at = None;
        client.expires_at = ot_client::domain::AgentClient::expiry(now, None);
        Ok(ot_client::IssuedAgentClient {
            token: demo_agent_token(id),
            client: client.clone(),
        })
    }

    async fn revoke_agent_client(&self, id: ot_client::domain::AgentClientId) -> Fallible<()> {
        self.reach()?;
        self.state().agent_clients.retain(|c| c.id != id);
        Ok(())
    }

    async fn browser_status(&self) -> Fallible<ot_client::BrowserStatus> {
        self.reach()?;
        Ok(demo_browser_status(&self.state()))
    }

    async fn browser_profile_status(
        &self,
        id: ot_client::domain::BrowserProfileId,
    ) -> Fallible<ot_client::BrowserStatus> {
        self.reach()?;
        let state = self.state();
        let index = demo_profile_index(&state, Some(id))?;
        Ok(demo_profile_status(&state, index))
    }

    async fn open_browser(
        &self,
        profile: Option<ot_client::domain::BrowserProfileId>,
    ) -> Fallible<ot_client::BrowserOpened> {
        self.reach()?;
        let mut state = self.state();
        if !state.browser.installed {
            return Err(bad_browser(
                "no Chromium-based browser is installed: install Google Chrome, Chromium, Microsoft Edge or Brave",
            ));
        }
        let index = demo_profile_index(&state, profile)?;
        let new_window = demo_profile_running(&state, index);
        if state.browser_profiles[index].original {
            state.browser.running = true;
        } else {
            state.browser_profiles[index].running = true;
        }
        Ok(ot_client::BrowserOpened {
            new_window,
            status: demo_profile_status(&state, index),
        })
    }

    async fn clear_browser_profile(
        &self,
        profile: Option<ot_client::domain::BrowserProfileId>,
    ) -> Fallible<ot_client::BrowserStatus> {
        self.reach()?;
        let state = self.state();
        let index = demo_profile_index(&state, profile)?;
        if demo_profile_running(&state, index) {
            return Err(bad_browser(
                "the browser is running on this profile: quit it, then try again",
            ));
        }
        Ok(demo_profile_status(&state, index))
    }

    async fn browser_profiles(&self) -> Fallible<Vec<ot_client::BrowserProfile>> {
        self.reach()?;
        Ok(demo_profiles(&self.state()))
    }

    async fn change_browser_profile(
        &self,
        change: crate::client::BrowserProfileChange,
    ) -> Fallible<Vec<ot_client::BrowserProfile>> {
        use crate::client::BrowserProfileChange as Change;
        self.reach()?;
        let mut state = self.state();
        let taken =
            |state: &State, name: &str, except: Option<ot_client::domain::BrowserProfileId>| {
                let name = name.trim();
                if name.is_empty() {
                    return Err(bad_browser("a profile needs a name"));
                }
                if state
                    .browser_profiles
                    .iter()
                    .any(|p| Some(p.id) != except && p.name.eq_ignore_ascii_case(name))
                {
                    return Err(bad_browser(&format!(
                        "a profile named \"{name}\" already exists"
                    )));
                }
                Ok(name.to_owned())
            };
        match change {
            Change::Create { name } => {
                let name = taken(&state, &name, None)?;
                state.browser_profiles.push(DemoProfile {
                    id: ot_client::domain::BrowserProfileId::new_v7(),
                    name,
                    is_default: false,
                    original: false,
                    running: false,
                });
            }
            Change::Rename { id, name } => {
                let name = taken(&state, &name, Some(id))?;
                let index = demo_profile_index(&state, Some(id))?;
                state.browser_profiles[index].name = name;
            }
            Change::SetDefault { id } => {
                demo_profile_index(&state, Some(id))?;
                for profile in &mut state.browser_profiles {
                    profile.is_default = profile.id == id;
                }
            }
            Change::Delete { id } => {
                let index = demo_profile_index(&state, Some(id))?;
                if state.browser_profiles[index].is_default {
                    return Err(bad_browser("the default profile cannot be deleted"));
                }
                state.browser_profiles.remove(index);
            }
        }
        Ok(demo_profiles(&state))
    }

    async fn session_import_scan(&self) -> Fallible<ot_client::SessionImportScan> {
        self.reach()?;
        // The demo has no agent folders: a few made-up rows show the picker.
        let row = |path: &str, name: Option<&str>, kind, sessions: u32, preselected| {
            ot_client::SessionImportRow {
                kind,
                path: path.to_owned(),
                repository_name: name.map(str::to_owned),
                registered: name.is_some(),
                sources: vec![ot_client::SessionImportSourceCount {
                    source: "claude".to_owned(),
                    sessions,
                }],
                sessions,
                new_sessions: sessions,
                resumable: sessions,
                history_only: 0,
                subfolder: 0,
                recent: if preselected { sessions } else { 0 },
                last_active: Some(ot_client::domain::UnixMillis(1_700_000_000_000)),
                preselected,
            }
        };
        Ok(ot_client::SessionImportScan {
            rows: vec![row(
                "/Users/demo/work/demo",
                Some("demo"),
                ot_client::SessionImportRowKind::Repository,
                4,
                true,
            )],
            unimported: 4,
            has_unimported: true,
            ..ot_client::SessionImportScan::default()
        })
    }

    async fn session_import_start(
        &self,
        _request: ot_client::SessionImportRequest,
    ) -> Fallible<ot_client::SessionImportProgress> {
        self.reach()?;
        Ok(ot_client::SessionImportProgress {
            state: ot_client::SessionImportState::Done,
            ..ot_client::SessionImportProgress::default()
        })
    }

    async fn session_import_progress(&self) -> Fallible<ot_client::SessionImportProgress> {
        self.reach()?;
        Ok(ot_client::SessionImportProgress::default())
    }

    async fn session_import_cancel(&self) -> Fallible<ot_client::SessionImportProgress> {
        self.reach()?;
        Ok(ot_client::SessionImportProgress::default())
    }

    async fn session_import_dismiss_card(&self) -> Fallible<()> {
        self.reach()
    }

    async fn browser_import_sources(&self) -> Fallible<Vec<ot_client::BrowserImportSource>> {
        self.reach()?;
        // The demo has one browser to import from, with a few made-up sites: no real browser is read.
        Ok(vec![ot_client::BrowserImportSource {
            browser: "firefox".to_owned(),
            browser_name: "Firefox".to_owned(),
            profile: "demo.default".to_owned(),
            profile_name: "default".to_owned(),
        }])
    }

    async fn browser_import_sites(
        &self,
        browser: String,
        profile: String,
    ) -> Fallible<ot_client::BrowserImportSites> {
        self.reach()?;
        if browser != "firefox" || profile != "demo.default" {
            return Err(ClientFailure::new(
                FailureKind::NotFound,
                format!("browser profile {browser}/{profile} not found"),
            ));
        }
        Ok(ot_client::BrowserImportSites {
            sites: DEMO_IMPORT_SITES
                .iter()
                .map(|(host, cookies)| ot_client::BrowserImportSite {
                    host: (*host).to_owned(),
                    cookies: *cookies,
                })
                .collect(),
            needs_full_disk_access: false,
        })
    }

    async fn browser_import_cookies(
        &self,
        profile: ot_client::domain::BrowserProfileId,
        browser: String,
        source_profile: String,
        hosts: Vec<String>,
    ) -> Fallible<ot_client::BrowserImported> {
        let sites = self.browser_import_sites(browser, source_profile).await?;
        let mut state = self.state();
        let index = demo_profile_index(&state, Some(profile))?;
        state.browser_profiles[index].running = true;
        let copied = sites
            .sites
            .iter()
            .filter(|site| hosts.contains(&site.host))
            .map(|site| site.cookies)
            .sum();
        Ok(ot_client::BrowserImported { copied, skipped: 0 })
    }

    async fn create_browser_page(&self) -> Fallible<ChatId> {
        self.reach()?;
        Ok(ChatId::new_v7())
    }

    async fn remove_browser_page(&self, page_id: ChatId) -> Fallible<bool> {
        self.reach()?;
        let mut state = self.state();
        let before = state.browser_tabs.len();
        state.browser_tabs.retain(|tab| tab.chat_id != page_id);
        Ok(state.browser_tabs.len() != before)
    }

    async fn subscribe_browser_tabs(
        &self,
        chat_id: ChatId,
    ) -> Fallible<crate::client::BrowserTabsStream> {
        self.reach()?;
        let (tx, rx) = mpsc::unbounded_channel();
        let _sent = tx.send(demo_browser_tabs(&self.state(), chat_id));
        Ok(rx)
    }

    async fn stream_browser_tab(
        &self,
        tab_id: ot_client::domain::BrowserTabId,
        _viewport: ot_client::BrowserViewport,
    ) -> Fallible<crate::client::BrowserTabStreamItems> {
        self.reach()?;
        let state = self.state();
        let Some(tab) = state.browser_tabs.iter().find(|tab| tab.id == tab_id) else {
            return Err(ClientFailure::new(FailureKind::NotFound, "no such tab"));
        };
        // The demo opens no browser: the tab is attached, with its address, and never draws.
        let (tx, rx) = mpsc::unbounded_channel();
        let _sent = tx.send(ot_client::BrowserTabStream::Attached { viewer: 1 });
        let _sent = tx.send(ot_client::BrowserTabStream::State {
            url: tab.url.clone(),
            title: tab.title.clone(),
            live: ot_client::BrowserTabLive::default(),
        });
        Ok(rx)
    }

    // The demo's machine has no devices.
    async fn secrets_status(&self) -> Fallible<ot_client::OnePasswordStatus> {
        self.reach()?;
        Ok(ot_client::OnePasswordStatus::default())
    }

    async fn set_secrets(
        &self,
        update: ot_client::OnePasswordUpdate,
    ) -> Fallible<ot_client::OnePasswordStatus> {
        self.reach()?;
        Ok(ot_client::OnePasswordStatus {
            config: update.config.unwrap_or_default(),
            ..ot_client::OnePasswordStatus::default()
        })
    }

    async fn refresh_secrets(&self) -> Fallible<ot_client::OnePasswordStatus> {
        self.secrets_status().await
    }

    async fn check_secret_reference(&self, _reference: String) -> Fallible<ot_client::SecretCheck> {
        self.reach()?;
        Ok(ot_client::SecretCheck {
            ok: true,
            error: None,
            problem: None,
        })
    }

    async fn devices_status(&self) -> Fallible<ot_client::HostDevicesStatus> {
        self.reach()?;
        Ok(ot_client::HostDevicesStatus::default())
    }

    async fn device_sources(&self) -> Fallible<Vec<ot_client::HostDeviceSource>> {
        self.reach()?;
        Ok(Vec::new())
    }

    async fn test_device_source(
        &self,
        _target: String,
    ) -> Fallible<Vec<ot_client::HostDeviceSourceCheck>> {
        self.reach()?;
        Err(ClientFailure::new(
            FailureKind::Invalid,
            "The demo reaches no other machine",
        ))
    }

    async fn add_device_source(&self, _target: String) -> Fallible<ot_client::HostDeviceSource> {
        self.reach()?;
        Err(ClientFailure::new(
            FailureKind::Invalid,
            "The demo reaches no other machine",
        ))
    }

    async fn remove_device_source(&self, _target: String) -> Fallible<()> {
        self.reach()
    }

    async fn device_versions(&self) -> Fallible<Vec<ot_client::HostDeviceVersions>> {
        self.reach()?;
        Ok(Vec::new())
    }

    async fn update_device_helper(
        &self,
        _place: crate::devices_settings::DeviceHelperPlace,
    ) -> Fallible<bool> {
        self.reach()?;
        Ok(true)
    }

    async fn devices(&self) -> Fallible<Vec<ot_client::HostDevice>> {
        self.reach()?;
        Ok(Vec::new())
    }

    async fn stream_device(
        &self,
        _device_id: String,
        _size: ot_client::HostDeviceSize,
    ) -> Fallible<crate::client::DeviceStreamItems> {
        self.reach()?;
        Err(ClientFailure::new(FailureKind::NotFound, "no such device"))
    }

    async fn subscribe_device_tabs(
        &self,
        chat_id: ChatId,
    ) -> Fallible<crate::client::DeviceTabsStream> {
        self.reach()?;
        let (tx, rx) = mpsc::unbounded_channel();
        let _sent = tx.send(ot_client::HostDeviceTabs {
            chat_id,
            tabs: Vec::new(),
        });
        Ok(rx)
    }

    async fn device_call(
        &self,
        _call: crate::client::DeviceCall,
    ) -> Fallible<crate::client::DeviceAnswer> {
        self.reach()?;
        Err(ClientFailure::new(FailureKind::NotFound, "no such device"))
    }

    async fn subscribe_agent_tabs(
        &self,
        owner: ot_client::BrowserAgentOwner,
    ) -> Fallible<crate::client::AgentTabsStream> {
        self.reach()?;
        // The demo runs no agent: no tab is ever an agent's.
        let (tx, rx) = mpsc::unbounded_channel();
        let _sent = tx.send(ot_client::BrowserAgentTabs {
            owner,
            tabs: Vec::new(),
        });
        Ok(rx)
    }

    async fn stream_agent_tab(
        &self,
        _owner: ot_client::BrowserAgentOwner,
        _target_id: String,
        _viewport: ot_client::BrowserViewport,
    ) -> Fallible<crate::client::BrowserTabStreamItems> {
        self.reach()?;
        Err(ClientFailure::new(
            FailureKind::NotFound,
            "no such agent browser tab",
        ))
    }

    async fn resize_agent_tab(
        &self,
        _viewer: u64,
        _viewport: ot_client::BrowserViewport,
    ) -> Fallible<()> {
        self.reach()?;
        Err(ClientFailure::new(
            FailureKind::NotFound,
            "no such agent browser tab stream",
        ))
    }

    async fn agent_tab_call(&self, _call: crate::client::AgentTabCall) -> Fallible<()> {
        self.reach()?;
        // The demo runs no agent, so it has no agent tab to take.
        Err(ClientFailure::new(
            FailureKind::NotFound,
            "no such agent browser tab",
        ))
    }

    async fn browser_tab_call(
        &self,
        call: crate::client::BrowserTabCall,
    ) -> Fallible<crate::client::BrowserTabAnswer> {
        use crate::client::{BrowserTabAnswer, BrowserTabCall};
        self.reach()?;
        let mut state = self.state();
        let (call, revealed) = match call {
            BrowserTabCall::List { chat_id } => {
                return Ok(BrowserTabAnswer::Tabs(demo_browser_tabs(&state, chat_id)));
            }
            BrowserTabCall::Reveal {
                chat_id,
                url,
                reload,
            } => {
                let listed = demo_browser_tabs(&state, chat_id);
                match crate::browser_pane::tab_showing(&listed.tabs, &url) {
                    Some(tab_id) => (BrowserTabCall::Select { tab_id }, Some(reload)),
                    None => (BrowserTabCall::Open { chat_id, url }, None),
                }
            }
            call => (call, None),
        };
        let tabs = &mut state.browser_tabs;
        let chat_of = |tabs: &[ot_client::BrowserTab], tab_id| {
            tabs.iter()
                .find(|tab: &&ot_client::BrowserTab| tab.id == tab_id)
                .map(|tab| tab.chat_id)
                .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "no such tab"))
        };
        match call {
            BrowserTabCall::Open { chat_id, url } => {
                for tab in tabs.iter_mut().filter(|tab| tab.chat_id == chat_id) {
                    tab.selected = false;
                }
                let tab = ot_client::BrowserTab {
                    id: ot_client::domain::BrowserTabId::new_v7(),
                    chat_id,
                    url,
                    title: String::new(),
                    selected: true,
                    live: None,
                };
                tabs.push(tab.clone());
                Ok(BrowserTabAnswer::Opened(tab))
            }
            // Answered, or turned into another, above.
            BrowserTabCall::List { .. } | BrowserTabCall::Reveal { .. } => {
                Ok(BrowserTabAnswer::Done)
            }
            BrowserTabCall::Close { tab_id } => {
                let chat_id = chat_of(tabs, tab_id)?;
                let mine: Vec<_> = tabs.iter().filter(|t| t.chat_id == chat_id).collect();
                let index = mine.iter().position(|t| t.id == tab_id).unwrap_or_default();
                let was_selected = mine.get(index).is_some_and(|t| t.selected);
                let next = mine
                    .get(index + 1)
                    .or_else(|| index.checked_sub(1).and_then(|i| mine.get(i)))
                    .map(|t| t.id);
                tabs.retain(|tab| tab.id != tab_id);
                if was_selected {
                    for tab in tabs.iter_mut() {
                        if Some(tab.id) == next {
                            tab.selected = true;
                        }
                    }
                }
                Ok(BrowserTabAnswer::Tabs(demo_browser_tabs(&state, chat_id)))
            }
            BrowserTabCall::Select { tab_id } => {
                let chat_id = chat_of(tabs, tab_id)?;
                for tab in tabs.iter_mut().filter(|tab| tab.chat_id == chat_id) {
                    tab.selected = tab.id == tab_id;
                }
                let tabs = demo_browser_tabs(&state, chat_id);
                Ok(match revealed {
                    Some(reload) => BrowserTabAnswer::Revealed { tabs, reload },
                    None => BrowserTabAnswer::Tabs(tabs),
                })
            }
            BrowserTabCall::Navigate { tab_id, url } => {
                chat_of(tabs, tab_id)?;
                if let Some(tab) = tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    tab.url = url;
                }
                Ok(BrowserTabAnswer::Done)
            }
            BrowserTabCall::Back { tab_id }
            | BrowserTabCall::Forward { tab_id }
            | BrowserTabCall::Reload { tab_id }
            | BrowserTabCall::Stop { tab_id }
            | BrowserTabCall::Input { tab_id, .. }
            | BrowserTabCall::Resize { tab_id, .. } => {
                chat_of(tabs, tab_id)?;
                Ok(BrowserTabAnswer::Done)
            }
            // No page here: the region is where it was marked, with no crop.
            BrowserTabCall::Capture {
                tab_id,
                x,
                y,
                width,
                height,
                ..
            } => {
                chat_of(tabs, tab_id)?;
                let url = tabs
                    .iter()
                    .find(|tab| tab.id == tab_id)
                    .map(|tab| tab.url.clone())
                    .unwrap_or_default();
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a demo page's small coordinates"
                )]
                let captured = ot_client::BrowserCaptured {
                    url,
                    x: x.round() as i32,
                    y: y.round() as i32,
                    width: width.round().max(0.0) as u32,
                    height: height.round().max(0.0) as u32,
                    crop: None,
                };
                Ok(BrowserTabAnswer::Captured { tab_id, captured })
            }
            // No page here: a recording starts, and stops as a short file under the thread.
            BrowserTabCall::RecordStart { tab_id } => {
                chat_of(tabs, tab_id)?;
                Ok(BrowserTabAnswer::RecordStarted {
                    tab_id,
                    started: ot_client::BrowserRecordingStarted {
                        fps: ot_client::domain::DEFAULT_RECORDING_FRAME_RATE,
                        show_input: true,
                        max_seconds: 120,
                    },
                })
            }
            BrowserTabCall::RecordStop { tab_id } => {
                let chat_id = chat_of(tabs, tab_id)?;
                Ok(BrowserTabAnswer::Recorded {
                    tab_id,
                    recording: ot_client::BrowserRecording {
                        path: format!(
                            "/tmp/ot-demo/chats/{chat_id}/recordings/recording-20261216-103105.gif"
                        ),
                        duration_ms: 4_000,
                        frames: 12,
                        bytes: 48_000,
                        width: 800,
                        height: 600,
                    },
                })
            }
            // No page here: every point is the page's one heading.
            BrowserTabCall::Pick { tab_id, action, .. } => {
                chat_of(tabs, tab_id)?;
                let url = tabs
                    .iter()
                    .find(|tab| tab.id == tab_id)
                    .map(|tab| tab.url.clone())
                    .unwrap_or_default();
                let picked = match action {
                    ot_client::BrowserPickAction::Hover => ot_client::BrowserPicked {
                        hover: Some(ot_client::BrowserPickHover {
                            tag: "h1".to_owned(),
                            width: 480,
                            height: 40,
                        }),
                        element: None,
                    },
                    ot_client::BrowserPickAction::Pick => ot_client::BrowserPicked {
                        hover: None,
                        element: Some(ot_client::BrowserPickedElement {
                            url,
                            selector: "body > h1".to_owned(),
                            text: "Demo page".to_owned(),
                            outer_html: "<h1>Demo page</h1>".to_owned(),
                            x: 8,
                            y: 21,
                            width: 480,
                            height: 40,
                            crop: None,
                        }),
                    },
                    ot_client::BrowserPickAction::Clear => ot_client::BrowserPicked::default(),
                };
                Ok(BrowserTabAnswer::Picked {
                    tab_id,
                    action,
                    picked,
                })
            }
            // No page here: a query is found once, in the tab's address.
            BrowserTabCall::Find { tab_id, query, .. } => {
                chat_of(tabs, tab_id)?;
                let url = tabs
                    .iter()
                    .find(|tab| tab.id == tab_id)
                    .map(|tab| tab.url.to_lowercase())
                    .unwrap_or_default();
                let hit = !query.is_empty() && url.contains(&query.to_lowercase());
                Ok(BrowserTabAnswer::Found {
                    tab_id,
                    found: ot_client::BrowserFound {
                        count: u32::from(hit),
                        current: hit.then_some(0),
                    },
                    query,
                })
            }
        }
    }

    async fn local_models(&self) -> Fallible<ot_client::LocalEndpointState> {
        self.reach()?;
        Ok(self.state().local_models.clone())
    }

    async fn set_local_models(
        &self,
        update: ot_client::LocalEndpointUpdate,
    ) -> Fallible<ot_client::LocalEndpointState> {
        self.reach()?;
        let mut state = self.state();
        if let Some(key) = update.key {
            state.local_models.key_reference = key.key.clone().filter(|key| is_reference(key));
            state.local_models.has_key = key.key.is_some_and(|k| !k.trim().is_empty());
        }
        if let Some(config) = update.config {
            let (base_url, error) = match config.resolved_base_url() {
                Ok(url) => (url, None),
                Err(error) => (None, Some(error)),
            };
            state.local_models.config = config;
            state.local_models.base_url = base_url;
            state.local_models.error = error;
        }
        Ok(state.local_models.clone())
    }

    async fn test_local_models(
        &self,
        config: ot_client::LocalEndpointConfig,
    ) -> Fallible<ot_client::LocalModelsTest> {
        self.reach()?;
        Ok(match config.resolved_base_url() {
            Ok(Some(url)) => ot_client::LocalModelsTest {
                base_url: Some(url),
                models: DEMO_LOCAL_MODELS.map(str::to_owned).to_vec(),
                error: None,
                elapsed_ms: 240,
            },
            Ok(None) => ot_client::LocalModelsTest {
                error: Some("no endpoint is set up".to_owned()),
                ..ot_client::LocalModelsTest::default()
            },
            Err(error) => ot_client::LocalModelsTest {
                error: Some(error),
                ..ot_client::LocalModelsTest::default()
            },
        })
    }

    async fn permissions(&self) -> Fallible<Vec<PermissionStatus>> {
        self.reach()?;
        Ok(vec![PermissionStatus {
            permission: Permission::ScreenRecording,
            state: self.state().screen_recording,
        }])
    }

    async fn request_permission(&self, permission: Permission) -> Fallible<PermissionStatus> {
        self.reach()?;
        let mut state = self.state();
        state.screen_recording = state.screen_recording_after_ask;
        Ok(PermissionStatus {
            permission,
            state: state.screen_recording,
        })
    }

    async fn wake_setting(&self) -> Fallible<WakeSetting> {
        self.reach()?;
        Ok(self.state().wake.clone())
    }

    async fn set_wake_setting(&self, update: WakeSettingUpdate) -> Fallible<WakeSetting> {
        self.reach()?;
        let mut state = self.state();
        if let Some(enabled) = update.enabled {
            state.wake.enabled = enabled;
            state.wake.error = state.wake_refusal.clone().filter(|_| enabled);
        }
        Ok(state.wake.clone())
    }

    async fn keep_awake_setting(&self) -> Fallible<KeepAwakeSetting> {
        self.reach()?;
        Ok(self.state().keep_awake.clone())
    }

    async fn agent_feedback(&self) -> Fallible<Vec<ot_client::domain::AgentFeedback>> {
        self.reach()?;
        Ok(self.state().agent_feedback.clone())
    }

    async fn agent_feedback_approve(
        &self,
        id: ot_client::domain::AgentFeedbackId,
    ) -> Fallible<ot_client::domain::AgentFeedback> {
        self.answer_agent_feedback(id, true)
    }

    async fn agent_feedback_decline(
        &self,
        id: ot_client::domain::AgentFeedbackId,
    ) -> Fallible<ot_client::domain::AgentFeedback> {
        self.answer_agent_feedback(id, false)
    }

    async fn power_status(&self) -> Fallible<PowerStatus> {
        self.reach()?;
        Ok(self.power_now())
    }

    async fn set_keep_awake_setting(
        &self,
        update: KeepAwakeSettingUpdate,
    ) -> Fallible<KeepAwakeSetting> {
        self.reach()?;
        let mut state = self.state();
        if let Some(reason) = state.keep_awake_refusal.clone() {
            return Err(ClientFailure::new(FailureKind::Forbidden, reason));
        }
        if let Some(enabled) = update.enabled {
            state.keep_awake.enabled = enabled;
            state.keep_awake.active = enabled;
        }
        if let Some(during_turns) = update.during_turns {
            state.keep_awake.during_turns = during_turns;
        }
        Ok(state.keep_awake.clone())
    }

    async fn environment_get(&self) -> Fallible<ot_client::Environment> {
        self.reach()?;
        Ok(Self::environment_of(&self.state()))
    }

    async fn environment_rename(&self, name: Option<String>) -> Fallible<ot_client::Environment> {
        self.reach()?;
        let mut state = self.state();
        state.environment_name = name;
        Self::publish(&mut state, Change::EnvironmentChanged);
        Ok(Self::environment_of(&state))
    }

    async fn device_rename(&self, id: DeviceId, name: String) -> Fallible<Device> {
        self.reach()?;
        let mut state = self.state();
        let device = state
            .devices
            .iter_mut()
            .find(|device| device.id == id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "device not found"))?;
        device.name = name;
        Ok(device.clone())
    }

    async fn device_revoke(&self, id: DeviceId) -> Fallible<()> {
        self.reach()?;
        let mut state = self.state();
        let before = state.devices.len();
        state.devices.retain(|device| device.id != id);
        if state.devices.len() == before {
            return Err(ClientFailure::new(
                FailureKind::NotFound,
                "device not found",
            ));
        }
        Ok(())
    }

    async fn access_requests(&self) -> Fallible<Vec<ot_client::AccessRequest>> {
        self.reach()?;
        Ok(self.state().access_requests.clone())
    }

    async fn access_approve(&self, code: String, preset: DevicePreset) -> Fallible<Device> {
        self.reach()?;
        let mut state = self.state();
        let wanted = code.replace('-', "").to_ascii_uppercase();
        let at = state
            .access_requests
            .iter()
            .position(|request| request.code.replace('-', "") == wanted)
            .ok_or_else(|| {
                ClientFailure::new(FailureKind::Other, "no device is waiting with that code")
            })?;
        let request = state.access_requests.remove(at);
        let device = Device {
            id: DeviceId::new_v7(),
            name: request.name,
            created_at: UnixMillis::now(),
            last_seen_at: None,
            scopes: preset.scopes(),
        };
        state.devices.push(device.clone());
        Ok(device)
    }

    async fn machine_offers(&self) -> Fallible<Vec<ot_client::MachineOffer>> {
        self.reach()?;
        Ok(self.state().offers.clone())
    }

    async fn machine_accept_offers(
        &self,
        names: Vec<String>,
    ) -> Fallible<Vec<ot_client::OfferResult>> {
        self.reach()?;
        let mut state = self.state();
        let mut results = Vec::new();
        for name in names {
            let Some(at) = state.offers.iter().position(|offer| offer.name == name) else {
                results.push(ot_client::OfferResult::Failed {
                    message: "that machine is not on offer".to_owned(),
                    name,
                });
                continue;
            };
            let offer = state.offers.remove(at);
            results.push(ot_client::OfferResult::Granted {
                grant: ot_client::MachineGrant {
                    name: offer.name,
                    fingerprint: "00".repeat(32),
                    addresses: offer.addresses,
                    token: "demo-token".to_owned(),
                    device_id: DeviceId::new_v7(),
                    scopes: DevicePreset::Standard.scopes(),
                },
            });
        }
        Ok(results)
    }

    async fn machine_decline_offers(&self, names: Vec<String>) -> Fallible<()> {
        self.reach()?;
        self.state()
            .offers
            .retain(|offer| !names.contains(&offer.name));
        Ok(())
    }

    async fn machines(&self) -> Fallible<Vec<ot_client::LinkedMachine>> {
        self.reach()?;
        Ok(self.state().machines.clone())
    }

    async fn machine_links(&self) -> Fallible<Vec<ot_client::PendingLink>> {
        self.reach()?;
        Ok(Vec::new())
    }

    async fn machine_link(
        &self,
        _target: String,
        _name: Option<String>,
    ) -> Fallible<ot_client::LinkedMachine> {
        self.reach()?;
        Err(ClientFailure::new(
            FailureKind::Other,
            "the demo has no other machine to link",
        ))
    }

    async fn machine_request_link(
        &self,
        _address: String,
        _name: Option<String>,
    ) -> Fallible<ot_client::PendingLink> {
        self.reach()?;
        Err(ClientFailure::new(
            FailureKind::Other,
            "the demo has no other machine to link",
        ))
    }

    async fn machine_cancel_link(&self, _id: String) -> Fallible<()> {
        self.reach()?;
        Ok(())
    }

    async fn machine_rename(
        &self,
        name: String,
        new_name: String,
    ) -> Fallible<ot_client::LinkedMachine> {
        self.reach()?;
        let mut state = self.state();
        let machine = state
            .machines
            .iter_mut()
            .find(|machine| machine.name == name)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "machine not found"))?;
        machine.name = new_name;
        Ok(machine.clone())
    }

    async fn ssh_aliases(&self) -> Fallible<Vec<String>> {
        self.reach()?;
        Ok(vec!["studio".to_owned(), "build-box".to_owned()])
    }

    async fn ssh_test(&self, _target: String) -> Fallible<ot_client::SshTest> {
        self.reach()?;
        Err(ClientFailure::new(
            FailureKind::Other,
            "the demo has no SSH hosts",
        ))
    }

    async fn ssh_login(&self, _target: String) -> Fallible<ot_client::TerminalSummary> {
        self.reach()?;
        Err(ClientFailure::new(
            FailureKind::Other,
            "the demo has no SSH hosts",
        ))
    }

    async fn ssh_add(
        &self,
        _target: String,
        _name: Option<String>,
    ) -> Fallible<ot_client::LinkedMachine> {
        self.reach()?;
        Err(ClientFailure::new(
            FailureKind::Other,
            "the demo has no SSH hosts",
        ))
    }

    async fn machine_unlink(&self, name: String) -> Fallible<bool> {
        self.reach()?;
        let mut state = self.state();
        let before = state.machines.len();
        state.machines.retain(|machine| machine.name != name);
        if state.machines.len() == before {
            return Err(ClientFailure::new(
                FailureKind::NotFound,
                "machine not found",
            ));
        }
        Ok(true)
    }

    async fn access_deny(&self, id: String) -> Fallible<()> {
        self.reach()?;
        let mut state = self.state();
        let before = state.access_requests.len();
        state.access_requests.retain(|request| request.id != id);
        if state.access_requests.len() == before {
            return Err(ClientFailure::new(
                FailureKind::NotFound,
                "request not found",
            ));
        }
        Ok(())
    }

    async fn plan_create(&self, plan: NewPlan) -> Fallible<Plan> {
        self.reach()?;
        if plan.title.trim().is_empty() {
            return Err(ClientFailure::new(
                FailureKind::Invalid,
                "a plan needs a title",
            ));
        }
        let now = UnixMillis::now();
        let plan = Plan {
            id: plan.id.unwrap_or_else(PlanId::new_v7),
            title: plan.title,
            description: plan.description,
            status: WorkStatus::Pending,
            author: plan.author,
            category: plan.category,
            summary: None,
            created_at: now,
            updated_at: now,
            completed_at: None,
            assignee: plan.assignee,
            run_config: plan.run_config,
            job_run_hooks: plan.job_run_hooks,
            repository_id: plan.repository_id,
            project_id: plan.project_id,
        };
        self.insert_plan(plan.clone(), Vec::new());
        Ok(plan)
    }

    async fn plan_delete(&self, id: PlanId) -> Fallible<()> {
        self.reach()?;
        let mut state = self.state();
        let before = state.plans.len();
        state.plans.retain(|p| p.id != id);
        if state.plans.len() == before {
            return Err(not_found("plan"));
        }
        state.tasks.retain(|t| t.plan_id != id);
        state.issues.plan_links.retain(|(plan, _)| *plan != id);
        Ok(())
    }

    async fn plan_link_issue(
        &self,
        plan_id: PlanId,
        reference: String,
    ) -> Fallible<Vec<PlanIssueLink>> {
        self.reach()?;
        self.plan_link_issue_now(plan_id, &reference)
    }

    async fn plan_unlink_issue(
        &self,
        plan_id: PlanId,
        repository_id: RepositoryId,
        key: String,
    ) -> Fallible<Vec<PlanIssueLink>> {
        self.reach()?;
        self.plan_unlink_issue_now(plan_id, repository_id, &key)
    }

    async fn plan_issue_links(&self, plan_id: PlanId) -> Fallible<Vec<PlanIssueLink>> {
        self.reach()?;
        self.plan_issue_links_now(plan_id)
    }

    async fn plan_update(&self, id: PlanId, patch: PlanPatch) -> Fallible<Plan> {
        self.reach()?;
        let mut state = self.state();
        let Some(index) = state.plans.iter().position(|p| p.id == id) else {
            return Err(not_found("plan"));
        };
        let old_project = state.plans[index].project_id;
        let project = match patch.project_id {
            Patch::Keep => old_project,
            Patch::Clear => None,
            Patch::Set(project) => Some(project),
        };
        let repository = match &patch.repository_id {
            Patch::Keep => state.plans[index].repository_id.clone(),
            Patch::Clear => None,
            Patch::Set(repository) => Some(repository.clone()),
        };
        if let (Some(project_id), Some(text)) = (project, &repository) {
            let linked = text
                .parse::<RepositoryId>()
                .is_ok_and(|repository_id| state.links.contains(&(project_id, repository_id)));
            if !linked {
                return Err(conflict(&Conflict::RepositoryNotInProject {
                    project_id,
                    repository_id: text.parse().unwrap_or_else(|_| RepositoryId::new_v7()),
                }));
            }
        }
        let plan = &mut state.plans[index];
        plan.project_id = project;
        plan.repository_id = repository;
        match patch.run_config {
            Patch::Keep => {}
            Patch::Clear => plan.run_config = None,
            Patch::Set(config) => plan.run_config = Some(config),
        }
        plan.updated_at = UnixMillis::now();
        let plan = plan.clone();
        for changed in [old_project, project].into_iter().flatten() {
            Self::publish(&mut state, Change::ProjectChanged(changed));
        }
        Ok(plan)
    }

    async fn project_list(&self, include_archived: bool) -> Fallible<Vec<ProjectSummary>> {
        self.reach()?;
        let state = self.state();
        Ok(state
            .projects
            .iter()
            .filter(|p| include_archived || p.archived_at.is_none())
            .filter_map(|p| summarize(&state, p))
            .collect())
    }

    async fn project_set_pinned(&self, id: ProjectId, pinned: bool) -> Fallible<ProjectSummary> {
        self.mark_project(id, |project| {
            project.pinned_at = marked(project.pinned_at, pinned);
        })
    }

    async fn project_set_archived(
        &self,
        id: ProjectId,
        archived: bool,
    ) -> Fallible<ProjectSummary> {
        self.mark_project(id, |project| {
            project.archived_at = marked(project.archived_at, archived);
        })
    }

    async fn project_create(&self, project: NewProject) -> Fallible<ProjectSummary> {
        self.reach()?;
        let mut state = self.state();
        let created = new_project(
            project.clone(),
            project.id.unwrap_or_else(ProjectId::new_v7),
        );
        let id = created.id;
        state.projects.push(created);
        Self::publish(&mut state, Change::ProjectChanged(id));
        let state = &*state;
        state
            .projects
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| summarize(state, p))
            .ok_or_else(|| not_found("project"))
    }

    async fn project_update(&self, id: ProjectId, patch: ProjectPatch) -> Fallible<ProjectSummary> {
        self.reach()?;
        let mut state = self.state();
        let project = state
            .projects
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| not_found("project"))?;
        if let Some(name) = patch.name {
            project.name = name;
        }
        match patch.description {
            Patch::Keep => {}
            Patch::Clear => project.description = None,
            Patch::Set(text) => project.description = Some(text),
        }
        match patch.abbreviation {
            Patch::Keep => {}
            Patch::Clear => project.abbreviation = None,
            Patch::Set(abbreviation) => project.abbreviation = Some(abbreviation),
        }
        if let Some(color) = patch.color {
            project.color = color;
        }
        match patch.title_style {
            Patch::Keep => {}
            Patch::Clear => project.title_style = None,
            Patch::Set(style) => project.title_style = Some(style),
        }
        match patch.commit_instructions {
            Patch::Keep => {}
            Patch::Clear => project.commit_instructions = None,
            Patch::Set(text) => project.commit_instructions = Some(text),
        }
        project.updated_at = UnixMillis::now();
        Self::publish(&mut state, Change::ProjectChanged(id));
        let state = &*state;
        state
            .projects
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| summarize(state, p))
            .ok_or_else(|| not_found("project"))
    }

    async fn project_delete(&self, id: ProjectId) -> Fallible<()> {
        self.reach()?;
        let mut state = self.state();
        if !state.projects.iter().any(|p| p.id == id) {
            return Err(not_found("project"));
        }
        state.projects.retain(|p| p.id != id);
        state.links.retain(|(project, _)| *project != id);
        state.avatars.retain(|(project, _)| *project != id);
        for plan in &mut state.plans {
            if plan.project_id == Some(id) {
                plan.project_id = None;
            }
        }
        Self::publish(&mut state, Change::ProjectDeleted(id));
        Ok(())
    }

    async fn project_link_repository(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> Fallible<ProjectSummary> {
        self.reach()?;
        let mut state = self.state();
        if !state.projects.iter().any(|p| p.id == project_id) {
            return Err(not_found("project"));
        }
        if !state.repositories.iter().any(|r| r.id == repository_id) {
            return Err(not_found("repository"));
        }
        if !state.links.contains(&(project_id, repository_id)) {
            state.links.push((project_id, repository_id));
        }
        Self::publish(&mut state, Change::ProjectChanged(project_id));
        Self::publish(&mut state, Change::RepositoryChanged(repository_id));
        let state = &*state;
        state
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .and_then(|p| summarize(state, p))
            .ok_or_else(|| not_found("project"))
    }

    async fn project_unlink_repository(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> Fallible<ProjectSummary> {
        self.reach()?;
        let mut state = self.state();
        let text = repository_id.to_string();
        let plans = state
            .plans
            .iter()
            .filter(|p| {
                p.project_id == Some(project_id) && p.repository_id.as_deref() == Some(&text)
            })
            .count() as u32;
        if plans > 0 {
            return Err(conflict(&Conflict::RepositoryInUse {
                project_id,
                repository_id,
                plans,
            }));
        }
        state
            .links
            .retain(|link| *link != (project_id, repository_id));
        Self::publish(&mut state, Change::ProjectChanged(project_id));
        Self::publish(&mut state, Change::RepositoryChanged(repository_id));
        let state = &*state;
        state
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .and_then(|p| summarize(state, p))
            .ok_or_else(|| not_found("project"))
    }

    async fn project_set_avatar(
        &self,
        id: ProjectId,
        mime: AvatarMime,
        data: Vec<u8>,
    ) -> Fallible<ProjectSummary> {
        self.reach()?;
        if data.len() > MAX_AVATAR_BYTES {
            return Err(conflict(&Conflict::AvatarTooLarge {
                len: data.len() as u64,
                max: MAX_AVATAR_BYTES as u64,
            }));
        }
        let mut state = self.state();
        let version = state.next_avatar_version;
        let project = state
            .projects
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| not_found("project"))?;
        project.avatar_version = Some(version);
        state.next_avatar_version += 1;
        state.avatars.retain(|(project, _)| *project != id);
        state.avatars.push((
            id,
            ProjectAvatar {
                mime,
                data: Base64Bytes(data),
                version,
            },
        ));
        Self::publish(&mut state, Change::ProjectAvatarChanged(id));
        let state = &*state;
        state
            .projects
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| summarize(state, p))
            .ok_or_else(|| not_found("project"))
    }

    async fn project_clear_avatar(&self, id: ProjectId) -> Fallible<()> {
        self.reach()?;
        let mut state = self.state();
        let project = state
            .projects
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| not_found("project"))?;
        project.avatar_version = None;
        state.avatars.retain(|(project, _)| *project != id);
        Self::publish(&mut state, Change::ProjectAvatarChanged(id));
        Ok(())
    }

    async fn project_avatar(&self, id: ProjectId) -> Fallible<Option<ProjectAvatar>> {
        self.reach()?;
        let mut state = self.state();
        let found = state
            .avatars
            .iter()
            .find(|(project, _)| *project == id)
            .map(|(_, avatar)| avatar.clone());
        if found.is_some() {
            state.avatar_fetches += 1;
        }
        Ok(found)
    }

    async fn repository_skills(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::RepositorySkills> {
        self.reach()?;
        self.repository_skills_now(repository_id)
    }

    async fn repository_read_skill(
        &self,
        repository_id: RepositoryId,
        skill_path: String,
        file: Option<String>,
    ) -> Fallible<ot_client::SkillFolder> {
        self.reach()?;
        self.read_skill_now(repository_id, &skill_path, file.as_deref())
    }

    async fn repository_pull_status(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::RepositoryPullStatus> {
        self.reach()?;
        self.pull_status_now(repository_id)
    }

    async fn repository_pull_now(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::RepositoryPullStatus> {
        self.reach()?;
        self.pull_now(repository_id)
    }

    async fn repository_activity(&self) -> Fallible<Vec<ot_client::RepositoryActivity>> {
        self.reach()?;
        let state = self.state();
        Ok(state
            .repositories
            .iter()
            .map(|r| {
                let checkouts: Vec<&Checkout> = state
                    .checkouts
                    .iter()
                    .filter(|c| c.repository_id == r.id)
                    .collect();
                ot_client::RepositoryActivity {
                    repository_id: r.id,
                    checkout_count: checkouts.len() as u32,
                    missing_checkout_count: checkouts
                        .iter()
                        .filter(|c| c.missing_since.is_some())
                        .count() as u32,
                    plans: plan_activity(
                        state
                            .plans
                            .iter()
                            .filter(|p| p.repository_id.as_deref() == Some(&r.id.to_string())),
                    ),
                }
            })
            .collect())
    }

    async fn repository_list(&self, include_archived: bool) -> Fallible<Vec<Repository>> {
        self.reach()?;
        let mut repositories: Vec<Repository> = self
            .state()
            .repositories
            .iter()
            .filter(|r| include_archived || r.archived_at.is_none())
            .cloned()
            .collect();
        repositories.sort_by_key(|r| r.name.to_lowercase());
        Ok(repositories)
    }

    async fn repository_update(
        &self,
        id: RepositoryId,
        patch: RepositoryPatch,
    ) -> Fallible<Repository> {
        self.reach()?;
        let mut state = self.state();
        let repository = state
            .repositories
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| not_found("repository"))?;
        if let Some(name) = patch.name {
            repository.name = name;
        }
        match patch.default_branch {
            Patch::Keep => {}
            Patch::Clear => repository.default_branch = None,
            Patch::Set(branch) => repository.default_branch = Some(branch),
        }
        repository.updated_at = UnixMillis::now();
        let repository = repository.clone();
        Self::publish(&mut state, Change::RepositoryChanged(id));
        Ok(repository)
    }

    async fn repository_archive(&self, id: RepositoryId) -> Fallible<Repository> {
        self.set_archived(id, true)
    }

    async fn repository_unarchive(&self, id: RepositoryId) -> Fallible<Repository> {
        self.set_archived(id, false)
    }

    async fn repository_delete(&self, id: RepositoryId) -> Fallible<()> {
        self.reach()?;
        let mut state = self.state();
        if !state.repositories.iter().any(|r| r.id == id) {
            return Err(not_found("repository"));
        }
        let checkouts = state
            .checkouts
            .iter()
            .filter(|c| c.repository_id == id)
            .count() as u32;
        let artifacts = state
            .ledger_rows
            .iter()
            .filter(|(repository, _)| *repository == id)
            .map(|(_, rows)| rows)
            .sum();
        if checkouts > 0 || artifacts > 0 {
            return Err(conflict(&Conflict::RepositoryHasHistory {
                repository_id: id,
                checkouts,
                artifacts,
            }));
        }
        state.repositories.retain(|r| r.id != id);
        state.links.retain(|(_, repository)| *repository != id);
        let text = id.to_string();
        for plan in &mut state.plans {
            if plan.repository_id.as_deref() == Some(&text) {
                plan.repository_id = None;
            }
        }
        Self::publish(&mut state, Change::RepositoryDeleted(id));
        Ok(())
    }

    async fn repository_add_folder(&self, path: String, initialise: bool) -> Fallible<AddedFolder> {
        self.reach()?;
        self.add_folder_now(&path, initialise)
    }

    async fn repository_clone(
        &self,
        source: CloneSource,
        destination: Option<String>,
    ) -> Fallible<CloneStart> {
        self.reach()?;
        self.clone_now(source, destination)
    }

    async fn repository_clone_status(&self, job_id: JobId) -> Fallible<CloneStatus> {
        self.reach()?;
        self.clone_status_now(job_id)
    }

    async fn repository_clone_cancel(&self, job_id: JobId) -> Fallible<CloneStatus> {
        self.reach()?;
        self.clone_cancel_now(job_id)
    }

    async fn subscribe_clone(&self, job_id: JobId) -> Fallible<CloneStream> {
        self.reach()?;
        self.subscribe_clone_now(job_id)
    }

    async fn repository_create(
        &self,
        name: String,
        destination: Option<String>,
        remote: Option<NewProjectRemote>,
    ) -> Fallible<CreatedRepository> {
        self.reach()?;
        self.create_now(&name, destination, remote)
    }

    async fn repository_publish(
        &self,
        repository_id: RepositoryId,
        target: PublishTarget,
    ) -> Fallible<PublishedRepository> {
        self.reach()?;
        self.publish_now(repository_id, target)
    }

    async fn list_remote_repositories(
        &self,
        kind: ForgeKind,
        _host: Option<String>,
        owner: Option<String>,
        query: Option<String>,
    ) -> Fallible<Vec<RemoteRepository>> {
        self.reach()?;
        self.list_remote_repositories_now(kind, owner, query)
    }

    async fn list_owners(
        &self,
        kind: ForgeKind,
        _host: Option<String>,
    ) -> Fallible<Vec<RemoteOwner>> {
        self.reach()?;
        self.list_owners_now(kind)
    }

    async fn list_directories(&self, path: Option<String>) -> Fallible<DirectoryListing> {
        self.reach()?;
        self.list_directories_now(path)
    }

    async fn skills_available(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
    ) -> Fallible<Vec<SkillEntry>> {
        self.reach()?;
        self.inner
            .skill_lookups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((checkout_ids, driver));
        Ok(self
            .inner
            .skills
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    async fn commands_available(
        &self,
        _checkout_ids: Vec<CheckoutId>,
        _driver: String,
    ) -> Fallible<Vec<ot_client::domain::AgentCommand>> {
        self.reach()?;
        Ok(self
            .inner
            .agent_commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    async fn skills_read(
        &self,
        _checkout_ids: Vec<CheckoutId>,
        _driver: String,
        slug: String,
    ) -> Fallible<String> {
        self.reach()?;
        Ok(format!("# {slug}"))
    }

    async fn linked_threads(&self) -> Vec<crate::composer::LinkedThreads> {
        self.inner
            .linked_threads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn search_files(&self, params: FileSearchParams) -> Fallible<FileSearchResult> {
        self.reach()?;
        self.inner
            .file_searches
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((params.checkout_ids.clone(), params.query.clone()));
        let known = self.checkouts_now();
        let files = self
            .inner
            .files
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let query: Vec<char> = params.query.to_lowercase().chars().collect();
        let mut entries = Vec::new();
        for checkout_id in &params.checkout_ids {
            if !known.iter().any(|c| c.id == *checkout_id) {
                return Err(ClientFailure::new(
                    FailureKind::NotFound,
                    "no such checkout".to_owned(),
                ));
            }
            for listed in files.get(checkout_id).into_iter().flatten() {
                let (path, kind) = match listed.strip_suffix('/') {
                    Some(dir) => (dir, FileKind::Dir),
                    None => (listed.as_str(), FileKind::File),
                };
                // A subsequence match, as a fuzzy matcher would, with the matched characters.
                let mut wanted = query.iter().peekable();
                let mut match_indices = Vec::new();
                for (at, c) in path.to_lowercase().chars().enumerate() {
                    if wanted.next_if_eq(&&c).is_some() {
                        match_indices.push(u32::try_from(at).unwrap_or(u32::MAX));
                    }
                }
                if wanted.peek().is_none() {
                    entries.push(FileMatch {
                        checkout_id: *checkout_id,
                        path: path.to_owned(),
                        kind,
                        match_indices,
                    });
                }
            }
        }
        entries.sort_by(|a, b| a.path.len().cmp(&b.path.len()).then(a.path.cmp(&b.path)));
        let limit = params.limit as usize;
        let truncated = entries.len() > limit;
        entries.truncate(limit);
        Ok(FileSearchResult {
            entries,
            truncated,
            indexing: false,
        })
    }

    async fn checkout_list(&self, repository_id: Option<RepositoryId>) -> Fallible<Vec<Checkout>> {
        self.reach()?;
        let Some(repository_id) = repository_id else {
            // Every checkout, for the chat composer: the fake keeps the chat's targets apart
            // from the repositories screen's checkouts, and `chat.send` checks against these.
            return Ok(self.checkouts_now());
        };
        let mut checkouts: Vec<Checkout> = self
            .state()
            .checkouts
            .iter()
            .filter(|c| c.repository_id == repository_id)
            .cloned()
            .collect();
        checkouts.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(checkouts)
    }

    /// As `checkout.makePrimary`: only a clone, and neither it nor the primary busy.
    async fn checkout_make_primary(&self, id: CheckoutId) -> Fallible<Checkout> {
        self.reach()?;
        let mut state = self.state();
        let clone = state
            .checkouts
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .ok_or_else(|| not_found("checkout"))?;
        if clone.kind != CheckoutKind::Clone {
            return Err(ClientFailure::new(
                FailureKind::Invalid,
                format!(
                    "{} is a {} checkout: only a clone can become the primary checkout",
                    clone.path,
                    clone.kind.as_str()
                ),
            ));
        }
        let repository_id = clone.repository_id;
        let busy = state.checkouts.iter().find(|c| {
            c.repository_id == repository_id
                && c.busy
                && (c.id == id || c.kind == CheckoutKind::Primary)
        });
        if let Some(busy) = busy {
            return Err(ClientFailure::new(
                FailureKind::Invalid,
                format!(
                    "SKIPPED_ACTIVE_RUN: a run that has not settled is working in {}",
                    busy.path
                ),
            ));
        }
        let now = UnixMillis::now();
        let mut promoted = None;
        for checkout in state
            .checkouts
            .iter_mut()
            .filter(|c| c.repository_id == repository_id)
        {
            if checkout.id == id {
                checkout.kind = CheckoutKind::Primary;
                checkout.updated_at = now;
                promoted = Some(checkout.clone());
            } else if checkout.kind == CheckoutKind::Primary {
                checkout.kind = CheckoutKind::Clone;
                checkout.updated_at = now;
            }
        }
        Self::publish(&mut state, Change::RepositoryChanged(repository_id));
        promoted.ok_or_else(|| not_found("checkout"))
    }

    async fn subscribe_entities(&self, since: Option<i64>) -> Fallible<EntityStream> {
        self.reach()?;
        let mut state = self.state();
        state.entity_subscriptions.push(since);
        if since.is_some_and(|s| s < state.compacted_through) {
            return Err(crate::client::cursor_too_old_failure());
        }
        let (tx, rx) = mpsc::unbounded_channel();
        if let Some(since) = since {
            for event in state.entity_events.iter().filter(|e| e.event_id > since) {
                let _ = tx.send(*event);
            }
        }
        state.entity_watchers.push(tx);
        Ok(rx)
    }

    async fn subscribe_status(&self, since: Option<i64>) -> Fallible<StatusStream> {
        self.reach()?;
        let mut state = self.state();
        state.subscriptions.push(since);
        if since.is_some_and(|s| s < state.compacted_through) {
            return Err(crate::client::cursor_too_old_failure());
        }
        let (tx, rx) = mpsc::unbounded_channel();
        if let Some(since) = since {
            for event in state.events.iter().filter(|e| e.event_id > since) {
                let _ = tx.send(event.clone());
            }
        }
        state.watchers.push(tx);
        Ok(rx)
    }

    async fn usage_summary(
        &self,
        range: UsageRange,
        provider: Option<String>,
    ) -> Fallible<UsageSummary> {
        self.reach()?;
        let mut state = self.state();
        state.usage_summaries += 1;
        Ok(usage::summarize(
            &state.usage,
            range,
            provider,
            UnixMillis::now(),
            state.usage_scanned_at,
            &state.usage_prices,
        ))
    }

    async fn usage_skills(
        &self,
        days: u32,
        agent: Option<String>,
        repository: Option<RepositoryId>,
        path: Option<ot_client::domain::SkillCallPath>,
    ) -> Fallible<SkillUsageSummary> {
        self.reach()?;
        let state = self.state();
        let (start, end) = usage::last_days(days, UnixMillis::now());
        Ok(usage::summarize_skills(
            &state.skill_calls,
            start,
            end,
            agent,
            repository,
            path,
            state.usage_scanned_at,
        ))
    }

    async fn usage_skill(&self, skill: String, days: u32) -> Fallible<ot_client::SkillUsageDetail> {
        self.reach()?;
        let state = self.state();
        let (start, end) = usage::last_days(days, UnixMillis::now());
        Ok(usage::skill_detail(
            &state.skill_calls,
            skill,
            start,
            end,
            state.usage_scanned_at,
        ))
    }

    async fn usage_skill_calls(
        &self,
        skill: String,
        days: u32,
        after: Option<Cursor>,
    ) -> Fallible<Page<ot_client::domain::SkillCallEntry>> {
        self.reach()?;
        let state = self.state();
        let (start, end) = usage::last_days(days, UnixMillis::now());
        Ok(usage::calls_page(
            &state.skill_calls,
            &skill,
            start,
            end,
            after.as_ref(),
        ))
    }

    async fn usage_consents(&self) -> Fallible<Vec<ot_client::domain::UsageConsent>> {
        self.reach()?;
        Ok(self.state().usage_consents.clone())
    }

    async fn set_usage_consent(
        &self,
        agent: String,
        kind: ot_client::domain::UsageConsentKind,
        allowed: bool,
    ) -> Fallible<Vec<ot_client::domain::UsageConsent>> {
        use ot_client::domain::UsageConsentKind;
        self.reach()?;
        let mut state = self.state();
        for consent in &mut state.usage_consents {
            if consent.agent == agent {
                match kind {
                    UsageConsentKind::History => consent.history = allowed.into(),
                    UsageConsentKind::Limits => consent.limits = allowed.into(),
                }
            }
        }
        Ok(state.usage_consents.clone())
    }

    async fn usage_prices(&self) -> Fallible<Vec<ot_client::domain::UsageModelPricing>> {
        self.reach()?;
        let state = self.state();
        Ok(state.usage_prices.list(&state.usage))
    }

    async fn set_usage_price(
        &self,
        provider: String,
        model: String,
        price: Option<ot_client::domain::UsagePrice>,
    ) -> Fallible<Vec<ot_client::domain::UsageModelPricing>> {
        self.reach()?;
        let mut state = self.state();
        state.usage_prices.set_price((provider, model), price)?;
        Ok(state.usage_prices.list(&state.usage))
    }

    async fn set_usage_mapping(
        &self,
        provider: String,
        model: String,
        target: Option<String>,
    ) -> Fallible<Vec<ot_client::domain::UsageModelPricing>> {
        self.reach()?;
        let mut state = self.state();
        state.usage_prices.set_target((provider, model), target)?;
        Ok(state.usage_prices.list(&state.usage))
    }

    async fn usage_limits(&self) -> Fallible<ot_client::UsageLimits> {
        self.reach()?;
        let state = self.state();
        Ok(usage::allowed_limits(
            &state.usage_limits,
            &state.usage_consents,
        ))
    }

    async fn refresh_usage_limits(
        &self,
        _agent: Option<String>,
    ) -> Fallible<ot_client::UsageLimits> {
        self.usage_limits().await
    }

    async fn usage_sources(&self) -> Fallible<Vec<ot_client::domain::UsageSource>> {
        self.reach()?;
        Ok(self.state().usage_sources.clone())
    }

    async fn set_usage_source(
        &self,
        id: Option<ot_client::domain::UsageSourceId>,
        draft: ot_client::UsageSourceDraft,
    ) -> Fallible<Vec<ot_client::domain::UsageSource>> {
        self.reach()?;
        let mut state = self.state();
        let saved = state
            .usage_sources
            .iter()
            .position(|source| Some(source.id) == id);
        let kept = saved.and_then(|at| state.usage_sources[at].token_hint.clone());
        let source = ot_client::domain::UsageSource {
            id: id.unwrap_or_else(ot_client::domain::UsageSourceId::new_v7),
            label: draft.label,
            url: draft.url,
            token_hint: match draft.token {
                None => kept,
                Some(token) => token
                    .token
                    .as_deref()
                    .map(ot_client::domain::secret_reference::credential_hint),
            },
        };
        match saved {
            Some(at) => state.usage_sources[at] = source,
            None => state.usage_sources.push(source),
        }
        Ok(state.usage_sources.clone())
    }

    async fn remove_usage_source(
        &self,
        id: ot_client::domain::UsageSourceId,
    ) -> Fallible<Vec<ot_client::domain::UsageSource>> {
        self.reach()?;
        let mut state = self.state();
        state.usage_sources.retain(|source| source.id != id);
        Ok(state.usage_sources.clone())
    }

    async fn test_usage_source(
        &self,
        _: Option<ot_client::domain::UsageSourceId>,
        _: ot_client::UsageSourceDraft,
    ) -> Fallible<ot_client::UsageSourceTest> {
        self.reach()?;
        Ok(ot_client::UsageSourceTest::default())
    }

    async fn usage_refresh(&self) -> Fallible<bool> {
        self.reach()?;
        let mut state = self.state();
        state.usage_refreshes += 1;
        state.usage_scanned_at = Some(UnixMillis::now());
        Ok(true)
    }

    async fn chat_capabilities(&self) -> Fallible<Vec<DriverCapabilities>> {
        self.reach()?;
        Ok(self.chat_capabilities_now())
    }

    async fn chat_access_defaults(&self) -> Fallible<ot_client::domain::AccessDefaults> {
        self.reach()?;
        Ok(self.access_defaults_now())
    }

    async fn chat_agent_defaults(&self) -> Fallible<ot_client::domain::AgentDefaults> {
        self.reach()?;
        Ok(self.agent_defaults_now())
    }

    async fn chat_agents_off(&self) -> Fallible<ot_client::domain::AgentsOff> {
        self.reach()?;
        Ok(self.agents_off_now())
    }

    async fn chat_worktree_prepare(
        &self,
        _draft: String,
        _worktree: Option<ot_client::NewWorktree>,
    ) -> Fallible<Option<ot_client::domain::PreparedWorktreeId>> {
        self.reach()?;
        // As with the setting off.
        Ok(None)
    }

    async fn chat_thread_mode_defaults(&self) -> Fallible<ot_client::domain::ThreadModeDefaults> {
        self.reach()?;
        Ok(self.thread_mode_defaults_now())
    }

    async fn agents_list(&self) -> Fallible<Vec<AgentStatus>> {
        self.agents_answer()?;
        Ok(self.agents_now())
    }

    async fn agents_refresh(&self) -> Fallible<Vec<AgentStatus>> {
        self.agents_answer()?;
        Ok(self.agents_now())
    }

    async fn agents_update(
        &self,
        driver: String,
    ) -> Fallible<ot_client::domain::AgentUpdateResult> {
        self.reach()?;
        Ok(ot_client::domain::AgentUpdateResult {
            id: driver,
            ok: true,
            command: "claude update".to_owned(),
            output: "Successfully updated".to_owned(),
            version_before: Some("2.1.3 (Claude Code)".to_owned()),
            version_after: Some("2.1.9 (Claude Code)".to_owned()),
        })
    }

    async fn chain_list(&self) -> Fallible<Vec<ot_client::ChainDetail>> {
        self.chain_list_now()
    }

    async fn chain_create(
        &self,
        name: String,
        plan_ids: Vec<PlanId>,
    ) -> Fallible<ot_client::ChainDetail> {
        self.chain_create_now(name, plan_ids, ot_client::domain::LoopOrigin::User, None)
    }

    async fn chain_add(
        &self,
        id: ot_client::domain::ChainId,
        plan_ids: Vec<PlanId>,
    ) -> Fallible<ot_client::ChainDetail> {
        self.chain_add_now(id, plan_ids)
    }

    async fn chain_add_under(
        &self,
        id: ot_client::domain::ChainId,
        plan_ids: Vec<PlanId>,
        parent: Option<PlanId>,
    ) -> Fallible<ot_client::ChainDetail> {
        self.chain_add_under_now(id, plan_ids, parent)
    }

    async fn chain_set_parent(
        &self,
        id: ot_client::domain::ChainId,
        plan_id: PlanId,
        parent: Option<PlanId>,
    ) -> Fallible<ot_client::ChainDetail> {
        self.chain_set_parent_now(id, plan_id, parent)
    }

    async fn chain_remove(
        &self,
        id: ot_client::domain::ChainId,
        plan_id: PlanId,
    ) -> Fallible<ot_client::ChainDetail> {
        self.chain_remove_now(id, plan_id)
    }

    async fn chain_reorder(
        &self,
        id: ot_client::domain::ChainId,
        plan_ids: Vec<PlanId>,
    ) -> Fallible<ot_client::ChainDetail> {
        self.chain_reorder_now(id, plan_ids)
    }

    async fn chain_retry(
        &self,
        id: ot_client::domain::ChainId,
        plan_id: PlanId,
    ) -> Fallible<ot_client::ChainDetail> {
        self.chain_retry_now(id, plan_id)
    }

    async fn chain_clear_finished(
        &self,
        id: ot_client::domain::ChainId,
    ) -> Fallible<ot_client::ChainDetail> {
        self.chain_clear_finished_now(id)
    }

    async fn chain_update_settings(
        &self,
        id: ot_client::domain::ChainId,
        patch: ot_client::ChainSettingsPatch,
    ) -> Fallible<ot_client::ChainDetail> {
        self.chain_settings_now(id, patch)
    }

    async fn chain_start(
        &self,
        id: ot_client::domain::ChainId,
    ) -> Fallible<ot_client::ChainDetail> {
        self.chain_command_now(id, ot_client::domain::ChainCommand::Start)
    }

    async fn chain_pause(
        &self,
        id: ot_client::domain::ChainId,
    ) -> Fallible<ot_client::ChainDetail> {
        self.chain_command_now(id, ot_client::domain::ChainCommand::Pause)
    }

    async fn chain_stop(&self, id: ot_client::domain::ChainId) -> Fallible<ot_client::ChainDetail> {
        self.chain_command_now(id, ot_client::domain::ChainCommand::Stop)
    }

    async fn chain_delete(&self, id: ot_client::domain::ChainId) -> Fallible<()> {
        self.chain_delete_now(id)
    }

    async fn chain_delegate(
        &self,
        parent: ot_client::domain::LoopId,
        name: String,
        plan_ids: Vec<PlanId>,
    ) -> Fallible<ot_client::ChainDetail> {
        self.chain_delegate_now(parent, name, plan_ids)
    }

    async fn loop_overview(&self) -> Fallible<ot_client::LoopsOverview> {
        self.loop_overview_now()
    }

    async fn loop_start(&self, plan_id: PlanId) -> Fallible<ot_client::LoopStarted> {
        self.loop_start_now(plan_id)
    }

    async fn loop_start_many(
        &self,
        plan_ids: Vec<PlanId>,
    ) -> Fallible<Vec<ot_client::LoopStartOutcome>> {
        self.loop_start_many_now(plan_ids)
    }

    async fn loop_resume(&self, id: ot_client::domain::LoopId) -> Fallible<ot_client::LoopStarted> {
        self.loop_resume_now(id)
    }

    async fn loop_stop(
        &self,
        id: ot_client::domain::LoopId,
        stop_children: bool,
    ) -> Fallible<ot_client::domain::Loop> {
        self.loop_stop_now(id, stop_children)
    }

    async fn loop_delete(&self, id: ot_client::domain::LoopId) -> Fallible<()> {
        self.loop_delete_now(id)
    }

    async fn loop_update_settings(
        &self,
        id: ot_client::domain::LoopId,
        patch: ot_client::LoopSettingsPatch,
    ) -> Fallible<ot_client::domain::Loop> {
        self.loop_settings_now(id, patch)
    }

    async fn loop_delegate(
        &self,
        parent: ot_client::domain::LoopId,
        plan_id: PlanId,
    ) -> Fallible<ot_client::LoopDelegated> {
        self.loop_delegate_now(parent, plan_id)
    }

    async fn path_get(&self) -> Fallible<ot_client::PathInfo> {
        self.reach()?;
        Ok(self.state().path.clone())
    }

    async fn path_set(&self, update: ot_client::PathUpdate) -> Fallible<ot_client::PathInfo> {
        self.reach()?;
        for entry in &update.add {
            // The daemon's rule (`ot_api::check_extra_path`), for the demo.
            if !entry.starts_with('/') || entry.contains([':', '\n', '\r', '\0']) {
                return Err(ClientFailure::new(
                    FailureKind::Invalid,
                    format!("{entry:?} is not an absolute directory path"),
                ));
            }
        }
        let mut state = self.state();
        let path = &mut state.path;
        path.extra_path.retain(|e| !update.remove.contains(e));
        for entry in update.add {
            if !path.extra_path.contains(&entry) {
                path.extra_path.push(entry);
            }
        }
        path.extra_path_applied = !path.extra_path.is_empty();
        path.effective = path
            .extra_path
            .iter()
            .map(String::as_str)
            .chain(std::iter::once("/usr/bin:/bin"))
            .collect::<Vec<_>>()
            .join(":");
        Ok(path.clone())
    }

    async fn chat_list(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        view: ChatListKind,
        filter: ChatListFilter,
    ) -> Fallible<Page<ChatListItem>> {
        self.reach()?;
        self.chat_page(after, limit, view, &filter)
    }

    async fn chat_counts(
        &self,
        title: Option<String>,
        project_id: Option<ProjectId>,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<ChatCounts> {
        self.reach()?;
        Ok(self.chat_counts_now(title.as_deref(), project_id, repository_id))
    }

    async fn chat_count(&self) -> Fallible<u32> {
        self.reach()?;
        Ok(self.chat_default_count())
    }

    async fn chat_get(&self, id: ChatId) -> Fallible<Option<ChatListItem>> {
        self.reach()?;
        Ok(self.chat_row(id))
    }

    async fn chat_for_plan(&self, plan_id: PlanId) -> Fallible<Option<ChatListItem>> {
        self.reach()?;
        Ok(self.chat_for_plan_now(plan_id))
    }

    async fn chat_children(&self, chat_id: ChatId) -> Fallible<Vec<ChatChild>> {
        self.reach()?;
        Ok(self.chat_children_now(chat_id))
    }

    async fn chat_create(&self, title: Option<String>, targets: Vec<CheckoutId>) -> Fallible<Chat> {
        self.reach()?;
        self.chat_create_now(title, targets)
    }

    async fn chat_link_issue(
        &self,
        chat_id: ChatId,
        reference: String,
    ) -> Fallible<Vec<ot_client::domain::ChatIssueLink>> {
        self.reach()?;
        self.chat_link_issue_now(chat_id, &reference)
    }

    async fn chat_unlink_issue(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        key: String,
    ) -> Fallible<Vec<ot_client::domain::ChatIssueLink>> {
        self.reach()?;
        self.chat_unlink_issue_now(chat_id, repository_id, &key)
    }

    async fn chat_removed_captures(&self, _chat_id: ChatId) -> Fallible<Vec<String>> {
        self.reach()?;
        Ok(Vec::new())
    }

    async fn chat_issue_links(
        &self,
        chat_id: ChatId,
    ) -> Fallible<Vec<ot_client::domain::ChatIssueLink>> {
        self.reach()?;
        self.chat_issue_links_now(chat_id)
    }

    async fn chat_regenerate_title(&self, id: ChatId) -> Fallible<Chat> {
        self.reach()?;
        self.chat_regenerate_title_now(id)
    }

    async fn chat_rename(&self, id: ChatId, title: String) -> Fallible<Chat> {
        self.reach()?;
        self.chat_rename_now(id, title)
    }

    async fn chat_pin(&self, id: ChatId, pinned: bool) -> Fallible<Chat> {
        self.reach()?;
        self.chat_pin_now(id, pinned)
    }

    async fn chat_unlink_pull_request(&self, id: ChatId, url: String) -> Fallible<Chat> {
        self.reach()?;
        self.edit_chat(id, |chat, _| {
            chat.pull_requests.retain(|pr| pr.url != url);
            Ok(())
        })
    }

    async fn chat_wake_on_pr(&self, id: ChatId) -> Fallible<bool> {
        self.reach()?;
        Ok(!self.state().wake_off.contains(&id))
    }

    async fn chat_set_wake_on_pr(&self, id: ChatId, on: bool) -> Fallible<bool> {
        self.reach()?;
        let mut state = self.state();
        if on {
            state.wake_off.remove(&id);
        } else {
            state.wake_off.insert(id);
        }
        Ok(on)
    }

    async fn chat_pin_reorder(&self, ids: Vec<ChatId>) -> Fallible<Vec<ChatId>> {
        self.reach()?;
        Ok(self.chat_pin_reorder_now(&ids))
    }

    async fn chat_groups(&self) -> Fallible<Vec<ChatGroup>> {
        self.reach()?;
        Ok(self.chat_groups_now())
    }

    async fn chat_group_create(&self, name: String) -> Fallible<ChatGroup> {
        self.reach()?;
        self.chat_group_create_now(name)
    }

    async fn chat_group_rename(&self, id: ChatGroupId, name: String) -> Fallible<ChatGroup> {
        self.reach()?;
        self.chat_group_rename_now(id, name)
    }

    async fn chat_group_delete(&self, id: ChatGroupId) -> Fallible<()> {
        self.reach()?;
        self.chat_group_delete_now(id)
    }

    async fn chat_group_reorder(&self, ids: Vec<ChatGroupId>) -> Fallible<Vec<ChatGroup>> {
        self.reach()?;
        Ok(self.chat_group_reorder_now(&ids))
    }

    async fn chat_group_pin(&self, id: ChatGroupId, pinned: bool) -> Fallible<ChatGroup> {
        self.reach()?;
        self.chat_group_pin_now(id, pinned)
    }

    async fn chat_set_group(&self, id: ChatId, group_id: Option<ChatGroupId>) -> Fallible<Chat> {
        self.reach()?;
        self.chat_set_group_now(id, group_id)
    }

    async fn chat_delete(&self, id: ChatId) -> Fallible<Chat> {
        self.reach()?;
        self.chat_delete_now(id)
    }

    async fn chat_restore(&self, id: ChatId) -> Fallible<Chat> {
        self.reach()?;
        self.chat_restore_now(id)
    }

    async fn chat_archive(&self, id: ChatId) -> Fallible<Chat> {
        self.reach()?;
        self.chat_archive_now(id)
    }

    async fn chat_settle(&self, id: ChatId, since: Option<UnixMillis>) -> Fallible<Chat> {
        self.chat_rest(id, RestAction::Settle, since)
    }
    async fn chat_unsettle(&self, id: ChatId, since: Option<UnixMillis>) -> Fallible<Chat> {
        self.chat_rest(id, RestAction::Reactivate, since)
    }
    async fn chat_snooze(
        &self,
        id: ChatId,
        until: Option<UnixMillis>,
        since: Option<UnixMillis>,
    ) -> Fallible<Chat> {
        self.chat_rest(id, RestAction::Snooze { until }, since)
    }
    async fn chat_wake(&self, id: ChatId, since: Option<UnixMillis>) -> Fallible<Chat> {
        self.chat_rest(id, RestAction::Wake, since)
    }
    async fn chat_resume_at_reset(&self, _id: ChatId) -> Fallible<Chat> {
        self.reach()?;
        // The demo's turns never stop on a usage limit, so nothing has a reset to wait for.
        Err(ClientFailure::new(
            FailureKind::Invalid,
            "the thread's latest turn did not stop on a usage limit",
        ))
    }
    async fn chat_cancel_resume(&self, id: ChatId) -> Fallible<Chat> {
        self.reach()?;
        self.edit_chat(id, |chat, _| {
            chat.resume_at = None;
            Ok(())
        })
    }
    async fn chat_set_auto_settle(&self, id: ChatId, auto_settle: bool) -> Fallible<Chat> {
        self.reach()?;
        self.chat_set_auto_settle_now(id, auto_settle)
    }
    async fn chat_set_browser(&self, id: ChatId, browser: bool) -> Fallible<Chat> {
        self.reach()?;
        self.chat_set_browser_now(id, browser)
    }
    async fn chat_set_devices(&self, id: ChatId, devices: bool) -> Fallible<Chat> {
        self.reach()?;
        self.chat_set_devices_now(id, devices)
    }
    async fn chat_set_browser_profile(
        &self,
        id: ChatId,
        profile: Option<ot_client::domain::BrowserProfileId>,
    ) -> Fallible<Chat> {
        self.reach()?;
        if profile.is_some() {
            demo_profile_index(&self.state(), profile)?;
        }
        self.chat_set_browser_profile_now(id, profile)
    }

    async fn chat_unarchive(&self, id: ChatId) -> Fallible<Chat> {
        self.reach()?;
        self.chat_unarchive_now(id)
    }

    async fn chat_mark_read(&self, id: ChatId) -> Fallible<Chat> {
        self.reach()?;
        self.chat_set_unread_now(id, false)
    }

    async fn chat_bulk(
        &self,
        ids: Vec<ChatId>,
        action: ChatBulkAction,
        group_id: Option<ChatGroupId>,
        until: Option<UnixMillis>,
        from_group_id: Option<ChatGroupId>,
    ) -> Fallible<ChatBulkResult> {
        self.reach()?;
        let ids = match from_group_id {
            Some(from) => self.chat_group_members_now(from)?,
            None => ids,
        };
        let mut seen = std::collections::HashSet::new();
        let mut result = ChatBulkResult::default();
        for id in ids {
            if !seen.insert(id) {
                continue;
            }
            let outcome = match action {
                ChatBulkAction::Archive => self.chat_archive_now(id),
                ChatBulkAction::Settle => self.chat_settle_now(id),
                ChatBulkAction::Unsettle => self.chat_unsettle_now(id),
                ChatBulkAction::Snooze => self.chat_snooze_now(id, until),
                ChatBulkAction::Wake => self.chat_wake_now(id),
                ChatBulkAction::SetGroup => self.chat_set_group_now(id, group_id),
                ChatBulkAction::MarkRead => self.chat_set_unread_now(id, false),
                ChatBulkAction::Delete => self.chat_delete_now(id),
            };
            match outcome {
                Ok(chat) => result.changed.push(chat),
                Err(failure) => result.failed.push(ChatBulkFailure {
                    id,
                    message: failure.to_string(),
                }),
            }
        }
        Ok(result)
    }

    async fn chat_mark_unread(&self, id: ChatId) -> Fallible<Chat> {
        self.reach()?;
        self.chat_set_unread_now(id, true)
    }

    async fn chat_fork(&self, chat_id: ChatId) -> Fallible<Chat> {
        self.reach()?;
        self.chat_fork_now(chat_id)
    }

    async fn chat_continuation(
        &self,
        chat_id: ChatId,
    ) -> Fallible<Option<ot_client::ChatContinuation>> {
        self.reach()?;
        Ok(self
            .state()
            .continuations
            .iter()
            .find(|c| c.chat_id == chat_id)
            .cloned())
    }

    async fn chat_continue_targets(
        &self,
        _chat_id: ChatId,
    ) -> Fallible<Vec<ot_client::ContinueTarget>> {
        self.reach()?;
        let state = self.state();
        Ok(state
            .machines
            .iter()
            .map(|machine| ot_client::ContinueTarget {
                machine: machine.name.clone(),
                environment: Some(machine.name.clone()),
                reachable: true,
                blocker: state
                    .continue_blockers
                    .iter()
                    .find(|(name, _)| *name == machine.name)
                    .map(|(_, why)| why.clone()),
            })
            .collect())
    }

    async fn chat_continue_on(
        &self,
        chat_id: ChatId,
        machine: String,
    ) -> Fallible<ot_client::ContinueResult> {
        self.reach()?;
        let mut state = self.state();
        let new_chat_id = ChatId::new_v7();
        let continuation = ot_client::ChatContinuation {
            chat_id,
            direction: ot_client::ContinuationDirection::To,
            machine: machine.clone(),
            environment: machine.clone(),
            other_chat_id: new_chat_id,
            at: UnixMillis::now(),
        };
        state.continuations.push(continuation.clone());
        Ok(ot_client::ContinueResult {
            continuation,
            new_chat_id,
            link: format!("openthrottle://chat/{new_chat_id}?machine={machine}"),
        })
    }

    async fn chat_clear(&self, chat_id: ChatId) -> Fallible<AgentSessionChange> {
        self.reach()?;
        self.chat_next_session_now(chat_id, AgentSessionEnd::Cleared)
    }

    async fn chat_compact(&self, _chat_id: ChatId) -> Fallible<ChatTurn> {
        self.reach()?;
        Err(demo_has_no_agent())
    }

    async fn chat_restart(&self, chat_id: ChatId) -> Fallible<AgentSessionChange> {
        self.reach()?;
        self.chat_next_session_now(chat_id, AgentSessionEnd::Restarted)
    }

    async fn chat_turns(
        &self,
        chat_id: ChatId,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> Fallible<ChatTurnsPage> {
        self.reach()?;
        self.chat_turns_now(chat_id, before, limit)
    }

    async fn chat_find(&self, chat_id: ChatId, query: String) -> Fallible<ot_api::ChatFindResult> {
        self.reach()?;
        self.chat_find_now(chat_id, &query)
    }

    async fn chat_send(
        &self,
        chat_id: Option<ChatId>,
        prompt: String,
        _driver: Option<String>,
        settings: Option<TurnSettings>,
        attachments: Vec<AttachmentId>,
    ) -> Fallible<ChatSent> {
        self.reach()?;
        let sent = self.chat_send_now(chat_id, &prompt, settings, &attachments)?;
        // The demo's turn starts at once and carries the chat's linked issues with it.
        if !sent.queued {
            self.mark_chat_issue_links_sent(sent.chat.id);
        }
        Ok(sent)
    }

    async fn attachment_upload_begin(
        &self,
        file_name: String,
        byte_size: u64,
    ) -> Fallible<AttachmentId> {
        self.attachment_upload_begin_now(file_name, byte_size)
    }

    async fn attachment_upload_chunk(
        &self,
        id: AttachmentId,
        offset: u64,
        data: Vec<u8>,
    ) -> Fallible<()> {
        self.attachment_upload_chunk_now(id, offset, &data)
    }

    async fn attachment_upload_finish(&self, id: AttachmentId) -> Fallible<Attachment> {
        self.attachment_upload_finish_now(id)
    }

    async fn attachment_upload_cancel(&self, id: AttachmentId) -> Fallible<()> {
        self.attachment_upload_cancel_now(id);
        Ok(())
    }

    async fn attachment_upload(&self, file_name: String, data: Vec<u8>) -> Fallible<Attachment> {
        self.reach()?;
        self.attachment_upload_now(&file_name, data)
    }

    async fn attachment_read(&self, id: AttachmentId, offset: u64) -> Fallible<AttachmentData> {
        let mut answer = self.attachment_get_now(id)?;
        let from = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(answer.data.0.len());
        answer.data.0.drain(..from);
        answer
            .data
            .0
            .truncate(ot_client::domain::ATTACHMENT_CHUNK_BYTES);
        Ok(answer)
    }

    async fn attachment_get(&self, id: AttachmentId) -> Fallible<AttachmentData> {
        self.reach()?;
        self.attachment_get_now(id)
    }

    async fn composer_prompts_recent(&self) -> Fallible<Vec<String>> {
        self.reach()?;
        Ok(self.composer_prompts_recent_now())
    }

    async fn composer_suggest(
        &self,
        _turn_id: ot_client::domain::ChatTurnId,
    ) -> Fallible<Option<String>> {
        self.reach()?;
        Ok(None)
    }

    async fn composer_stash_list(&self) -> Fallible<Vec<ComposerStash>> {
        self.reach()?;
        Ok(self.composer_stash_list_now())
    }

    async fn composer_stash_add(&self, content: ComposerStashContent) -> Fallible<()> {
        self.reach()?;
        self.composer_stash_add_now(content)
    }

    async fn composer_stash_take(
        &self,
        id: ot_client::domain::ComposerStashId,
        replacement: Option<ComposerStashContent>,
    ) -> Fallible<ComposerStash> {
        self.reach()?;
        self.composer_stash_take_now(id, replacement)
    }

    async fn composer_stash_delete(&self, id: ot_client::domain::ComposerStashId) -> Fallible<()> {
        self.reach()?;
        self.composer_stash_delete_now(id);
        Ok(())
    }

    async fn composer_draft_get(
        &self,
        target: ComposerDraftTarget,
    ) -> Fallible<Option<ComposerDraft>> {
        self.reach()?;
        Ok(self.composer_draft_get_now(target))
    }

    async fn composer_draft_save(
        &self,
        target: ComposerDraftTarget,
        text: String,
        items: Vec<ComposerDraftItem>,
        worktree: Option<Vec<RepositoryId>>,
    ) -> Fallible<()> {
        self.reach()?;
        self.composer_draft_save_now(target, text, items, worktree);
        Ok(())
    }

    /// The demo's visuals inline no local image, so none is kept.
    async fn visual_get(&self, _id: String) -> Fallible<String> {
        self.reach()?;
        Err(ClientFailure::new(FailureKind::NotFound, "no such visual"))
    }

    async fn visual_for_tool_call(
        &self,
        _chat_id: ChatId,
        _call_id: String,
    ) -> Fallible<Option<String>> {
        self.reach()?;
        Ok(None)
    }

    async fn chat_cancel(&self, chat_id: ChatId) -> Fallible<Option<ChatTurn>> {
        self.reach()?;
        self.chat_cancel_now(chat_id)
    }

    async fn chat_permission_respond(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        _request_id: String,
        decision: PermissionChoice,
        _message: Option<String>,
        rule: Option<RuleSpec>,
    ) -> Fallible<()> {
        // The demo agent never waits on an answer; only "always allow" and "allow on every run"
        // have an effect to keep.
        self.reach()?;
        self.chat_permission_respond_now(chat_id, turn_id, decision, rule)
    }

    async fn chat_permission_automation_offer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        _request_id: String,
    ) -> Fallible<Option<ot_client::AutomationGrantOffer>> {
        self.reach()?;
        Ok(self.automation_offer_now(chat_id, turn_id))
    }

    async fn chat_permission_push_hooks(
        &self,
        _chat_id: ChatId,
        _turn_id: ChatTurnId,
        _request_id: String,
    ) -> Fallible<Vec<ot_client::PushConfirmation>> {
        self.reach()?;
        Ok(Vec::new())
    }

    async fn chat_permission_repository_offer(
        &self,
        chat_id: ChatId,
        _turn_id: ChatTurnId,
        _request_id: String,
    ) -> Fallible<Option<ot_client::RepositoryGrantOffer>> {
        self.reach()?;
        Ok(self.repository_offer_now(chat_id))
    }

    async fn repository_rules_list(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<Vec<RepositoryRule>> {
        self.reach()?;
        Ok(self.repository_rules_now(repository_id))
    }

    async fn repository_rules_revoke(
        &self,
        repository_id: RepositoryId,
        rule_id: RepositoryRuleId,
    ) -> Fallible<()> {
        self.reach()?;
        self.repository_rules_revoke_now(repository_id, rule_id)
    }

    async fn chat_rules_revoke(&self, chat_id: ChatId, rule_id: ChatRuleId) -> Fallible<()> {
        self.reach()?;
        self.chat_rules_revoke_now(chat_id, rule_id)
    }

    async fn chat_secrets_answer(
        &self,
        _chat_id: ChatId,
        _turn_id: ChatTurnId,
        _request_id: String,
        _answer: ot_client::SecretAnswer,
    ) -> Fallible<()> {
        // The demo agent never asks for one.
        self.reach()
    }
    async fn chat_secrets_add(
        &self,
        chat_id: ChatId,
        secrets: Vec<ot_client::NewChatSecret>,
    ) -> Fallible<Vec<ot_client::domain::ChatSecretFile>> {
        self.reach()?;
        // The demo writes no file.
        let file = |secret: ot_client::NewChatSecret| ot_client::domain::ChatSecretFile {
            id: ot_client::domain::ChatSecretId::new_v7(),
            chat_id,
            path: format!("/demo/thread-secrets/{}", secret.name),
            name: secret.name,
            created_at: UnixMillis(0),
            expires_at: UnixMillis(ot_client::domain::SECRET_FILE_LIFE_MS),
            removed_at: None,
        };
        Ok(secrets.into_iter().map(file).collect())
    }
    async fn chat_start_with_secrets(
        &self,
        prompt: String,
        driver: Option<String>,
        settings: TurnSettings,
        attachments: Vec<AttachmentId>,
        _secrets: Vec<ot_client::NewChatSecret>,
    ) -> Fallible<ChatSent> {
        self.chat_send(None, prompt, driver, Some(settings), attachments)
            .await
    }
    async fn takes_secrets(&self) -> Fallible<bool> {
        self.reach()?;
        Ok(true)
    }
    async fn chat_secrets_remove(&self, _id: ot_client::domain::ChatSecretId) -> Fallible<()> {
        self.reach()
    }
    async fn chat_question_answer(
        &self,
        _chat_id: ChatId,
        _turn_id: ChatTurnId,
        _request_id: String,
        _answers: Option<QuestionAnswers>,
        _attachments: QuestionAttachments,
    ) -> Fallible<()> {
        // The demo agent never asks, so there is nothing to answer.
        self.reach()
    }
    async fn chat_app_resolve_many(
        &self,
        _chat_id: ChatId,
        calls: Vec<ot_client::ChatAppCall>,
    ) -> Fallible<Vec<ot_client::ChatAppResolution>> {
        self.reach()?;
        Ok(calls
            .into_iter()
            .map(|call| ot_client::ChatAppResolution {
                app: self.chat_app(&call.call_id),
                call_id: call.call_id,
                error: None,
            })
            .collect())
    }

    async fn chat_app_call_tool(
        &self,
        _chat_id: ChatId,
        _turn_id: ChatTurnId,
        _call_id: String,
        tool: String,
        arguments: serde_json::Map<String, serde_json::Value>,
    ) -> Fallible<serde_json::Value> {
        self.reach()?;
        // The demo's apps get an echo: what was called, with what.
        Ok(serde_json::json!({"content": [{"type": "text",
            "text": format!("{tool} {}", serde_json::Value::Object(arguments))}]}))
    }

    async fn chat_queue_edit(&self, turn_id: ChatTurnId, edit: TurnEdit) -> Fallible<ChatTurn> {
        self.reach()?;
        self.chat_queue_edit_now(turn_id, edit)
    }

    async fn chat_queue_remove(&self, turn_id: ChatTurnId) -> Fallible<()> {
        self.reach()?;
        self.chat_queue_remove_now(turn_id)
    }

    async fn chat_steer(&self, turn_id: ChatTurnId) -> Fallible<ChatTurn> {
        self.reach()?;
        self.chat_steer_now(turn_id)
    }

    async fn chat_queue_send_now(&self, turn_id: ChatTurnId) -> Fallible<ChatTurn> {
        self.reach()?;
        self.chat_queue_send_now_now(turn_id)
    }

    async fn chat_session(&self, chat_id: ChatId) -> Fallible<ChatSession> {
        self.reach()?;
        self.chat_session_now(chat_id)
    }

    async fn subscribe_chat(&self, chat_id: ChatId, since: Option<i64>) -> Fallible<ChatStream> {
        self.reach()?;
        self.subscribe_chat_now(chat_id, since)
    }

    async fn subscribe_chat_list(&self, _view: ChatListKind) -> Fallible<ChatListStream> {
        self.reach()?;
        Ok(self.subscribe_chat_list_now())
    }

    async fn automation_list(&self) -> Fallible<Vec<AutomationListItem>> {
        self.reach()?;
        Ok(self.automations_now())
    }

    async fn automation_get(&self, id: AutomationId) -> Fallible<Option<AutomationListItem>> {
        self.reach()?;
        Ok(self.automation_get_now(id))
    }

    async fn automation_create(&self, automation: NewAutomation) -> Fallible<AutomationListItem> {
        self.reach()?;
        self.automation_create_now(automation)
    }

    async fn automation_update(
        &self,
        id: AutomationId,
        automation: AutomationDraft,
    ) -> Fallible<AutomationListItem> {
        self.reach()?;
        self.automation_update_now(id, automation)
    }

    async fn automation_duplicate(&self, id: AutomationId) -> Fallible<AutomationListItem> {
        self.reach()?;
        self.automation_duplicate_now(id)
    }

    async fn automation_set_enabled(
        &self,
        id: AutomationId,
        enabled: bool,
    ) -> Fallible<AutomationListItem> {
        self.reach()?;
        self.automation_set_enabled_now(id, enabled)
    }

    async fn automation_approve(&self, id: AutomationId) -> Fallible<AutomationListItem> {
        self.reach()?;
        self.automation_approve_now(id)
    }

    async fn automation_delete(&self, id: AutomationId) -> Fallible<AutomationListItem> {
        self.reach()?;
        self.automation_delete_now(id)
    }

    async fn automation_runs_where(
        &self,
        subject: Option<ot_client::RunSubjectName>,
        tag: Option<String>,
        after: Option<Cursor>,
        limit: u32,
    ) -> Fallible<Page<AutomationRun>> {
        self.reach()?;
        self.automation_runs_where_page(subject.as_ref(), tag.as_deref(), after, limit)
    }

    async fn automation_run_tags(&self) -> Fallible<Vec<String>> {
        self.reach()?;
        Ok(self.automation_run_tags_now())
    }

    async fn automation_run_now(
        &self,
        id: AutomationId,
        item: Option<String>,
    ) -> Fallible<AutomationRunStarted> {
        self.reach()?;
        self.automation_run_now_now(id, item)
    }

    async fn automation_runs(
        &self,
        automation_id: AutomationId,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> Fallible<Page<AutomationRun>> {
        self.reach()?;
        self.automation_runs_page(automation_id, after, limit)
    }

    async fn automation_preview(
        &self,
        spec: AutomationSpec,
        timezone: String,
    ) -> Fallible<AutomationPreview> {
        self.reach()?;
        self.automation_preview_now(&spec, &timezone)
    }

    async fn automation_allowed_command_forms(
        &self,
        driver: String,
        commands: Vec<String>,
    ) -> Fallible<Vec<ot_client::AllowedCommandGrant>> {
        self.reach()?;
        Ok(self.allowed_command_forms_now(&driver, commands))
    }

    async fn subscribe_automation_list(&self) -> Fallible<AutomationListStream> {
        self.reach()?;
        Ok(self.subscribe_automation_list_now())
    }

    async fn automation_create_webhook(
        &self,
        automation: NewAutomation,
        _webhook: ot_client::domain::WebhookConfig,
    ) -> Fallible<ot_client::WebhookCreated> {
        self.reach()?;
        let item = self.automation_create_now(automation)?;
        Ok(ot_client::WebhookCreated {
            item,
            url: "https://relay.example/h/memory-token".to_owned(),
            secret: "memory-secret".to_owned(),
        })
    }

    async fn automation_update_webhook(
        &self,
        id: AutomationId,
        automation: AutomationDraft,
        _webhook: ot_client::domain::WebhookConfig,
    ) -> Fallible<AutomationListItem> {
        self.reach()?;
        self.automation_update_now(id, automation)
    }

    async fn automation_webhook(
        &self,
        _id: AutomationId,
    ) -> Fallible<Option<ot_client::WebhookInfo>> {
        self.reach()?;
        Ok(None)
    }

    async fn automation_rotate_webhook_token(
        &self,
        _id: AutomationId,
    ) -> Fallible<ot_client::WebhookRotated> {
        self.reach()?;
        Ok(ot_client::WebhookRotated {
            url: Some("https://relay.example/h/rotated-token".to_owned()),
            secret: None,
        })
    }

    async fn automation_rotate_webhook_secret(
        &self,
        _id: AutomationId,
    ) -> Fallible<ot_client::WebhookRotated> {
        self.reach()?;
        Ok(ot_client::WebhookRotated {
            url: None,
            secret: Some("rotated-secret".to_owned()),
        })
    }

    async fn automation_deliveries(
        &self,
        _automation_id: AutomationId,
    ) -> Fallible<Vec<ot_client::domain::WebhookDelivery>> {
        self.reach()?;
        Ok(Vec::new())
    }

    async fn automation_test_delivery(
        &self,
        _automation_id: AutomationId,
        _headers: Vec<(String, String)>,
        payload: String,
    ) -> Fallible<ot_client::WebhookTestResult> {
        self.reach()?;
        Ok(ot_client::WebhookTestResult {
            outcome: ot_client::domain::DeliveryOutcome::Accepted,
            reason: None,
            prompt: Some(payload),
            runs_command: false,
        })
    }

    // Its automations send prompts, and so have no script that saves anything.
    async fn automation_saved_state(
        &self,
        _automation_id: AutomationId,
    ) -> Fallible<Vec<ot_client::AutomationStateEntry>> {
        self.reach()?;
        Ok(Vec::new())
    }

    async fn automation_saved_value(
        &self,
        _automation_id: AutomationId,
        _key: String,
    ) -> Fallible<Option<ot_client::SavedValue>> {
        self.reach()?;
        Ok(None)
    }

    async fn delete_automation_saved_value(
        &self,
        _automation_id: AutomationId,
        _key: String,
    ) -> Fallible<()> {
        self.reach()
    }

    async fn clear_automation_saved_state(&self, _automation_id: AutomationId) -> Fallible<()> {
        self.reach()
    }

    async fn automation_item_source(
        &self,
        repository_id: RepositoryId,
        _trigger: ot_client::domain::AutomationRunTrigger,
    ) -> Fallible<ot_client::ItemSourceInfo> {
        self.reach()?;
        let labels = self.issues_labels_now(repository_id)?;
        Ok(ot_client::ItemSourceInfo {
            service: ot_client::domain::IssueTrackerKind::GitHub,
            account: Some(ot_client::domain::IssueUser::named("you")),
            account_problem: None,
            authors_by_login: true,
            labels: Some(labels.into_iter().map(|label| label.name).collect()),
            labels_problem: None,
        })
    }

    // The demo's automations send prompts, so it has no command run to read.
    async fn command_run(&self, _run_id: AutomationRunId) -> Fallible<ot_client::CommandRunDetail> {
        self.reach()?;
        Err(no_command_run())
    }

    async fn command_run_event(
        &self,
        _run_id: AutomationRunId,
    ) -> Fallible<ot_client::CommandRunEvent> {
        self.reach()?;
        Err(no_command_run())
    }

    async fn command_step_output(
        &self,
        _run_id: AutomationRunId,
        _name: String,
    ) -> Fallible<ot_client::CommandStepOutput> {
        self.reach()?;
        Err(no_command_run())
    }

    async fn command_run_log(
        &self,
        _run_id: AutomationRunId,
        _before: u64,
    ) -> Fallible<ot_client::CommandLogPage> {
        self.reach()?;
        Err(no_command_run())
    }

    async fn follow_command_run_log(
        &self,
        _run_id: AutomationRunId,
        _from: Option<u64>,
    ) -> Fallible<crate::client::RunLogStream> {
        self.reach()?;
        Err(no_command_run())
    }

    async fn cancel_automation_run(&self, _run_id: AutomationRunId) -> Fallible<AutomationRun> {
        self.reach()?;
        Err(no_command_run())
    }

    async fn resume_command_run(&self, _run_id: AutomationRunId) -> Fallible<AutomationRun> {
        self.reach()?;
        Err(no_command_run())
    }

    async fn start_command_run_over(&self, _run_id: AutomationRunId) -> Fallible<AutomationRun> {
        self.reach()?;
        Err(no_command_run())
    }

    async fn answer_command_question(
        &self,
        _run_id: AutomationRunId,
        _name: String,
        _choice: String,
        _note: Option<String>,
    ) -> Fallible<()> {
        self.reach()?;
        Err(no_command_run())
    }

    async fn subscribe_deliveries(
        &self,
        _automation_id: AutomationId,
    ) -> Fallible<tokio::sync::mpsc::UnboundedReceiver<()>> {
        self.reach()?;
        let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Ok(rx)
    }

    async fn webhook_relay(&self) -> Fallible<ot_client::WebhookRelayStatus> {
        self.reach()?;
        Ok(ot_client::WebhookRelayStatus::default())
    }

    async fn set_webhook_relay(
        &self,
        update: ot_client::WebhookRelayUpdate,
    ) -> Fallible<ot_client::WebhookRelayStatus> {
        self.reach()?;
        Ok(ot_client::WebhookRelayStatus {
            url: update.url.unwrap_or_default(),
            ..Default::default()
        })
    }

    async fn dismiss_webhook_relay(
        &self,
        _automation_id: Option<AutomationId>,
    ) -> Fallible<ot_client::WebhookRelayStatus> {
        self.reach()?;
        Ok(ot_client::WebhookRelayStatus::default())
    }

    async fn actions_list(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<Vec<ot_client::domain::ProjectAction>> {
        self.reach()?;
        Ok(self.actions_list_now(repository_id))
    }

    async fn actions_suggest(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<Vec<ot_client::domain::ActionSuggestion>> {
        self.reach()?;
        self.actions_suggest_now(repository_id)
            .map_err(|message| ClientFailure::new(FailureKind::Other, message))
    }

    async fn actions_create(
        &self,
        action: ot_client::domain::NewProjectAction,
    ) -> Fallible<ot_client::domain::ProjectAction> {
        self.reach()?;
        self.action_create_now(action)
    }

    async fn actions_update(
        &self,
        id: ot_client::domain::ProjectActionId,
        patch: ot_client::domain::ProjectActionPatch,
    ) -> Fallible<ot_client::domain::ProjectAction> {
        self.reach()?;
        self.action_update_now(id, patch)
    }

    async fn actions_delete(&self, id: ot_client::domain::ProjectActionId) -> Fallible<()> {
        self.reach()?;
        self.action_delete_now(id)
    }

    async fn actions_reorder(
        &self,
        repository_id: RepositoryId,
        ids: Vec<ot_client::domain::ProjectActionId>,
    ) -> Fallible<Vec<ot_client::domain::ProjectAction>> {
        self.reach()?;
        self.action_reorder_now(repository_id, &ids)
    }

    async fn actions_run(
        &self,
        action_id: ot_client::domain::ProjectActionId,
        checkout_id: CheckoutId,
        chat_id: Option<ChatId>,
    ) -> Fallible<ot_client::TerminalSummary> {
        self.reach()?;
        self.terminal_scope()?;
        self.action_run_now(action_id, checkout_id, chat_id)
    }

    async fn project_config(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::domain::ProjectConfig> {
        self.reach()?;
        Ok(self.project_config_now(repository_id))
    }

    async fn actions_approve_shared(
        &self,
        repository_id: RepositoryId,
        name: String,
        hash: String,
    ) -> Fallible<Vec<ot_client::domain::ProjectAction>> {
        self.reach()?;
        self.shared_approve_now(repository_id, &name, hash)
    }

    async fn actions_revoke_shared(
        &self,
        repository_id: RepositoryId,
        name: String,
    ) -> Fallible<Vec<ot_client::domain::ProjectAction>> {
        self.reach()?;
        self.shared_decide_now(repository_id, &name, |state| state.approved = None)
    }

    async fn actions_set_shared_hidden(
        &self,
        repository_id: RepositoryId,
        name: String,
        hidden: bool,
    ) -> Fallible<Vec<ot_client::domain::ProjectAction>> {
        self.reach()?;
        self.shared_decide_now(repository_id, &name, |state| state.hidden = hidden)
    }

    async fn actions_set_shared_shortcut(
        &self,
        repository_id: RepositoryId,
        name: String,
        shortcut: Option<ot_client::domain::ActionShortcut>,
    ) -> Fallible<Vec<ot_client::domain::ProjectAction>> {
        self.reach()?;
        self.shared_shortcut_now(repository_id, &name, shortcut)
    }

    async fn terminals_open(
        &self,
        checkout_id: Option<CheckoutId>,
        chat_id: Option<ChatId>,
    ) -> Fallible<ot_client::TerminalSummary> {
        self.reach()?;
        self.terminal_scope()?;
        self.terminal_open_now(checkout_id, chat_id)
    }

    async fn terminals_list(&self) -> Fallible<Vec<ot_client::TerminalSummary>> {
        self.reach()?;
        Ok(self.terminals_now())
    }

    async fn terminals_restart(
        &self,
        id: ot_client::TerminalId,
    ) -> Fallible<ot_client::TerminalSummary> {
        self.reach()?;
        self.terminal_restart_now(&id)
    }

    async fn terminals_input(&self, id: ot_client::TerminalId, data: Vec<u8>) -> Fallible<()> {
        self.reach()?;
        self.terminal_input_now(&id, data)
    }

    async fn terminals_search(
        &self,
        id: ot_client::TerminalId,
        query: String,
        case_sensitive: bool,
        max_matches: Option<u32>,
    ) -> Fallible<ot_client::TerminalSearchResult> {
        self.reach()?;
        self.terminal_search_now(&id, &query, case_sensitive, max_matches)
    }

    async fn terminals_resize(
        &self,
        id: ot_client::TerminalId,
        rows: u16,
        cols: u16,
    ) -> Fallible<()> {
        self.reach()?;
        self.terminal_resize_now(&id, rows, cols)
    }

    async fn terminals_clear(&self, id: ot_client::TerminalId) -> Fallible<()> {
        self.reach()?;
        self.terminal_clear_now(&id)
    }

    async fn terminals_stop(
        &self,
        id: ot_client::TerminalId,
    ) -> Fallible<ot_client::TerminalSummary> {
        self.reach()?;
        self.terminal_stop_now(&id)
    }

    async fn terminals_dismiss(&self, id: ot_client::TerminalId) -> Fallible<()> {
        self.reach()?;
        self.terminal_dismiss_now(&id)
    }

    async fn terminals_foreground(
        &self,
        id: ot_client::TerminalId,
    ) -> Fallible<ot_client::TerminalForeground> {
        self.reach()?;
        self.terminal_foreground_now(&id)
    }

    async fn subscribe_terminals(&self) -> Fallible<TerminalEventStream> {
        self.reach()?;
        self.subscribe_terminals_now()
    }

    async fn subscribe_terminal_output(
        &self,
        id: ot_client::TerminalId,
        from: Option<u64>,
    ) -> Fallible<TerminalOutputStream> {
        self.reach()?;
        self.subscribe_terminal_output_now(&id, from)
    }
    async fn project_context_list(
        &self,
        project_id: ProjectId,
    ) -> Fallible<Vec<ot_client::ContextItemSummary>> {
        self.reach()?;
        self.context_list_now(project_id)
    }

    async fn plan_context(&self, plan_id: PlanId) -> Fallible<ot_client::PlanContext> {
        self.reach()?;
        self.plan_context_now(plan_id)
    }

    async fn plan_context_override(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
        mode: Option<ot_client::domain::ContextOverrideMode>,
    ) -> Fallible<ot_client::PlanContext> {
        self.reach()?;
        self.plan_context_override_now(plan_id, item_id, mode)
    }

    async fn plan_context_promote(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
    ) -> Fallible<ot_client::PlanContext> {
        self.reach()?;
        self.plan_context_promote_now(plan_id, item_id)
    }

    /// The demo keeps no pictures.
    async fn project_context_image(
        &self,
        _id: ContextItemId,
    ) -> Fallible<Option<ot_client::ContextImage>> {
        self.reach()?;
        Ok(None)
    }

    async fn project_context_get(&self, id: ContextItemId) -> Fallible<Option<ContextItem>> {
        self.reach()?;
        Ok(self.context_get_now(id))
    }

    async fn project_context_create(&self, item: NewContextItem) -> Fallible<ContextItem> {
        self.reach()?;
        self.context_create_now(item)
    }

    async fn project_context_update(
        &self,
        id: ContextItemId,
        patch: ContextItemPatch,
    ) -> Fallible<ContextItem> {
        self.reach()?;
        self.context_update_now(id, patch)
    }

    async fn project_context_delete(&self, id: ContextItemId) -> Fallible<()> {
        self.reach()?;
        self.context_delete_now(id)
    }

    async fn project_context_reorder(
        &self,
        project_id: ProjectId,
        ids: Vec<ContextItemId>,
    ) -> Fallible<Vec<ot_client::ContextItemSummary>> {
        self.reach()?;
        self.context_reorder_now(project_id, &ids)
    }

    async fn project_context_set_image(
        &self,
        id: ContextItemId,
        data: Vec<u8>,
    ) -> Fallible<ContextItem> {
        self.reach()?;
        self.context_image_now(id, Some(&data))
    }

    async fn project_context_clear_image(&self, id: ContextItemId) -> Fallible<ContextItem> {
        self.reach()?;
        self.context_image_now(id, None)
    }

    async fn project_context_refresh(&self, id: ContextItemId) -> Fallible<ContextItem> {
        self.reach()?;
        let item = self.context_refresh_now(id)?;
        if item.kind == ot_client::domain::ContextKind::Thread {
            let daemon = self.clone();
            let wait = Duration::from_millis(self.inner.chat_step_ms.load(Ordering::SeqCst));
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                // Deleted meanwhile: nothing to write.
                let _ = daemon.finish_context_summary(id);
            });
        }
        Ok(item)
    }

    async fn project_context_cancel_refresh(&self, id: ContextItemId) -> Fallible<ContextItem> {
        self.reach()?;
        self.context_cancel_refresh_now(id)
    }

    async fn project_list_folders(&self, project_id: ProjectId) -> Fallible<Vec<ProjectFolder>> {
        self.reach()?;
        self.folders_now(project_id)
    }

    async fn project_add_folder(
        &self,
        project_id: ProjectId,
        path: String,
    ) -> Fallible<ProjectFolder> {
        self.reach()?;
        self.folder_add_now(project_id, &path)
    }

    async fn project_import_workspace(
        &self,
        project_id: ProjectId,
        path: String,
    ) -> Fallible<WorkspaceImport> {
        self.reach()?;
        self.workspace_import_now(project_id, &path)
    }

    async fn project_remove_folder(
        &self,
        project_id: ProjectId,
        folder_id: ProjectFolderId,
    ) -> Fallible<ProjectSummary> {
        self.reach()?;
        self.folder_remove_now(project_id, folder_id)
    }

    async fn project_rescan_folders(
        &self,
        project_id: ProjectId,
    ) -> Fallible<Vec<DiscoveryReport>> {
        self.reach()?;
        self.folders_rescan_now(project_id)
    }

    async fn chat_changes(
        &self,
        chat_id: ChatId,
        base: Option<ChangesBase>,
        _ignore_whitespace: bool,
    ) -> Fallible<ChatChanges> {
        self.reach()?;
        self.chat_changes_now(chat_id, base)
    }

    async fn chat_commits(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
    ) -> Fallible<ot_client::ChatCommits> {
        self.reach()?;
        self.chat_commits_now(chat_id, checkout_id)
    }

    async fn chat_files_list(
        &self,
        _chat_id: ChatId,
        _checkout_id: CheckoutId,
        dir: Option<String>,
        _show_ignored: bool,
    ) -> Fallible<ot_client::ChatFileList> {
        use ot_client::{ChatFileEntry, FileKind};
        self.reach()?;
        let dir = dir.unwrap_or_default();
        let entry = |name: &str, kind: FileKind| ChatFileEntry {
            name: name.to_owned(),
            path: if dir.is_empty() {
                name.to_owned()
            } else {
                format!("{dir}/{name}")
            },
            kind,
            size: matches!(kind, FileKind::File).then_some(24),
            ignored: false,
        };
        let entries = match dir.as_str() {
            "" => vec![
                entry("src", FileKind::Dir),
                entry("README.md", FileKind::File),
            ],
            "src" => vec![entry("lib.rs", FileKind::File)],
            _ => Vec::new(),
        };
        Ok(ot_client::ChatFileList { dir, entries })
    }

    async fn chat_files_read(
        &self,
        _chat_id: ChatId,
        _checkout_id: CheckoutId,
        path: String,
    ) -> Fallible<ot_client::ChatFileContent> {
        self.reach()?;
        let text = format!("// {path}\n");
        Ok(ot_client::ChatFileContent::Text {
            size: text.len() as u64,
            text,
            fingerprint: "demo".to_owned(),
        })
    }

    async fn chat_files_write(
        &self,
        _chat_id: ChatId,
        _checkout_id: CheckoutId,
        _path: String,
        text: String,
        _fingerprint: String,
        _overwrite: bool,
    ) -> Fallible<ot_client::ChatFileWritten> {
        self.reach()?;
        Ok(ot_client::ChatFileWritten {
            fingerprint: "demo".to_owned(),
            size: text.len() as u64,
        })
    }

    async fn chat_files_bytes(
        &self,
        _chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        offset: u64,
    ) -> Fallible<ot_client::ChatFileChunk> {
        self.reach()?;
        let served = self
            .inner
            .file_bytes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(checkout_id, path))
            .cloned()
            .unwrap_or_default();
        let start = usize::try_from(offset).map_or(served.len(), |o| o.min(served.len()));
        let end = (start + ot_client::domain::ATTACHMENT_CHUNK_BYTES).min(served.len());
        Ok(ot_client::ChatFileChunk {
            size: served.len() as u64,
            offset,
            data: ot_client::Base64Bytes(served[start..end].to_vec()),
        })
    }

    async fn chat_commit_changes(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        sha: String,
        _ignore_whitespace: bool,
    ) -> Fallible<ot_client::RepoDiff> {
        self.reach()?;
        self.chat_commit_changes_now(chat_id, checkout_id, &sha)
    }

    async fn chat_mark_file(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        fingerprint: String,
    ) -> Fallible<()> {
        self.reach()?;
        self.chat_mark_file_now(chat_id, checkout_id, &path, Some(fingerprint))
    }

    async fn chat_unmark_file(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    ) -> Fallible<()> {
        self.reach()?;
        self.chat_mark_file_now(chat_id, checkout_id, &path, None)
    }

    async fn chat_commit(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        message: Option<String>,
    ) -> Fallible<RepoActionResult> {
        self.reach()?;
        self.chat_commit_now(chat_id, checkout_id, message.as_deref())
    }

    async fn chat_push(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        _confirm_hooks: bool,
    ) -> Fallible<RepoActionResult> {
        self.reach()?;
        self.chat_push_now(chat_id, checkout_id)
    }

    async fn chat_open_pull_request(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        _draft: Option<bool>,
        _confirm_hooks: bool,
    ) -> Fallible<RepoActionResult> {
        self.reach()?;
        self.chat_open_pull_request_now(chat_id, checkout_id)
    }

    async fn chat_ship_all(
        &self,
        chat_id: ChatId,
        messages: Option<ShipMessages>,
        _draft: Option<bool>,
        _confirm_hooks: bool,
    ) -> Fallible<Vec<RepoActionResult>> {
        self.reach()?;
        self.chat_ship_all_now(chat_id, messages.as_ref())
    }

    async fn chat_add_repositories(
        &self,
        chat_id: ChatId,
        repository_ids: Vec<RepositoryId>,
        _base: Option<String>,
    ) -> Fallible<Chat> {
        self.reach()?;
        self.chat_add_repositories_now(chat_id, &repository_ids)
    }

    async fn chat_remove_pending_repository(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
    ) -> Fallible<Chat> {
        self.reach()?;
        self.chat_remove_pending_now(chat_id, repository_id)
    }

    async fn chat_rewind_preview(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
    ) -> Fallible<RewindPreview> {
        self.reach()?;
        self.chat_rewind_preview_now(chat_id, turn_id)
    }

    async fn chat_rewind(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        confirm: RewindConfirm,
    ) -> Fallible<RewindResult> {
        self.reach()?;
        self.chat_rewind_now(chat_id, turn_id, confirm)
    }

    async fn chat_edit_from(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        stash: Option<ComposerStashContent>,
        restore: Option<RewindConfirm>,
    ) -> Fallible<ot_client::EditFromResult> {
        self.reach()?;
        let rewind = match restore {
            Some(confirm) => Some(self.chat_rewind_now(chat_id, turn_id, confirm)?),
            None => None,
        };
        self.chat_edit_from_now(chat_id, turn_id, stash, rewind)
    }

    async fn chat_undo_edit(&self, chat_id: ChatId) -> Fallible<()> {
        self.reach()?;
        self.chat_undo_edit_now(chat_id)
    }

    async fn chat_goal_control(
        &self,
        chat_id: ChatId,
        action: GoalAction,
    ) -> Fallible<Option<ChatGoal>> {
        self.reach()?;
        self.chat_goal_control_now(chat_id, action)
    }

    async fn composer_sent_save(
        &self,
        turn_id: ChatTurnId,
        content: ComposerStashContent,
    ) -> Fallible<()> {
        self.reach()?;
        self.composer_sent_save_now(turn_id, content);
        Ok(())
    }

    async fn worktree_commands(&self, repository_id: RepositoryId) -> Fallible<WorktreeCommands> {
        self.reach()?;
        self.worktree_commands_now(repository_id)
    }

    async fn worktree_approve_command(
        &self,
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
        hash: String,
    ) -> Fallible<WorktreeCommands> {
        self.reach()?;
        self.worktree_approve_now(repository_id, kind, &hash)
    }

    async fn worktree_revoke_command(
        &self,
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
    ) -> Fallible<WorktreeCommands> {
        self.reach()?;
        self.worktree_revoke_now(repository_id, kind)
    }

    async fn browser_sites(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::domain::BrowserSites> {
        self.reach()?;
        self.browser_sites_now(repository_id)
    }

    async fn browser_approve_sites(
        &self,
        repository_id: RepositoryId,
        hash: String,
    ) -> Fallible<ot_client::domain::BrowserSites> {
        self.reach()?;
        self.browser_sites_approve_now(repository_id, &hash)
    }

    async fn browser_revoke_sites(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::domain::BrowserSites> {
        self.reach()?;
        self.browser_sites_revoke_now(repository_id)
    }

    async fn run_mcp_servers(
        &self,
        run_id: RunId,
    ) -> Fallible<Vec<ot_client::domain::RunMcpServer>> {
        self.reach()?;
        Ok(self.run_mcp_servers_now(run_id))
    }

    async fn loop_commands(&self, repository_id: RepositoryId) -> Fallible<LoopCommands> {
        self.reach()?;
        self.loop_commands_now(repository_id)
    }

    async fn loop_commands_set(
        &self,
        repository_id: RepositoryId,
        setting: LoopCommandsSetting,
    ) -> Fallible<LoopCommands> {
        self.reach()?;
        self.loop_commands_set_now(repository_id, setting)
    }

    async fn loop_commands_approve(
        &self,
        repository_id: RepositoryId,
        list: LoopListKind,
        hash: String,
    ) -> Fallible<LoopCommands> {
        self.reach()?;
        self.loop_commands_approve_now(repository_id, list, &hash)
    }

    async fn loop_commands_withdraw(
        &self,
        repository_id: RepositoryId,
        list: LoopListKind,
    ) -> Fallible<LoopCommands> {
        self.reach()?;
        self.loop_commands_withdraw_now(repository_id, list)
    }

    async fn loop_commands_approve_verify(
        &self,
        repository_id: RepositoryId,
        hash: String,
    ) -> Fallible<LoopCommands> {
        self.reach()?;
        self.loop_verify_approve_now(repository_id, &hash)
    }

    async fn loop_commands_withdraw_verify(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<LoopCommands> {
        self.reach()?;
        self.loop_verify_withdraw_now(repository_id)
    }
}

/// Six projects over three repositories, one of them archived, so the Projects and Repositories
/// screens have something to show; the first demo plans belong to the first project.
fn seed_projects(state: &mut State, now: i64) {
    let repository = |n: u128, name: &str, remote: &str, archived: bool| Repository {
        id: RepositoryId::from(id(5_000 + n)),
        name: name.to_owned(),
        remote_url: Some(remote.to_owned()),
        default_branch: Some("main".to_owned()),
        created_at: UnixMillis(now),
        updated_at: UnixMillis(now),
        archived_at: archived.then_some(UnixMillis(now)),
    };
    let apex = repository(1, "apex", "https://github.com/OpenThrottle/apex", false);
    let monorepo = repository(
        2,
        "openthrottle",
        "https://github.com/OpenThrottle/openthrottle",
        false,
    );
    let site = repository(
        3,
        "docs-site",
        "https://github.com/OpenThrottle/docs-site",
        true,
    );
    let (apex_id, monorepo_id, site_id) = (apex.id, monorepo.id, site.id);
    state.repositories.extend([apex, monorepo, site]);
    // Other owners, so the Repositories list groups: one in a project, one in none.
    let shiftsmart = repository(
        11,
        "native-apps",
        "https://github.com/shiftsmartinc/native-apps",
        false,
    );
    let visor = repository(
        12,
        "typescript",
        "git@github.com:visormatt/typescript.git",
        false,
    );
    let (shiftsmart_id, visor_id) = (shiftsmart.id, visor.id);
    state.repositories.extend([shiftsmart, visor]);
    for (n, repository_id, kind, path, branch, busy) in [
        (
            1,
            apex_id,
            CheckoutKind::Primary,
            "/Users/demo/code/apex",
            "main",
            false,
        ),
        (
            2,
            apex_id,
            CheckoutKind::Worktree,
            "/Users/demo/.openthrottle/worktrees/apex/feature",
            "main",
            true,
        ),
        (
            3,
            monorepo_id,
            CheckoutKind::Primary,
            "/Users/demo/code/openthrottle",
            "main",
            false,
        ),
        (
            11,
            shiftsmart_id,
            CheckoutKind::Primary,
            "/Users/demo/code/native-apps",
            "main",
            false,
        ),
        (
            12,
            visor_id,
            CheckoutKind::Primary,
            "/Users/demo/code/typescript",
            "main",
            false,
        ),
        // A second, independent clone of apex (plan 450b05c3); 5_104 is the onboarding demo's.
        (
            10,
            apex_id,
            CheckoutKind::Clone,
            "/Users/demo/code/apex-scratch",
            "spike/notes",
            false,
        ),
    ] {
        state.checkouts.push(Checkout {
            id: CheckoutId::from(id(5_100 + n)),
            repository_id,
            kind,
            path: path.to_owned(),
            branch: Some(branch.to_owned()),
            display_name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy,
            missing_since: None,
            created_at: UnixMillis(now),
            updated_at: UnixMillis(now),
        });
    }
    let project = |n: u128, name: &str, description: Option<&str>| {
        let id = ProjectId::from(id(5_200 + n));
        let mut project = new_project(
            NewProject {
                name: name.to_owned(),
                description: description.map(str::to_owned),
                ..NewProject::default()
            },
            id,
        );
        project.created_at = UnixMillis(now);
        project.updated_at = UnixMillis(now);
        project
    };
    let rebuild = project(1, "OpenThrottle Apex", Some("The Rust-native rebuild."));
    let platform = project(2, "Web platform", None);
    let (rebuild_id, platform_id) = (rebuild.id, platform.id);
    state.projects.extend([rebuild, platform]);
    state.links.extend([
        (rebuild_id, apex_id),
        (platform_id, monorepo_id),
        (platform_id, site_id),
    ]);
    // A repository in several projects, so the Repositories list shows its capped badge stack.
    state
        .links
        .push((ProjectId::from(id(5_204)), shiftsmart_id));
    for (n, name) in [
        (3, "Docs site"),
        (4, "Mobile apps"),
        (5, "Design system"),
        (6, "Release tooling"),
    ] {
        let extra = project(n, name, None);
        state.links.push((extra.id, monorepo_id));
        state.projects.push(extra);
    }
    // Projects with no repository: the Needs setup tab and the project page's setup state. The
    // first has a folder that is gone (seeded with the folders in `multi_repo`).
    for (n, name, description) in [
        (7, "loop-plan-slash-commands", None),
        (
            8,
            "example-folder",
            Some("From the folder ~/Desktop/example-folder"),
        ),
    ] {
        state.projects.push(project(n, name, description));
    }
    for plan in state.plans.iter_mut().take(8) {
        plan.project_id = Some(rebuild_id);
        plan.repository_id = Some(apex_id.to_string());
    }
}

fn not_found(what: &str) -> ClientFailure {
    ClientFailure::new(FailureKind::NotFound, format!("{what} not found"))
}

fn conflict(conflict: &Conflict) -> ClientFailure {
    ClientFailure::conflict(conflict.clone())
}

/// When a mark (a pin, an archive) was set: the first time stays.
fn marked(at: Option<UnixMillis>, on: bool) -> Option<UnixMillis> {
    on.then(|| at.unwrap_or_else(UnixMillis::now))
}

/// The project `project.create` makes: a palette color seeded by its id unless one is given.
fn new_project(new: NewProject, id: ProjectId) -> Project {
    let now = UnixMillis::now();
    Project {
        id,
        name: new.name,
        description: new.description,
        abbreviation: new.abbreviation,
        color: new
            .color
            .unwrap_or_else(|| project_color_for(&id.to_string())),
        avatar_version: None,
        title_style: None,
        commit_instructions: None,
        created_at: now,
        updated_at: now,
        pinned_at: None,
        archived_at: None,
    }
}

fn summarize(state: &State, project: &Project) -> Option<ProjectSummary> {
    Some(ProjectSummary {
        project: project.clone(),
        repository_ids: state
            .links
            .iter()
            .filter(|(id, _)| *id == project.id)
            .map(|(_, repository)| *repository)
            .collect(),
        plan_count: state
            .plans
            .iter()
            .filter(|p| p.project_id == Some(project.id))
            .count() as u32,
        activity: plan_activity(
            state
                .plans
                .iter()
                .filter(|p| p.project_id == Some(project.id)),
        ),
    })
}

/// What a set of plans says about open work: the running and the blocked, and the last change.
fn plan_activity<'a>(plans: impl Iterator<Item = &'a Plan>) -> ot_client::PlanActivity {
    use ot_client::domain::WorkStatus;
    let mut activity = ot_client::PlanActivity::default();
    for plan in plans {
        activity.last_activity_at = activity
            .last_activity_at
            .max(Some(plan.updated_at))
            .or(Some(plan.updated_at));
        match plan.status {
            WorkStatus::InProgress => {
                activity.open += 1;
                activity.running += 1;
            }
            WorkStatus::Blocked => {
                activity.open += 1;
                activity.blocked += 1;
            }
            _ => {}
        }
    }
    activity
}

impl MemoryDaemon {
    fn set_archived(&self, id: RepositoryId, archived: bool) -> Fallible<Repository> {
        self.reach()?;
        let mut state = self.state();
        let repository = state
            .repositories
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| not_found("repository"))?;
        repository.archived_at = archived.then(UnixMillis::now);
        let repository = repository.clone();
        Self::publish(&mut state, Change::RepositoryChanged(id));
        Ok(repository)
    }
}

/// What `phoneAccess.set` does to the state, without a socket to bind.
fn apply_phone_access(phone: &mut PhoneAccess, update: &PhoneAccessUpdate) {
    if let Some(enabled) = update.enabled {
        phone.enabled = enabled;
    }
    if let Some(bind) = &update.bind {
        phone.bind.clone_from(bind);
    }
    if let Some(advertise) = &update.advertise {
        phone.advertise.clone_from(advertise);
    }
    if phone.enabled {
        phone.listening = Some(phone.bind.clone());
        phone.addresses = if phone.advertise.is_empty() {
            vec!["192.168.1.20:7420".to_owned()]
        } else {
            phone.advertise.clone()
        };
        phone.fingerprint = Some("ab".repeat(32));
    } else {
        phone.listening = None;
        phone.addresses.clear();
        phone.fingerprint = None;
    }
}

impl Connector for MemoryDaemon {
    type Client = Self;

    async fn connect(&self) -> Fallible<Arc<Self>> {
        self.reach()?;
        Ok(Arc::new(self.clone()))
    }
}

/// Whether a cleanup decision belongs to `scope`.
fn in_scope(state: &State, scope: SettingsScope, entry: &WorktreeCleanupEntry) -> bool {
    match scope {
        SettingsScope::Global => true,
        SettingsScope::Project(id) => followed_project(state, entry.repository_id) == Some(id),
        SettingsScope::Repository(id) => entry.repository_id == id,
    }
}

/// The projects that hold a repository, by name: the first is the one it follows.
fn projects_holding(state: &State, repository: RepositoryId) -> Vec<ProjectId> {
    let mut holding: Vec<_> = state
        .projects
        .iter()
        .filter(|project| state.links.contains(&(project.id, repository)))
        .collect();
    holding.sort_by_key(|project| (project.name.to_ascii_lowercase(), project.id));
    holding.into_iter().map(|project| project.id).collect()
}

/// The project a repository follows, by the daemon's rule: the first by name that holds it.
fn followed_project(state: &State, repository: RepositoryId) -> Option<ProjectId> {
    projects_holding(state, repository).first().copied()
}

/// The row of `id`, if it has one.
fn row_of<K: PartialEq, R>(rows: &[(K, R)], id: K) -> Option<&R> {
    rows.iter().find(|(key, _)| *key == id).map(|(_, row)| row)
}

/// The row of `id`, made when missing.
fn own_row<K: PartialEq + Copy, R: Default>(rows: &mut Vec<(K, R)>, id: K) -> &mut R {
    let at = match rows.iter().position(|(key, _)| *key == id) {
        Some(at) => at,
        None => {
            rows.push((id, R::default()));
            rows.len() - 1
        }
    };
    &mut rows[at].1
}

/// A scope's worktree settings as the daemon resolves them.
fn worktree_state(state: &State, scope: SettingsScope) -> Fallible<WorktreeSettingsState> {
    source_control::check_scope(state, scope)?;
    let defaults = WorktreeSettings::default();
    let (repository, project) = match scope {
        SettingsScope::Global => (None, None),
        SettingsScope::Project(id) => (None, Some(id)),
        SettingsScope::Repository(id) => (Some(id), followed_project(state, id)),
    };
    let file = match scope {
        SettingsScope::Repository(id) => state.actions_state.worktree_defaults(id),
        SettingsScope::Global | SettingsScope::Project(_) => {
            ot_client::domain::ProjectWorktreeDefaults::default()
        }
    };
    let repository = repository.and_then(|id| row_of(&state.worktree_repositories, id));
    let project = project.and_then(|id| row_of(&state.worktree_projects, id));
    let stored = match scope {
        SettingsScope::Global => Some(&state.worktree_global),
        SettingsScope::Project(_) => project,
        SettingsScope::Repository(_) => repository,
    }
    .cloned()
    .unwrap_or_default();
    let layers = WorktreeLayers {
        repository,
        project,
        global: &state.worktree_global,
        file,
    };
    let resolved = resolve_worktree_settings(layers, &defaults);
    let repositories_location = state
        .source_control
        .global_value(ot_client::domain::SettingKey::RepositoriesLocation)
        .and_then(|value| value.as_str().map(str::to_owned));
    Ok(
        WorktreeSettingsState::new(scope, stored, resolved, defaults)
            .with_repositories_location(repositories_location),
    )
}

/// The demo plays canned replies: it has no agent to compact.
fn demo_has_no_agent() -> ClientFailure {
    ClientFailure::new(FailureKind::Invalid, "the demo cannot compact a session")
}

/// The models the demo's local endpoint serves: the composer lists them under Local models.
pub(crate) const DEMO_LOCAL_MODELS: [&str; 3] = ["qwen3-coder", "llama3.2", "gemma3"];

/// The demo daemon's connected agents: Claude Code in use, Codex read-only and never used, and an
/// HTTP client whose token lapsed.
fn demo_agent_clients() -> Vec<ot_client::domain::AgentClient> {
    use ot_client::domain::{AgentClient, AgentClientId, AgentClientKind, AgentTier};
    const DAY: i64 = 86_400_000;
    let now = UnixMillis::now().0;
    let client = |name: &str, kind, tier, issued: i64, used: Option<i64>| {
        let issued_at = UnixMillis(now - issued);
        let last_used_at = used.map(|ago| UnixMillis(now - ago));
        AgentClient {
            id: AgentClientId::new_v7(),
            name: name.to_owned(),
            kind,
            tier,
            created_at: issued_at,
            issued_at,
            last_used_at,
            expires_at: AgentClient::expiry(issued_at, last_used_at),
        }
    };
    vec![
        client(
            "Claude Code",
            AgentClientKind::ClaudeCode,
            AgentTier::Launch,
            12 * DAY,
            Some(2 * 3_600_000),
        ),
        client(
            "Codex",
            AgentClientKind::Codex,
            AgentTier::ReadOnly,
            3 * DAY,
            None,
        ),
        client(
            "Cursor",
            AgentClientKind::Http,
            AgentTier::Full,
            50 * DAY,
            Some(41 * DAY),
        ),
    ]
}

/// A token shaped like otd's, for the demo daemon.
fn demo_agent_token(id: ot_client::domain::AgentClientId) -> String {
    format!("{id}.{}", Uuid::now_v7().simple())
}

/// The demo daemon's local endpoint: Ollama on its own URL, with no key.
/// What the demo daemon's browser does: nothing is launched, only its state is kept.
#[derive(Clone, Copy, Debug)]
pub struct DemoBrowser {
    pub installed: bool,
    pub running: bool,
}

impl Default for DemoBrowser {
    fn default() -> Self {
        Self {
            installed: true,
            running: false,
        }
    }
}

fn demo_browser_tabs(state: &State, chat_id: ChatId) -> ot_client::BrowserTabs {
    ot_client::BrowserTabs {
        chat_id,
        tabs: state
            .browser_tabs
            .iter()
            .filter(|tab| tab.chat_id == chat_id)
            .cloned()
            .collect(),
    }
}

fn bad_browser(message: &str) -> ClientFailure {
    ClientFailure::new(FailureKind::Invalid, message)
}

/// A demo browser profile: kept as the store would, plus whether its browser runs.
#[derive(Clone, Debug)]
struct DemoProfile {
    id: ot_client::domain::BrowserProfileId,
    name: String,
    is_default: bool,
    original: bool,
    /// Only for a profile that is not the original one: the original's is `browser.running`.
    running: bool,
}

/// The demo import source's sites and their cookie counts.
const DEMO_IMPORT_SITES: [(&str, u32); 4] = [
    ("docs.example.com", 3),
    ("example.com", 5),
    ("github.com", 7),
    ("news.example.org", 2),
];

/// The profile `id` names, else the default one; `NOT_FOUND` for an unknown id.
fn demo_profile_index(
    state: &State,
    id: Option<ot_client::domain::BrowserProfileId>,
) -> Fallible<usize> {
    state
        .browser_profiles
        .iter()
        .position(|p| id.map_or(p.is_default, |id| p.id == id))
        .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "browser profile not found"))
}

fn demo_profile_running(state: &State, index: usize) -> bool {
    let profile = &state.browser_profiles[index];
    if profile.original {
        state.browser.running
    } else {
        profile.running
    }
}

fn demo_profile_location(state: &State, profile: &DemoProfile) -> ot_client::BrowserLocation {
    if profile.original {
        let stored = state
            .source_control
            .global_value(ot_client::domain::SettingKey::BrowserLocation)
            .and_then(|value| value.as_str().map(str::to_owned));
        let folder = stored
            .clone()
            .unwrap_or_else(|| "/Users/demo/.openthrottle/browser".to_owned());
        ot_client::BrowserLocation::new(stored, folder)
    } else {
        ot_client::BrowserLocation::with_default(
            None,
            format!("~/.openthrottle/browser-profiles/{}", profile.id),
            format!("/Users/demo/.openthrottle/browser-profiles/{}", profile.id),
        )
    }
}

fn demo_profiles(state: &State) -> Vec<ot_client::BrowserProfile> {
    state
        .browser_profiles
        .iter()
        .map(|profile| ot_client::BrowserProfile {
            id: profile.id,
            name: profile.name.clone(),
            location: demo_profile_location(state, profile),
            is_default: profile.is_default,
            original: profile.original,
        })
        .collect()
}

fn demo_browser_status(state: &State) -> ot_client::BrowserStatus {
    match demo_profile_index(state, None) {
        Ok(index) => demo_profile_status(state, index),
        Err(_) => demo_profile_status_at(state, None, state.browser.running),
    }
}

fn demo_profile_status(state: &State, index: usize) -> ot_client::BrowserStatus {
    demo_profile_status_at(
        state,
        state.browser_profiles.get(index),
        demo_profile_running(state, index),
    )
}

fn demo_profile_status_at(
    state: &State,
    profile: Option<&DemoProfile>,
    running: bool,
) -> ot_client::BrowserStatus {
    let profile = profile.map_or_else(
        || ot_client::BrowserLocation::new(None, "/Users/demo/.openthrottle/browser".to_owned()),
        |profile| demo_profile_location(state, profile),
    );
    ot_client::BrowserStatus {
        installed: state.browser.installed.then(|| ot_client::BrowserInstall {
            name: "Google Chrome".to_owned(),
            path: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_owned(),
        }),
        profile,
        running,
        debugging_port: running.then_some(9222),
        profile_used: true,
        allowed_sites: state
            .source_control
            .global_value(ot_client::domain::SettingKey::BrowserAllowedSites)
            .map(ot_client::domain::allowed_sites)
            .unwrap_or_default(),
    }
}

fn demo_local_models() -> ot_client::LocalEndpointState {
    let config = ot_client::LocalEndpointConfig {
        kind: Some(ot_client::LocalEndpointKind::Ollama),
        base_url: None,
    };
    ot_client::LocalEndpointState {
        base_url: config.resolved_base_url().ok().flatten(),
        config,
        has_key: false,
        key_reference: None,
        error: None,
        presets: ot_client::LocalEndpointKind::ALL
            .into_iter()
            .map(|kind| ot_client::LocalEndpointPreset {
                kind,
                name: kind.name().to_owned(),
                default_base_url: kind.default_base_url().map(str::to_owned),
            })
            .collect(),
    }
}

/// The demo daemon's text generation: automatic, on a made-up fast model, with one generation.
fn demo_textgen() -> ot_client::TextGenState {
    let provider =
        |id: &str, name: &str, needs_key: bool, url: Option<&str>| ot_client::TextGenProvider {
            id: id.to_owned(),
            name: name.to_owned(),
            has_key: false,
            key_reference: None,
            needs_key,
            default_base_url: url.map(str::to_owned),
            default_model: None,
        };
    ot_client::TextGenState {
        config: ot_client::TextGenConfig::default(),
        active: Some("demo · fast".to_owned()),
        error: None,
        providers: vec![
            provider("open_ai", "OpenAI", true, Some("https://api.openai.com/v1")),
            provider(
                "anthropic",
                "Anthropic",
                true,
                Some("https://api.anthropic.com/v1"),
            ),
            provider(
                "open_router",
                "OpenRouter",
                true,
                Some("https://openrouter.ai/api/v1"),
            ),
            provider("compatible", "OpenAI-compatible", false, None),
        ],
        recent: vec![ot_client::TextGeneration {
            kind: "title".to_owned(),
            generator: "demo · fast".to_owned(),
            at: 1_764_000_000_000,
            elapsed_ms: 820,
            output: Some("Greeting the world".to_owned()),
            error: None,
        }],
    }
}

/// What the in-memory daemon answers to a pull request write or detail: the Pull requests page is
/// driven against a real daemon (and its fake forge), not modelled here.
fn pull_pages_not_modelled() -> ClientFailure {
    ClientFailure::new(
        FailureKind::Invalid,
        "pull request pages are not modelled by the in-memory daemon",
    )
}
