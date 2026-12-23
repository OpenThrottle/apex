//! Settings: the daemon connection, what the API says about search, phone access and phone pairing
//! (ADR-10, ADR-15).
//!
//! Phone access is the switch that lets phones reach the daemon at all (TCP+TLS on a private
//! network); it is shown above pairing, which needs it. Turning it on or off applies at once on
//! the daemon and is saved there. Only the desktop app can change it; the iOS app, which is a
//! phone, does not show it.
//!
//! Pairing is a flow of this screen: "Pair a phone" asks the daemon for a one-time code
//! (`pairing.begin`) and shows it as a QR code and as text; while it is showing, the screen keeps
//! reloading the device list, and the code gives way to a confirmation as soon as a new device
//! appears. Paired devices are listed with a revoke button. The embedding model's state and download come from the app
//! (`model.status`, see [`crate::model_fetch`]) and fill `SettingsView::model`; `search_mode` is still
//! how the last search was answered.
//!
//! Settings is split into 14 pages in 5 groups (OT plans a276701b and 01a253e4), [`SettingsPage`]
//! and [`SettingsGroup`]: App (General, Appearance, Terminal, Dictation), Agents (Agent CLIs,
//! Models, MCP & Skills, Browser, Connected agents), Repositories (Worktrees, Source control,
//! Issues), Automation (Scheduled runs) and Access (Devices). Identifiers from before the
//! regrouping still resolve, to the page their rows moved to ([`SettingsPage::from_id`]). The page is part of the route; this screen keeps the one on show so that opening or
//! refreshing a page loads only what that page shows, and so the pairing poll runs only while
//! Devices is showing. The Worktrees (OT plan 4ae66d2c) and MCP servers sections are sub-models of
//! this screen, [`WorktreesSettings`] and [`McpSettings`]. See [`crate::worktree_settings`].

use std::collections::BTreeSet;
use std::time::Duration;

use ot_client::domain::{
    AgentStatus, Device, DeviceId, DriverCapabilities, RepositoryId, SearchMode,
};
use ot_client::{
    PairingInvite, PathInfo, Permission, PermissionState, PermissionStatus, PhoneAccess,
    PhoneAccessUpdate, WakeSetting,
};

use crate::agent_clients_settings::{self, AgentClientsSettings, AgentClientsSettingsView};
use crate::agent_models_settings::{self, AgentModelsSettings, AgentModelsSettingsView};
use crate::agents::{self, AgentPathNoteView, AgentRowView};
use crate::browser_settings::{self, BrowserSettings, BrowserSettingsView};
use crate::common::{OFFLINE_REASON, Tone};
use crate::dictation_model::DictationModelView;
use crate::dictation_settings::{self, DictationSettingsView};
use crate::effect::Effect;
use crate::issue_settings::{self, IssueSettings, IssueSettingsInput, IssueSettingsView};
use crate::link_prefs::{LinkPrefs, OpenLinksIn};
use crate::local_models_settings::{self, LocalModelsSettings, LocalModelsSettingsView};
use crate::mcp_settings::{self, McpSettings, McpSettingsView};
use crate::model_fetch::{ModelDownloadView, ModelFetch};
use crate::notifications::{NotifyPrefs, NotifyScope};
use crate::permission_settings::{
    self, PermissionSettings, PermissionSettingsInput, PermissionSettingsView,
};
use crate::scheduled_worktrees::{self, ScheduledWorktrees, ScheduledWorktreesView};
use crate::session_import::{self, SessionImport, SessionImportInput, SessionImportView};
use crate::source_control::{self, SourceControl, SourceControlInput, SourceControlView};
use crate::terminal_settings::{self, TerminalSettings, TerminalSettingsView};
use crate::textgen_settings::{self, TextGenSettings, TextGenSettingsView};
use crate::thread_settings::{self, ThreadSettings, ThreadSettingsInput, ThreadSettingsView};
use crate::worktree_settings::{self, WorktreeSettingsView, WorktreesSettings};

/// One page of Settings. The order of [`SettingsPage::ALL`] is the order both UIs list them in:
/// grouped by [`SettingsGroup`], in the group's order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SettingsPage {
    /// Connection, search, the offline cache, loops and the composer: what opening Settings shows.
    #[default]
    General,
    /// The colour scheme, palette, accent, fonts and text size.
    Appearance,
    /// The shell the integrated terminal runs, and its font, size and theme.
    Terminal,
    /// The speech model dictation runs on, its download and how dictation has been used.
    Dictation,
    /// Past agent sessions as chats: the picker, its progress (plan 01a29eb2).
    Import,
    /// The agent CLIs: versions, login and the billed account, and the folders agents are found
    /// in. Was "Agents".
    AgentClis,
    /// The background text generator (titles, branch names, commit and PR text) and the local
    /// models endpoint. Was part of "Agents".
    Models,
    /// The MCP servers and skills agent runs can use.
    Mcp,
    /// The dedicated browser profile agents sign in with. Was part of "Worktrees".
    Browser,
    /// The outside agents that use OpenThrottle through `ot-mcp`, and setting one up (plan
    /// 01a23a7f).
    ConnectedAgents,
    /// Where worktrees go, how their branches are named and when they are cleaned up.
    Worktrees,
    /// The version control systems, forges and pull request defaults.
    SourceControl,
    /// Which issue tracker a repository's issues come from, and the Linear and Jira logins.
    Issues,
    /// The default permission mode of new threads (plan 01a29438).
    Permissions,
    /// What threads do by themselves: resume after a usage limit (plan 01a29ab9).
    Threads,
    /// Waking the Mac, notifying about runs and the worktrees scheduled runs left behind. Was
    /// split over "General" and "Worktrees".
    ScheduledRuns,
    /// Phone access, pairing and the paired devices.
    Devices,
}

/// A heading the Settings sidebar lists pages under. The order of [`SettingsGroup::ALL`] is the
/// order they are listed in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SettingsGroup {
    /// This app: General, Appearance, Terminal and Dictation.
    #[default]
    App,
    /// What agents run with: their CLIs, models, MCP and skills, the browser, and outside agents.
    Agents,
    /// Per repository, with defaults: worktrees, source control and issues.
    Repositories,
    /// Runs that start on their own: scheduled runs, and threads that resume by themselves.
    Automation,
    /// Who else reaches this daemon: phones.
    Access,
}

impl SettingsGroup {
    /// Every group, in the order they are listed.
    pub const ALL: [Self; 5] = [
        Self::App,
        Self::Agents,
        Self::Repositories,
        Self::Automation,
        Self::Access,
    ];

    /// The group's heading.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::App => "Application",
            Self::Agents => "Agents",
            Self::Repositories => "Repositories",
            Self::Automation => "Automation",
            Self::Access => "Access",
        }
    }

    /// The group's pages, in the order they are listed.
    #[must_use]
    pub fn pages(self) -> Vec<SettingsPage> {
        SettingsPage::ALL
            .into_iter()
            .filter(|page| page.group() == self)
            .collect()
    }
}

impl SettingsPage {
    /// Every page, in the order they are listed: by group, in each group's order.
    pub const ALL: [Self; 17] = [
        Self::General,
        Self::Appearance,
        Self::Terminal,
        Self::Dictation,
        Self::Import,
        Self::AgentClis,
        Self::Models,
        Self::Mcp,
        Self::Browser,
        Self::ConnectedAgents,
        Self::Worktrees,
        Self::SourceControl,
        Self::Issues,
        Self::Permissions,
        Self::ScheduledRuns,
        Self::Threads,
        Self::Devices,
    ];

    /// The group the page is listed under.
    #[must_use]
    pub const fn group(self) -> SettingsGroup {
        match self {
            Self::General | Self::Appearance | Self::Terminal | Self::Dictation | Self::Import => {
                SettingsGroup::App
            }
            Self::AgentClis | Self::Models | Self::Mcp | Self::Browser | Self::ConnectedAgents => {
                SettingsGroup::Agents
            }
            Self::Worktrees | Self::SourceControl | Self::Issues | Self::Permissions => {
                SettingsGroup::Repositories
            }
            Self::ScheduledRuns | Self::Threads => SettingsGroup::Automation,
            Self::Devices => SettingsGroup::Access,
        }
    }

    /// The page's name, as the sidebar and the page's title show it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Threads => "Threads",
            Self::Appearance => "Appearance",
            Self::Terminal => "Terminal",
            Self::Dictation => "Dictation",
            Self::Import => "Import",
            Self::AgentClis => "Agent CLIs",
            Self::Models => "Models",
            Self::Mcp => "MCP & Skills",
            Self::Browser => "Browser",
            Self::ConnectedAgents => "Connected agents",
            Self::Worktrees => "Worktrees",
            Self::SourceControl => "Source control",
            Self::Issues => "Issues",
            Self::Permissions => "Permissions",
            Self::ScheduledRuns => "Scheduled runs",
            Self::Devices => "Devices",
        }
    }

    /// The one line under the page's title.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::General => "The daemon connection, search, the offline cache and the composer.",
            Self::Threads => {
                "What threads do on their own, such as carrying on after a usage limit."
            }
            Self::Appearance => {
                "Colour scheme, palette, accent, fonts, text size and accessibility."
            }
            Self::Terminal => "The shell the integrated terminal runs, and how it looks.",
            Self::Dictation => "The speech model dictation runs on, and how much you have used it.",
            Self::Import => "Bring past agent sessions in as chats you can search and resume.",
            Self::AgentClis => {
                "The agent CLIs on this Mac: versions, logins and the account each one bills."
            }
            Self::Models => {
                "What writes titles, branch names and commit text, and your local models."
            }
            Self::Mcp => "The MCP servers and skills agent runs can use.",
            Self::Browser => "The signed-in browser profile agents use, and the sites it may open.",
            Self::ConnectedAgents => "Outside agents that use OpenThrottle through ot-mcp.",
            Self::Worktrees => {
                "Where worktrees go, how their branches are named and when they are cleaned up."
            }
            Self::SourceControl => "Version control, forges and pull request defaults.",
            Self::Issues => "Where each repository's issues come from, and tracker logins.",
            Self::Permissions => "What a new thread may do without asking.",
            Self::ScheduledRuns => {
                "Waking this Mac, notifications, and the worktrees scheduled runs leave behind."
            }
            Self::Devices => "Phone access, pairing and the devices you have paired.",
        }
    }

    /// The page has per-repository overrides, so it shows the scope bar under its header.
    #[must_use]
    pub const fn per_repository(self) -> bool {
        matches!(
            self,
            Self::Worktrees | Self::SourceControl | Self::Issues | Self::Permissions
        )
    }

    /// The page's stable identifier, for deep links (`OT_APP_SETTINGS_SECTION`).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Threads => "threads",
            Self::Appearance => "appearance",
            Self::Terminal => "terminal",
            Self::Dictation => "dictation",
            Self::Import => "import",
            Self::AgentClis => "agent-clis",
            Self::Models => "models",
            Self::Mcp => "mcp",
            Self::Browser => "browser",
            Self::ConnectedAgents => "connected-agents",
            Self::Worktrees => "worktrees",
            Self::SourceControl => "source-control",
            Self::Issues => "issues",
            Self::Permissions => "permissions",
            Self::ScheduledRuns => "scheduled-runs",
            Self::Devices => "devices",
        }
    }

    /// The page an identifier names: a page's [`Self::id`], or one from before the regrouping
    /// (`agents`, `local-models`, `scheduled-worktrees` …), which lands on the page its rows
    /// moved to.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        if let Some(page) = Self::ALL.into_iter().find(|page| page.id() == id) {
            return Some(page);
        }
        Some(match id {
            "agents" => Self::AgentClis,
            "local-models" | "textgen" | "background-text" => Self::Models,
            "mcp-servers" | "skills" => Self::Mcp,
            "shell" => Self::Terminal,
            "scheduled-worktrees" | "wake" | "notifications" => Self::ScheduledRuns,
            _ => return None,
        })
    }

    /// The page a section's scroll anchor ([`SettingsReveal::anchor`]) sits on, so a request for
    /// a section opens the page that now holds it.
    #[must_use]
    pub fn of_anchor(anchor: &str) -> Option<Self> {
        Some(match anchor {
            dictation_settings::ANCHOR => Self::Dictation,
            local_models_settings::ANCHOR | agent_models_settings::ANCHOR => Self::Models,
            browser_settings::ANCHOR => Self::Browser,
            mcp_settings::ANCHOR => Self::Mcp,
            agent_clients_settings::ANCHOR => Self::ConnectedAgents,
            _ => return None,
        })
    }

    fn entry(self, selected: Self) -> SettingsPageEntry {
        SettingsPageEntry {
            page: self,
            group: self.group(),
            label: self.label().to_owned(),
            description: self.description().to_owned(),
            selected: self == selected,
        }
    }

    /// The entries to list, with `selected` marked.
    #[must_use]
    pub fn entries(selected: Self) -> Vec<SettingsPageEntry> {
        Self::ALL
            .into_iter()
            .map(|page| page.entry(selected))
            .collect()
    }

    /// The entries under their group headings, with `selected` marked: the Settings sidebar.
    #[must_use]
    pub fn groups(selected: Self) -> Vec<SettingsGroupEntry> {
        SettingsGroup::ALL
            .into_iter()
            .map(|group| SettingsGroupEntry {
                group,
                label: group.label().to_owned(),
                pages: group
                    .pages()
                    .into_iter()
                    .map(|page| page.entry(selected))
                    .collect(),
            })
            .collect()
    }
}

/// A page of Settings as a list shows it: the Settings sidebar, a narrow layout's page picker and
/// the phone's index list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsPageEntry {
    pub page: SettingsPage,
    /// The group it is listed under.
    pub group: SettingsGroup,
    /// The page's name, also its title.
    pub label: String,
    /// The one line under the page's title.
    pub description: String,
    /// It is the page on show.
    pub selected: bool,
}

