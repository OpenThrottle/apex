//! Typed, scoped settings: a closed set of keys, each with a value type and a built-in default.
//!
//! A setting has up to four layers: a repository's override, its project's, the global value, and
//! the built-in default ([`SettingKey::default_value`]). No row means "inherit"; a row is an override even when
//! it equals the default. Adding a setting is one [`SettingKey`] variant, its entry in
//! [`SettingKey::ALL`], and the three match arms ([`SettingKey::as_str`],
//! [`SettingKey::value_type`], [`SettingKey::default_value`]).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::browser_pages::{
    CommandPageTarget, DEFAULT_PAGE_ZOOM, DEFAULT_RECORDING_FRAME_RATE, NewWindowTarget,
    OpenedLinkTarget, PAGE_ZOOM_LEVELS, PageColorScheme, RECORDING_FRAME_RATES, SEARCH_PRESETS,
    check_search_template,
};
use crate::{
    AgentFeedbackMode, AgentSwitches, ChatAccess, DEFAULT_ATTACHMENTS_ROOT, DEFAULT_BROWSER_ROOT,
    DEFAULT_MAX_CONCURRENT_LOOPS, DEFAULT_REPOSITORIES_ROOT, DefaultAgent, ForgeKind,
    IssueTrackerKind, MAX_LOOP_SLOTS, PowerProfile, ProjectId, SettingSource, SettingsScope,
    ThreadMode, check_location,
};

/// The string forms of the forge kinds a host mapping or `forge.kind` may name: the strings of
/// [`ForgeKind::ALL`].
pub const FORGE_KINDS: [&str; 5] = [
    ForgeKind::ALL[0].as_str(),
    ForgeKind::ALL[1].as_str(),
    ForgeKind::ALL[2].as_str(),
    ForgeKind::ALL[3].as_str(),
    ForgeKind::ALL[4].as_str(),
];

/// The shape of a setting's value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingType {
    Bool,
    /// A non-empty string.
    String,
    /// A non-empty string, or `null` for "none".
    OptionalString,
    /// A non-empty string, or `null` for "none"; one of [`FORGE_KINDS`].
    OptionalForgeKind,
    /// `null` for "no default", or one of [`ChatAccess`]'s string forms.
    OptionalChatAccess,
    /// `null` for "not set", or one of [`ThreadMode`]'s string forms.
    OptionalThreadMode,
    /// An object of host to one of [`FORGE_KINDS`].
    HostMappings,
    /// A folder: an absolute path or `~/...`, as [`check_location`] accepts.
    Location,
    /// `null` for "the repository's forge", or one of [`IssueTrackerKind`]'s string forms.
    OptionalIssueTracker,
    /// `null` for "the default", or the absolute path of an existing executable file.
    OptionalExecutable,
    /// `null` for "the default", or an array of non-empty strings.
    OptionalArguments,
    /// An array of sites, each normalized by [`normalize_site`]; an empty one is allowed.
    SiteList,
    /// A whole number of loop slots, 1 to [`MAX_LOOP_SLOTS`].
    LoopSlots,
    /// `null` for "no limit", or a whole number of automation runs, 1 to [`MAX_AUTOMATION_SLOTS`].
    OptionalAutomationSlots,
    /// A zoom in percent, one of [`PAGE_ZOOM_LEVELS`].
    PageZoom,
    /// One of [`PageColorScheme`]'s string forms.
    PageColorScheme,
    /// One of [`NewWindowTarget`]'s string forms.
    NewWindowTarget,
    /// One of [`OpenedLinkTarget`]'s string forms.
    OpenedLinkTarget,
    /// One of [`CommandPageTarget`]'s string forms.
    CommandPageTarget,
    /// A [`SEARCH_PRESETS`] id, or an http or https address with `%s`.
    SearchEngine,
    /// Frames a second, one of [`RECORDING_FRAME_RATES`].
    RecordingFrameRate,
    /// An object of environment key to a whole number 0 to [`MAX_HOST_WEIGHT`] (plan 01a2a1cb, R12).
    HostWeights,
    /// `stable` or `nightly` (plan 01a2a1c2).
    UpdateTrack,
    /// A [`HostThresholds`] object; a field left out keeps its default.
    HostThresholds,
    /// A niceness to add to agent processes, 0 (off) to 19.
    Niceness,
    /// `null` for "each device's own choice", or a [`DefaultAgent`] object.
    OptionalAgent,
    /// An object of driver id to true or false ([`AgentSwitches`]).
    AgentSwitches,
    /// A whole number of days, 1 to [`MAX_LOG_RETENTION_DAYS`].
    LogDays,
    /// `null` for "forever", or a whole number of days, 1 to [`MAX_CAPTURE_RETENTION_DAYS`].
    OptionalCaptureDays,
    /// `null` for "none", or an `http` or `https` address that holds no credential.
    OptionalHttpUrl,
    /// One of [`PowerProfile`]'s string forms.
    PowerProfile,
    /// One of [`AgentFeedbackMode`]'s string forms.
    AgentFeedbackMode,
}

/// When `otd` warns that its machine is in trouble (`host.noticeThresholds`, plan 01a2a1c2).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct HostThresholds {
    /// How long memory pressure must stay critical.
    pub memory_seconds: u64,
    /// Free space under this many GB (GiB) on the data or worktree disk is low.
    pub disk_free_gb: u64,
    /// So is free space under this share of the disk, in percent.
    pub disk_free_percent: u64,
    /// The 1-minute load above this many times the cores is too high.
    pub load_per_core: f64,
    /// How long the load must stay there.
    pub load_seconds: u64,
    /// How long a notice is not raised again after it was raised.
    pub cooldown_minutes: u64,
}

impl Default for HostThresholds {
    fn default() -> Self {
        Self {
            memory_seconds: 30,
            disk_free_gb: 5,
            disk_free_percent: 5,
            load_per_core: 2.0,
            load_seconds: 120,
            cooldown_minutes: 30,
        }
    }
}

/// How many days of daily log files `otd` keeps when `logs.retentionDays` is unset.
pub const DEFAULT_LOG_RETENTION_DAYS: u32 = 7;
/// The longest `logs.retentionDays`.
pub const MAX_LOG_RETENTION_DAYS: u32 = 365;
/// The longest `captures.retentionDays`; `null` keeps them forever.
pub const MAX_CAPTURE_RETENTION_DAYS: u32 = 3_650;

/// The largest `automations.maxConcurrent`.
pub const MAX_AUTOMATION_SLOTS: u32 = 20;

/// How much nicer than `otd` agent processes run when `agents.niceness` is unset.
pub const DEFAULT_AGENT_NICENESS: u8 = 5;
/// The largest niceness a Unix process has.
pub const MAX_AGENT_NICENESS: u8 = 19;

/// The largest weight an environment has for new threads of a repository.
pub const MAX_HOST_WEIGHT: u8 = 100;
/// The weight of an environment the repository sets none for.
pub const DEFAULT_HOST_WEIGHT: u8 = 50;
/// The key in a repository's host weights for the daemon that keeps them.
pub const HOST_WEIGHT_SELF: &str = "self";

/// An address is kept in the clear and shown again, so one that carries a credential is refused.
fn check_receiver_url(url: &str) -> Result<(), &'static str> {
    let rest = url.split_once("://").and_then(|(scheme, rest)| {
        (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            .then_some(rest)
    });
    let Some(rest) = rest else {
        return Err("must be an http or https address");
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) || authority.is_empty() {
        return Err("must be an http or https address");
    }
    if authority.contains('@') || url.contains(['?', '#']) {
        return Err(
            "must not hold a user name, a query or a fragment: put a token in \
                    OTEL_EXPORTER_OTLP_HEADERS",
        );
    }
    Ok(())
}