/// A group heading of the Settings sidebar and the pages under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsGroupEntry {
    pub group: SettingsGroup,
    pub label: String,
    pub pages: Vec<SettingsPageEntry>,
}

/// What can happen to the settings screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// `page` came on screen: load what it shows.
    Opened {
        page: SettingsPage,
    },
    /// Settings went off screen: the pairing poll stops.
    Left,
    /// Reload the page on show.
    Refresh,
    /// A ping round trip took this long.
    Pinged {
        millis: u64,
    },
    PingFailed,
    /// The device list arrived. `generation` is the pairing poll it belongs to (0 for a plain
    /// load): a stale poll chain stops here.
    DevicesLoaded {
        generation: u64,
        devices: Vec<Device>,
    },
    /// The device list could not be read; `None` when the daemon is simply unreachable.
    DevicesFailed {
        message: Option<String>,
    },
    /// "Pair a phone" was tapped.
    PairTapped,
    PairingStarted(PairingInvite),
    PairingFailed {
        message: Option<String>,
    },
    /// The code was dismissed.
    DismissPairing,
    RevokeTapped {
        device_id: DeviceId,
    },
    Revoked {
        device_id: DeviceId,
    },
    RevokeFailed {
        message: Option<String>,
    },
    /// The daemon said whether it serves phones.
    PhoneAccessLoaded(PhoneAccess),
    PhoneAccessFailed {
        message: Option<String>,
    },
    /// The phone access switch was tapped.
    PhoneAccessTapped {
        enabled: bool,
    },
    /// "Save" was tapped on the addresses: `advertise` is comma- or line-separated.
    PhoneAddressesTapped {
        bind: String,
        advertise: String,
    },
    /// The daemon applied a change; this is how it stands now.
    PhoneAccessChanged(PhoneAccess),
    PhoneAccessChangeFailed {
        message: Option<String>,
    },
    /// The daemon said how "wake this Mac for scheduled runs" stands.
    WakeLoaded(WakeSetting),
    WakeFailed {
        message: Option<String>,
    },
    /// The daemon said how its macOS permissions stand.
    PermissionsLoaded(Vec<PermissionStatus>),
    PermissionsFailed {
        message: Option<String>,
    },
    /// **Reset and ask** was tapped.
    ScreenRecordingAskTapped,
    /// The daemon reset the entry, asked macOS and read the status again.
    ScreenRecordingAsked(PermissionStatus),
    ScreenRecordingAskFailed {
        message: Option<String>,
    },
    /// An "Open links in" option was tapped.
    OpenLinksInTapped {
        open_links_in: OpenLinksIn,
    },
    /// The notifications switch was tapped.
    NotifyEnabledTapped {
        enabled: bool,
    },
    /// "Failures only" or "Every run" was picked.
    NotifyScopeTapped {
        every_run: bool,
    },
    /// The wake switch was tapped.
    WakeTapped {
        enabled: bool,
    },
    /// The daemon applied a change; this is how it stands now.
    WakeChanged(WakeSetting),
    WakeChangeFailed {
        message: Option<String>,
    },
    /// Something in the Worktrees section.
    Worktrees(worktree_settings::Event),
    /// Something in the scheduled-run worktrees list under it.
    ScheduledWorktrees(scheduled_worktrees::Event),
    /// Something in the MCP servers section.
    Mcp(mcp_settings::Event),
    /// Something in the Agents page's background text section (plan 01a23a7f).
    TextGen(textgen_settings::Event),
    /// Something in the Worktrees page's browser profile section (plan 01a25310).
    Browser(browser_settings::Event),
    /// Something in the Agents page's local models section (plan 22da6d99).
    LocalModels(local_models_settings::Event),
    AgentModels(agent_models_settings::Event),
    /// Something on the Connected agents page (plan 01a23a7f).
    AgentClients(agent_clients_settings::Event),
    /// Something in the Source control section.
    SourceControl(source_control::Event),
    /// Which repositories have settings of their own arrived (`Effect::LoadSettingsOverrides`).
    OverridesLoaded(Vec<ot_client::RepositoryOverrides>),
    /// Something in the Issues section.
    Issues(issue_settings::Event),
    /// Something on the Permissions page (plan 01a29438).
    Permissions(permission_settings::Event),
    /// Something on the Threads page (plan 01a29ab9).
    Threads(thread_settings::Event),
    /// Something on the Import page, or the card that offers it (plan 01a29eb2).
    Import(session_import::Event),
    /// Something in the shell rows (General page).
    Terminal(terminal_settings::Event),
    /// The agent CLIs arrived.
    AgentsLoaded(Vec<AgentStatus>),
    /// `chat.capabilities` arrived with them: what each driver can do.
    CapabilitiesLoaded(Vec<DriverCapabilities>),
    /// `path.get` arrived with the agents: why they may be missing.
    PathLoaded(PathInfo),
    /// A folder was typed or picked to add to `extra_path`.
    ExtraPathAddTapped {
        folder: String,
    },
    /// "Remove" was tapped on one of the `extra_path` folders.
    ExtraPathRemoveTapped {
        folder: String,
    },
    /// The daemon saved and applied a change to `extra_path`; the agents are read again.
    PathChanged(PathInfo),
    PathChangeFailed {
        message: Option<String>,
    },
    /// They could not be read; `None` when the daemon is simply unreachable.
    AgentsFailed {
        message: Option<String>,
    },
    /// "Refresh" was tapped in the Agents section.
    RefreshAgentsTapped,
}

/// Settings › Agent CLIs › Extra PATH folders. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtraPathView {
    pub title: String,
    /// "Searched first for agent CLIs and the tools they run. Changes apply at once."
    pub explanation: String,
    /// The saved folders, in the order they are searched.
    pub folders: Vec<String>,
    /// Drawn when `folders` is empty: "None".
    pub empty_label: String,
    /// The PATH agents run with, the folders in front: read-only, selectable and monospaced.
    pub effective: String,
    /// Adding and removing work. A paired phone may not (the daemon refuses), nor can an
    /// unreachable or busy one.
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    /// A change is being saved.
    pub busy: bool,
    /// The daemon's reason for refusing the last change ("\"x\" is not an absolute directory path").
    pub error: Option<String>,
}

/// A paired device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceRowView {
    pub id: String,
    pub name: String,
    pub created_at_ms: i64,
    pub last_seen_ms: Option<i64>,
    /// Whether the revoke button works now.
    pub can_revoke: bool,
}

/// The pairing code on show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingView {
    /// What to draw as a QR code, and to show as text for pasting.
    pub payload: String,
    /// The certificate fingerprint inside the code, shown so it can be compared by eye.
    pub fingerprint: String,
    /// Where the phone will connect.
    pub addresses: Vec<String>,
    /// When the code stops working.
    pub expires_at_ms: i64,
}

/// What the wake setting does and costs, shown under the switch.
const WAKE_EXPLANATION: &str = "Wakes this Mac a minute before the next scheduled run so it fires on time instead of being caught up later, and keeps it awake while a run is going. macOS lets only an administrator schedule a wake, so a normal login item may be refused: scheduled runs then fire only while the Mac is awake. With the lid closed the Mac wakes without the display and sleeps again when the run ends; closing the lid mid-run still sleeps a MacBook. On battery every wake costs charge, which is why this is off by default.";

/// The "Wake this Mac for scheduled runs" switch (General page).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WakeView {
    pub enabled: bool,
    /// "Off", "On: a wake is set for the next scheduled run", or what is wrong.
    pub status: String,
    pub tone: Tone,
    /// Whether the switch works now.
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    /// A change is in flight.
    pub busy: bool,
    /// Why no wake could be registered: macOS lets only an administrator do it.
    pub error: Option<String>,
    /// What the setting does, with the lid-closed and battery caveats.
    pub explanation: String,
}

/// What Screen Recording is for, shown in the Permissions section.
const SCREEN_RECORDING_EXPLANATION: &str = "A task that checks the running app takes a screenshot of it, and macOS lets only a process with this permission do that. It is granted to OpenThrottle, which runs otd. If OpenThrottle is already switched on in Screen & System Audio Recording but a capture still fails, its entry is from an earlier signing certificate: Reset and ask clears it and shows the macOS prompt again.";

/// The Permissions section (General page): otd's own macOS privacy permissions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionsView {
    pub screen_recording: PermissionRowView,
}

/// One permission's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionRowView {
    pub label: String,
    /// "Granted", "Not granted", "Checking…" or "Not needed on this platform".
    pub status: String,
    pub tone: Tone,
    pub granted: bool,
    /// **Reset and ask** is offered and works.
    pub can_ask: bool,
    pub ask_disabled_reason: Option<String>,
    /// The request is in flight.
    pub busy: bool,
    /// Asked, and otd still reads it as not granted: **Restart otd** is offered, since a process
    /// may need to start again to see a grant made after it started.
    pub offer_restart: bool,
    pub error: Option<String>,
    pub explanation: String,
}

/// What the notification setting does, shown under its switch.
const NOTIFY_EXPLANATION: &str = "Tells you when a scheduled run fails, is interrupted, or hits a usage limit that was not resumed, and opens the run's chat when you click it. Every run adds the ones that complete; a schedule can also ask for its own successes in its editor. This is a setting of this device only.";

/// Where a notification ends up when the app cannot post to the system.
const NOTIFY_LOG_ONLY: &str = "This app cannot show system notifications yet: they are written to the log. The Mac app shows them.";

/// The "Notify about scheduled runs" section (General page): this device's setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationsView {
    pub enabled: bool,
    /// "Every run" rather than "Failures only".
    pub every_run: bool,
    /// The scope can be picked: notifications are on.
    pub can_pick_scope: bool,
    /// What the setting does.
    pub explanation: String,
    /// A caveat, when this app cannot deliver them as system notifications.
    pub delivery_note: Option<String>,
}

/// The phone access section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneAccessView {
    /// Whether the switch is on: phone access is enabled on the daemon.
    pub enabled: bool,
    /// "On: phones connect to 0.0.0.0:7420", "Off", or what is wrong.
    pub status: String,
    pub tone: Tone,
    /// Whether the switch and the address fields work now.
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    /// A change is in flight.
    pub busy: bool,
    /// The saved bind address, for the address field.
    pub bind: String,
    /// The saved advertised addresses, comma-separated, for the address field.
    pub advertise: String,
    /// Where a phone is told to connect, while listening.
    pub addresses: Vec<String>,
    /// The certificate fingerprint phones pin, while listening.
    pub fingerprint: Option<String>,
    /// What went wrong changing it.
    pub error: Option<String>,
    /// What just happened: "Phone access is on."
    pub notice: Option<String>,
    /// A one-line explanation of what phone access does and its limits, for the section.
    pub explanation: String,
}