/// A key a setting can be stored under. Unknown keys are errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SettingKey {
    ForgeGithubEnabled,
    ForgeGitlabEnabled,
    ForgeBitbucketEnabled,
    ForgeForgejoEnabled,
    ForgeAzureDevOpsEnabled,
    ForgeHostMappings,
    ForgeKind,
    SourceControlRemote,
    SourceControlDraft,
    SourceControlBaseBranch,
    /// Whether otd keeps a repository's primary checkout up to date while it is on its default
    /// branch: a fetch and a fast-forward, never anything else (off by default, OT plan 01a2bf4f,
    /// decision 15). Agents cannot write it.
    SourceControlAutoPull,
    /// Where cloned repositories and new projects go (global only).
    RepositoriesLocation,
    /// Where the dedicated browser profile lives (global only).
    BrowserLocation,
    /// The sites an agent's browser may open (global only). Empty allows any site.
    BrowserAllowedSites,
    /// The zoom a Browser pane tab opens at, in percent (global only).
    BrowserPageZoom,
    /// The colour scheme Browser pane pages see (global only).
    BrowserPageColorScheme,
    /// Where a link that opens a new window goes: a new pane tab or the same tab (global only).
    BrowserNewWindowTarget,
    /// The search engine for address-bar text that is not an address (global only).
    BrowserSearchEngine,
    /// Where a page opened from outside the app lands: a Browser page or the focused thread's
    /// Browser pane (global only, plan 01a27bad).
    BrowserOpenedLinkTarget,
    /// Whether a thread agent's new browser tab floats over the chat as a live preview (`true`)
    /// or opens in the thread's Browser pane (global only, plan 01a27bad).
    BrowserAgentTabsFloat,
    /// The frame rate a Browser pane recording is made at (global only, plan 01a27bad).
    BrowserRecordingFrameRate,
    /// Whether a Browser pane recording draws the user's key presses and clicks into its frames
    /// (global only, plan 01a27bad).
    BrowserRecordingShowInput,
    /// Whether agents may use this machine's simulators, emulators and phones, in a thread that turns
    /// them on (global only, off by default, plan 01a2a1bd). Agents cannot write it.
    DevicesAgentsAllowed,
    /// Where chat image attachments are stored (global only).
    AttachmentsLocation,
    /// Where a repository's issues live: `null` follows its forge, else a tracker kind.
    IssuesTracker,
    /// The Linear team (its key, `ENG`) a repository's issues are filed under.
    IssuesLinearTeam,
    /// The Jira Cloud site (`acme.atlassian.net`) a repository's issues live on.
    IssuesJiraSite,
    /// The Jira project (its key, `OPS`) a repository's issues are filed under.
    IssuesJiraProject,
    /// The shell a terminal runs (global only): `null` is the login shell.
    TerminalShell,
    /// The arguments the terminal's shell starts with (global only): `null` is
    /// [`DEFAULT_SHELL_ARGS`].
    TerminalShellArgs,
    /// Where a page that a terminal's command opens goes: the Browser pane of the terminal's thread
    /// or the computer's own browser (global only, plan 01a2bf4e). Agents cannot write it.
    TerminalOpenPagesIn,
    /// How many loops run at once (global only); a loop beyond it waits for a slot.
    LoopsMaxConcurrent,
    /// How many automation runs go at once on this machine, prompts and commands alike (global only,
    /// plan 01a2cfe3); not set, as by default, nothing limits them together. Agents cannot write it.
    AutomationsMaxConcurrent,
    /// The permission mode a new thread starts in; `null` sets none, so the app's remembered one
    /// stands (plan 01a29438). Agents cannot write it.
    ChatDefaultAccess,
    /// The agent, model and effort a new thread starts on, for a project or repository (never
    /// global, OT plan 01a2bf4f); `null` leaves it to the device. Agents cannot write it.
    ChatDefaultAgent,
    /// Where a new thread starts, in the checkout or in a new worktree; `null` is the same as no
    /// value, so the next source decides ([`ThreadModeDefaults`](crate::ThreadModeDefaults),
    /// plan 01a2bf50). Agents cannot write it.
    ChatDefaultThreadMode,
    /// Whether a thread whose turn hit a usage limit resumes by itself a minute after the reset
    /// (off by default, plan 01a29ab9), by the thread's first repository. Agents cannot write it.
    ChatAutoResume,
    /// Whether a turn cut off by a daemon stop, crash or update is continued in its session when
    /// otd starts (on by default), by the thread's first repository. Agents cannot write it.
    ChatContinueAfterRestart,
    /// The name this daemon is shown under on every device (OT plan 01a2a1cb, R10); unset, the
    /// host's name. Global only; `environment.rename` writes it.
    EnvironmentName,
    /// How much of a repository's new threads each environment gets (repository only, plan
    /// 01a2a1cb, R12): an object of environment to weight 0 to 100, 0 meaning never. The key
    /// `self` is the daemon that keeps the setting; any other is a linked machine's certificate
    /// fingerprint.
    ProjectHostWeights,
    /// The release track updates come from, `stable` (default) or `nightly` (global only, plan
    /// 01a2a1c2). Agents cannot write it.
    UpdatesTrack,
    /// Whether otd looks for an update at start and every 6 hours (global only, on by default).
    UpdatesCheckAutomatically,
    /// The app's Welcome page was finished or skipped, so it does not come back by itself (global
    /// only, off by default, plan 01a2a1c2).
    AppWelcomeDone,
    /// The thresholds of the host health notices (global only, plan 01a2a1c2).
    HostNoticeThresholds,
    /// How agent processes and loop gate commands yield to `otd`: the niceness added to them, and
    /// on Linux whether the OOM killer takes them first. 0 turns both off (global only, plan
    /// 01a2a1c2). Agents cannot write it.
    AgentsNiceness,
    /// Which agents may run, driver by driver ([`AgentSwitches`], OT plan 01a2bf4f): a scope's value
    /// holds only the agents it switches, and the rest follow the wider one. Read it with
    /// [`AgentsOff`](crate::AgentsOff), not as one resolved value. Agents cannot write it.
    AgentsEnabled,
    /// How many days of its own log files `otd` keeps, today's among them (global only, plan
    /// 01a2bf4f, decision 16). `otd --log-files` wins over it.
    LogsRetentionDays,
    /// How many days a capture `otd` saved by itself (a Browser pane recording) is kept; `null`,
    /// the default, keeps them forever (global only, plan 01a2bf4f, decision 16).
    CapturesRetentionDays,
    /// Where `otd` sends its traces over OTLP/HTTP: the user's own receiver; `null`, the default,
    /// sends them nowhere. The `OTEL_EXPORTER_OTLP_*` endpoint variables win over it (global only,
    /// plan 01a2d21b). Agents cannot write it.
    DiagnosticsOtlpTracesUrl,
    /// How `otd` paces its background work on this machine ([`PowerProfile`], global only,
    /// `balanced` by default, plan 01a2d21b).
    PowerProfile,
    /// Whether agents may write reports about OpenThrottle ([`AgentFeedbackMode`], global only,
    /// `whenAsked` by default, plan 01a2d21b). Agents cannot write it.
    FeedbackAgents,
}

/// The arguments an interactive terminal shell starts with when `terminal.shellArgs` is unset:
/// a login shell, interactive.
pub const DEFAULT_SHELL_ARGS: [&str; 2] = ["-l", "-i"];

/// Why a key or a value was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SettingError {
    #[error("unknown setting {0:?}")]
    UnknownKey(String),
    #[error("{key} {why}")]
    BadValue { key: &'static str, why: String },
    #[error("{0} can only be set for a repository, not globally or for a project")]
    RepositoryOnly(&'static str),
    #[error("{0} applies to all repositories and cannot be set for one or for a project")]
    GlobalOnly(&'static str),
    #[error("{0} is set for a project or a repository, not for all repositories")]
    NotGlobal(&'static str),
}

impl SettingKey {
    /// Every key, in a stable order.
    pub const ALL: [Self; 51] = [
        Self::ForgeGithubEnabled,
        Self::ForgeGitlabEnabled,
        Self::ForgeBitbucketEnabled,
        Self::ForgeForgejoEnabled,
        Self::ForgeAzureDevOpsEnabled,
        Self::ForgeHostMappings,
        Self::ForgeKind,
        Self::SourceControlRemote,
        Self::SourceControlDraft,
        Self::SourceControlBaseBranch,
        Self::SourceControlAutoPull,
        Self::RepositoriesLocation,
        Self::BrowserLocation,
        Self::BrowserAllowedSites,
        Self::BrowserPageZoom,
        Self::BrowserPageColorScheme,
        Self::BrowserNewWindowTarget,
        Self::BrowserSearchEngine,
        Self::BrowserOpenedLinkTarget,
        Self::BrowserAgentTabsFloat,
        Self::BrowserRecordingFrameRate,
        Self::BrowserRecordingShowInput,
        Self::DevicesAgentsAllowed,
        Self::AttachmentsLocation,
        Self::IssuesTracker,
        Self::IssuesLinearTeam,
        Self::IssuesJiraSite,
        Self::IssuesJiraProject,
        Self::TerminalShell,
        Self::TerminalShellArgs,
        Self::TerminalOpenPagesIn,
        Self::LoopsMaxConcurrent,
        Self::AutomationsMaxConcurrent,
        Self::ChatDefaultAccess,
        Self::ChatDefaultAgent,
        Self::ChatDefaultThreadMode,
        Self::ChatAutoResume,
        Self::ChatContinueAfterRestart,
        Self::EnvironmentName,
        Self::ProjectHostWeights,
        Self::UpdatesTrack,
        Self::UpdatesCheckAutomatically,
        Self::AppWelcomeDone,
        Self::HostNoticeThresholds,
        Self::AgentsNiceness,
        Self::AgentsEnabled,
        Self::LogsRetentionDays,
        Self::CapturesRetentionDays,
        Self::DiagnosticsOtlpTracesUrl,
        Self::PowerProfile,
        Self::FeedbackAgents,
    ];

    /// The stored and wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ForgeGithubEnabled => "forge.github.enabled",
            Self::ForgeGitlabEnabled => "forge.gitlab.enabled",
            Self::ForgeBitbucketEnabled => "forge.bitbucket.enabled",
            Self::ForgeForgejoEnabled => "forge.forgejo.enabled",
            Self::ForgeAzureDevOpsEnabled => "forge.azureDevOps.enabled",
            Self::ForgeHostMappings => "forge.hostMappings",
            Self::ForgeKind => "forge.kind",
            Self::SourceControlRemote => "sourceControl.remote",
            Self::SourceControlDraft => "sourceControl.draft",
            Self::SourceControlBaseBranch => "sourceControl.baseBranch",
            Self::SourceControlAutoPull => "sourceControl.autoPull",
            Self::RepositoriesLocation => "repositories.location",
            Self::BrowserLocation => "browser.location",
            Self::BrowserAllowedSites => "browser.allowedSites",
            Self::BrowserPageZoom => "browser.pageZoom",
            Self::BrowserPageColorScheme => "browser.pageColorScheme",
            Self::BrowserNewWindowTarget => "browser.newWindowTarget",
            Self::BrowserSearchEngine => "browser.searchEngine",
            Self::BrowserOpenedLinkTarget => "browser.openedLinkTarget",
            Self::BrowserAgentTabsFloat => "browser.agentTabsFloat",
            Self::BrowserRecordingFrameRate => "browser.recordingFrameRate",
            Self::BrowserRecordingShowInput => "browser.recordingShowInput",
            Self::DevicesAgentsAllowed => "devices.agentsAllowed",
            Self::AttachmentsLocation => "attachments.location",
            Self::IssuesTracker => "issues.tracker",
            Self::IssuesLinearTeam => "issues.linear.team",
            Self::IssuesJiraSite => "issues.jira.site",
            Self::IssuesJiraProject => "issues.jira.project",
            Self::TerminalShell => "terminal.shell",
            Self::TerminalShellArgs => "terminal.shellArgs",
            Self::TerminalOpenPagesIn => "terminal.openPagesIn",
            Self::LoopsMaxConcurrent => "loops.maxConcurrent",
            Self::AutomationsMaxConcurrent => "automations.maxConcurrent",
            Self::ChatDefaultAccess => "chat.defaultAccess",
            Self::ChatDefaultAgent => "chat.defaultAgent",
            Self::ChatDefaultThreadMode => "chat.defaultThreadMode",
            Self::ChatAutoResume => "chat.autoResume",
            Self::ChatContinueAfterRestart => "chat.continueAfterRestart",
            Self::EnvironmentName => "environment.name",
            Self::ProjectHostWeights => "project.hostWeights",
            Self::UpdatesTrack => "updates.track",
            Self::UpdatesCheckAutomatically => "updates.checkAutomatically",
            Self::AppWelcomeDone => "app.welcomeDone",
            Self::HostNoticeThresholds => "host.noticeThresholds",
            Self::AgentsNiceness => "agents.niceness",
            Self::AgentsEnabled => "agents.enabled",
            Self::LogsRetentionDays => "logs.retentionDays",
            Self::CapturesRetentionDays => "captures.retentionDays",
            Self::DiagnosticsOtlpTracesUrl => "diagnostics.otlpTracesUrl",
            Self::PowerProfile => "power.profile",
            Self::FeedbackAgents => "feedback.agents",
        }
    }

    /// The key a name stands for, or [`SettingError::UnknownKey`].
    pub fn parse(name: &str) -> Result<Self, SettingError> {
        Self::ALL
            .into_iter()
            .find(|key| key.as_str() == name)
            .ok_or_else(|| SettingError::UnknownKey(name.to_owned()))
    }

    /// What the value must be.
    #[must_use]
    pub const fn value_type(self) -> SettingType {
        match self {
            Self::ForgeGithubEnabled
            | Self::ForgeGitlabEnabled
            | Self::ForgeBitbucketEnabled
            | Self::ForgeForgejoEnabled
            | Self::ForgeAzureDevOpsEnabled
            | Self::SourceControlDraft
            | Self::SourceControlAutoPull
            | Self::BrowserAgentTabsFloat
            | Self::BrowserRecordingShowInput
            | Self::DevicesAgentsAllowed
            | Self::ChatAutoResume
            | Self::ChatContinueAfterRestart
            | Self::UpdatesCheckAutomatically
            | Self::AppWelcomeDone => SettingType::Bool,
            Self::ForgeHostMappings => SettingType::HostMappings,
            Self::ForgeKind => SettingType::OptionalForgeKind,
            Self::SourceControlRemote => SettingType::String,
            Self::SourceControlBaseBranch
            | Self::IssuesLinearTeam
            | Self::IssuesJiraSite
            | Self::IssuesJiraProject
            | Self::EnvironmentName => SettingType::OptionalString,
            Self::RepositoriesLocation | Self::BrowserLocation | Self::AttachmentsLocation => {
                SettingType::Location
            }
            Self::BrowserAllowedSites => SettingType::SiteList,
            Self::BrowserPageZoom => SettingType::PageZoom,
            Self::BrowserPageColorScheme => SettingType::PageColorScheme,
            Self::BrowserNewWindowTarget => SettingType::NewWindowTarget,
            Self::BrowserSearchEngine => SettingType::SearchEngine,
            Self::BrowserOpenedLinkTarget => SettingType::OpenedLinkTarget,
            Self::BrowserRecordingFrameRate => SettingType::RecordingFrameRate,
            Self::IssuesTracker => SettingType::OptionalIssueTracker,
            Self::TerminalShell => SettingType::OptionalExecutable,
            Self::TerminalShellArgs => SettingType::OptionalArguments,
            Self::TerminalOpenPagesIn => SettingType::CommandPageTarget,
            Self::LoopsMaxConcurrent => SettingType::LoopSlots,
            Self::AutomationsMaxConcurrent => SettingType::OptionalAutomationSlots,
            Self::ChatDefaultAccess => SettingType::OptionalChatAccess,
            Self::ChatDefaultAgent => SettingType::OptionalAgent,
            Self::ChatDefaultThreadMode => SettingType::OptionalThreadMode,
            Self::ProjectHostWeights => SettingType::HostWeights,
            Self::UpdatesTrack => SettingType::UpdateTrack,
            Self::HostNoticeThresholds => SettingType::HostThresholds,
            Self::AgentsNiceness => SettingType::Niceness,
            Self::AgentsEnabled => SettingType::AgentSwitches,
            Self::LogsRetentionDays => SettingType::LogDays,
            Self::CapturesRetentionDays => SettingType::OptionalCaptureDays,
            Self::DiagnosticsOtlpTracesUrl => SettingType::OptionalHttpUrl,
            Self::PowerProfile => SettingType::PowerProfile,
            Self::FeedbackAgents => SettingType::AgentFeedbackMode,
        }
    }

    /// Whether the key may only be set at a repository's scope.
    #[must_use]
    pub const fn repository_only(self) -> bool {
        matches!(self, Self::ForgeKind | Self::ProjectHostWeights)
    }

    /// Whether the key is set for a project or a repository only: there is no global value.
    #[must_use]
    pub const fn never_global(self) -> bool {
        matches!(self, Self::ChatDefaultAgent)
    }

    /// Whether the key may only be set globally: no project or repository overrides it.
    #[must_use]
    pub const fn global_only(self) -> bool {
        matches!(
            self,
            Self::RepositoriesLocation
                | Self::BrowserLocation
                | Self::BrowserAllowedSites
                | Self::BrowserPageZoom
                | Self::BrowserPageColorScheme
                | Self::BrowserNewWindowTarget
                | Self::BrowserSearchEngine
                | Self::BrowserOpenedLinkTarget
                | Self::BrowserAgentTabsFloat
                | Self::BrowserRecordingFrameRate
                | Self::BrowserRecordingShowInput
                | Self::DevicesAgentsAllowed
                | Self::AttachmentsLocation
                | Self::TerminalShell
                | Self::TerminalShellArgs
                | Self::TerminalOpenPagesIn
                | Self::LoopsMaxConcurrent
                | Self::AutomationsMaxConcurrent
                | Self::EnvironmentName
                | Self::UpdatesTrack
                | Self::UpdatesCheckAutomatically
                | Self::AppWelcomeDone
                | Self::HostNoticeThresholds
                | Self::AgentsNiceness
                | Self::LogsRetentionDays
                | Self::CapturesRetentionDays
                | Self::DiagnosticsOtlpTracesUrl
                | Self::PowerProfile
                | Self::FeedbackAgents
        )
    }

    /// Whether a paired device that holds `admin` may write the key, as a linked machine's app does
    /// (OT plan 01a2bf4f): what the scoped Settings pages show, the host weights and the release
    /// track. Every other key takes a client on the daemon's own machine.
    #[must_use]
    pub const fn admin_device_may_write(self) -> bool {
        matches!(
            self,
            Self::ProjectHostWeights
                | Self::UpdatesTrack
                | Self::PowerProfile
                | Self::RepositoriesLocation
                | Self::ForgeGithubEnabled
                | Self::ForgeGitlabEnabled
                | Self::ForgeBitbucketEnabled
                | Self::ForgeForgejoEnabled
                | Self::ForgeAzureDevOpsEnabled
                | Self::ForgeHostMappings
                | Self::ForgeKind
                | Self::SourceControlRemote
                | Self::SourceControlDraft
                | Self::SourceControlBaseBranch
                | Self::SourceControlAutoPull
                | Self::IssuesTracker
                | Self::IssuesLinearTeam
                | Self::IssuesJiraSite
                | Self::IssuesJiraProject
                | Self::ChatDefaultAccess
                | Self::ChatDefaultAgent
                | Self::ChatDefaultThreadMode
                | Self::ChatAutoResume
                | Self::ChatContinueAfterRestart
                | Self::AgentsEnabled
        )
    }

    /// The built-in default, used when no scope sets the key.
    #[must_use]
    pub fn default_value(self) -> Value {
        match self.value_type() {
            // An unattended turn the user did not ask for, a change to their own checkout, or an
            // agent on their devices: off until they turn it on.
            SettingType::Bool
                if matches!(
                    self,
                    Self::ChatAutoResume
                        | Self::SourceControlAutoPull
                        | Self::AppWelcomeDone
                        | Self::DevicesAgentsAllowed
                ) =>
            {
                Value::Bool(false)
            }
            SettingType::Bool => Value::Bool(true),
            SettingType::String => Value::String("origin".to_owned()),
            SettingType::OptionalString
            | SettingType::OptionalForgeKind
            | SettingType::OptionalChatAccess
            | SettingType::OptionalThreadMode
            | SettingType::OptionalIssueTracker
            | SettingType::OptionalExecutable
            | SettingType::OptionalAgent
            | SettingType::OptionalArguments
            | SettingType::OptionalAutomationSlots
            | SettingType::OptionalCaptureDays
            | SettingType::OptionalHttpUrl => Value::Null,
            SettingType::HostMappings
            | SettingType::HostWeights
            | SettingType::HostThresholds
            | SettingType::AgentSwitches => Value::Object(serde_json::Map::new()),
            SettingType::SiteList => Value::Array(Vec::new()),
            SettingType::Location => Value::String(
                match self {
                    Self::BrowserLocation => DEFAULT_BROWSER_ROOT,
                    Self::AttachmentsLocation => DEFAULT_ATTACHMENTS_ROOT,
                    _ => DEFAULT_REPOSITORIES_ROOT,
                }
                .to_owned(),
            ),
            SettingType::LoopSlots => Value::from(DEFAULT_MAX_CONCURRENT_LOOPS),
            SettingType::PageZoom => Value::from(DEFAULT_PAGE_ZOOM),
            SettingType::PageColorScheme => {
                Value::String(PageColorScheme::default().as_str().to_owned())
            }
            SettingType::NewWindowTarget => {
                Value::String(NewWindowTarget::default().as_str().to_owned())
            }
            SettingType::OpenedLinkTarget => {
                Value::String(OpenedLinkTarget::default().as_str().to_owned())
            }
            SettingType::CommandPageTarget => {
                Value::String(CommandPageTarget::default().as_str().to_owned())
            }
            SettingType::SearchEngine => Value::String(SEARCH_PRESETS[0].id.to_owned()),
            SettingType::RecordingFrameRate => Value::from(DEFAULT_RECORDING_FRAME_RATE),
            SettingType::UpdateTrack => Value::String("stable".to_owned()),
            SettingType::Niceness => Value::from(DEFAULT_AGENT_NICENESS),
            SettingType::LogDays => Value::from(DEFAULT_LOG_RETENTION_DAYS),
            SettingType::PowerProfile => Value::String(PowerProfile::default().as_str().to_owned()),
            SettingType::AgentFeedbackMode => {
                Value::String(AgentFeedbackMode::default().as_str().to_owned())
            }
        }
    }

    /// Check `value` against the key's type and return its normalized form (strings trimmed,
    /// hosts lower-cased).
    pub fn validate(self, value: &Value) -> Result<Value, SettingError> {
        let key = self.as_str();
        let bad = |why: &str| SettingError::BadValue {
            key,
            why: why.to_owned(),
        };
        let text = |v: &Value| -> Result<String, SettingError> {
            let s = v.as_str().ok_or_else(|| bad("must be a string"))?.trim();
            if s.is_empty() {
                return Err(bad("must not be empty"));
            }
            Ok(s.to_owned())
        };
        let forge_kind = |s: &str| -> Result<ForgeKind, SettingError> {
            s.parse::<ForgeKind>()
                .map_err(|_| bad(&format!("must be one of {}", FORGE_KINDS.join(", "))))
        };
        let up_to = |max: u32| {
            value
                .as_u64()
                .filter(|n| (1..=u64::from(max)).contains(n))
                .map(Value::from)
        };
        match self.value_type() {
            SettingType::LogDays => up_to(MAX_LOG_RETENTION_DAYS).ok_or_else(|| {
                bad(&format!(
                    "must be a whole number of days from 1 to {MAX_LOG_RETENTION_DAYS}"
                ))
            }),
            SettingType::OptionalCaptureDays => match value {
                Value::Null => Ok(Value::Null),
                _ => up_to(MAX_CAPTURE_RETENTION_DAYS).ok_or_else(|| {
                    bad(&format!(
                        "must be a whole number of days from 1 to {MAX_CAPTURE_RETENTION_DAYS}, \
                         or null to keep them forever"
                    ))
                }),
            },
            SettingType::OptionalHttpUrl => match value {
                Value::Null => Ok(Value::Null),
                Value::String(s) if s.trim().is_empty() => Ok(Value::Null),
                other => {
                    let url = text(other)?;
                    check_receiver_url(&url).map_err(bad)?;
                    Ok(Value::String(url))
                }
            },
            SettingType::OptionalAutomationSlots => match value {
                Value::Null => Ok(Value::Null),
                _ => up_to(MAX_AUTOMATION_SLOTS).ok_or_else(|| {
                    bad(&format!(
                        "must be a whole number from 1 to {MAX_AUTOMATION_SLOTS}, or null for no limit"
                    ))
                }),
            },
            SettingType::Bool => value
                .is_boolean()
                .then(|| value.clone())
                .ok_or_else(|| bad("must be true or false")),
            SettingType::String => text(value).map(Value::String),
            SettingType::OptionalString => match value {
                Value::Null => Ok(Value::Null),
                other => text(other).map(Value::String),
            },
            SettingType::OptionalForgeKind => match value {
                Value::Null => Ok(Value::Null),
                other => {
                    let kind = forge_kind(&text(other)?)?;
                    Ok(Value::String(kind.as_str().to_owned()))
                }
            },
            SettingType::OptionalChatAccess => match value {
                Value::Null => Ok(Value::Null),
                other => {
                    let access = text(other)?.parse::<ChatAccess>().map_err(|_| {
                        let modes: Vec<_> = ChatAccess::ALL.iter().map(|a| a.as_str()).collect();
                        bad(&format!("must be one of {}", modes.join(", ")))
                    })?;
                    Ok(Value::String(access.as_str().to_owned()))
                }
            },
            SettingType::OptionalAgent => match value {
                Value::Null => Ok(Value::Null),
                other => {
                    let agent = DefaultAgent::normalized(other).map_err(bad)?;
                    serde_json::to_value(agent).map_err(|err| bad(&err.to_string()))
                }
            },
            SettingType::AgentSwitches => {
                let switches = AgentSwitches::normalized(value).map_err(bad)?;
                serde_json::to_value(switches).map_err(|err| bad(&err.to_string()))
            }
            SettingType::OptionalThreadMode => match value {
                Value::Null => Ok(Value::Null),
                other => {
                    let mode = ThreadMode::parse(&text(other)?).ok_or_else(|| {
                        let modes = ThreadMode::ALL.map(ThreadMode::as_str);
                        bad(&format!("must be one of {}", modes.join(", ")))
                    })?;
                    Ok(Value::String(mode.as_str().to_owned()))
                }
            },
            SettingType::OptionalIssueTracker => match value {
                Value::Null => Ok(Value::Null),
                other => {
                    let kind = text(other)?.parse::<IssueTrackerKind>().map_err(|_| {
                        let kinds: Vec<_> =
                            IssueTrackerKind::ALL.iter().map(|k| k.as_str()).collect();
                        bad(&format!("must be one of {}", kinds.join(", ")))
                    })?;
                    Ok(Value::String(kind.as_str().to_owned()))
                }
            },
            SettingType::OptionalExecutable => match value {
                Value::Null => Ok(Value::Null),
                other => {
                    let path = text(other)?;
                    check_executable(std::path::Path::new(&path)).map_err(&bad)?;
                    Ok(Value::String(path))
                }
            },
            SettingType::OptionalArguments => match value {
                Value::Null => Ok(Value::Null),
                Value::Array(items) => {
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        let arg = item
                            .as_str()
                            .ok_or_else(|| bad("must be an array of strings"))?;
                        if arg.is_empty() {
                            return Err(bad("must not contain an empty argument"));
                        }
                        out.push(Value::String(arg.to_owned()));
                    }
                    Ok(Value::Array(out))
                }
                _ => Err(bad("must be an array of strings")),
            },
            SettingType::SiteList => {
                let items = value
                    .as_array()
                    .ok_or_else(|| bad("must be an array of sites"))?;
                let mut out: Vec<String> = Vec::with_capacity(items.len());
                for item in items {
                    let site = item
                        .as_str()
                        .ok_or_else(|| bad("must be an array of sites"))?;
                    let site = normalize_site(site).map_err(&bad)?;
                    if !out.contains(&site) {
                        out.push(site);
                    }
                }
                Ok(Value::Array(out.into_iter().map(Value::String).collect()))
            }
            SettingType::LoopSlots => value
                .as_i64()
                .filter(|n| (1..=MAX_LOOP_SLOTS).contains(n))
                .map(Value::from)
                .ok_or_else(|| {
                    bad(&format!(
                        "must be a whole number from 1 to {MAX_LOOP_SLOTS}"
                    ))
                }),
            SettingType::Niceness => value
                .as_u64()
                .filter(|n| *n <= u64::from(MAX_AGENT_NICENESS))
                .map(Value::from)
                .ok_or_else(|| bad("must be a whole number from 0 to 19")),
            SettingType::PageZoom => value
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .filter(|n| PAGE_ZOOM_LEVELS.contains(n))
                .map(Value::from)
                .ok_or_else(|| {
                    let levels: Vec<String> =
                        PAGE_ZOOM_LEVELS.iter().map(ToString::to_string).collect();
                    bad(&format!("must be one of {}", levels.join(", ")))
                }),
            SettingType::RecordingFrameRate => value
                .as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .filter(|n| RECORDING_FRAME_RATES.contains(n))
                .map(Value::from)
                .ok_or_else(|| {
                    let rates: Vec<String> = RECORDING_FRAME_RATES
                        .iter()
                        .map(ToString::to_string)
                        .collect();
                    bad(&format!("must be one of {}", rates.join(", ")))
                }),
            SettingType::PageColorScheme => {
                let text = text(value)?;
                PageColorScheme::parse(&text)
                    .map(|scheme| Value::String(scheme.as_str().to_owned()))
                    .ok_or_else(|| bad("must be one of app, light, dark"))
            }
            SettingType::NewWindowTarget => {
                let text = text(value)?;
                NewWindowTarget::parse(&text)
                    .map(|target| Value::String(target.as_str().to_owned()))
                    .ok_or_else(|| bad("must be one of newTab, sameTab"))
            }
            SettingType::OpenedLinkTarget => {
                let text = text(value)?;
                OpenedLinkTarget::parse(&text)
                    .map(|target| Value::String(target.as_str().to_owned()))
                    .ok_or_else(|| bad("must be one of browserPage, threadPane"))
            }
            SettingType::CommandPageTarget => {
                let text = text(value)?;
                CommandPageTarget::parse(&text)
                    .map(|target| Value::String(target.as_str().to_owned()))
                    .ok_or_else(|| bad("must be one of thread, computer"))
            }
            SettingType::SearchEngine => {
                let text = text(value)?;
                if SEARCH_PRESETS.iter().any(|preset| preset.id == text) {
                    return Ok(Value::String(text));
                }
                check_search_template(&text).map_err(|why| {
                    let ids: Vec<&str> = SEARCH_PRESETS.iter().map(|preset| preset.id).collect();
                    bad(&format!(
                        "must be one of {}, or an address that {why}",
                        ids.join(", ")
                    ))
                })?;
                Ok(Value::String(text))
            }
            SettingType::Location => {
                let text = text(value)?;
                check_location(&text)
                    .map(Value::String)
                    .map_err(|_| bad("must be an absolute path or start with ~"))
            }
            SettingType::HostMappings => {
                let map = value
                    .as_object()
                    .ok_or_else(|| bad("must be an object of host to forge kind"))?;
                let mut out = BTreeMap::new();
                for (host, kind) in map {
                    let host = host.trim().to_ascii_lowercase();
                    if host.is_empty() || host.chars().any(char::is_whitespace) {
                        return Err(bad("host names must be non-empty and contain no spaces"));
                    }
                    let kind = kind
                        .as_str()
                        .ok_or_else(|| bad("a forge kind is a string"))?;
                    let kind = forge_kind(kind)?;
                    out.insert(host, Value::String(kind.as_str().to_owned()));
                }
                Ok(Value::Object(out.into_iter().collect()))
            }
            SettingType::PowerProfile => {
                let profile = PowerProfile::parse(&text(value)?).ok_or_else(|| {
                    let names: Vec<_> = PowerProfile::ALL.iter().map(|p| p.as_str()).collect();
                    bad(&format!("must be one of {}", names.join(", ")))
                })?;
                Ok(Value::String(profile.as_str().to_owned()))
            }
            SettingType::AgentFeedbackMode => {
                let mode = AgentFeedbackMode::parse(&text(value)?)
                    .ok_or_else(|| bad("must be one of off, whenAsked, onProblems"))?;
                Ok(Value::String(mode.as_str().to_owned()))
            }
            SettingType::UpdateTrack => {
                let text = text(value)?.to_ascii_lowercase();
                match text.as_str() {
                    "stable" | "nightly" => Ok(Value::String(text)),
                    _ => Err(bad("must be one of stable, nightly")),
                }
            }
            SettingType::HostThresholds => {
                let thresholds: HostThresholds =
                    serde_json::from_value(value.clone()).map_err(|_| {
                        bad(
                            "must be an object of memorySeconds, diskFreeGb, diskFreePercent, \
                             loadPerCore, loadSeconds and cooldownMinutes, each a number",
                        )
                    })?;
                if thresholds.disk_free_percent > 100 || thresholds.load_per_core <= 0.0 {
                    return Err(bad(
                        "diskFreePercent is at most 100 and loadPerCore above 0",
                    ));
                }
                Ok(value.clone())
            }
            SettingType::HostWeights => {
                let map = value
                    .as_object()
                    .ok_or_else(|| bad("must be an object of environment to weight"))?;
                let mut out = BTreeMap::new();
                for (environment, weight) in map {
                    let environment = environment.trim().to_owned();
                    if environment.is_empty() {
                        return Err(bad("an environment key must not be empty"));
                    }
                    let weight = weight
                        .as_u64()
                        .filter(|weight| *weight <= u64::from(MAX_HOST_WEIGHT))
                        .ok_or_else(|| bad("a weight is a whole number from 0 to 100"))?;
                    out.insert(environment, Value::from(weight));
                }
                Ok(Value::Object(out.into_iter().collect()))
            }
        }
    }

    /// [`Self::validate`], plus the scope rule: a repository-only key is refused at global and
    /// project scope, a global-only one at project and repository scope, a never-global one at
    /// global scope.
    pub fn validate_for(self, value: &Value, scope: SettingsScope) -> Result<Value, SettingError> {
        if self.repository_only() && !matches!(scope, SettingsScope::Repository(_)) {
            return Err(SettingError::RepositoryOnly(self.as_str()));
        }
        if self.never_global() && scope == SettingsScope::Global {
            return Err(SettingError::NotGlobal(self.as_str()));
        }
        if self.global_only() && scope != SettingsScope::Global {
            return Err(SettingError::GlobalOnly(self.as_str()));
        }
        self.validate(value)
    }
}