/// The settings screen, ready to draw. A UI draws only the sections of `page`; every field is
/// filled whatever the page, so switching pages never shows an empty frame.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsView {
    /// The page on show.
    pub page: SettingsPage,
    /// Every page, in order, with `page` selected.
    pub pages: Vec<SettingsPageEntry>,
    /// The same pages under their group headings: the Settings sidebar.
    pub groups: Vec<SettingsGroupEntry>,
    /// Where the app connects: the daemon's socket path (or "Demo data").
    pub socket_path: String,
    /// "Connected", "Connecting…" or "Offline".
    pub connection_label: String,
    pub connection_tone: Tone,
    pub online: bool,
    /// Why the daemon is unreachable, when it is.
    pub connection_detail: Option<String>,
    /// The last ping's round trip, when it succeeded.
    pub latency_ms: Option<u64>,
    /// How the last search was answered: "Hybrid (semantic and keyword)" or "Keyword only". None
    /// until a search has run; `model` says whether the model is installed.
    pub search_mode: Option<String>,
    /// Why search was keyword-only, when it was.
    pub search_note: Option<String>,
    /// Where the offline cache lives; none when the app runs without one.
    pub cache_path: Option<String>,
    /// When the offline cache was last written.
    pub cache_saved_at_ms: Option<i64>,
    /// The paired devices, oldest first. A phone sees only itself.
    pub devices: Vec<DeviceRowView>,
    /// Shown instead of the (empty) device list.
    pub devices_empty_message: String,
    /// The pairing code on show, if the user started one.
    pub pairing: Option<PairingView>,
    /// Phone access, the switch pairing depends on. `None` on a phone, which cannot change it.
    pub phone_access: Option<PhoneAccessView>,
    /// Waking the Mac for scheduled runs. `None` on a phone, which cannot change it.
    pub wake: Option<WakeView>,
    /// otd's macOS permissions. `None` on a phone, which cannot ask for them.
    pub permissions: Option<PermissionsView>,
    /// Notifying about scheduled runs on this device. `None` when the app has no notifications.
    pub notifications: Option<NotificationsView>,
    /// Where web links clicked in the app open on this device (Settings › Browser).
    pub open_links_in: OpenLinksIn,
    /// The agent CLIs, in the daemon's order: version, login and the billed account.
    pub agents: Vec<AgentRowView>,
    /// The first read of the list has arrived.
    pub agents_loaded: bool,
    /// The list is being read again.
    pub agents_refreshing: bool,
    pub can_refresh_agents: bool,
    pub refresh_agents_disabled_reason: Option<String>,
    /// What went wrong reading the list.
    pub agents_error: Option<String>,
    /// Why agents may be missing: the daemon's PATH did not come from the login shell. `None` when
    /// it did (or has not been read).
    pub agents_path_note: Option<AgentPathNoteView>,
    /// The `extra_path` folders and the PATH agents run with. `None` until `path.get` has answered.
    pub extra_path: Option<ExtraPathView>,
    /// Which generator writes chat titles, branch names and commit and PR text (Models page).
    pub textgen: TextGenSettingsView,
    /// The local models endpoint the `local` agent runs on (Models page).
    pub local_models: LocalModelsSettingsView,
    pub agent_models: AgentModelsSettingsView,
    /// The browser profile: its folder, the sign-in window and clearing it (Browser page).
    pub browser: BrowserSettingsView,
    /// The outside agents connected through `ot-mcp` (Connected agents page).
    pub agent_clients: AgentClientsSettingsView,
    /// Whether "Pair a phone" works now.
    pub can_pair: bool,
    pub pair_disabled_reason: Option<String>,
    /// "Pair a phone" is disabled because phone access is off: the pairing section says so and
    /// offers the phone access switch right there.
    pub pair_needs_phone_access: bool,
    /// A pairing code is being fetched.
    pub pairing_busy: bool,
    /// What went wrong with pairing or the device list, when something did.
    pub devices_error: Option<String>,
    /// What just happened, e.g. a phone finished pairing.
    pub devices_notice: Option<String>,
    /// Where worktrees go, how their branches are named and when they are cleaned up.
    pub worktrees: WorktreeSettingsView,
    /// The version control systems and forges, and the pull request defaults.
    pub source_control: SourceControlView,
    /// Which tracker issues come from, and the Linear and Jira logins and bindings.
    pub issues: IssueSettingsView,
    pub thread_permissions: PermissionSettingsView,
    /// Settings › Threads: automatic resume after a usage limit.
    pub threads: ThreadSettingsView,
    /// Settings › Import: the picker, its progress (plan 01a29eb2).
    pub import: SessionImportView,
    /// The shell terminals run and its arguments (Terminal page). The terminal's font, size and
    /// theme rows sit on the same page, from the device's prefs:
    /// [`crate::AppearancePrefs::terminal_page`].
    pub terminal: TerminalSettingsView,
    /// The worktrees scheduled runs left behind: size, run, dirty or unpushed, and removing them.
    pub scheduled_worktrees: ScheduledWorktreesView,
    /// The MCP servers agent runs can use: what is on, where, and how to add and manage them.
    pub mcp: McpSettingsView,
    /// Dictation: the speech model, its download, and how dictation has been used (see
    /// [`crate::dictation_settings`]).
    pub dictation: DictationSettingsView,
    /// The embedding model that hybrid search needs: installed or not, and its download. The
    /// app fills it in (see [`crate::model_fetch`]); the screen model leaves it unknown.
    pub model: ModelDownloadView,
    /// A section to scroll to, when another screen sent the user to it.
    pub reveal: Option<SettingsReveal>,
    /// Settings › Composer: the live Markdown editor is on (the app fills it from the composer's
    /// preferences; change it with `Intent::SetLiveMarkdown`).
    pub live_markdown: bool,
    /// Appearance › Accessibility: how much of a thread a screen reader is told; the app fills
    /// it in from this device's preferences.
    pub announcements: crate::conversation::AnnouncementLevel,
    /// The switch's label: "Live Markdown".
    pub live_markdown_label: String,
    /// What the switch does, under its label.
    pub live_markdown_description: String,
    /// Settings › Composer: a message sent while the agent works steers, else it queues (change
    /// it with `Intent::SetSteerFollowUps`).
    pub steer_follow_ups: bool,
    /// "Messages sent while the agent works".
    pub follow_ups_label: String,
    pub follow_ups_description: String,
    /// Settings › Composer: suggest the next message (the app fills it in from the composer's
    /// preferences; change it with `Intent::SetSuggestPrompts`).
    pub suggest_prompts: bool,
    pub suggest_prompts_label: String,
    pub suggest_prompts_description: String,
}

/// A request to scroll Settings to one section. `token` changes with every request, so a UI scrolls
/// once per request, and again when the same section is asked for a second time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsReveal {
    /// The section's id, such as [`dictation_settings::ANCHOR`], or a row's
    /// [`crate::setting_key`].
    pub anchor: String,
    pub token: u64,
    /// Highlight it for a moment once there: a Search settings hit.
    pub highlight: bool,
}

/// `a, b` or one per line, as a list; empty entries and repeats dropped.
fn split_addresses(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split(|c: char| c == ',' || c.is_whitespace()) {
        let part = part.trim();
        if !part.is_empty() && !out.iter().any(|seen| seen == part) {
            out.push(part.to_owned());
        }
    }
    out
}

#[derive(Debug)]
pub struct SettingsScreen {
    socket_path: String,
    cache_path: Option<String>,
    cache_saved_at: Option<i64>,
    latency: Option<u64>,
    search: Option<(SearchMode, Option<String>)>,
    online: bool,
    /// Why this app cannot pair phones (it is a phone itself), if so.
    pairing_unavailable: Option<String>,
    poll: Duration,
    devices: Vec<Device>,
    pairing: Option<PairingInvite>,
    /// What the daemon said about phone access; `None` until it has.
    phone: Option<PhoneAccess>,
    phone_busy: bool,
    phone_error: Option<String>,
    phone_notice: Option<String>,
    /// What the daemon said about the wake setting; `None` until it has.
    wake: Option<WakeSetting>,
    wake_busy: bool,
    wake_error: Option<String>,
    /// Screen Recording as otd reports it; `None` until it has.
    screen_recording: Option<PermissionState>,
    permission_busy: bool,
    permission_error: Option<String>,
    /// Asked, and the re-check still said not granted.
    /// This device's notification setting; `None` when the app has no notifications.
    notify: Option<NotifyPrefs>,
    /// Where web links open on this device.
    links: LinkPrefs,
    /// Notifications are written to the log, not posted to the system.
    notify_log_only: bool,
    worktrees: WorktreesSettings,
    source_control: SourceControl,
    issues: IssueSettings,
    thread_permissions: PermissionSettings,
    threads: ThreadSettings,
    import: SessionImport,
    terminal: TerminalSettings,
    scheduled_worktrees: ScheduledWorktrees,
    mcp: McpSettings,
    textgen: TextGenSettings,
    local_models: LocalModelsSettings,
    agent_models: AgentModelsSettings,
    browser: BrowserSettings,
    agent_clients: AgentClientsSettings,
    /// The devices there were when the code was made: a new one means the code was used.
    baseline: BTreeSet<DeviceId>,
    busy: bool,
    poll_generation: u64,
    error: Option<String>,
    notice: Option<String>,
    /// `None` until `agents.list` has answered.
    agents: Option<Vec<AgentStatus>>,
    capabilities: Vec<DriverCapabilities>,
    agents_refreshing: bool,
    agents_error: Option<String>,
    path: Option<PathInfo>,
    path_busy: bool,
    path_error: Option<String>,
    /// A dictation engine is configured.
    dictation_available: bool,
    /// The speech model, as the app's `DictationModel` last reported it.
    dictation_model: DictationModelView,
    /// How dictation has been used, one line, for debugging: sessions, outcomes, words and how
    /// often dictated text was edited before sending.
    dictation_usage: Option<String>,
    reveal: Option<SettingsReveal>,
    /// The last scroll request's token, kept when the request is cleared so the next one differs.
    reveal_token: u64,
    /// The page on show, or last on show while Settings is off screen.
    page: SettingsPage,
    /// Settings is on screen (between `Opened` and `Left`).
    showing: bool,
}

impl SettingsScreen {
    #[must_use]
    pub fn new(socket_path: String, cache_path: Option<String>) -> Self {
        Self {
            socket_path,
            cache_path,
            cache_saved_at: None,
            latency: None,
            search: None,
            online: false,
            pairing_unavailable: None,
            poll: Duration::from_secs(2),
            devices: Vec::new(),
            pairing: None,
            phone: None,
            phone_busy: false,
            phone_error: None,
            phone_notice: None,
            wake: None,
            wake_busy: false,
            screen_recording: None,
            permission_busy: false,
            permission_error: None,
            wake_error: None,
            notify: None,
            links: LinkPrefs::default(),
            notify_log_only: false,
            worktrees: WorktreesSettings::new(),
            source_control: SourceControl::new(),
            issues: IssueSettings::new(),
            thread_permissions: PermissionSettings::new(),
            threads: ThreadSettings::new(),
            import: SessionImport::new(),
            terminal: TerminalSettings::new(),
            scheduled_worktrees: ScheduledWorktrees::new(),
            mcp: McpSettings::new(),
            textgen: TextGenSettings::new(),
            local_models: LocalModelsSettings::new(),
            agent_models: AgentModelsSettings::default(),
            browser: BrowserSettings::new(),
            agent_clients: AgentClientsSettings::new(),
            baseline: BTreeSet::new(),
            busy: false,
            poll_generation: 0,
            error: None,
            notice: None,
            agents: None,
            capabilities: Vec::new(),
            agents_refreshing: false,
            agents_error: None,
            path_busy: false,
            path_error: None,
            path: None,
            dictation_available: false,
            dictation_model: DictationModelView::default(),
            dictation_usage: None,
            reveal: None,
            reveal_token: 0,
            page: SettingsPage::General,
            showing: false,
        }
    }

    /// The page on show, or last on show.
    #[must_use]
    pub const fn page(&self) -> SettingsPage {
        self.page
    }

    pub(crate) fn set_dictation_usage(&mut self, line: Option<String>) {
        self.dictation_usage = line;
    }

    /// Forget the last scroll request: Settings opened on its own, at the top.
    pub(crate) fn clear_reveal(&mut self) {
        self.reveal = None;
    }

    /// Scroll to the section `anchor` names.
    pub(crate) fn reveal(&mut self, anchor: &str) {
        self.reveal_with(anchor, false);
    }

    /// Scroll to the row whose `setting_key` is `key`, and highlight it.
    pub(crate) fn reveal_row(&mut self, key: &str) {
        self.reveal_with(key, true);
    }

    fn reveal_with(&mut self, anchor: &str, highlight: bool) {
        self.reveal_token += 1;
        self.reveal = Some(SettingsReveal {
            anchor: anchor.to_owned(),
            token: self.reveal_token,
            highlight,
        });
    }

    /// This device's notification setting; `None` when the app has none. `log_only`: they only
    /// reach the log.
    /// The link setting as read at startup, or as another window saved it.
    pub(crate) fn set_link_prefs(&mut self, prefs: LinkPrefs) {
        self.links = prefs;
    }

    pub(crate) const fn open_links_in(&self) -> OpenLinksIn {
        self.links.open_links_in
    }

    pub(crate) fn set_notifications(&mut self, prefs: Option<NotifyPrefs>, log_only: bool) {
        self.notify = prefs;
        self.notify_log_only = log_only;
    }

    /// The notification setting as it is now.
    pub(crate) const fn notify_prefs(&self) -> Option<NotifyPrefs> {
        self.notify
    }

    /// Whether a dictation engine is configured, and where its speech model stands.
    pub(crate) fn set_dictation(&mut self, available: bool, model: DictationModelView) {
        self.dictation_available = available;
        self.dictation_model = model;
    }

    /// This app cannot pair phones, for `reason`.
    pub(crate) fn set_pairing_unavailable(&mut self, reason: Option<String>) {
        self.mcp.set_read_only(reason.clone());
        self.source_control.set_read_only(reason.clone());
        self.issues.set_read_only(reason.clone());
        self.thread_permissions.set_read_only(reason.is_some());
        self.threads.set_read_only(reason.is_some());
        self.agent_clients.set_read_only(reason.clone());
        self.terminal.set_read_only(reason.clone());
        self.pairing_unavailable = reason;
    }

    /// How often the device list reloads while a code is on show.
    pub(crate) fn set_poll(&mut self, poll: Duration) {
        self.poll = poll;
    }

    pub(crate) fn set_cache_saved_at(&mut self, at: Option<i64>) {
        self.cache_saved_at = at;
    }

    pub(crate) fn set_search_mode(&mut self, mode: Option<(SearchMode, Option<String>)>) {
        self.search = mode;
    }

    /// The zone Settings words dates in.
    pub(crate) fn set_utc_offset(&mut self, seconds: i32) {
        self.thread_permissions.set_utc_offset(seconds);
    }

    pub(crate) fn set_worktrees_clock(&mut self, clock: crate::common::Clock) {
        self.agent_clients.set_clock(clock.clone());
        self.thread_permissions.set_clock(clock.clone());
        self.worktrees.set_clock(clock);
    }

    pub(crate) fn restore_worktrees(&mut self, states: Vec<ot_client::WorktreeSettingsState>) {
        self.worktrees.restore(states);
    }

    pub(crate) fn worktrees_snapshot(&self) -> Vec<ot_client::WorktreeSettingsState> {
        self.worktrees.snapshot()
    }

    /// The projects and repositories changed: the scope picker lists them.
    pub(crate) fn set_catalog(&mut self, catalog: &crate::catalog::Catalog) -> Vec<Effect> {
        self.mcp.set_catalog(catalog);
        let mut effects = self.source_control.set_catalog(catalog);
        effects.extend(self.issues.set_catalog(catalog));
        effects.extend(self.thread_permissions.set_catalog(catalog));
        effects.extend(self.worktrees.set_catalog(catalog));
        effects
    }

    /// Where new clones and projects go, once read (`Effect::LoadWorktreeSettings`).
    /// The Browser pane's page defaults, once read (Settings › Browser, or the pane showing).
    pub(crate) fn browser_page_defaults(&self) -> Option<&crate::browser_pages::PageDefaults> {
        self.browser.page_defaults()
    }

    pub(crate) fn repositories_root(&self) -> Option<String> {
        self.worktrees.repositories_root()
    }

    /// Settings > Issues will show `scope` when it next opens (the Issues screen's banner).
    pub(crate) fn show_issue_scope(&mut self, scope: ot_client::domain::SettingsScope) {
        self.issues.show_scope(scope);
    }

    /// A repository's screen opened: it shows its MCP servers, so read them.
    pub(crate) fn mcp_opened_for_repository(&mut self, repository: RepositoryId) -> Vec<Effect> {
        self.mcp.opened_for_repository(repository)
    }

    /// The issue tracker a repository's issues come from, when Settings has read it.
    pub(crate) fn issue_tracker_label(
        &self,
        repository: ot_client::domain::RepositoryId,
    ) -> Option<String> {
        self.issues.tracker_label(repository)
    }

    /// The visibility Settings last read for skills (`skills.list`); empty until it did.
    pub(crate) fn skill_visibility(&self) -> &[ot_client::domain::SkillVisibility] {
        self.mcp.skill_visibility()
    }

    /// Why a skill's visibility cannot be changed now (offline, another write), when it cannot.
    pub(crate) fn skills_block(&self) -> Option<String> {
        self.mcp.skills_block()
    }

    /// The MCP block of a repository's screen.
    pub(crate) fn mcp_repository_view(
        &self,
        repository: ot_client::domain::RepositoryId,
    ) -> mcp_settings::McpRepositoryView {
        self.mcp.repository_view(repository)
    }

    /// The one-time "Found N sessions" card, while there is one to show.
    pub(crate) fn import_card(&self) -> Option<session_import::SessionImportCardView> {
        self.import.card(&self.capabilities)
    }

    /// Scan once per run for the card, as soon as the daemon is reachable.
    pub(crate) fn import_card_check(&mut self) -> Vec<Effect> {
        self.import.card_check()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.worktrees.set_online(online);
        self.source_control.set_online(online);
        self.issues.set_online(online);
        self.thread_permissions.set_online(online);
        self.threads.set_online(online);
        self.import.set_online(online);
        self.terminal.set_online(online);
        self.scheduled_worktrees.set_online(online);
        self.textgen.set_online(online);
        self.local_models.set_online(online);
        self.agent_models.set_online(online);
        self.browser.set_online(online);
        self.agent_clients.set_online(online);
        self.mcp.set_online(online);
        self.online = online;
        if !online {
            self.latency = None;
            // A code fetched before the daemon went away may have expired by the time it is back.
            self.pairing = None;
            self.busy = false;
            self.phone_busy = false;
            self.agents_refreshing = false;
            self.poll_generation += 1;
        }
    }