impl Serialize for SettingKey {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SettingKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::parse(&name).map_err(serde::de::Error::custom)
    }
}

/// Why `path` cannot be a shell: it must be absolute and name an existing executable file.
fn check_executable(path: &std::path::Path) -> Result<(), &'static str> {
    if !path.is_absolute() {
        return Err("must be an absolute path");
    }
    let meta = std::fs::metadata(path).map_err(|_| "must name an existing file")?;
    if !meta.is_file() {
        return Err("must name a file, not a folder");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err("must name an executable file");
        }
    }
    Ok(())
}

/// The typed form of a `terminal.shellArgs` value: its strings, or [`DEFAULT_SHELL_ARGS`] when it
/// is `null` (or, which a validated value never is, not an array of strings).
#[must_use]
pub fn shell_args(value: &Value) -> Vec<String> {
    value
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .map(|item| item.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        })
        .unwrap_or_else(|| DEFAULT_SHELL_ARGS.map(str::to_owned).to_vec())
}

/// A site entry as it is stored: the host, lower-case. Takes what a user pastes, a bare host or a
/// whole address: the scheme, any `user@`, the port, the path, the query and a leading `*.` or `.`
/// are dropped. Refuses an empty entry and one that is not a host name or an IPv4 address.
pub fn normalize_site(entry: &str) -> Result<String, &'static str> {
    let mut rest = entry.trim();
    if let Some((_, after)) = rest.split_once("://") {
        rest = after;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest = &rest[..end];
    if let Some((_, host)) = rest.rsplit_once('@') {
        rest = host;
    }
    if let Some((host, port)) = rest.rsplit_once(':') {
        if !port.chars().all(|c| c.is_ascii_digit()) {
            return Err("must be a host name such as example.com");
        }
        rest = host;
    }
    let host = rest
        .trim_start_matches("*.")
        .trim_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err("must not be empty");
    }
    let valid = host.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    });
    if valid {
        Ok(host)
    } else {
        Err("must be a host name such as example.com")
    }
}