    fn load(&self, delay: Duration, generation: u64) -> Effect {
        Effect::LoadDevices { delay, generation }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened { page } => {
                if page != SettingsPage::Devices {
                    // Off Devices nothing watches for a new device, so a running poll stops.
                    self.poll_generation += 1;
                }
                if page != SettingsPage::ConnectedAgents {
                    // Likewise a connection test.
                    self.agent_clients
                        .update(agent_clients_settings::Event::Left);
                }
                self.page = page;
                self.showing = true;
                self.load_page()
            }
            Event::Left => {
                self.showing = false;
                self.poll_generation += 1;
                self.agent_clients
                    .update(agent_clients_settings::Event::Left);
                Vec::new()
            }
            Event::Refresh => self.load_page(),
            Event::Pinged { millis } => {
                self.latency = Some(millis);
                Vec::new()
            }
            Event::PingFailed => {
                self.latency = None;
                Vec::new()
            }
            Event::DevicesLoaded {
                generation,
                devices,
            } => {
                self.devices = devices;
                self.error = None;
                if self.pairing.is_none() {
                    return Vec::new();
                }
                if let Some(new) = self
                    .devices
                    .iter()
                    .find(|device| !self.baseline.contains(&device.id))
                {
                    self.notice = Some(format!("Paired {}.", new.name));
                    self.pairing = None;
                    self.poll_generation += 1;
                    return Vec::new();
                }
                if generation == self.poll_generation {
                    vec![self.load(self.poll, generation)]
                } else {
                    Vec::new()
                }
            }
            Event::DevicesFailed { message } => {
                self.error = message;
                Vec::new()
            }
            Event::PairTapped => {
                if !self.can_pair() || self.busy {
                    return Vec::new();
                }
                self.busy = true;
                self.error = None;
                self.notice = None;
                vec![Effect::BeginPairing]
            }
            Event::PairingStarted(invite) => {
                self.busy = false;
                self.baseline = self.devices.iter().map(|device| device.id).collect();
                self.pairing = Some(invite);
                self.poll_generation += 1;
                if self.watching_devices() {
                    vec![self.load(self.poll, self.poll_generation)]
                } else {
                    // The user left Devices meanwhile: the poll starts when it shows again.
                    Vec::new()
                }
            }
            Event::PairingFailed { message } => {
                self.busy = false;
                self.error = message;
                Vec::new()
            }
            Event::DismissPairing => {
                self.pairing = None;
                self.poll_generation += 1;
                Vec::new()
            }
            Event::RevokeTapped { device_id } => {
                if self.online && self.devices.iter().any(|device| device.id == device_id) {
                    self.error = None;
                    self.notice = None;
                    vec![Effect::RevokeDevice { device_id }]
                } else {
                    Vec::new()
                }
            }
            Event::Revoked { device_id } => {
                let name = self
                    .devices
                    .iter()
                    .find(|device| device.id == device_id)
                    .map(|device| device.name.clone());
                self.devices.retain(|device| device.id != device_id);
                self.notice = name.map(|name| format!("Revoked {name}."));
                Vec::new()
            }
            Event::RevokeFailed { message } => {
                self.error = message;
                // The list may be out of date (revoked from the CLI meanwhile).
                vec![self.load(Duration::ZERO, 0)]
            }
            Event::PhoneAccessLoaded(state) => {
                self.drop_stale_code(&state);
                self.phone = Some(state);
                Vec::new()
            }
            Event::PhoneAccessFailed { message } => {
                self.phone_error = message;
                Vec::new()
            }
            Event::PhoneAccessTapped { enabled } => {
                if !self.can_change_phone_access() {
                    return Vec::new();
                }
                self.begin_phone_change();
                vec![Effect::SetPhoneAccess {
                    update: PhoneAccessUpdate {
                        enabled: Some(enabled),
                        ..PhoneAccessUpdate::default()
                    },
                }]
            }
            Event::PhoneAddressesTapped { bind, advertise } => {
                if !self.can_change_phone_access() {
                    return Vec::new();
                }
                self.begin_phone_change();
                let bind = bind.trim();
                vec![Effect::SetPhoneAccess {
                    update: PhoneAccessUpdate {
                        enabled: None,
                        bind: (!bind.is_empty()).then(|| bind.to_owned()),
                        advertise: Some(split_addresses(&advertise)),
                    },
                }]
            }
            Event::PhoneAccessChanged(state) => {
                self.phone_busy = false;
                self.phone_error = None;
                self.phone_notice = Some(
                    if state.listening.is_some() {
                        "Phone access is on."
                    } else if state.enabled {
                        "Phone access is on, but not listening."
                    } else {
                        "Phone access is off."
                    }
                    .to_owned(),
                );
                self.drop_stale_code(&state);
                self.phone = Some(state);
                Vec::new()
            }
            Event::PhoneAccessChangeFailed { message } => {
                self.phone_busy = false;
                self.phone_error = message;
                // What is on screen may be out of date.
                vec![
                    Effect::LoadPhoneAccess,
                    Effect::LoadWorktreeSettings {
                        scope: ot_client::domain::SettingsScope::Global,
                    },
                ]
            }
            Event::WakeLoaded(state) => {
                self.wake = Some(state);
                Vec::new()
            }
            Event::WakeFailed { message } => {
                self.wake_error = message;
                Vec::new()
            }
            Event::PermissionsLoaded(statuses) => {
                self.screen_recording = statuses
                    .iter()
                    .find(|status| status.permission == Permission::ScreenRecording)
                    .map(|status| status.state);
                Vec::new()
            }
            Event::PermissionsFailed { message } => {
                self.permission_error = message;
                Vec::new()
            }
            Event::ScreenRecordingAskTapped => {
                if !self.can_ask_screen_recording() {
                    return Vec::new();
                }
                self.permission_busy = true;
                self.permission_error = None;
                vec![Effect::RequestScreenRecording]
            }
            Event::ScreenRecordingAsked(status) => {
                self.permission_busy = false;
                self.screen_recording = Some(status.state);
                Vec::new()
            }
            Event::ScreenRecordingAskFailed { message } => {
                self.permission_busy = false;
                self.permission_error = message;
                Vec::new()
            }
            Event::OpenLinksInTapped { open_links_in } => {
                if self.links.open_links_in == open_links_in {
                    return Vec::new();
                }
                self.links.open_links_in = open_links_in;
                vec![Effect::SaveLinkPrefs { prefs: self.links }]
            }
            Event::NotifyEnabledTapped { enabled } => {
                let Some(prefs) = self.notify.filter(|prefs| prefs.enabled != enabled) else {
                    return Vec::new();
                };
                let prefs = NotifyPrefs { enabled, ..prefs };
                self.notify = Some(prefs);
                // The permission prompt comes with the switch, not with the first failure.
                let mut effects = vec![Effect::SaveNotifyPrefs { prefs }];
                if enabled {
                    effects.push(Effect::PrepareNotifications);
                }
                effects
            }
            Event::NotifyScopeTapped { every_run } => {
                let scope = if every_run {
                    NotifyScope::EveryRun
                } else {
                    NotifyScope::Failures
                };
                let Some(prefs) = self.notify.filter(|prefs| prefs.scope != scope) else {
                    return Vec::new();
                };
                let prefs = NotifyPrefs { scope, ..prefs };
                self.notify = Some(prefs);
                vec![Effect::SaveNotifyPrefs { prefs }]
            }
            Event::WakeTapped { enabled } => {
                if !self.can_change_wake() {
                    return Vec::new();
                }
                self.wake_busy = true;
                self.wake_error = None;
                vec![Effect::SetWake { enabled }]
            }
            Event::WakeChanged(state) => {
                self.wake_busy = false;
                self.wake_error = None;
                self.wake = Some(state);
                Vec::new()
            }
            Event::WakeChangeFailed { message } => {
                self.wake_busy = false;
                self.wake_error = message;
                vec![Effect::LoadWake]
            }
            Event::Worktrees(event) => {
                let saved = matches!(event, worktree_settings::Event::Saved { .. });
                with_overrides(self.worktrees.update(event), saved)
            }
            Event::SourceControl(event) => {
                let written = matches!(event, source_control::Event::Written { .. });
                with_overrides(self.source_control.update(event), written)
            }
            Event::Issues(event) => {
                let written = matches!(event, issue_settings::Event::Written { .. });
                with_overrides(self.issues.update(event), written)
            }
            Event::Permissions(event) => {
                let written = matches!(event, permission_settings::Event::Written { .. });
                let mut effects = with_overrides(self.thread_permissions.update(event), written);
                // The composer previews the default, so it reads it again.
                if written {
                    effects.push(Effect::LoadAccessDefaults);
                }
                effects
            }
            Event::Threads(event) => self.threads.update(event),
            Event::OverridesLoaded(overrides) => {
                self.thread_permissions.set_overrides(&overrides);
                self.worktrees.set_overrides(&overrides);
                self.source_control.set_overrides(&overrides);
                self.issues.set_overrides(&overrides);
                Vec::new()
            }
            Event::Import(event) => {
                let on_page = self.showing && self.page == SettingsPage::Import;
                self.import.update(event, on_page)
            }
            Event::Terminal(event) => self.terminal.update(event),
            Event::ScheduledWorktrees(event) => self.scheduled_worktrees.update(event),
            Event::TextGen(event) => self.textgen.update(event),
            Event::LocalModels(event) => self.local_models.update(event),
            Event::AgentModels(event) => self.agent_models.update(event),
            Event::Browser(event) => self.browser.update(event),
            Event::AgentClients(event) => self.agent_clients.update(event),
            Event::Mcp(event) => self.mcp.update(event),
            Event::CapabilitiesLoaded(capabilities) => {
                self.capabilities = capabilities;
                Vec::new()
            }
            Event::AgentsLoaded(agents) => {
                self.agents = Some(agents);
                self.agents_refreshing = false;
                self.agents_error = None;
                Vec::new()
            }
            Event::PathLoaded(path) => {
                self.path = Some(path);
                Vec::new()
            }
            Event::ExtraPathAddTapped { folder } => {
                let folder = folder.trim().to_owned();
                if folder.is_empty() || !self.can_change_path() {
                    return Vec::new();
                }
                if self
                    .path
                    .as_ref()
                    .is_some_and(|path| path.extra_path.contains(&folder))
                {
                    self.path_error = None;
                    return Vec::new();
                }
                self.path_busy = true;
                self.path_error = None;
                vec![Effect::SetExtraPath {
                    add: vec![folder],
                    remove: Vec::new(),
                }]
            }
            Event::ExtraPathRemoveTapped { folder } => {
                if !self.can_change_path() {
                    return Vec::new();
                }
                self.path_busy = true;
                self.path_error = None;
                vec![Effect::SetExtraPath {
                    add: Vec::new(),
                    remove: vec![folder],
                }]
            }
            Event::PathChanged(path) => {
                self.path = Some(path);
                self.path_busy = false;
                self.path_error = None;
                // The daemon forgot its cached agent lookups: read them again to show a CLI the
                // new folder made findable.
                vec![Effect::LoadAgents]
            }
            Event::PathChangeFailed { message } => {
                self.path_busy = false;
                self.path_error = message;
                Vec::new()
            }
            Event::AgentsFailed { message } => {
                self.agents_refreshing = false;
                self.agents_error = message;
                Vec::new()
            }
            Event::RefreshAgentsTapped => {
                if !self.online || self.agents_refreshing {
                    return Vec::new();
                }
                self.agents_refreshing = true;
                self.agents_error = None;
                vec![Effect::RefreshAgents]
            }
        }
    }

    /// Devices is on screen, so the pairing poll may run.
    fn watching_devices(&self) -> bool {
        self.showing && self.page == SettingsPage::Devices
    }

    /// What the page on show needs from the daemon, and nothing it does not show.
    fn load_page(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        match self.page {
            SettingsPage::General => {
                let mut effects = vec![Effect::Ping];
                if self.pairing_unavailable.is_none() {
                    effects.push(Effect::LoadPermissions);
                }
                effects
            }
            SettingsPage::Threads => self
                .threads
                .update(thread_settings::Event::Input(ThreadSettingsInput::Open)),
            SettingsPage::Import => self
                .import
                .update(session_import::Event::Input(SessionImportInput::Open), true),
            // Held on the device: nothing to load.
            SettingsPage::Appearance => Vec::new(),
            // The shell is the daemon's; the font, size and theme are held on the device.
            SettingsPage::Terminal => self.terminal.update(terminal_settings::Event::Opened),
            // The speech model's state is the app's (`dictation_model`), checked as it opens.
            SettingsPage::Dictation => Vec::new(),
            SettingsPage::AgentClis => vec![Effect::LoadAgents],
            SettingsPage::Models => {
                let mut effects = self.textgen.update(textgen_settings::Event::Opened);
                effects.extend(
                    self.local_models
                        .update(local_models_settings::Event::Opened),
                );
                effects.extend(
                    self.agent_models
                        .update(agent_models_settings::Event::Opened),
                );
                effects
            }
            SettingsPage::Browser => self.browser.update(browser_settings::Event::Shown),
            SettingsPage::Worktrees => with_overrides(
                self.worktrees.update(worktree_settings::Event::Opened),
                self.online,
            ),
            SettingsPage::ScheduledRuns => {
                let mut effects = Vec::new();
                if self.pairing_unavailable.is_none() {
                    effects.push(Effect::LoadWake);
                }
                effects.extend(
                    self.scheduled_worktrees
                        .update(scheduled_worktrees::Event::Opened),
                );
                effects
            }
            // Reading it asks the forge CLIs what they are, so it waits until the page opens.
            SettingsPage::SourceControl => with_overrides(
                self.source_control
                    .update(source_control::Event::Input(SourceControlInput::Open)),
                self.online,
            ),
            SettingsPage::Issues => with_overrides(
                self.issues
                    .update(issue_settings::Event::Input(IssueSettingsInput::Open)),
                self.online,
            ),
            SettingsPage::Permissions => with_overrides(
                self.thread_permissions
                    .update(permission_settings::Event::Input(
                        PermissionSettingsInput::Open,
                    )),
                self.online,
            ),
            SettingsPage::Mcp => self.mcp.update(mcp_settings::Event::Opened),
            SettingsPage::ConnectedAgents => self
                .agent_clients
                .update(agent_clients_settings::Event::Opened),
            SettingsPage::Devices => {
                // A code still on show from an earlier visit is watched again.
                let generation = if self.pairing.is_some() {
                    self.poll_generation += 1;
                    self.poll_generation
                } else {
                    0
                };
                let mut effects = vec![self.load(Duration::ZERO, generation)];
                if self.pairing_unavailable.is_none() {
                    effects.push(Effect::LoadPhoneAccess);
                }
                effects
            }
        }
    }

    fn can_pair(&self) -> bool {
        self.online && self.pairing_unavailable.is_none() && !self.phone_is_off()
    }

    /// The daemon said phone access is not listening. (Unknown is not off: a daemon that cannot
    /// say gets asked, and its answer is shown.)
    fn phone_is_off(&self) -> bool {
        self.phone.as_ref().is_some_and(|p| p.listening.is_none())
    }

    fn can_change_phone_access(&self) -> bool {
        self.online
            && self.pairing_unavailable.is_none()
            && !self.phone_busy
            && self.phone.as_ref().is_some_and(|p| p.fixed_by.is_none())
    }

    fn can_change_path(&self) -> bool {
        self.online && self.pairing_unavailable.is_none() && !self.path_busy && self.path.is_some()
    }

    fn extra_path_view(&self) -> Option<ExtraPathView> {
        let path = self.path.as_ref()?;
        let change_disabled_reason = if self.pairing_unavailable.is_some() {
            Some("Only the Mac app can change these folders".to_owned())
        } else if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.path_busy {
            Some("Saving…".to_owned())
        } else {
            None
        };
        Some(ExtraPathView {
            title: "Extra PATH folders".to_owned(),
            explanation:
                "Searched first for agent CLIs and the tools they run. Changes apply at once."
                    .to_owned(),
            folders: path.extra_path.clone(),
            empty_label: "None".to_owned(),
            effective: path.effective.clone(),
            can_change: change_disabled_reason.is_none(),
            change_disabled_reason,
            busy: self.path_busy,
            error: self.path_error.clone(),
        })
    }

    fn can_change_wake(&self) -> bool {
        self.online
            && self.pairing_unavailable.is_none()
            && !self.wake_busy
            && self.wake.as_ref().is_some_and(|wake| wake.supported)
    }

    fn can_ask_screen_recording(&self) -> bool {
        self.online
            && self.pairing_unavailable.is_none()
            && !self.permission_busy
            && self.screen_recording == Some(PermissionState::NotGranted)
    }

    fn permissions_view(&self) -> Option<PermissionsView> {
        // A paired phone may not ask (the daemon refuses), so it is not shown there.
        if self.pairing_unavailable.is_some() {
            return None;
        }
        let (status, tone) = match self.screen_recording {
            None => ("Checking…", Tone::Neutral),
            Some(PermissionState::Granted) => ("Granted", Tone::Success),
            Some(PermissionState::NotGranted) => ("Not granted", Tone::Danger),
            Some(PermissionState::NotApplicable) => ("Not needed on this platform", Tone::Neutral),
        };
        let ask_disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.screen_recording.is_none() {
            Some("Waiting for the daemon".to_owned())
        } else if self.screen_recording == Some(PermissionState::Granted) {
            Some("Already granted".to_owned())
        } else if self.screen_recording == Some(PermissionState::NotApplicable) {
            Some("Not needed on this platform".to_owned())
        } else {
            None
        };
        Some(PermissionsView {
            screen_recording: PermissionRowView {
                label: "Screen Recording".to_owned(),
                status: status.to_owned(),
                tone,
                granted: self.screen_recording == Some(PermissionState::Granted),
                can_ask: self.can_ask_screen_recording(),
                ask_disabled_reason,
                busy: self.permission_busy,
                offer_restart: !self.permission_busy
                    && self.screen_recording == Some(PermissionState::NotGranted),
                error: self.permission_error.clone(),
                explanation: SCREEN_RECORDING_EXPLANATION.to_owned(),
            },
        })
    }

    fn notifications_view(&self) -> Option<NotificationsView> {
        let prefs = self.notify?;
        Some(NotificationsView {
            enabled: prefs.enabled,
            every_run: prefs.scope == NotifyScope::EveryRun,
            can_pick_scope: prefs.enabled,
            explanation: NOTIFY_EXPLANATION.to_owned(),
            delivery_note: self.notify_log_only.then(|| NOTIFY_LOG_ONLY.to_owned()),
        })
    }

    /// What the daemon last said about the wake setting; `None` until it has.
    pub(crate) fn wake(&self) -> Option<&WakeSetting> {
        self.wake.as_ref()
    }

    fn wake_view(&self) -> Option<WakeView> {
        // A paired phone may not change it (the daemon refuses), so it is not shown there.
        if self.pairing_unavailable.is_some() {
            return None;
        }
        let wake = self.wake.clone().unwrap_or_default();
        let (status, tone) = match &self.wake {
            None => ("Checking…".to_owned(), Tone::Neutral),
            Some(w) if !w.supported => ("Not available on this platform".to_owned(), Tone::Neutral),
            Some(w) if !w.enabled => ("Off".to_owned(), Tone::Neutral),
            Some(w) if w.error.is_some() => {
                ("On, but no wake is registered".to_owned(), Tone::Danger)
            }
            Some(w) => match w.next_wake_at {
                Some(_) => (
                    "On: a wake is set for the next scheduled run".to_owned(),
                    Tone::Success,
                ),
                None => ("On: no scheduled run to wake for".to_owned(), Tone::Success),
            },
        };
        let change_disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.wake.is_none() {
            Some("Waiting for the daemon".to_owned())
        } else if !wake.supported {
            Some("Waking a Mac is only possible on macOS".to_owned())
        } else {
            None
        };
        Some(WakeView {
            enabled: wake.enabled,
            status,
            tone,
            can_change: self.can_change_wake(),
            change_disabled_reason,
            busy: self.wake_busy,
            error: self.wake_error.clone().or(wake.error),
            explanation: WAKE_EXPLANATION.to_owned(),
        })
    }

    fn begin_phone_change(&mut self) {
        self.phone_busy = true;
        self.phone_error = None;
        self.phone_notice = None;
    }

    /// A code made before phone access went off no longer leads anywhere.
    fn drop_stale_code(&mut self, state: &PhoneAccess) {
        if state.listening.is_none() && self.pairing.take().is_some() {
            self.poll_generation += 1;
        }
    }

    fn phone_view(&self) -> Option<PhoneAccessView> {
        if self.pairing_unavailable.is_some() {
            return None;
        }
        let phone = self.phone.clone().unwrap_or_default();
        let (status, tone) = match (&self.phone, &phone.listening) {
            (None, _) => ("Checking…".to_owned(), Tone::Neutral),
            (Some(_), Some(listening)) => {
                (format!("On: phones connect to {listening}"), Tone::Success)
            }
            (Some(_), None) if phone.enabled => (
                format!(
                    "On, but not listening: {}",
                    phone
                        .error
                        .as_deref()
                        .unwrap_or("the listener did not start")
                ),
                Tone::Danger,
            ),
            (Some(_), None) => (
                "Off: phones cannot reach this Mac".to_owned(),
                Tone::Neutral,
            ),
        };
        let change_disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if let Some(by) = phone.fixed_by.as_ref().filter(|_| self.phone.is_some()) {
            Some(format!(
                "The daemon was started with {by}, which decides this run: restart it without that to change phone access here"
            ))
        } else if self.phone.is_none() {
            Some("Waiting for the daemon".to_owned())
        } else {
            None
        };
        Some(PhoneAccessView {
            enabled: phone.enabled,
            status,
            tone,
            can_change: self.can_change_phone_access(),
            change_disabled_reason,
            busy: self.phone_busy,
            bind: phone.bind.clone(),
            advertise: phone.advertise.join(", "),
            addresses: phone.addresses.clone(),
            fingerprint: phone.fingerprint.clone(),
            error: self.phone_error.clone(),
            notice: self.phone_notice.clone(),
            explanation: "Lets your phone reach this Mac over your local network or Tailscale, inside TLS pinned to this Mac's certificate. Never put it on the public internet.".to_owned(),
        })
    }

    /// `connection` is the app's connection label, tone and detail.
    #[must_use]
    pub fn view(&self, connection: (&str, Tone, Option<&str>)) -> SettingsView {
        let (search_mode, search_note) = match &self.search {
            None => (None, None),
            Some((SearchMode::Hybrid, _)) => {
                (Some("Hybrid (semantic and keyword)".to_owned()), None)
            }
            Some((SearchMode::Lexical, reason)) => {
                (Some("Keyword only".to_owned()), reason.clone())
            }
        };
        let can_revoke = self.online && self.pairing_unavailable.is_none();
        SettingsView {
            page: self.page,
            pages: SettingsPage::entries(self.page),
            groups: SettingsPage::groups(self.page),
            socket_path: self.socket_path.clone(),
            connection_label: connection.0.to_owned(),
            connection_tone: connection.1,
            online: self.online,
            connection_detail: connection.2.map(str::to_owned),
            latency_ms: self.latency,
            search_mode,
            search_note,
            cache_path: self.cache_path.clone(),
            cache_saved_at_ms: self.cache_saved_at,
            devices: self
                .devices
                .iter()
                .map(|device| DeviceRowView {
                    id: device.id.to_string(),
                    name: device.name.clone(),
                    created_at_ms: device.created_at.0,
                    last_seen_ms: device.last_seen_at.map(|at| at.0),
                    can_revoke,
                })
                .collect(),
            devices_empty_message: if self.pairing_unavailable.is_some() {
                "This phone is not listed: only the Mac app shows paired devices.".to_owned()
            } else {
                "No paired devices. Pair a phone to follow your plans away from this Mac."
                    .to_owned()
            },
            pairing: self.pairing.as_ref().map(|invite| PairingView {
                payload: invite.payload.clone(),
                fingerprint: invite.fingerprint.clone(),
                addresses: invite.addresses.clone(),
                expires_at_ms: invite.expires_at.0,
            }),
            phone_access: self.phone_view(),
            permissions: self.permissions_view(),
            wake: self.wake_view(),
            notifications: self.notifications_view(),
            open_links_in: self.links.open_links_in,
            agents: self
                .agents
                .as_deref()
                .map_or_else(Vec::new, |a| agents::rows(a, &self.capabilities)),
            agents_loaded: self.agents.is_some(),
            agents_refreshing: self.agents_refreshing,
            can_refresh_agents: self.online && !self.agents_refreshing,
            refresh_agents_disabled_reason: if !self.online {
                Some(OFFLINE_REASON.to_owned())
            } else if self.agents_refreshing {
                Some("Refreshing…".to_owned())
            } else {
                None
            },
            agents_error: self.agents_error.clone(),
            agents_path_note: self.path.as_ref().and_then(agents::path_note),
            extra_path: self.extra_path_view(),
            textgen: self
                .textgen
                .view(self.agents.as_deref().unwrap_or_default()),
            local_models: self.local_models.view(),
            agent_models: self.agent_models.view(),
            browser: self.browser.view(),
            agent_clients: self.agent_clients.view(),
            can_pair: self.can_pair() && !self.busy,
            pair_disabled_reason: self
                .pairing_unavailable
                .clone()
                .or_else(|| (!self.online).then(|| OFFLINE_REASON.to_owned()))
                .or_else(|| {
                    self.phone_is_off().then(|| {
                        "Phone access is off: turn it on so a phone can reach this Mac".to_owned()
                    })
                }),
            pair_needs_phone_access: self.online
                && self.pairing_unavailable.is_none()
                && self.phone_is_off(),
            pairing_busy: self.busy,
            devices_error: self.error.clone(),
            devices_notice: self.notice.clone(),
            worktrees: self.worktrees.view(),
            source_control: self.source_control.view(),
            issues: self.issues.view(),
            thread_permissions: self.thread_permissions.view(),
            threads: self.threads.view(),
            import: self.import.view(&self.capabilities),
            terminal: self.terminal.view(),
            scheduled_worktrees: self.scheduled_worktrees.view(),
            mcp: self.mcp.view(),
            dictation: dictation_settings::view(
                self.dictation_available,
                self.dictation_model.clone(),
                self.dictation_usage.clone(),
            ),
            model: ModelFetch::new().view(self.online),
            reveal: self.reveal.clone(),
            live_markdown: true,
            announcements: crate::conversation::AnnouncementLevel::default(),
            live_markdown_label: "Live Markdown".to_owned(),
            live_markdown_description: "Style Markdown as you type, continue lists and quotes on \
                Return, and turn pasted chat links into chips. Off, the composer is a plain text \
                field. Either way the message sent is the same Markdown."
                .to_owned(),
            steer_follow_ups: false,
            suggest_prompts: false,
            suggest_prompts_label: "Suggest the next message".to_owned(),
            suggest_prompts_description: "Show a likely next message in the empty composer after \
                                          a turn; Tab puts it in the draft. Makes a model call \
                                          after each turn, with the model chosen for background \
                                          text."
                .to_owned(),
            follow_ups_label: "Messages sent while the agent works".to_owned(),
            follow_ups_description: "What Return does while a turn runs: Queue sends the message \
                after the turn, Steer hands it to the turn without stopping it. ⌘↵ does the \
                other. An agent that cannot be steered queues both. ⇧⌘S steers the oldest queued \
                message and ⇧⌘E edits the latest."
                .to_owned(),
        }
    }
}

/// `effects`, plus a fresh read of which repositories have their own settings when `reload`:
/// a per-repository page opened, or saved something.
fn with_overrides(mut effects: Vec<Effect>, reload: bool) -> Vec<Effect> {
    if reload {
        effects.push(Effect::LoadSettingsOverrides);
    }
    effects
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(screen: &mut SettingsScreen, page: SettingsPage) -> Vec<Effect> {
        screen.update(Event::Opened { page })
    }

    #[test]
    fn the_scope_bars_count_comes_from_the_overrides_list_and_follows_a_save() {
        let mut screen = SettingsScreen::new("/tmp/otd.sock".to_owned(), None);
        screen.set_online(true);
        open(&mut screen, SettingsPage::SourceControl);
        let status = |screen: &SettingsScreen| {
            let view = screen.view(("", Tone::Neutral, None));
            (
                view.worktrees.scope_status,
                view.source_control.scope_status,
                view.issues.scope_status,
            )
        };
        assert_eq!(
            status(&screen),
            (
                "The defaults".to_owned(),
                "The defaults".to_owned(),
                "The defaults".to_owned()
            )
        );
        let one = ot_client::domain::RepositoryId::new_v7();
        let two = ot_client::domain::RepositoryId::new_v7();
        screen.update(Event::OverridesLoaded(vec![
            ot_client::RepositoryOverrides {
                repository_id: one,
                keys: vec![
                    ot_client::domain::SettingKey::SourceControlDraft,
                    ot_client::domain::SettingKey::IssuesTracker,
                ],
                worktrees: true,
            },
            ot_client::RepositoryOverrides {
                repository_id: two,
                keys: vec![ot_client::domain::SettingKey::ForgeKind],
                worktrees: false,
            },
        ]));
        assert_eq!(
            status(&screen),
            (
                "The defaults · 1 repository has its own".to_owned(),
                "The defaults · 2 repositories have their own".to_owned(),
                "The defaults · 1 repository has its own".to_owned()
            )
        );
        // A write on any of the three pages reads the list again.
        let scope = ot_client::domain::SettingsScope::Global;
        assert_eq!(
            screen.update(Event::SourceControl(source_control::Event::Written {
                scope
            })),
            [
                Effect::LoadSourceControl {
                    scope,
                    refresh: false
                },
                Effect::LoadSettingsOverrides,
            ]
        );
    }

    #[test]
    fn each_page_loads_only_what_it_shows_and_only_when_online() {
        let mut screen = SettingsScreen::new("/tmp/otd.sock".to_owned(), None);
        assert_eq!(open(&mut screen, SettingsPage::General), []);
        screen.set_online(true);
        assert_eq!(
            open(&mut screen, SettingsPage::General),
            [Effect::Ping, Effect::LoadPermissions]
        );
        assert_eq!(open(&mut screen, SettingsPage::Appearance), []);
        assert_eq!(
            open(&mut screen, SettingsPage::Terminal),
            [Effect::LoadTerminalSettings]
        );
        assert_eq!(open(&mut screen, SettingsPage::Dictation), []);
        assert_eq!(
            open(&mut screen, SettingsPage::AgentClis),
            [Effect::LoadAgents]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::Models),
            [
                Effect::LoadTextGen,
                Effect::LoadLocalModels,
                Effect::LoadAgentModels
            ]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::Browser),
            [
                Effect::LoadBrowser,
                Effect::LoadBrowserProfiles,
                Effect::LoadBrowserPages
            ]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::Worktrees),
            [
                Effect::LoadWorktreeSettings {
                    scope: ot_client::domain::SettingsScope::Global
                },
                Effect::LoadWorktreeCleanupLog {
                    scope: ot_client::domain::SettingsScope::Global,
                    token: 1,
                    after: None,
                },
                Effect::LoadSettingsOverrides,
            ]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::ScheduledRuns),
            [
                Effect::LoadWake,
                Effect::LoadScheduledWorktrees {
                    token: 1,
                    scope: None
                }
            ]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::SourceControl),
            [
                Effect::LoadSourceControl {
                    scope: ot_client::domain::SettingsScope::Global,
                    refresh: false
                },
                Effect::LoadSettingsOverrides,
            ]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::Issues),
            [
                Effect::LoadIssueSettings {
                    scope: ot_client::domain::SettingsScope::Global
                },
                Effect::LoadSettingsOverrides,
            ]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::Mcp),
            [Effect::LoadMcpServers, Effect::LoadSkills]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::ConnectedAgents),
            [Effect::LoadAgentClients {
                delay: Duration::ZERO,
                generation: 0
            }]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::Devices),
            [
                Effect::LoadDevices {
                    delay: Duration::ZERO,
                    generation: 0
                },
                Effect::LoadPhoneAccess
            ]
        );
        // Refresh reloads the page on show, nothing else.
        assert_eq!(
            screen.update(Event::Refresh),
            open(&mut screen, SettingsPage::Devices)
        );
        open(&mut screen, SettingsPage::Models);
        assert_eq!(
            screen.update(Event::Refresh),
            [
                Effect::LoadTextGen,
                Effect::LoadLocalModels,
                Effect::LoadAgentModels
            ]
        );
    }

    fn wake(enabled: bool, next: Option<i64>, error: Option<&str>) -> WakeSetting {
        WakeSetting {
            enabled,
            supported: true,
            next_wake_at: next.map(ot_client::domain::UnixMillis),
            error: error.map(str::to_owned),
        }
    }

    #[test]
    fn the_notification_setting_is_hidden_without_notifications_and_saves_each_change() {
        let mut screen = online();
        assert_eq!(view(&screen).notifications, None);
        assert_eq!(
            screen.update(Event::NotifyEnabledTapped { enabled: false }),
            []
        );

        screen.set_notifications(Some(NotifyPrefs::default()), false);
        let shown = view(&screen).notifications.expect("shown");
        assert!(shown.enabled && !shown.every_run && shown.can_pick_scope);
        assert_eq!(shown.delivery_note, None);

        let off = NotifyPrefs {
            enabled: false,
            ..NotifyPrefs::default()
        };
        assert_eq!(
            screen.update(Event::NotifyEnabledTapped { enabled: false }),
            [Effect::SaveNotifyPrefs { prefs: off }]
        );
        assert!(!view(&screen).notifications.expect("shown").can_pick_scope);
        assert_eq!(
            screen.update(Event::NotifyEnabledTapped { enabled: false }),
            [],
            "no change, nothing to save"
        );
        let on = NotifyPrefs::default();
        assert_eq!(
            screen.update(Event::NotifyEnabledTapped { enabled: true }),
            [
                Effect::SaveNotifyPrefs { prefs: on },
                Effect::PrepareNotifications
            ],
            "the permission prompt comes with the switch"
        );
        let every = NotifyPrefs {
            scope: NotifyScope::EveryRun,
            ..on
        };
        assert_eq!(
            screen.update(Event::NotifyScopeTapped { every_run: true }),
            [Effect::SaveNotifyPrefs { prefs: every }]
        );
        assert!(view(&screen).notifications.expect("shown").every_run);
    }

    #[test]
    fn a_shell_without_system_notifications_says_they_go_to_the_log() {
        let mut screen = online();
        screen.set_notifications(Some(NotifyPrefs::default()), true);
        let note = view(&screen)
            .notifications
            .and_then(|n| n.delivery_note)
            .expect("noted");
        assert!(note.contains("log"));
    }

    fn screen_recording(state: PermissionState) -> PermissionStatus {
        PermissionStatus {
            permission: Permission::ScreenRecording,
            state,
        }
    }

    #[test]
    fn screen_recording_offers_reset_and_ask_only_when_not_granted() {
        let mut screen = online();
        let before = view(&screen).permissions.expect("shown").screen_recording;
        assert!(!before.can_ask && before.status == "Checking…");
        assert_eq!(screen.update(Event::ScreenRecordingAskTapped), []);

        screen.update(Event::PermissionsLoaded(vec![screen_recording(
            PermissionState::Granted,
        )]));
        let granted = view(&screen).permissions.expect("shown").screen_recording;
        assert!(granted.granted && !granted.can_ask && granted.tone == Tone::Success);

        screen.update(Event::PermissionsLoaded(vec![screen_recording(
            PermissionState::NotGranted,
        )]));
        let denied = view(&screen).permissions.expect("shown").screen_recording;
        assert!(denied.can_ask && denied.offer_restart && denied.status == "Not granted");
    }

    #[test]
    fn restart_is_offered_whenever_the_loaded_status_is_not_granted() {
        let offered = |screen: &SettingsScreen| {
            view(screen)
                .permissions
                .expect("shown")
                .screen_recording
                .offer_restart
        };
        let mut screen = online();
        assert!(!offered(&screen), "not loaded yet");

        screen.update(Event::PermissionsLoaded(vec![screen_recording(
            PermissionState::NotGranted,
        )]));
        assert!(offered(&screen), "without Reset and ask having been used");

        // Not offered while a request is in progress.
        assert_eq!(
            screen.update(Event::ScreenRecordingAskTapped),
            [Effect::RequestScreenRecording]
        );
        let busy = view(&screen).permissions.expect("shown").screen_recording;
        assert!(busy.busy && !busy.can_ask && !busy.offer_restart);

        screen.update(Event::ScreenRecordingAsked(screen_recording(
            PermissionState::NotGranted,
        )));
        let still = view(&screen).permissions.expect("shown").screen_recording;
        assert!(still.offer_restart && still.can_ask && !still.busy);

        screen.update(Event::PermissionsLoaded(vec![screen_recording(
            PermissionState::Granted,
        )]));
        assert!(!offered(&screen));

        screen.update(Event::PermissionsLoaded(vec![screen_recording(
            PermissionState::NotApplicable,
        )]));
        assert!(!offered(&screen));
    }

    #[test]
    fn the_wake_switch_is_off_until_the_daemon_says_and_toggles_through_an_effect() {
        let mut screen = online();
        let before = view(&screen).wake.expect("shown");
        assert!(!before.can_change && before.status == "Checking…");
        assert_eq!(screen.update(Event::WakeTapped { enabled: true }), []);

        screen.update(Event::WakeLoaded(wake(false, None, None)));
        let off = view(&screen).wake.expect("shown");
        assert!(off.can_change && !off.enabled && off.status == "Off");
        assert!(off.explanation.contains("battery") && off.explanation.contains("lid"));

        assert_eq!(
            screen.update(Event::WakeTapped { enabled: true }),
            [Effect::SetWake { enabled: true }]
        );
        let busy = view(&screen).wake.expect("shown");
        assert!(busy.busy && !busy.can_change);
        screen.update(Event::WakeChanged(wake(true, Some(5), None)));
        let on = view(&screen).wake.expect("shown");
        assert!(on.enabled && on.can_change && on.tone == Tone::Success && on.error.is_none());
    }

    #[test]
    fn a_wake_the_mac_refused_for_lack_of_admin_rights_is_shown() {
        let mut screen = online();
        screen.update(Event::WakeLoaded(wake(
            true,
            None,
            Some("needs administrator rights"),
        )));
        let refused = view(&screen).wake.expect("shown");
        assert_eq!(refused.tone, Tone::Danger);
        assert_eq!(refused.error.as_deref(), Some("needs administrator rights"));

        screen.update(Event::WakeTapped { enabled: false });
        let effects = screen.update(Event::WakeChangeFailed {
            message: Some("not allowed".to_owned()),
        });
        assert_eq!(effects, [Effect::LoadWake]);
        let view = view(&screen).wake.expect("shown");
        assert!(!view.busy);
        assert_eq!(view.error.as_deref(), Some("not allowed"));
    }

    #[test]
    fn an_unsupported_platform_cannot_turn_the_wake_on_and_a_phone_does_not_show_it() {
        let mut screen = online();
        screen.update(Event::WakeLoaded(WakeSetting::default()));
        let view_now = view(&screen).wake.expect("shown");
        assert!(!view_now.can_change);
        assert!(view_now.change_disabled_reason.is_some());

        let mut phone = online();
        phone.set_pairing_unavailable(Some("This app is a phone".to_owned()));
        assert!(view(&phone).wake.is_none());
    }

    #[test]
    fn the_terminal_page_reads_the_shell_settings_when_it_opens() {
        let mut screen = online();
        let effects = screen.update(Event::Opened {
            page: SettingsPage::Terminal,
        });
        assert!(
            effects.contains(&Effect::LoadTerminalSettings),
            "{effects:?}"
        );
        assert_eq!(view(&screen).terminal.shell.label, "Shell");
        for page in [SettingsPage::General, SettingsPage::Appearance] {
            let effects = screen.update(Event::Opened { page });
            assert!(!effects.contains(&Effect::LoadTerminalSettings), "{page:?}");
        }
    }

    #[test]
    fn seventeen_pages_are_listed_in_five_groups_in_order() {
        let listed: Vec<(&str, Vec<&str>)> = SettingsGroup::ALL
            .into_iter()
            .map(|group| {
                (
                    group.label(),
                    group.pages().into_iter().map(SettingsPage::label).collect(),
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                (
                    "Application",
                    vec!["General", "Appearance", "Terminal", "Dictation", "Import"]
                ),
                (
                    "Agents",
                    vec![
                        "Agent CLIs",
                        "Models",
                        "MCP & Skills",
                        "Browser",
                        "Connected agents"
                    ]
                ),
                (
                    "Repositories",
                    vec!["Worktrees", "Source control", "Issues", "Permissions"]
                ),
                ("Automation", vec!["Scheduled runs", "Threads"]),
                ("Access", vec!["Devices"]),
            ]
        );
        // `ALL` is the groups' pages run together, so a flat list reads in the same order.
        let flat: Vec<_> = SettingsGroup::ALL
            .into_iter()
            .flat_map(SettingsGroup::pages)
            .collect();
        assert_eq!(flat, SettingsPage::ALL);
        assert_eq!(SettingsPage::ALL[0], SettingsPage::default());
    }

    #[test]
    fn every_page_has_a_title_a_description_and_a_unique_id() {
        let mut ids = BTreeSet::new();
        for page in SettingsPage::ALL {
            assert!(!page.label().is_empty(), "{page:?}");
            let line = page.description();
            assert!(
                line.ends_with('.') && !line.contains('\n'),
                "{page:?}: {line}"
            );
            assert!(ids.insert(page.id()), "{page:?} repeats an id");
            assert_eq!(SettingsPage::from_id(page.id()), Some(page));
        }
    }

    #[test]
    fn only_the_repository_pages_have_a_scope_bar() {
        let scoped: Vec<_> = SettingsPage::ALL
            .into_iter()
            .filter(|page| page.per_repository())
            .collect();
        assert_eq!(
            scoped,
            [
                SettingsPage::Worktrees,
                SettingsPage::SourceControl,
                SettingsPage::Issues,
                SettingsPage::Permissions
            ]
        );
        assert!(
            scoped
                .iter()
                .all(|page| page.group() == SettingsGroup::Repositories)
        );
    }

    #[test]
    fn identifiers_from_before_the_regrouping_land_where_their_rows_went() {
        for (old, page) in [
            ("general", SettingsPage::General),
            ("appearance", SettingsPage::Appearance),
            ("agents", SettingsPage::AgentClis),
            ("local-models", SettingsPage::Models),
            ("textgen", SettingsPage::Models),
            ("mcp", SettingsPage::Mcp),
            ("terminal", SettingsPage::Terminal),
            ("shell", SettingsPage::Terminal),
            ("dictation", SettingsPage::Dictation),
            ("browser", SettingsPage::Browser),
            ("scheduled-worktrees", SettingsPage::ScheduledRuns),
            ("worktrees", SettingsPage::Worktrees),
            ("source-control", SettingsPage::SourceControl),
            ("issues", SettingsPage::Issues),
            ("connected-agents", SettingsPage::ConnectedAgents),
            ("devices", SettingsPage::Devices),
        ] {
            assert_eq!(SettingsPage::from_id(old), Some(page), "{old}");
        }
        assert_eq!(SettingsPage::from_id("nope"), None);
        // A section another screen sends the user to opens the page that now holds it.
        for (anchor, page) in [
            (dictation_settings::ANCHOR, SettingsPage::Dictation),
            (local_models_settings::ANCHOR, SettingsPage::Models),
            (browser_settings::ANCHOR, SettingsPage::Browser),
            (mcp_settings::ANCHOR, SettingsPage::Mcp),
            (
                agent_clients_settings::ANCHOR,
                SettingsPage::ConnectedAgents,
            ),
        ] {
            assert_eq!(SettingsPage::of_anchor(anchor), Some(page), "{anchor}");
        }
        assert_eq!(SettingsPage::of_anchor("settings-nowhere"), None);
    }

    #[test]
    fn the_view_lists_every_page_with_the_one_on_show_selected() {
        let fresh = SettingsScreen::new("/tmp/otd.sock".to_owned(), None);
        assert_eq!(view(&fresh).page, SettingsPage::General);
        let mut screen = online();
        open(&mut screen, SettingsPage::Mcp);
        let view = view(&screen);
        assert_eq!(view.page, SettingsPage::Mcp);
        let pages: Vec<_> = view.pages.iter().map(|e| e.page).collect();
        assert_eq!(pages, SettingsPage::ALL);
        let selected: Vec<_> = view.pages.iter().filter(|e| e.selected).collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].page, SettingsPage::Mcp);
        assert_eq!(selected[0].group, SettingsGroup::Agents);
        assert_eq!(selected[0].description, SettingsPage::Mcp.description());
        let grouped: Vec<_> = view
            .groups
            .iter()
            .flat_map(|group| group.pages.iter().cloned())
            .collect();
        assert_eq!(grouped, view.pages);
        assert_eq!(view.groups.len(), SettingsGroup::ALL.len());
        assert_eq!(view.groups[1].label, "Agents");
    }

    #[test]
    fn the_pairing_poll_stops_off_devices_and_resumes_on_return() {
        let mut screen = online();
        open(&mut screen, SettingsPage::Devices);
        screen.update(Event::PairTapped);
        let effects = screen.update(Event::PairingStarted(invite()));
        let [Effect::LoadDevices { generation, .. }] = effects.as_slice() else {
            panic!("expected a poll, got {effects:?}");
        };
        let first = *generation;

        // Another page: the chain's next answer schedules nothing.
        open(&mut screen, SettingsPage::General);
        assert_eq!(
            screen.update(Event::DevicesLoaded {
                generation: first,
                devices: vec![]
            }),
            []
        );

        // Back on Devices with the code still on show: a new chain starts.
        let effects = open(&mut screen, SettingsPage::Devices);
        let Some(Effect::LoadDevices { generation, .. }) = effects.first() else {
            panic!("expected a poll, got {effects:?}");
        };
        assert_ne!(*generation, first);
        let second = *generation;
        assert_eq!(
            screen.update(Event::DevicesLoaded {
                generation: second,
                devices: vec![]
            }),
            [Effect::LoadDevices {
                delay: Duration::from_millis(5),
                generation: second
            }]
        );

        // Leaving Settings altogether stops it too.
        screen.update(Event::Left);
        assert_eq!(
            screen.update(Event::DevicesLoaded {
                generation: second,
                devices: vec![]
            }),
            []
        );
    }

    #[test]
    fn a_code_that_arrives_after_leaving_devices_is_not_polled() {
        let mut screen = online();
        open(&mut screen, SettingsPage::Devices);
        screen.update(Event::PairTapped);
        open(&mut screen, SettingsPage::AgentClis);
        assert_eq!(screen.update(Event::PairingStarted(invite())), []);
        assert!(view(&screen).pairing.is_some());
    }

    #[test]
    fn the_view_shows_only_what_exists() {
        let mut screen =
            SettingsScreen::new("/tmp/otd.sock".to_owned(), Some("/tmp/cache".to_owned()));
        screen.set_online(true);
        let view = screen.view(("Connected", Tone::Success, None));
        assert_eq!(view.socket_path, "/tmp/otd.sock");
        assert_eq!((view.latency_ms, view.search_mode.clone()), (None, None));
        assert!(view.devices.is_empty());
        assert!(view.devices_empty_message.contains("Pair a phone"));
        assert!(view.can_pair && view.pairing.is_none());

        screen.update(Event::Pinged { millis: 3 });
        screen.set_search_mode(Some((
            SearchMode::Lexical,
            Some("model missing".to_owned()),
        )));
        let view = screen.view(("Connected", Tone::Success, None));
        assert_eq!(view.latency_ms, Some(3));
        assert_eq!(view.search_mode.as_deref(), Some("Keyword only"));
        assert_eq!(view.search_note.as_deref(), Some("model missing"));

        screen.set_online(false);
        let view = screen.view(("Offline", Tone::Warning, Some("gone")));
        assert_eq!(view.latency_ms, None);
        assert_eq!(view.connection_detail.as_deref(), Some("gone"));
    }

    use ot_client::domain::UnixMillis;

    fn device(name: &str) -> Device {
        Device {
            id: DeviceId::new_v7(),
            name: name.to_owned(),
            created_at: UnixMillis(1),
            last_seen_at: None,
        }
    }

    fn invite() -> PairingInvite {
        PairingInvite {
            payload: "ot-pair://secret".to_owned(),
            expires_at: UnixMillis(300_000),
            fingerprint: "ab".repeat(32),
            addresses: vec!["192.168.1.5:7420".to_owned()],
        }
    }

    fn online() -> SettingsScreen {
        let mut screen = SettingsScreen::new("/tmp/otd.sock".to_owned(), None);
        screen.set_poll(Duration::from_millis(5));
        screen.set_online(true);
        // Most tests are about Devices: pairing polls only while it shows.
        screen.update(Event::Opened {
            page: SettingsPage::Devices,
        });
        screen
    }

    fn view(screen: &SettingsScreen) -> SettingsView {
        screen.view(("Connected", Tone::Success, None))
    }

    #[test]
    fn pairing_shows_a_code_then_gives_way_to_the_new_device() {
        let mut screen = online();
        let existing = device("iPad");
        screen.update(Event::DevicesLoaded {
            generation: 0,
            devices: vec![existing.clone()],
        });

        assert_eq!(screen.update(Event::PairTapped), [Effect::BeginPairing]);
        assert!(view(&screen).pairing_busy && !view(&screen).can_pair);
        // A second tap while one is in flight does nothing.
        assert_eq!(screen.update(Event::PairTapped), []);

        let effects = screen.update(Event::PairingStarted(invite()));
        let Some(Effect::LoadDevices { generation, .. }) = effects.first().cloned() else {
            panic!("no poll after the code started: {effects:?}");
        };
        let shown = view(&screen).pairing.expect("the code is shown");
        assert_eq!(shown.payload, "ot-pair://secret");
        assert_eq!(shown.addresses, ["192.168.1.5:7420"]);

        // Nothing new yet: keep polling.
        let again = screen.update(Event::DevicesLoaded {
            generation,
            devices: vec![existing.clone()],
        });
        assert_eq!(again.len(), 1);
        assert!(view(&screen).pairing.is_some());

        // A phone paired: the code goes, a notice says who.
        let phone = device("Matt's iPhone");
        let done = screen.update(Event::DevicesLoaded {
            generation,
            devices: vec![existing, phone],
        });
        assert!(done.is_empty());
        let after = view(&screen);
        assert!(after.pairing.is_none());
        assert_eq!(
            after.devices_notice.as_deref(),
            Some("Paired Matt's iPhone.")
        );
        assert_eq!(after.devices.len(), 2);
    }

    #[test]
    fn a_dismissed_code_stops_the_poll_chain() {
        let mut screen = online();
        let effects = screen.update(Event::PairTapped);
        assert_eq!(effects, [Effect::BeginPairing]);
        let effects = screen.update(Event::PairingStarted(invite()));
        let Some(Effect::LoadDevices { generation, .. }) = effects.first().cloned() else {
            panic!("no poll");
        };
        screen.update(Event::DismissPairing);
        assert!(view(&screen).pairing.is_none());
        let late = screen.update(Event::DevicesLoaded {
            generation,
            devices: Vec::new(),
        });
        assert!(late.is_empty(), "the old chain kept polling: {late:?}");
    }

    #[test]
    fn a_failed_pairing_says_why_and_can_be_retried() {
        let mut screen = online();
        screen.update(Event::PairTapped);
        screen.update(Event::PairingFailed {
            message: Some("phone pairing is off".to_owned()),
        });
        let failed = view(&screen);
        assert_eq!(
            failed.devices_error.as_deref(),
            Some("phone pairing is off")
        );
        assert!(failed.can_pair && failed.pairing.is_none());
        assert_eq!(screen.update(Event::PairTapped), [Effect::BeginPairing]);
    }

    #[test]
    fn revoking_removes_the_device_and_offline_blocks_it() {
        let mut screen = online();
        let phone = device("iPhone");
        screen.update(Event::DevicesLoaded {
            generation: 0,
            devices: vec![phone.clone(), device("iPad")],
        });
        assert!(view(&screen).devices.iter().all(|row| row.can_revoke));
        assert_eq!(
            screen.update(Event::RevokeTapped {
                device_id: phone.id
            }),
            [Effect::RevokeDevice {
                device_id: phone.id
            }]
        );
        screen.update(Event::Revoked {
            device_id: phone.id,
        });
        let after = view(&screen);
        assert_eq!(after.devices.len(), 1);
        assert_eq!(after.devices_notice.as_deref(), Some("Revoked iPhone."));
        // An id the screen does not list is ignored.
        assert_eq!(
            screen.update(Event::RevokeTapped {
                device_id: phone.id
            }),
            []
        );

        screen.set_online(false);
        let offline = screen.view(("Offline", Tone::Warning, None));
        assert!(!offline.can_pair && offline.devices.iter().all(|row| !row.can_revoke));
        assert_eq!(
            offline.pair_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
    }

    #[test]
    fn a_phone_cannot_pair_phones() {
        let mut screen = online();
        screen.set_pairing_unavailable(Some("Pair phones from the Mac".to_owned()));
        let shown = view(&screen);
        assert!(!shown.can_pair && shown.devices.iter().all(|row| !row.can_revoke));
        assert_eq!(
            shown.pair_disabled_reason.as_deref(),
            Some("Pair phones from the Mac")
        );
        assert_eq!(screen.update(Event::PairTapped), []);
    }

    #[test]
    fn going_offline_drops_a_code_on_show() {
        let mut screen = online();
        screen.update(Event::PairTapped);
        screen.update(Event::PairingStarted(invite()));
        screen.set_online(false);
        assert!(
            screen
                .view(("Offline", Tone::Warning, None))
                .pairing
                .is_none()
        );
    }

    fn phone(listening: Option<&str>) -> PhoneAccess {
        PhoneAccess {
            enabled: listening.is_some(),
            listening: listening.map(str::to_owned),
            addresses: listening.map(str::to_owned).into_iter().collect(),
            ..PhoneAccess::default()
        }
    }

    #[test]
    fn phone_access_off_blocks_pairing_and_says_how_to_fix_it() {
        let mut screen = online();
        // Unknown yet: pairing is not blocked on a guess.
        assert!(view(&screen).can_pair && !view(&screen).pair_needs_phone_access);
        assert_eq!(
            view(&screen).phone_access.as_ref().map(|p| p.can_change),
            Some(false)
        );

        screen.update(Event::PhoneAccessLoaded(phone(None)));
        let off = view(&screen);
        assert!(!off.can_pair && off.pair_needs_phone_access, "{off:?}");
        assert!(
            off.pair_disabled_reason
                .as_deref()
                .is_some_and(|r| r.contains("Phone access is off"))
        );
        let section = off.phone_access.expect("the section is shown");
        assert!(!section.enabled && section.can_change);
        assert!(section.status.starts_with("Off"), "{}", section.status);
        assert_eq!(screen.update(Event::PairTapped), []);

        // The switch asks the daemon; the answer turns pairing on.
        assert_eq!(
            screen.update(Event::PhoneAccessTapped { enabled: true }),
            [Effect::SetPhoneAccess {
                update: PhoneAccessUpdate {
                    enabled: Some(true),
                    ..PhoneAccessUpdate::default()
                }
            }]
        );
        assert!(
            view(&screen)
                .phone_access
                .is_some_and(|p| p.busy && !p.can_change)
        );
        screen.update(Event::PhoneAccessChanged(phone(Some("0.0.0.0:7420"))));
        let on = view(&screen);
        assert!(on.can_pair && !on.pair_needs_phone_access);
        let section = on.phone_access.expect("section");
        assert!(section.enabled && !section.busy);
        assert_eq!(section.status, "On: phones connect to 0.0.0.0:7420");
        assert_eq!(section.notice.as_deref(), Some("Phone access is on."));
    }

    #[test]
    fn turning_phone_access_off_drops_a_code_on_show() {
        let mut screen = online();
        screen.update(Event::PhoneAccessLoaded(phone(Some("0.0.0.0:7420"))));
        screen.update(Event::PairTapped);
        screen.update(Event::PairingStarted(invite()));
        assert!(view(&screen).pairing.is_some());
        screen.update(Event::PhoneAccessTapped { enabled: false });
        screen.update(Event::PhoneAccessChanged(phone(None)));
        assert!(view(&screen).pairing.is_none());
    }

    #[test]
    fn a_refused_change_says_why_and_reloads() {
        let mut screen = online();
        screen.update(Event::PhoneAccessLoaded(phone(Some("0.0.0.0:7420"))));
        screen.update(Event::PhoneAccessTapped { enabled: false });
        let effects = screen.update(Event::PhoneAccessChangeFailed {
            message: Some("not allowed: only a local client may change phone access".to_owned()),
        });
        assert_eq!(
            effects,
            [
                Effect::LoadPhoneAccess,
                Effect::LoadWorktreeSettings {
                    scope: ot_client::domain::SettingsScope::Global
                }
            ]
        );
        let section = view(&screen).phone_access.expect("section");
        assert!(section.enabled && section.can_change && !section.busy);
        assert!(section.error.is_some_and(|e| e.contains("local client")));
    }

    #[test]
    fn a_run_fixed_by_the_command_line_cannot_be_changed_here() {
        let mut screen = online();
        screen.update(Event::PhoneAccessLoaded(PhoneAccess {
            fixed_by: Some("--tcp or OTD_TCP".to_owned()),
            ..phone(Some("0.0.0.0:7420"))
        }));
        let section = view(&screen).phone_access.expect("section");
        assert!(!section.can_change);
        assert!(
            section
                .change_disabled_reason
                .is_some_and(|r| r.contains("--tcp"))
        );
        assert_eq!(
            screen.update(Event::PhoneAccessTapped { enabled: false }),
            []
        );
    }

    #[test]
    fn addresses_are_saved_as_a_list_and_a_phone_does_not_see_the_section() {
        let mut screen = online();
        screen.update(Event::PhoneAccessLoaded(phone(None)));
        let effects = screen.update(Event::PhoneAddressesTapped {
            bind: " 192.168.1.20:7420 ".to_owned(),
            advertise: "a.example:7420, b.example:7420\na.example:7420".to_owned(),
        });
        assert_eq!(
            effects,
            [Effect::SetPhoneAccess {
                update: PhoneAccessUpdate {
                    enabled: None,
                    bind: Some("192.168.1.20:7420".to_owned()),
                    advertise: Some(vec![
                        "a.example:7420".to_owned(),
                        "b.example:7420".to_owned()
                    ]),
                }
            }]
        );

        let mut phone_app = online();
        phone_app.set_pairing_unavailable(Some("Pair phones from the Mac".to_owned()));
        assert!(view(&phone_app).phone_access.is_none());
        assert_eq!(
            phone_app.update(Event::Opened {
                page: SettingsPage::Devices
            }),
            [Effect::LoadDevices {
                delay: Duration::ZERO,
                generation: 0
            }]
        );
        // The section is read-only there: the daemon refuses MCP writes from a phone.
        assert!(!view(&phone_app).mcp.can_change);
    }

    #[test]
    fn the_agents_section_lists_each_cli_and_refreshes_on_demand() {
        use crate::agents::tests::status;
        use ot_client::domain::LoginStatus;
        let mut screen = online();
        let v = view(&screen);
        assert!(!v.agents_loaded && v.agents.is_empty() && v.can_refresh_agents);
        screen.update(Event::AgentsLoaded(vec![
            status("claude", true, LoginStatus::Authenticated),
            status("codex", false, LoginStatus::Unknown),
        ]));
        let v = view(&screen);
        assert!(v.agents_loaded);
        assert_eq!(
            v.agents[0].account.as_deref(),
            Some("Claude Max: you@example.com")
        );
        assert_eq!(v.agents[0].version.as_deref(), Some("1.0"));
        assert!(v.agents[1].install.is_some());
        assert!(v.agents[0].install.is_none());

        // Only the button asks the daemon to look again (`agents.refresh`).
        assert_eq!(
            screen.update(Event::RefreshAgentsTapped),
            [Effect::RefreshAgents]
        );
        let v = view(&screen);
        assert!(v.agents_refreshing && !v.can_refresh_agents);
        assert_eq!(
            screen.update(Event::RefreshAgentsTapped),
            [],
            "once at a time"
        );
        screen.update(Event::AgentsFailed {
            message: Some("down".to_owned()),
        });
        let v = view(&screen);
        assert!(!v.agents_refreshing);
        assert_eq!(v.agents_error.as_deref(), Some("down"));
        assert_eq!(v.agents.len(), 2, "the last list stays");

        // A static PATH shows its note; a refresh that gets the login shell's answer clears it.
        assert!(v.agents_path_note.is_none());
        screen.update(Event::PathLoaded(PathInfo {
            effective: "/bin".to_owned(),
            source: ot_client::PathSource::Static,
            ..PathInfo::default()
        }));
        assert!(view(&screen).agents_path_note.is_some());
        screen.update(Event::PathLoaded(PathInfo {
            source: ot_client::PathSource::LoginShell,
            ..PathInfo::default()
        }));
        assert!(view(&screen).agents_path_note.is_none());

        screen.set_online(false);
        let v = view(&screen);
        assert!(!v.can_refresh_agents);
        assert_eq!(
            v.refresh_agents_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
    }

    fn with_path(extra: &[&str]) -> SettingsScreen {
        let mut screen = online();
        screen.update(Event::PathLoaded(PathInfo {
            effective: format!("{}:/usr/bin", extra.join(":")),
            extra_path: extra.iter().map(|e| (*e).to_owned()).collect(),
            ..PathInfo::default()
        }));
        screen
    }

    #[test]
    fn extra_path_is_absent_until_path_get_answers() {
        assert!(view(&online()).extra_path.is_none());
        let v = view(&with_path(&[])).extra_path.expect("view");
        assert_eq!(v.title, "Extra PATH folders");
        assert_eq!(v.empty_label, "None");
        assert!(v.folders.is_empty() && v.can_change);
    }

    #[test]
    fn adding_a_folder_saves_it_then_reads_the_agents_again() {
        let mut screen = with_path(&[]);
        assert_eq!(
            screen.update(Event::ExtraPathAddTapped {
                folder: "  /opt/agents/bin ".to_owned()
            }),
            [Effect::SetExtraPath {
                add: vec!["/opt/agents/bin".to_owned()],
                remove: Vec::new()
            }]
        );
        let v = view(&screen).extra_path.expect("view");
        assert!(v.busy && !v.can_change);
        assert_eq!(
            screen.update(Event::ExtraPathAddTapped {
                folder: "/other".to_owned()
            }),
            [],
            "once at a time"
        );
        let effects = screen.update(Event::PathChanged(PathInfo {
            effective: "/opt/agents/bin:/usr/bin".to_owned(),
            extra_path: vec!["/opt/agents/bin".to_owned()],
            ..PathInfo::default()
        }));
        assert_eq!(effects, [Effect::LoadAgents]);
        let v = view(&screen).extra_path.expect("view");
        assert_eq!(v.folders, ["/opt/agents/bin"]);
        assert_eq!(v.effective, "/opt/agents/bin:/usr/bin");
        assert!(!v.busy && v.can_change && v.error.is_none());
    }

    #[test]
    fn removing_a_folder_saves_it_then_reads_the_agents_again() {
        let mut screen = with_path(&["/a", "/b"]);
        assert_eq!(
            screen.update(Event::ExtraPathRemoveTapped {
                folder: "/a".to_owned()
            }),
            [Effect::SetExtraPath {
                add: Vec::new(),
                remove: vec!["/a".to_owned()]
            }]
        );
        let effects = screen.update(Event::PathChanged(PathInfo {
            effective: "/b:/usr/bin".to_owned(),
            extra_path: vec!["/b".to_owned()],
            ..PathInfo::default()
        }));
        assert_eq!(effects, [Effect::LoadAgents]);
        assert_eq!(view(&screen).extra_path.expect("view").folders, ["/b"]);
    }

    #[test]
    fn a_refused_folder_shows_the_daemons_reason_and_keeps_the_list() {
        let mut screen = with_path(&["/a"]);
        screen.update(Event::ExtraPathAddTapped {
            folder: "nope".to_owned(),
        });
        let effects = screen.update(Event::PathChangeFailed {
            message: Some("\"nope\" is not an absolute directory path".to_owned()),
        });
        assert_eq!(effects, []);
        let v = view(&screen).extra_path.expect("view");
        assert_eq!(v.folders, ["/a"]);
        assert!(v.can_change && !v.busy);
        assert_eq!(
            v.error.as_deref(),
            Some("\"nope\" is not an absolute directory path")
        );
        // The next try clears it.
        screen.update(Event::ExtraPathAddTapped {
            folder: "/b".to_owned(),
        });
        assert!(view(&screen).extra_path.expect("view").error.is_none());
    }

    #[test]
    fn extra_path_ignores_blank_and_present_folders_and_a_phone_cannot_change_it() {
        let mut screen = with_path(&["/a"]);
        for folder in ["", "   ", "/a"] {
            assert_eq!(
                screen.update(Event::ExtraPathAddTapped {
                    folder: folder.to_owned()
                }),
                []
            );
        }
        screen.set_pairing_unavailable(Some("phone".to_owned()));
        let v = view(&screen).extra_path.expect("still shown read-only");
        assert!(!v.can_change && v.change_disabled_reason.is_some());
        assert_eq!(
            screen.update(Event::ExtraPathRemoveTapped {
                folder: "/a".to_owned()
            }),
            []
        );
    }
}