/// The typed form of a `browser.allowedSites` value: its sites. Entries that are not strings are
/// skipped, which a validated value never has.
#[must_use]
pub fn allowed_sites(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|site| site.as_str().map(str::to_owned))
        .collect()
}

/// Whether `host` may be opened under `sites`: an empty list allows any host, else the host must be
/// one of the sites or a subdomain of one (`claude.ai` allows `www.claude.ai`, not `notclaude.ai`).
#[must_use]
pub fn site_allowed(sites: &[String], host: &str) -> bool {
    if sites.is_empty() {
        return true;
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    sites.iter().any(|site| {
        host == *site
            || host
                .strip_suffix(site.as_str())
                .is_some_and(|before| before.ends_with('.'))
    })
}

/// The typed form of a `loops.maxConcurrent` value: how many loop slots there are, clamped to
/// 1..=[`MAX_LOOP_SLOTS`]; [`DEFAULT_MAX_CONCURRENT_LOOPS`] when it is not a number (which a
/// validated value always is).
#[must_use]
pub fn loop_slots(value: &Value) -> usize {
    let slots = value
        .as_i64()
        .unwrap_or(DEFAULT_MAX_CONCURRENT_LOOPS)
        .clamp(1, MAX_LOOP_SLOTS);
    usize::try_from(slots).unwrap_or(1)
}

/// The typed form of an `automations.maxConcurrent` value: how many automation runs go at once, or
/// none when nothing limits them.
#[must_use]
pub fn automation_slots(value: &Value) -> Option<u32> {
    let slots = u32::try_from(value.as_u64()?).unwrap_or(MAX_AUTOMATION_SLOTS);
    Some(slots.clamp(1, MAX_AUTOMATION_SLOTS))
}

/// The typed form of a `forge.hostMappings` value (host to kind). Entries that do not parse are
/// skipped, which a validated value never has.
#[must_use]
pub fn host_mappings(value: &Value) -> BTreeMap<String, ForgeKind> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(host, kind)| {
            let kind = kind.as_str()?.parse().ok()?;
            Some((host.trim().to_ascii_lowercase(), kind))
        })
        .collect()
}

/// A setting's effective value and the layer it came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedSetting {
    pub key: SettingKey,
    pub value: Value,
    pub source: SettingSource,
    /// The project the repository follows, whether or not it sets the key. `None` outside a
    /// repository's view, and for one in no project.
    #[serde(default)]
    pub project_id: Option<ProjectId>,
}

/// Pick the effective value: the repository's override, else its project's, else the global one,
/// else the default.
#[must_use]
pub fn resolve_setting(
    key: SettingKey,
    repository: Option<Value>,
    project: Option<Value>,
    global: Option<Value>,
) -> ResolvedSetting {
    let (value, source) = [
        (repository, SettingSource::Repository),
        (project, SettingSource::Project),
        (global, SettingSource::Global),
    ]
    .into_iter()
    .find_map(|(value, source)| Some((value?, source)))
    .unwrap_or_else(|| (key.default_value(), SettingSource::Default));
    ResolvedSetting {
        key,
        value,
        source,
        project_id: None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::RepositoryId;

    fn repository() -> SettingsScope {
        SettingsScope::Repository(RepositoryId::new_v7())
    }

    #[test]
    fn host_weights_are_a_repository_object_of_whole_numbers_to_one_hundred() {
        let key = SettingKey::ProjectHostWeights;
        assert_eq!(key.as_str(), "project.hostWeights");
        assert_eq!(key.default_value(), json!({}));
        assert_eq!(
            key.validate_for(&json!({"self": 0, " ab12 ": 100}), repository()),
            Ok(json!({"self": 0, "ab12": 100}))
        );
        assert!(key.validate_for(&json!({}), SettingsScope::Global).is_err());
        for bad in [
            json!({"a": 101}),
            json!({"a": -1}),
            json!({"a": 2.5}),
            json!({"": 5}),
            json!([1]),
        ] {
            assert!(key.validate_for(&bad, repository()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_automation_limit_is_global_off_by_default_and_from_one_to_twenty() {
        let key = SettingKey::AutomationsMaxConcurrent;
        assert_eq!(key.default_value(), Value::Null);
        for good in [json!(1), json!(20), Value::Null] {
            assert_eq!(key.validate_for(&good, SettingsScope::Global), Ok(good));
        }
        for bad in [json!(0), json!(21), json!(-1), json!(1.5), json!("3")] {
            assert!(key.validate(&bad).is_err(), "{bad} is refused");
        }
        assert_eq!(
            key.validate_for(&json!(2), repository()),
            Err(SettingError::GlobalOnly("automations.maxConcurrent"))
        );
        assert!(!key.admin_device_may_write());
        assert_eq!(automation_slots(&json!(4)), Some(4));
        assert_eq!(automation_slots(&Value::Null), None);
    }

    #[test]
    fn loop_slots_are_a_global_whole_number_from_one_to_the_pool() {
        let key = SettingKey::LoopsMaxConcurrent;
        assert_eq!(key.as_str(), "loops.maxConcurrent");
        assert_eq!(key.default_value(), json!(DEFAULT_MAX_CONCURRENT_LOOPS));
        assert_eq!(
            key.validate_for(&json!(5), SettingsScope::Global),
            Ok(json!(5))
        );
        assert_eq!(
            key.validate_for(&json!(MAX_LOOP_SLOTS), SettingsScope::Global),
            Ok(json!(MAX_LOOP_SLOTS))
        );
        for bad in [
            json!(0),
            json!(MAX_LOOP_SLOTS + 1),
            json!(2.5),
            json!("3"),
            json!(null),
        ] {
            assert!(key.validate(&bad).is_err(), "{bad} is refused");
        }
        assert_eq!(
            key.validate_for(&json!(2), repository()),
            Err(SettingError::GlobalOnly("loops.maxConcurrent"))
        );
        assert_eq!(loop_slots(&json!(4)), 4);
        assert_eq!(loop_slots(&json!(0)), 1);
        assert_eq!(loop_slots(&json!(1000)), 16);
        assert_eq!(loop_slots(&Value::Null), 3);
    }

    #[test]
    fn every_default_is_valid_for_its_key() {
        for key in SettingKey::ALL {
            assert_eq!(
                key.validate(&key.default_value()).as_ref(),
                Ok(&key.default_value())
            );
            assert_eq!(SettingKey::parse(key.as_str()), Ok(key));
        }
    }

    #[test]
    fn unknown_keys_and_mismatched_values_are_errors() {
        assert!(SettingKey::parse("forge.nope").is_err());
        assert!(
            SettingKey::ForgeGithubEnabled
                .validate(&json!("yes"))
                .is_err()
        );
        assert!(
            SettingKey::SourceControlRemote
                .validate(&json!(" "))
                .is_err()
        );
        assert!(SettingKey::ForgeKind.validate(&json!("svn")).is_err());
        assert!(
            SettingKey::ForgeHostMappings
                .validate(&json!({"a.com": "svn"}))
                .is_err()
        );
        assert!(
            SettingKey::ForgeHostMappings
                .validate(&json!(["a.com"]))
                .is_err()
        );
    }

    #[test]
    fn values_are_normalized() -> Result<(), SettingError> {
        assert_eq!(
            SettingKey::ForgeHostMappings.validate(&json!({" Git.Corp.COM ": "gitlab"}))?,
            json!({"git.corp.com": "gitlab"})
        );
        assert_eq!(
            SettingKey::SourceControlBaseBranch.validate(&json!(" main "))?,
            json!("main")
        );
        assert_eq!(
            SettingKey::SourceControlBaseBranch.validate(&Value::Null)?,
            Value::Null
        );
        Ok(())
    }

    #[test]
    fn host_mappings_are_typed() -> Result<(), SettingError> {
        let value = SettingKey::ForgeHostMappings
            .validate(&json!({"Git.Corp.com": "gitlab", "code.example": "forgejo"}))?;
        assert_eq!(
            host_mappings(&value),
            BTreeMap::from([
                ("git.corp.com".to_owned(), ForgeKind::GitLab),
                ("code.example".to_owned(), ForgeKind::Forgejo),
            ])
        );
        assert!(host_mappings(&Value::Null).is_empty());
        Ok(())
    }

    #[test]
    fn forge_kind_is_repository_only() {
        assert!(
            SettingKey::ForgeKind
                .validate_for(&json!("github"), SettingsScope::Global)
                .is_err()
        );
        assert!(
            SettingKey::ForgeKind
                .validate_for(&json!("github"), repository())
                .is_ok()
        );
    }

    #[test]
    fn the_repositories_location_is_global_only_and_a_location() -> Result<(), SettingError> {
        let key = SettingKey::RepositoriesLocation;
        assert_eq!(key.default_value(), json!("~/.openthrottle/repositories"));
        assert_eq!(key.validate(&json!(" ~/code "))?, json!("~/code"));
        assert!(key.validate(&json!("relative/dir")).is_err());
        assert!(key.validate(&json!("")).is_err());
        assert!(
            key.validate_for(&json!("/srv/r"), SettingsScope::Global)
                .is_ok()
        );
        assert_eq!(
            key.validate_for(&json!("/srv/r"), repository()),
            Err(SettingError::GlobalOnly("repositories.location"))
        );
        Ok(())
    }

    #[test]
    fn allowed_sites_are_normalized_and_an_empty_list_allows_everything() -> Result<(), SettingError>
    {
        let key = SettingKey::BrowserAllowedSites;
        assert_eq!(key.as_str(), "browser.allowedSites");
        assert_eq!(key.default_value(), json!([]));
        assert_eq!(
            key.validate(&json!([
                " https://User@WWW.Claude.AI:8443/a?b#c ",
                "*.example.com",
                "claude.ai",
                "www.claude.ai"
            ]))?,
            json!(["www.claude.ai", "example.com", "claude.ai"])
        );
        assert!(key.validate(&json!([""])).is_err());
        assert!(key.validate(&json!(["bad host"])).is_err());
        assert!(key.validate(&json!(["a..b"])).is_err());
        assert!(key.validate(&json!("claude.ai")).is_err());
        assert!(key.validate_for(&json!([]), repository()).is_err());
        assert!(site_allowed(&[], "anything.example"));
        let sites = vec!["claude.ai".to_owned()];
        assert!(site_allowed(&sites, "claude.ai"));
        assert!(site_allowed(&sites, "www.claude.ai"));
        assert!(site_allowed(&sites, "WWW.Claude.AI."));
        assert!(!site_allowed(&sites, "notclaude.ai"));
        assert!(!site_allowed(&sites, "claude.ai.evil.com"));
        Ok(())
    }

    #[test]
    fn the_browser_page_defaults_are_global_only_and_checked() -> Result<(), SettingError> {
        let zoom = SettingKey::BrowserPageZoom;
        assert_eq!(zoom.as_str(), "browser.pageZoom");
        assert_eq!(zoom.default_value(), json!(100));
        assert_eq!(zoom.validate(&json!(125))?, json!(125));
        assert!(zoom.validate(&json!(123)).is_err());
        assert!(zoom.validate(&json!("125")).is_err());
        let scheme = SettingKey::BrowserPageColorScheme;
        assert_eq!(scheme.default_value(), json!("app"));
        assert_eq!(scheme.validate(&json!(" dark "))?, json!("dark"));
        assert!(scheme.validate(&json!("sepia")).is_err());
        let target = SettingKey::BrowserNewWindowTarget;
        assert_eq!(target.default_value(), json!("newTab"));
        assert_eq!(target.validate(&json!("sameTab"))?, json!("sameTab"));
        assert!(target.validate(&json!("window")).is_err());
        let opened = SettingKey::BrowserOpenedLinkTarget;
        assert_eq!(opened.as_str(), "browser.openedLinkTarget");
        assert_eq!(opened.default_value(), json!("browserPage"));
        assert_eq!(opened.validate(&json!("threadPane"))?, json!("threadPane"));
        assert!(opened.validate(&json!("newThread")).is_err());
        let pages = SettingKey::TerminalOpenPagesIn;
        assert_eq!(pages.as_str(), "terminal.openPagesIn");
        assert_eq!(pages.default_value(), json!("thread"));
        assert_eq!(pages.validate(&json!("computer"))?, json!("computer"));
        assert!(pages.validate(&json!("phone")).is_err());
        let search = SettingKey::BrowserSearchEngine;
        assert_eq!(search.default_value(), json!("google"));
        assert_eq!(search.validate(&json!("kagi"))?, json!("kagi"));
        assert_eq!(
            search.validate(&json!("https://s.example/?q=%s"))?,
            json!("https://s.example/?q=%s")
        );
        assert!(search.validate(&json!("https://s.example/")).is_err());
        assert!(search.validate(&json!("yahoo")).is_err());
        let rate = SettingKey::BrowserRecordingFrameRate;
        assert_eq!(rate.as_str(), "browser.recordingFrameRate");
        assert_eq!(rate.default_value(), json!(10));
        assert_eq!(rate.validate(&json!(24))?, json!(24));
        assert!(rate.validate(&json!(60)).is_err());
        let show_input = SettingKey::BrowserRecordingShowInput;
        assert_eq!(show_input.default_value(), json!(true));
        assert!(show_input.validate(&json!("yes")).is_err());
        for key in [
            zoom, scheme, target, opened, pages, search, rate, show_input,
        ] {
            assert!(key.global_only(), "{}", key.as_str());
            assert!(
                key.validate_for(&key.default_value(), repository())
                    .is_err(),
                "{}",
                key.as_str()
            );
        }
        Ok(())
    }

    #[test]
    fn the_browser_location_is_global_only_and_a_location() -> Result<(), SettingError> {
        let key = SettingKey::BrowserLocation;
        assert_eq!(key.as_str(), "browser.location");
        assert_eq!(key.default_value(), json!("~/.openthrottle/browser"));
        assert_eq!(key.validate(&json!(" ~/profile "))?, json!("~/profile"));
        assert!(key.validate(&json!("relative/dir")).is_err());
        assert_eq!(
            key.validate_for(&json!("/srv/b"), repository()),
            Err(SettingError::GlobalOnly("browser.location"))
        );
        Ok(())
    }

    #[test]
    fn the_attachments_location_is_global_only_and_a_location() -> Result<(), SettingError> {
        let key = SettingKey::AttachmentsLocation;
        assert_eq!(key.as_str(), "attachments.location");
        assert_eq!(key.default_value(), json!("~/.openthrottle/attachments"));
        assert_eq!(key.validate(&json!(" ~/pics "))?, json!("~/pics"));
        assert!(key.validate(&json!("relative/dir")).is_err());
        assert_eq!(
            key.validate_for(&json!("/srv/a"), repository()),
            Err(SettingError::GlobalOnly("attachments.location"))
        );
        Ok(())
    }

    #[test]
    fn the_default_thread_mode_is_a_mode_or_null_in_every_scope() -> Result<(), SettingError> {
        let key = SettingKey::ChatDefaultThreadMode;
        assert_eq!(key.default_value(), Value::Null);
        for scope in [
            SettingsScope::Global,
            SettingsScope::Project(crate::ProjectId::new_v7()),
            repository(),
        ] {
            assert_eq!(
                key.validate_for(&json!(" worktree "), scope)?,
                json!("worktree")
            );
        }
        assert_eq!(key.validate(&json!("checkout"))?, json!("checkout"));
        assert!(key.validate(&json!("branch")).is_err());
        assert!(key.validate(&json!(true)).is_err());
        Ok(())
    }

    #[test]
    fn the_issue_tracker_is_a_tracker_kind_or_null() -> Result<(), SettingError> {
        let key = SettingKey::IssuesTracker;
        assert_eq!(key.default_value(), Value::Null);
        assert_eq!(key.validate(&json!(" linear "))?, json!("linear"));
        assert_eq!(key.validate(&json!("azureDevOps"))?, json!("azureDevOps"));
        assert!(key.validate(&json!("bitbucket")).is_err());
        assert!(key.validate(&json!("trello")).is_err());
        assert!(
            key.validate_for(&json!("jira"), SettingsScope::Global)
                .is_ok()
        );
        assert_eq!(
            SettingKey::IssuesLinearTeam.validate(&json!(" ENG "))?,
            json!("ENG")
        );
        Ok(())
    }

    #[test]
    fn the_terminal_shell_is_global_only_and_an_executable() -> Result<(), SettingError> {
        let key = SettingKey::TerminalShell;
        assert_eq!(key.default_value(), Value::Null);
        assert_eq!(key.validate(&json!(" /bin/sh "))?, json!("/bin/sh"));
        assert!(key.validate(&json!("sh")).is_err());
        assert!(key.validate(&json!("/bin")).is_err());
        assert!(key.validate(&json!("/no/such/shell")).is_err());
        assert!(key.validate(&json!("/etc/hosts")).is_err());
        assert!(key.validate(&json!("")).is_err());
        assert_eq!(
            key.validate_for(&json!("/bin/sh"), repository()),
            Err(SettingError::GlobalOnly("terminal.shell"))
        );
        Ok(())
    }

    #[test]
    fn the_terminal_shell_args_are_non_empty_strings() -> Result<(), SettingError> {
        let key = SettingKey::TerminalShellArgs;
        assert_eq!(key.default_value(), Value::Null);
        assert_eq!(key.validate(&json!(["-i"]))?, json!(["-i"]));
        assert_eq!(key.validate(&json!([]))?, json!([]));
        assert!(key.validate(&json!(["-l", ""])).is_err());
        assert!(key.validate(&json!("-l -i")).is_err());
        assert!(key.validate(&json!([1])).is_err());
        assert!(key.validate_for(&json!(["-i"]), repository()).is_err());
        assert_eq!(shell_args(&Value::Null), ["-l", "-i"]);
        assert_eq!(shell_args(&json!(["--norc"])), ["--norc"]);
        assert!(shell_args(&json!([])).is_empty());
        Ok(())
    }

    #[test]
    fn the_default_agent_is_never_global_and_checked() -> Result<(), SettingError> {
        let key = SettingKey::ChatDefaultAgent;
        let codex = json!({ "driver": " codex ", "model": "gpt-6", "effort": null });
        assert_eq!(
            key.validate_for(&codex, SettingsScope::Global),
            Err(SettingError::NotGlobal("chat.defaultAgent"))
        );
        for scope in [repository(), SettingsScope::Project(ProjectId::new_v7())] {
            assert_eq!(
                key.validate_for(&codex, scope)?,
                json!({ "driver": "codex", "model": "gpt-6" })
            );
            assert_eq!(key.validate_for(&Value::Null, scope)?, Value::Null);
        }
        for bad in [
            json!("codex"),
            json!({}),
            json!({ "driver": "" }),
            json!({ "driver": "codex", "model": " " }),
            json!({ "driver": "codex", "access": "fullAccess" }),
        ] {
            assert!(key.validate(&bad).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn the_trace_receiver_is_an_http_address_that_holds_no_credential() {
        let key = SettingKey::DiagnosticsOtlpTracesUrl;
        assert!(key.global_only() && !key.admin_device_may_write());
        assert_eq!(key.default_value(), Value::Null);
        assert_eq!(key.validate(&json!("  ")), Ok(Value::Null));
        for good in [
            "http://localhost:4318",
            "https://otel.example.test/v1/traces",
        ] {
            assert_eq!(key.validate(&json!(good)), Ok(json!(good)));
        }
        for bad in [
            "localhost:4318",
            "grpc://localhost:4317",
            "http://",
            "http://user:secret@example.test",
            "https://example.test/v1/traces?key=secret",
        ] {
            assert!(key.validate(&json!(bad)).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn the_retention_settings_are_global_only_days_and_captures_default_to_forever()
    -> Result<(), SettingError> {
        let (logs, captures) = (
            SettingKey::LogsRetentionDays,
            SettingKey::CapturesRetentionDays,
        );
        assert_eq!(logs.default_value(), json!(7));
        assert_eq!(captures.default_value(), json!(null));
        assert_eq!(logs.validate(&json!(365))?, json!(365));
        assert_eq!(captures.validate(&json!(3650))?, json!(3650));
        assert_eq!(captures.validate(&json!(null))?, json!(null));
        for bad in [json!(0), json!(366), json!(null), json!(1.5), json!("7")] {
            assert!(logs.validate(&bad).is_err(), "{bad}");
        }
        for bad in [json!(0), json!(3651), json!(-1), json!("30")] {
            assert!(captures.validate(&bad).is_err(), "{bad}");
        }
        for key in [logs, captures] {
            assert!(key.global_only() && !key.admin_device_may_write());
        }
        Ok(())
    }

    #[test]
    fn a_project_takes_every_key_a_repository_can_but_the_repository_only_ones() {
        let project = SettingsScope::Project(ProjectId::new_v7());
        for key in SettingKey::ALL {
            let refused = key.validate_for(&key.default_value(), project).err();
            let expected = if key.global_only() {
                Some(SettingError::GlobalOnly(key.as_str()))
            } else if key.repository_only() {
                Some(SettingError::RepositoryOnly(key.as_str()))
            } else {
                None
            };
            assert_eq!(refused, expected, "{}", key.as_str());
            if let Some(err) = refused {
                assert!(err.to_string().contains(key.as_str()), "{err}");
            }
        }
    }

    #[test]
    fn a_linked_machine_may_write_the_scoped_pages_and_no_program_or_folder_of_agents() {
        // Every key a project or repository can have is on a scoped page.
        for key in SettingKey::ALL {
            if !key.global_only() {
                assert!(key.admin_device_may_write(), "{}", key.as_str());
            }
        }
        for key in [
            SettingKey::TerminalShell,
            SettingKey::TerminalShellArgs,
            SettingKey::BrowserLocation,
            SettingKey::BrowserAllowedSites,
            SettingKey::AttachmentsLocation,
            SettingKey::DevicesAgentsAllowed,
        ] {
            assert!(!key.admin_device_may_write(), "{}", key.as_str());
        }
    }

    #[test]
    fn resolution_order() {
        let key = SettingKey::SourceControlRemote;
        let (repository, project, global) = (json!("up"), json!("team"), json!("fork"));
        let all = resolve_setting(
            key,
            Some(repository),
            Some(project.clone()),
            Some(global.clone()),
        );
        assert_eq!(
            (all.value, all.source),
            (json!("up"), SettingSource::Repository)
        );
        let inherited = resolve_setting(key, None, Some(project), Some(global.clone()));
        assert_eq!(
            (inherited.value, inherited.source),
            (json!("team"), SettingSource::Project)
        );
        let global = resolve_setting(key, None, None, Some(global));
        assert_eq!(global.source, SettingSource::Global);
        let default = resolve_setting(key, None, None, None);
        assert_eq!(
            (default.value, default.source),
            (json!("origin"), SettingSource::Default)
        );
    }
}
