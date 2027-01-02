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
//! Settings is split into 22 pages in 6 groups (OT plans a276701b and 01a253e4), [`SettingsPage`]
//! and [`SettingsGroup`]: App (General, Appearance, Terminal, Dictation, SnapShots, Import), Agents (Agent CLIs,
//! Models, MCP & Skills, Browser, Connected agents), Repositories (Worktrees, Source control,
//! Issues), Automation (Automation runs) and Access (Devices). Identifiers from before the
//! regrouping still resolve, to the page their rows moved to ([`SettingsPage::from_id`]). The page is part of the route; this screen keeps the one on show so that opening or
//! refreshing a page loads only what that page shows, and so the pairing poll runs only while
//! Devices is showing. The Worktrees (OT plan 4ae66d2c) and MCP servers sections are sub-models of
//! this screen, [`WorktreesSettings`] and [`McpSettings`]. See [`crate::worktree_settings`].

use std::collections::BTreeSet;
use std::time::Duration;

use ot_client::domain::{
    AgentStatus, Device, DeviceId, DevicePreset, DriverCapabilities, RepositoryId, ScopedSetting,
    SearchMode, SettingKey, SettingsScope,
};
use ot_client::{
    EndpointKind, KeepAwakeSetting, PairingInvite, PathInfo, Permission, PermissionState,
    PermissionStatus, PhoneAccess, PhoneAccessUpdate, TailscaleState, WakeSetting,
};

use crate::agent_clients_settings::{self, AgentClientsSettings, AgentClientsSettingsView};
use crate::agent_models_settings::{self, AgentModelsSettings, AgentModelsSettingsView};
use crate::agent_switch_settings::{
    self, AgentSwitchInput, AgentSwitchSettings, AgentSwitchesView,
};
use crate::agents::{self, AgentPathNoteView, AgentRowView};
use crate::automation_worktrees::{self, AutomationWorktrees, AutomationWorktreesView};
use crate::browser_settings::{self, BrowserSettings, BrowserSettingsView};
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::devices_settings::{self, DevicesSettings, DevicesSettingsInput, DevicesSettingsView};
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
use crate::secrets_settings::{self, SecretsInput, SecretsSettings, SecretsSettingsView};
use crate::session_import::{self, SessionImport, SessionImportInput, SessionImportView};
use crate::setting_inspector::{self, SettingInspector, SettingInspectorView};
use crate::settings_environments::{self, SettingsEnvironments, SettingsEnvironmentsView};
use crate::source_control::{self, SourceControl, SourceControlInput, SourceControlView};
use crate::terminal_settings::{self, TerminalSettings, TerminalSettingsView};
use crate::textgen_settings::{self, TextGenSettings, TextGenSettingsView};
use crate::thread_settings::{self, ThreadSettings, ThreadSettingsInput, ThreadSettingsView};
use crate::toasts::Toast;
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
    /// Capturing a window into the draft: the switch, permissions, shortcut and feedback (plan
    /// 01a2bf4e). Listed only where an engine can capture.
    SnapShots,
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
    /// The simulators, emulators and phones agents and threads can use (plan 01a2a1bd).
    Devices,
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
    /// Waking the Mac, notifying about runs and the worktrees automation runs left behind. Was
    /// split over "General" and "Worktrees".
    Automations,
    /// Phone access, pairing and the paired devices. Was "Devices".
    PairedDevices,
    /// The other machines this one is linked to (plan 01a2a1cb, R11).
    Machines,
    /// How `op://` references are read from 1Password, and the credentials that are one (plan
    /// 01a2c5bb).
    Secrets,
    /// What the database, snapshots, attachments and worktrees take, and Reclaim (plan
    /// 01a2a1c2).
    Storage,
    /// The version, the release track and installing an update (plan 01a2a1c2).
    Updates,
    /// The licences of everything shipped (plan 01a2d21b): opened from Updates and ⌘K, not
    /// listed.
    Licenses,
    /// The machine's load, `otd`'s processes, its failures, log and traces (plan 01a2d21b).
    Diagnostics,
}

/// A heading the Settings sidebar lists pages under. The order of [`SettingsGroup::ALL`] is the
/// order they are listed in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SettingsGroup {
    /// This app: General, Appearance, Terminal, Dictation, SnapShots and Import.
    #[default]
    App,
    /// What agents run with: their CLIs, models, MCP and skills, the browser, devices, and outside
    /// agents.
    Agents,
    /// Per repository, with defaults: worktrees, source control and issues.
    Repositories,
    /// Runs that start on their own: automation runs, and threads that resume by themselves.
    Automation,
    /// Who else reaches this daemon, and the secrets it reads: phones, machines and 1Password.
    Access,
    /// What the daemon keeps on disk, and how to shrink it.
    Data,
}

impl SettingsGroup {
    /// Every group, in the order they are listed.
    pub const ALL: [Self; 6] = [
        Self::App,
        Self::Agents,
        Self::Repositories,
        Self::Automation,
        Self::Access,
        Self::Data,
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
            Self::Data => "Data",
        }
    }

    /// The group's pages, in the order they are listed.
    #[must_use]
    pub fn pages(self) -> Vec<SettingsPage> {
        SettingsPage::ALL
            .into_iter()
            .filter(|page| page.group() == self && page.listed_as() == *page)
            .collect()
    }
}

impl SettingsPage {
    /// Every page, in the order they are listed: by group, in each group's order.
    pub const ALL: [Self; 25] = [
        Self::General,
        Self::Appearance,
        Self::Terminal,
        Self::Dictation,
        Self::SnapShots,
        Self::Import,
        Self::AgentClis,
        Self::Models,
        Self::Mcp,
        Self::Browser,
        Self::Devices,
        Self::ConnectedAgents,
        Self::Worktrees,
        Self::SourceControl,
        Self::Issues,
        Self::Permissions,
        Self::Automations,
        Self::Threads,
        Self::PairedDevices,
        Self::Machines,
        Self::Secrets,
        Self::Storage,
        Self::Updates,
        Self::Licenses,
        Self::Diagnostics,
    ];

    /// The page the sidebar and the page picker list this one as: itself, except a page opened
    /// from another one.
    #[must_use]
    pub const fn listed_as(self) -> Self {
        match self {
            Self::Licenses => Self::Updates,
            page => page,
        }
    }

    /// The group the page is listed under.
    #[must_use]
    pub const fn group(self) -> SettingsGroup {
        match self {
            Self::General
            | Self::Appearance
            | Self::Terminal
            | Self::Dictation
            | Self::SnapShots
            | Self::Import => SettingsGroup::App,
            Self::AgentClis
            | Self::Models
            | Self::Mcp
            | Self::Browser
            | Self::Devices
            | Self::ConnectedAgents => SettingsGroup::Agents,
            Self::Worktrees | Self::SourceControl | Self::Issues | Self::Permissions => {
                SettingsGroup::Repositories
            }
            Self::Automations | Self::Threads => SettingsGroup::Automation,
            Self::PairedDevices | Self::Machines | Self::Secrets => SettingsGroup::Access,
            Self::Storage | Self::Updates | Self::Licenses | Self::Diagnostics => {
                SettingsGroup::Data
            }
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
            Self::SnapShots => "SnapShots",
            Self::Import => "Import",
            Self::AgentClis => "Agent CLIs",
            Self::Models => "Models",
            Self::Mcp => "MCP & Skills",
            Self::Browser => "Browser",
            Self::Devices => "Devices",
            Self::ConnectedAgents => "Connected agents",
            Self::Worktrees => "Worktrees",
            Self::SourceControl => "Source control",
            Self::Issues => "Issues",
            Self::Permissions => "Permissions",
            Self::Automations => "Automations",
            Self::PairedDevices => "Paired devices",
            Self::Machines => "Machines",
            Self::Secrets => "Secrets",
            Self::Storage => "Storage",
            Self::Updates => "Updates",
            Self::Licenses => "Open source licences",
            Self::Diagnostics => "Diagnostics",
        }
    }

    /// The one line under the page's title.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::General => "The daemon connection, search, the offline cache and the composer.",
            Self::Threads => "The agent new threads start on, and what threads do on their own.",
            Self::Appearance => {
                "Colour scheme, themes, accent, fonts, text size and accessibility."
            }
            Self::Terminal => "The shell the integrated terminal runs, and how it looks.",
            Self::Dictation => "The speech model dictation runs on, and how much you have used it.",
            Self::SnapShots => {
                "Capture the window in front, in any app, into your draft with one shortcut."
            }
            Self::Import => "Bring past agent sessions in as chats you can search and resume.",
            Self::AgentClis => {
                "The agent CLIs on this Mac: versions, logins and the account each one bills."
            }
            Self::Models => {
                "What writes titles, branch names and commit text, and your local models."
            }
            Self::Mcp => "The MCP servers and skills agent runs can use.",
            Self::Browser => "The signed-in browser profile agents use, and the sites it may open.",
            Self::Devices => {
                "iOS Simulators, Android emulators and Android phones, and whether agents may use them."
            }
            Self::ConnectedAgents => "Outside agents that use OpenThrottle through ot-mcp.",
            Self::Worktrees => {
                "Where worktrees go, how their branches are named and when they are cleaned up."
            }
            Self::SourceControl => "Version control, forges and pull request defaults.",
            Self::Issues => "Where each repository's issues come from, and tracker logins.",
            Self::Permissions => "What a new thread may do without asking.",
            Self::Automations => {
                "Waking this Mac, notifications, and the worktrees automation runs leave behind."
            }
            Self::PairedDevices => "Phone access, pairing and the devices you have paired.",
            Self::Secrets => "Credentials kept in 1Password, and how OpenThrottle reads them.",
            Self::Storage => "What the database and its files take on disk, and how to shrink it.",
            Self::Updates => "The version you run, the release track, and installing an update.",
            Self::Licenses => "Everything OpenThrottle ships, and the licence of each.",
            Self::Diagnostics => {
                "What OpenThrottle is running, what failed, its log and where its traces go."
            }
            Self::Machines => {
                "Other computers this one is linked to, to start threads there and read them."
            }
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
            Self::SnapShots => "snap-shots",
            Self::Import => "import",
            Self::AgentClis => "agent-clis",
            Self::Models => "models",
            Self::Mcp => "mcp",
            Self::Browser => "browser",
            Self::Devices => "devices",
            Self::ConnectedAgents => "connected-agents",
            Self::Worktrees => "worktrees",
            Self::SourceControl => "source-control",
            Self::Issues => "issues",
            Self::Permissions => "permissions",
            Self::Automations => "automations",
            Self::PairedDevices => "paired-devices",
            Self::Machines => "machines",
            Self::Secrets => "secrets",
            Self::Storage => "storage",
            Self::Updates => "updates",
            Self::Licenses => "licenses",
            Self::Diagnostics => "diagnostics",
        }
    }

    /// The page an identifier names: a page's [`Self::id`], or one from before the regrouping
    /// (`agents`, `local-models`, `scheduled-runs` …), which lands on the page its rows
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
            "1password" => Self::Secrets,
            "licences" => Self::Licenses,
            "scheduled-runs" | "scheduled-worktrees" | "wake" | "notifications" => {
                Self::Automations
            }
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
            selected: self == selected.listed_as(),
        }
    }

    /// The entries to list, with `selected` marked. SnapShots is one only where windows can be
    /// captured (`snap_shots`).
    #[must_use]
    pub fn entries(selected: Self, snap_shots: bool) -> Vec<SettingsPageEntry> {
        Self::ALL
            .into_iter()
            .filter(|page| snap_shots || *page != Self::SnapShots)
            .filter(|page| page.listed_as() == *page)
            .map(|page| page.entry(selected))
            .collect()
    }

    /// [`Self::entries`] under their group headings: the Settings sidebar.
    #[must_use]
    pub fn groups(selected: Self, snap_shots: bool) -> Vec<SettingsGroupEntry> {
        let entries = Self::entries(selected, snap_shots);
        SettingsGroup::ALL
            .into_iter()
            .map(|group| SettingsGroupEntry {
                group,
                label: group.label().to_owned(),
                pages: entries
                    .iter()
                    .filter(|entry| entry.group == group)
                    .cloned()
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
    /// The environments the scoped pages edit: the picker's choice, and the linked machines.
    Environments(settings_environments::Event),
    /// The values for all repositories arrived, to compare the machines by.
    GlobalSettingsLoaded(Vec<settings_environments::GlobalSetting>),
    /// "Apply to all" reached this machine.
    GlobalSettingWritten {
        setting: ScopedSetting,
        result: Result<(), ClientFailure>,
    },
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
    /// The linked machines and the links being made by code arrived. `generation` is the watch
    /// they belong to: a stale one stops here.
    MachinesLoaded {
        generation: u64,
        machines: Vec<ot_client::LinkedMachine>,
        pending: Vec<ot_client::PendingLink>,
    },
    /// The linked machines could not be read (a device without `admin`, an older daemon).
    MachinesUnavailable {
        generation: u64,
        message: String,
    },
    /// The `~/.ssh/config` aliases arrived.
    SshAliasesLoaded(Vec<String>),
    /// On Machines: test an SSH host (also Reconnect).
    SshTestTapped {
        target: String,
    },
    SshTestDone {
        target: String,
        outcome: Result<ot_client::SshTest, String>,
    },
    /// On Machines: open the first sign-in to an SSH host in the terminal.
    SshLoginTapped {
        target: String,
    },
    SshLoginFailed {
        target: String,
        message: String,
    },
    SshAddTapped {
        target: String,
        name: String,
    },
    SshAddDone {
        target: String,
        outcome: Result<ot_client::LinkedMachine, String>,
    },
    /// On Machines: reconnect an SSH machine: check its host again.
    SshReconnectTapped {
        name: String,
    },
    /// On Machines: link a machine by its pairing code (`ot-pair://…`).
    LinkMachineTapped {
        target: String,
        name: String,
    },
    /// On Machines: ask the machine at an address to let this one in, by a short code.
    RequestLinkTapped {
        address: String,
        name: String,
    },
    RenameMachineTapped {
        name: String,
        new_name: String,
    },
    UnlinkMachineTapped {
        name: String,
    },
    CancelLinkTapped {
        id: String,
    },
    /// A change to the links worked: say so, and read the list again.
    MachineActionDone {
        notice: String,
    },
    MachineActionFailed {
        message: String,
    },
    /// The waiting access requests arrived. `generation` is the watch they belong to: a stale one
    /// stops here.
    RequestsLoaded {
        generation: u64,
        requests: Vec<ot_client::AccessRequest>,
    },
    /// The daemon will not show requests to this device (it holds no `admin`): the watch ends.
    RequestsUnavailable {
        generation: u64,
    },
    /// Approve a waiting request, giving its device `preset`.
    ApproveRequestTapped {
        request_id: String,
        preset: DevicePreset,
    },
    DenyRequestTapped {
        request_id: String,
    },
    /// The daemon let the device in.
    RequestApproved(Device),
    RequestDenied {
        request_id: String,
    },
    RequestFailed {
        message: Option<String>,
    },
    /// "Pair a phone" was tapped.
    PairTapped,
    /// The preset for the next pairing code was picked.
    PairingAccessChosen(DevicePreset),
    /// A preset was picked for a paired device.
    DeviceAccessChosen {
        device_id: DeviceId,
        preset: DevicePreset,
    },
    /// The daemon changed a device's scopes.
    DeviceAccessChanged(Device),
    DeviceAccessFailed {
        message: Option<String>,
    },
    /// A new name for this environment was typed (empty goes back to the host's).
    RenameEnvironmentTapped {
        name: String,
    },
    /// A new name for a paired device was typed.
    RenameDeviceTapped {
        device_id: DeviceId,
        name: String,
    },
    EnvironmentRenamed(ot_client::Environment),
    DeviceRenamed(Device),
    RenameFailed {
        message: Option<String>,
    },
    /// This environment's star was tapped.
    FavoriteToggled,
    /// The sidebar's switcher starred or unstarred this environment.
    FavoriteOf(String),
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
    /// "Test connection" was tapped.
    TestConnectionTapped,
    /// The linked machines on offer to this device.
    OffersLoaded(Vec<ot_client::MachineOffer>),
    /// A machine's tick was flipped.
    OfferToggled {
        name: String,
    },
    AcceptOffersTapped,
    DeclineOffersTapped,
    /// The answer came back: what to tell the user, and the machines still on offer.
    OffersAnswered {
        notice: Option<String>,
        error: Option<String>,
    },
    /// Every address was tried once.
    ConnectionTested(Vec<ot_client::Attempt>),
    /// A port to forward was typed, or a dev server's Forward port was pressed.
    ForwardTapped {
        port: String,
        chat_id: Option<String>,
    },
    /// The forward is listening on `local`.
    ForwardOpened {
        remote: u16,
        local: u16,
    },
    ForwardFailed {
        message: String,
    },
    ForwardStopTapped {
        local: u16,
    },
    RelayLoaded(ot_client::RelayAccess),
    RelayFailed {
        message: Option<String>,
    },
    /// The "Reach this Mac from anywhere" switch was tapped.
    RelayTapped {
        enabled: bool,
    },
    /// "Save" was tapped on the relay's address.
    RelayUrlSaved {
        url: String,
    },
    /// The webhook relay's setting and connection (plan 01a2a1b8).
    WebhookRelayLoaded(ot_client::WebhookRelayStatus),
    WebhookRelayFailed {
        message: Option<String>,
    },
    /// "Save" was tapped on the webhook relay's address; empty goes back to the default.
    WebhookRelayUrlSaved {
        url: String,
    },
    /// "Dismiss" was tapped on the gap notice.
    WebhookRelayGapDismissed,
    WebhookRelayChanged(ot_client::WebhookRelayStatus),
    WebhookRelayChangeFailed {
        message: Option<String>,
    },
    RelayChanged(ot_client::RelayAccess),
    RelayChangeFailed {
        message: Option<String>,
    },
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
    /// The daemon said how "keep this Mac awake" stands.
    Power(crate::power_settings::Event),
    KeepAwakeLoaded(KeepAwakeSetting),
    KeepAwakeFailed {
        message: Option<String>,
    },
    /// The keep-awake switch was tapped.
    KeepAwakeTapped {
        enabled: bool,
    },
    /// The daemon applied a change; this is how it stands now.
    KeepAwakeChanged(KeepAwakeSetting),
    KeepAwakeChangeFailed {
        message: Option<String>,
    },
    /// The daemon said how its macOS permissions stand.
    PermissionsLoaded(Vec<PermissionStatus>),
    PermissionsFailed {
        message: Option<String>,
    },
    /// The window came to the front.
    WindowFocused,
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
    /// Something in the automation-run worktrees list under it.
    AutomationWorktrees(automation_worktrees::Event),
    Storage(crate::storage::Event),
    Diagnostics(crate::diagnostics::Event),
    AgentFeedback(crate::agent_feedback::Event),
    /// How many automations may run at once (Automations page).
    AutomationLimit(crate::automation_limit::Event),
    Updates(crate::updates::Event),
    Licenses(crate::licenses::Event),
    /// Something in the MCP servers section.
    Mcp(mcp_settings::Event),
    /// Something in the Agents page's background text section (plan 01a23a7f).
    TextGen(textgen_settings::Event),
    /// Something in the Worktrees page's browser profile section (plan 01a25310).
    Browser(browser_settings::Event),
    /// Settings › Devices, and a Devices pane's first-time setup.
    HostDevices(devices_settings::Event),
    /// The switches for reading each agent's usage.
    UsageConsent(crate::usage_consent::Event),
    /// The HTTP quota sources.
    UsageSources(crate::usage_sources::Event),
    /// Settings › Secrets, and a check in any credential field (plan 01a2c5bb).
    Secrets(secrets_settings::Event),
    /// Something in the Agents page's local models section (plan 22da6d99).
    LocalModels(local_models_settings::Event),
    AgentModels(agent_models_settings::Event),
    /// Something on the Connected agents page (plan 01a23a7f).
    AgentClients(agent_clients_settings::Event),
    /// Something in the Source control section.
    SourceControl(source_control::Event),
    /// Which repositories have settings of their own arrived (`Effect::LoadSettingsOverrides`).
    OverridesLoaded(ot_client::SettingsOverrides),
    /// Something in the Issues section.
    Issues(issue_settings::Event),
    /// Something on the Permissions page (plan 01a29438).
    Permissions(permission_settings::Event),
    /// Something in the inheritance inspector (OT plan 01a2bf4f).
    Inspector(setting_inspector::Event),
    /// Something on the Threads page (plan 01a29ab9).
    Threads(thread_settings::Event),
    /// Something with the Agents page's switches (OT plan 01a2bf4f).
    AgentSwitches(agent_switch_settings::Event),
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
    /// The Update button on one agent's row.
    UpdateAgentTapped {
        driver: String,
    },
    /// `agents.update` finished (it may have failed: `ok` says).
    AgentUpdated(ot_client::domain::AgentUpdateResult),
    AgentUpdateFailed {
        driver: String,
        failure: ClientFailure,
    },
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
    /// What the device may do, as a name: its preset's, or `Custom (read, terminal)`.
    pub access: String,
    /// Its preset, `None` for a combination no preset names.
    pub preset: Option<DevicePreset>,
    /// Whether the access can be changed now (as for revoking).
    pub can_set_access: bool,
    /// Whether the name can be changed now: a device may rename itself, so a phone can too.
    pub can_rename: bool,
}

/// A linked machine, as the Machines page lists it (plan 01a2a1cb, R11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineRowView {
    pub name: String,
    /// The kind of route it is reached on first: LAN, Tailscale, VPN or Public.
    pub route: String,
    /// The addresses, best first.
    pub addresses: Vec<String>,
    /// What the machine lets this one do: a preset's name, or "Not known" for a machine linked by
    /// hand.
    pub access: String,
    pub linked_at_ms: i64,
    /// When a client last took its credentials to connect.
    pub last_seen_ms: Option<i64>,
    /// The host (`user@host:port`) when the machine is reached over SSH (R9): it has Reconnect.
    pub ssh_host: Option<String>,
}

/// One stage of an SSH host check, as the Machines page lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshStepView {
    pub stage: String,
    pub ok: bool,
    pub detail: String,
}

/// The last check or add of an SSH host (plan 01a2a1cb, R9): each step and how it went.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SshCheckView {
    pub target: String,
    /// What is happening now ("Testing", "Adding"), or `None` once it has finished.
    pub busy: Option<String>,
    pub steps: Vec<SshStepView>,
    /// The result in a sentence, once finished.
    pub verdict: Option<String>,
    pub ok: bool,
    /// The host needs a sign-in in a terminal first: the page offers Sign in.
    pub needs_login: bool,
}

/// Where a link made by code stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkStatus {
    /// Waiting for the code to be approved on the other machine.
    Waiting,
    /// Approved: the machine is listed.
    Linked,
    Failed,
}

/// A link being made by code: shown with the code to read out on the other machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingLinkView {
    pub id: String,
    pub address: String,
    /// `ABCD-EFGH`.
    pub code: String,
    /// The start of the certificate the other machine showed; its approval card shows the same.
    pub fingerprint: String,
    pub expires_at_ms: i64,
    pub status: LinkStatus,
    /// Why it failed, or the name it was linked as.
    pub message: Option<String>,
}

/// The Machines page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachinesView {
    pub rows: Vec<MachineRowView>,
    pub pending: Vec<PendingLinkView>,
    /// Linking, renaming and removing work now: online, and the daemon let this app list.
    pub can_manage: bool,
    /// Shown instead of the (empty) list.
    pub empty_message: String,
    pub error: Option<String>,
    pub notice: Option<String>,
    /// The aliases in the daemon's `~/.ssh/config`, offered when adding an SSH host.
    pub aliases: Vec<String>,
    /// The last SSH host test or add.
    pub ssh: Option<SshCheckView>,
}

/// A device waiting to be let in, as the Devices page shows it (plan 01a2a1cb, R4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessRequestView {
    pub id: String,
    pub name: String,
    /// `ABCD-EFGH`: the code on the new device's screen.
    pub code: String,
    /// The certificate it was shown, in groups: it must match what the new device displays.
    pub fingerprint: String,
    pub expires_at_ms: i64,
}

/// A linked machine the daemon offers this device a token for (plan 01a2a1cb, R3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineOfferView {
    pub name: String,
    /// Where it can be reached, to tell two machines apart.
    pub route: String,
    /// Whether it is ticked: all are, until the user unticks one.
    pub selected: bool,
}

/// The environment this app shows, as every device names it (plan 01a2a1cb, R10).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentView {
    pub name: String,
    /// The host's own name: what the name falls back to.
    pub host_name: String,
    /// Whether the name can be changed now (a device needs admin access; the daemon says if not).
    pub can_rename: bool,
    /// Whether this device pins the environment to the top of its switcher.
    pub favorite: bool,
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

/// The host of an `ssh://user@host:port?remote=7422` address (plan 01a2a1cb, R9).
fn ssh_host_of(address: &str) -> Option<String> {
    let rest = address.strip_prefix("ssh://")?;
    Some(
        rest.split_once('?')
            .map_or(rest, |(host, _)| host)
            .to_owned(),
    )
}

fn ssh_step_view(step: ot_client::SshStep) -> SshStepView {
    SshStepView {
        stage: step.stage,
        ok: step.ok,
        detail: step.detail,
    }
}

/// The name of a route kind, as the Machines page shows it.
fn route_label(kind: ot_client::EndpointKind) -> &'static str {
    match kind {
        ot_client::EndpointKind::Lan => "LAN",
        ot_client::EndpointKind::Tailscale => "Tailscale",
        ot_client::EndpointKind::Vpn => "VPN",
        ot_client::EndpointKind::Public => "Public",
        ot_client::EndpointKind::Ssh => "SSH",
        ot_client::EndpointKind::Relay => "Relay",
    }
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

/// What the keep-awake setting does, costs and leaves alone, shown under its title.
const KEEP_AWAKE_EXPLANATION: &str = "All the time OpenThrottle is running, working or not, this Mac does not go to sleep, turn off its display or lock when idle. It uses more battery, and anyone nearby can use the Mac while you are away. Closing the lid, locking it yourself or a lock set by your administrator still works.";

/// The "Keep this Mac awake" switch (General page).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeepAwakeView {
    pub title: String,
    /// What the setting does, its cost and what it does not stop.
    pub explanation: String,
    pub enabled: bool,
    /// "Off", "On", a change in flight, or what is wrong.
    pub status: String,
    pub tone: Tone,
    /// Whether the switch works now.
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    /// A change is in flight.
    pub busy: bool,
    /// Why the last change was refused, or why the Mac is not kept awake although it is on.
    pub error: Option<String>,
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
const NOTIFY_EXPLANATION: &str = "Tells you when an automation run fails, is interrupted, or hits a usage limit that was not resumed, and opens the run's chat when you click it. Every run adds the ones that complete; an automation can also ask for its own successes in its editor. This is a setting of this device only.";

/// Where a notification ends up when the app cannot post to the system.
const NOTIFY_LOG_ONLY: &str = "This app cannot show system notifications yet: they are written to the log. The Mac app shows them.";

/// The "Notify about automation runs" section (General page): this device's setting.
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

/// The "Reach this Mac from anywhere" section (the relay route, plan 01a2a1cb R2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayView {
    pub enabled: bool,
    /// "Off", "On: this Mac is connected to the relay", or what is wrong.
    pub status: String,
    pub tone: Tone,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    pub busy: bool,
    /// The saved relay address, for its field.
    pub url: String,
    /// This Mac's account on the relay.
    pub account: Option<String>,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub explanation: String,
}

/// The webhook relay section (Automation runs page): where webhook deliveries are held for this
/// Mac, and whether it is pulling from there (plan 01a2a1b8, W1 to W6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebhookRelayView {
    /// "Connected", "Not connected: …", "Not in use: …".
    pub status: String,
    pub tone: Tone,
    /// The address in use, for its field.
    pub url: String,
    pub default_url: bool,
    pub account: Option<String>,
    /// Deliveries the relay dropped while this Mac was off, until dismissed.
    pub gap: Option<String>,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
    pub explanation: String,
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
    /// The same, each with the kind of route it is, for the "A pairing code points at" row.
    pub routes: String,
    /// Tailscale on this Mac, while listening: "Connected as mac.tail1234.ts.net", "Not installed".
    pub tailscale: Option<String>,
    pub tailscale_tone: Tone,
    /// What to do about Tailscale when it is missing, signed out or switched off.
    pub tailscale_fix: Option<String>,
    /// Tailscale HTTPS (a real `ts.net` certificate, R6): "On for mac.tail1234.ts.net" or "Off".
    pub tailscale_https: Option<String>,
    pub tailscale_https_tone: Tone,
    /// Why it is off, or what it does while on.
    pub tailscale_https_note: Option<String>,
    /// The certificate fingerprint phones pin, while listening.
    pub fingerprint: Option<String>,
    /// What went wrong changing it.
    pub error: Option<String>,
    /// What just happened: "Phone access is on."
    pub notice: Option<String>,
    /// A one-line explanation of what phone access does and its limits, for the section.
    pub explanation: String,
}

/// The addresses a pairing code carries, each with the kind of route it is.
fn routes_text(phone: &PhoneAccess) -> String {
    if phone.endpoints.is_empty() {
        return phone.addresses.join(", ");
    }
    phone
        .endpoints
        .iter()
        .map(|endpoint| {
            let kind = match endpoint.kind {
                EndpointKind::Lan => "local network",
                EndpointKind::Tailscale => "Tailscale",
                EndpointKind::Vpn => "VPN",
                EndpointKind::Public => "typed",
                EndpointKind::Ssh => "SSH",
                EndpointKind::Relay => "relay",
            };
            format!("{} ({kind})", endpoint.address)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What the daemon found out about Tailscale, in words, with what to do when it is not usable.
/// `None` until the daemon has looked (phone access is off).
fn tailscale_text(phone: &PhoneAccess) -> Option<(String, Tone, Option<String>)> {
    let found = phone.tailscale.as_ref()?;
    Some(match found.state {
        TailscaleState::Up => (
            found.dns_name.as_ref().map_or_else(
                || "Connected".to_owned(),
                |name| format!("Connected as {name}"),
            ),
            Tone::Success,
            None,
        ),
        TailscaleState::NotInstalled => (
            "Not installed".to_owned(),
            Tone::Neutral,
            Some(
                "Install Tailscale on this Mac and sign in: phones on your tailnet then reach it from anywhere, with no address typed here."
                    .to_owned(),
            ),
        ),
        TailscaleState::LoggedOut => (
            "Signed out".to_owned(),
            Tone::Warning,
            Some("Open Tailscale and sign in to your tailnet.".to_owned()),
        ),
        TailscaleState::Stopped => (
            "Switched off".to_owned(),
            Tone::Warning,
            Some("Turn Tailscale on from its menu bar icon.".to_owned()),
        ),
        TailscaleState::Unknown => (
            "Could not be read".to_owned(),
            Tone::Warning,
            Some("Run `tailscale status` in a terminal to see what is wrong.".to_owned()),
        ),
    })
}

/// Tailscale HTTPS in words: on for a name, or off with the reason. `None` until the daemon has
/// looked.
fn tailscale_https_text(phone: &PhoneAccess) -> Option<(String, Tone, String)> {
    let found = phone.tailscale.as_ref()?;
    Some(match (&found.state, &found.https_name) {
        (TailscaleState::Up, Some(name)) => (
            format!("On for {name}"),
            Tone::Success,
            "Phones that reach this Mac by that name get a certificate your device already trusts, and the Mac still proves it is the one you paired with.".to_owned(),
        ),
        (TailscaleState::Up, None) => (
            "Off".to_owned(),
            Tone::Neutral,
            found
                .https_off
                .clone()
                .unwrap_or_else(|| "HTTPS is not enabled for your tailnet".to_owned()),
        ),
        (TailscaleState::NotInstalled, _) => (
            "Off".to_owned(),
            Tone::Neutral,
            "The tailscale command was not found on this Mac.".to_owned(),
        ),
        _ => (
            "Off".to_owned(),
            Tone::Neutral,
            "Tailscale is not connected.".to_owned(),
        ),
    })
}

/// Settings › Paired devices › Test connection, for a remote source: what each address did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionTestView {
    /// The kind of route the app is connected over now ("Tailscale"), once it is (plan 01a2a1cb,
    /// R7).
    pub route: Option<String>,
    /// A test is running.
    pub busy: bool,
    /// The verdict in one sentence; `None` before the first test and while it runs.
    pub summary: Option<String>,
    pub tone: Tone,
    /// Every address tried, each followed by its stages with their durations and errors.
    pub lines: Vec<String>,
}

fn connection_test_view(
    test: &Option<Option<Vec<ot_client::Attempt>>>,
    route: Option<String>,
) -> ConnectionTestView {
    match test {
        None => ConnectionTestView {
            route,
            busy: false,
            summary: None,
            tone: Tone::Neutral,
            lines: Vec::new(),
        },
        Some(None) => ConnectionTestView {
            route,
            busy: true,
            summary: None,
            tone: Tone::Active,
            lines: Vec::new(),
        },
        Some(Some(attempts)) => {
            let passed = attempts.iter().find(|attempt| attempt.succeeded());
            let (summary, tone) = match (
                passed,
                crate::connection::stage_words(attempts, false, false),
            ) {
                (Some(attempt), _) => (
                    format!("Connected: every stage passed at {}.", attempt.address),
                    Tone::Success,
                ),
                (None, Some(words)) => (words, Tone::Danger),
                (None, None) if attempts.is_empty() => (
                    "No address is known for this computer.".to_owned(),
                    Tone::Danger,
                ),
                (None, None) => (
                    "The connection failed: see the stages below.".to_owned(),
                    Tone::Danger,
                ),
            };
            ConnectionTestView {
                route,
                busy: false,
                summary: Some(summary),
                tone,
                lines: attempts
                    .iter()
                    .flat_map(ot_client::Attempt::lines)
                    .collect(),
            }
        }
    }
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
    /// Devices waiting to be let in. Empty for a device without `admin`.
    pub access_requests: Vec<AccessRequestView>,
    /// Linked machines of this daemon that this device has not answered for yet.
    pub machine_offers: Vec<MachineOfferView>,
    /// Shown instead of the (empty) device list.
    pub devices_empty_message: String,
    /// The Test connection row, for an app that reaches its daemon over the network.
    pub connection_test: Option<ConnectionTestView>,
    /// The Ports list, for a remote source (plan 01a2a1cb, R14).
    pub forwards: Option<crate::port_forwards::ForwardsView>,
    /// The pairing code on show, if the user started one.
    pub pairing: Option<PairingView>,
    /// The preset the next pairing code gives the device (Full until the user picks another).
    pub pairing_access: DevicePreset,
    /// The environment on the other end of this app, once the daemon has said.
    pub environment: Option<EnvironmentView>,
    /// Phone access, the switch pairing depends on. `None` on a phone, which cannot change it.
    pub phone_access: Option<PhoneAccessView>,
    /// "Reach this Mac from anywhere" (the relay route). `None` on a phone.
    pub relay: Option<RelayView>,
    /// The webhook relay (where webhook deliveries wait for this Mac). `None` on a phone.
    pub webhook_relay: Option<WebhookRelayView>,
    /// Waking the Mac for scheduled runs. `None` on a phone, which cannot change it.
    pub wake: Option<WakeView>,
    /// How many automations may run at once. `None` on a phone, which cannot change it.
    pub automation_limit: Option<crate::automation_limit::AutomationLimitView>,
    /// Keeping the Mac awake while otd runs. `None` on a phone, which cannot change it.
    pub keep_awake: Option<KeepAwakeView>,
    /// The background activity profile and the hold during chat turns.
    pub power: Option<crate::power_settings::PowerSettingsView>,
    /// otd's macOS permissions. `None` on a phone, which cannot ask for them.
    pub permissions: Option<PermissionsView>,
    /// Notifying about automation runs on this device. `None` when the app has no notifications.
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
    /// Settings › Devices.
    pub host_devices: DevicesSettingsView,
    /// On the Agent CLIs page: which usage may be read.
    pub usage_consent: crate::usage_consent::UsageConsentSettingsView,
    /// On the same page: the HTTP quota sources.
    pub usage_sources: crate::usage_sources::UsageSourcesView,
    pub secrets: SecretsSettingsView,
    /// How the references typed in credential fields were checked, for
    /// [`secrets_settings::credential_field`].
    pub credential_checks: Vec<secrets_settings::CredentialCheckView>,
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
    /// The Machines page (plan 01a2a1cb, R11).
    pub machines: MachinesView,
    /// Where worktrees go, how their branches are named and when they are cleaned up.
    pub worktrees: WorktreeSettingsView,
    /// The version control systems and forges, and the pull request defaults.
    pub source_control: SourceControlView,
    /// Which tracker issues come from, and the Linear and Jira logins and bindings.
    pub issues: IssueSettingsView,
    pub thread_permissions: PermissionSettingsView,
    /// Settings › Threads: automatic resume after a usage limit.
    pub threads: ThreadSettingsView,
    /// Settings › Agents: which agents may run, and its scope bar.
    pub agent_switches: AgentSwitchesView,
    /// The open inheritance inspector, on whichever scoped page's row.
    pub inspector: Option<SettingInspectorView>,
    /// The environment choice in front of the scope bar; none with no linked machine.
    pub environments: Option<SettingsEnvironmentsView>,
    /// Settings › Import: the picker, its progress (plan 01a29eb2).
    pub import: SessionImportView,
    /// The shell terminals run and its arguments (Terminal page). The terminal's font, size and
    /// theme rows sit on the same page, from the device's prefs:
    /// [`crate::AppearancePrefs::terminal_page`].
    pub terminal: TerminalSettingsView,
    /// The worktrees automation runs left behind: size, run, dirty or unpushed, and removing them.
    pub automation_worktrees: AutomationWorktreesView,
    pub storage: crate::storage::StorageView,
    pub diagnostics: crate::diagnostics::DiagnosticsView,
    /// Settings › Open source licences; empty unless that page is on screen.
    pub licenses: crate::licenses::LicensesView,
    /// Settings › Diagnostics' Agent feedback; `None` for a daemon without it.
    pub agent_feedback: Option<crate::agent_feedback::AgentFeedbackPanelView>,
    pub updates: crate::updates::UpdatesView,
    /// The MCP servers agent runs can use: what is on, where, and how to add and manage them.
    pub mcp: McpSettingsView,
    /// Dictation: the speech model, its download, and how dictation has been used (see
    /// [`crate::dictation_settings`]).
    pub dictation: DictationSettingsView,
    /// SnapShots: the switches, the shortcut and the permissions; not `available` with no engine.
    /// The app fills it in (see [`crate::snap_shot`]).
    pub snap_shots: crate::snap_shot::SnapShotsView,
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
    /// The scope the scoped pages show: chosen on one, kept for the next.
    scope: SettingsScope,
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
    /// Devices waiting to be let in (R4), polled while Devices is on screen.
    access_requests: Vec<ot_client::AccessRequest>,
    /// The offered linked machines and whether each is ticked (R3).
    offers: Vec<(ot_client::MachineOffer, bool)>,
    /// The watch for them: a new one starts on each visit, and the old chain stops.
    requests_generation: u64,
    /// The linked machines and links in progress (R11), polled while Machines is on screen.
    machines: Vec<ot_client::LinkedMachine>,
    machine_links: Vec<ot_client::PendingLink>,
    machines_generation: u64,
    machines_error: Option<String>,
    machines_notice: Option<String>,
    ssh_aliases: Vec<String>,
    ssh_check: Option<SshCheckView>,
    /// The daemon let this app list machines (a device without `admin` is refused).
    machines_allowed: bool,
    pairing: Option<PairingInvite>,
    /// What the next pairing code lets its device do.
    pairing_access: DevicePreset,
    /// What the daemon said about phone access; `None` until it has.
    phone: Option<PhoneAccess>,
    /// What the daemon said about the relay route; `None` until it has.
    relay: Option<ot_client::RelayAccess>,
    relay_busy: bool,
    relay_error: Option<String>,
    relay_notice: Option<String>,
    webhook_relay: Option<ot_client::WebhookRelayStatus>,
    webhook_relay_busy: bool,
    webhook_relay_error: Option<String>,
    /// Test connection: `None` before the first test, `Some(None)` while it runs, then its stages.
    connection_test: Option<Option<Vec<ot_client::Attempt>>>,
    /// The route kind the connection runs over, for a remote source.
    route: Option<String>,
    /// The ports forwarded to this device (plan 01a2a1cb, R14).
    forwards: crate::port_forwards::PortForwards,
    phone_busy: bool,
    phone_error: Option<String>,
    phone_notice: Option<String>,
    /// What the daemon said about the wake setting; `None` until it has.
    wake: Option<WakeSetting>,
    wake_busy: bool,
    wake_error: Option<String>,
    /// What the daemon said about the keep-awake setting; `None` until it has.
    keep_awake: Option<KeepAwakeSetting>,
    power: crate::power_settings::PowerSettings,
    /// The change in flight: what was asked for.
    keep_awake_change: Option<bool>,
    keep_awake_error: Option<String>,
    /// Screen Recording as otd reports it; `None` until it has.
    screen_recording: Option<PermissionState>,
    permission_busy: bool,
    permission_error: Option<String>,
    /// Asked, and the re-check still said not granted.
    /// This device's notification setting; `None` when the app has no notifications.
    notify: Option<NotifyPrefs>,
    /// Where web links open on this device.
    links: LinkPrefs,
    /// This daemon's name, as the catalog last read it.
    environment: Option<ot_client::Environment>,
    /// This daemon's id for favorites (`AppConfig::daemon_key`), and this device's favorites.
    environment_id: String,
    environment_prefs: crate::environment_prefs::EnvironmentPrefs,
    /// Notifications are written to the log, not posted to the system.
    notify_log_only: bool,
    worktrees: WorktreesSettings,
    source_control: SourceControl,
    issues: IssueSettings,
    thread_permissions: PermissionSettings,
    threads: ThreadSettings,
    agent_switches: AgentSwitchSettings,
    inspector: SettingInspector,
    /// The linked machines, and which of them the scoped pages edit.
    pub(crate) environments: SettingsEnvironments,
    /// This daemon's values for all repositories, as last read to compare the machines.
    globals: Vec<settings_environments::GlobalSetting>,
    /// To name projects and repositories in the inspector.
    catalog: crate::catalog::Catalog,
    import: SessionImport,
    terminal: TerminalSettings,
    automation_worktrees: AutomationWorktrees,
    storage: crate::storage::Storage,
    diagnostics: crate::diagnostics::Diagnostics,
    agent_feedback: crate::agent_feedback::AgentFeedbackReports,
    utc_offset_secs: i32,
    automation_limit: crate::automation_limit::AutomationLimit,
    updates: crate::updates::Updates,
    licenses: crate::licenses::Licenses,
    mcp: McpSettings,
    textgen: TextGenSettings,
    local_models: LocalModelsSettings,
    agent_models: AgentModelsSettings,
    browser: BrowserSettings,
    host_devices: DevicesSettings,
    usage_consent: crate::usage_consent::UsageConsents,
    usage_sources: crate::usage_sources::UsageSources,
    secrets: SecretsSettings,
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
    /// The agent whose CLI is being updated.
    agent_updating: Option<String>,
    agents_error: Option<String>,
    path: Option<PathInfo>,
    path_busy: bool,
    path_error: Option<String>,
    /// A dictation engine is configured.
    dictation_available: bool,
    /// Windows can be captured here, so there is a SnapShots page.
    snap_shots: bool,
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
            access_requests: Vec::new(),
            offers: Vec::new(),
            requests_generation: 0,
            machines: Vec::new(),
            machine_links: Vec::new(),
            machines_generation: 0,
            machines_error: None,
            machines_notice: None,
            ssh_aliases: Vec::new(),
            ssh_check: None,
            machines_allowed: true,
            pairing: None,
            pairing_access: DevicePreset::Full,
            phone: None,
            connection_test: None,
            route: None,
            forwards: crate::port_forwards::PortForwards::default(),
            phone_busy: false,
            relay: None,
            relay_busy: false,
            relay_error: None,
            relay_notice: None,
            webhook_relay: None,
            webhook_relay_busy: false,
            webhook_relay_error: None,
            phone_error: None,
            phone_notice: None,
            wake: None,
            wake_busy: false,
            screen_recording: None,
            permission_busy: false,
            permission_error: None,
            wake_error: None,
            keep_awake: None,
            power: Default::default(),
            keep_awake_change: None,
            keep_awake_error: None,
            notify: None,
            links: LinkPrefs::default(),
            environment: None,
            environment_id: String::new(),
            environment_prefs: crate::environment_prefs::EnvironmentPrefs::default(),
            notify_log_only: false,
            worktrees: WorktreesSettings::new(),
            source_control: SourceControl::new(),
            issues: IssueSettings::new(),
            thread_permissions: PermissionSettings::new(),
            threads: ThreadSettings::new(),
            agent_switches: AgentSwitchSettings::new(),
            inspector: SettingInspector::default(),
            environments: SettingsEnvironments::default(),
            globals: Vec::new(),
            catalog: crate::catalog::Catalog::default(),
            import: SessionImport::new(),
            terminal: TerminalSettings::new(),
            automation_worktrees: AutomationWorktrees::new(),
            storage: crate::storage::Storage::new(),
            diagnostics: crate::diagnostics::Diagnostics::new(),
            agent_feedback: Default::default(),
            utc_offset_secs: 0,
            automation_limit: crate::automation_limit::AutomationLimit::default(),
            updates: crate::updates::Updates::new(),
            licenses: crate::licenses::Licenses::default(),
            mcp: McpSettings::new(),
            textgen: TextGenSettings::new(),
            local_models: LocalModelsSettings::new(),
            agent_models: AgentModelsSettings::default(),
            browser: BrowserSettings::new(),
            host_devices: DevicesSettings::new(),
            usage_consent: crate::usage_consent::UsageConsents::default(),
            usage_sources: crate::usage_sources::UsageSources::default(),
            secrets: SecretsSettings::new(),
            agent_clients: AgentClientsSettings::new(),
            baseline: BTreeSet::new(),
            busy: false,
            poll_generation: 0,
            error: None,
            notice: None,
            agents: None,
            capabilities: Vec::new(),
            agents_refreshing: false,
            agent_updating: None,
            agents_error: None,
            path_busy: false,
            path_error: None,
            path: None,
            dictation_available: false,
            snap_shots: false,
            dictation_model: DictationModelView::default(),
            dictation_usage: None,
            reveal: None,
            reveal_token: 0,
            scope: SettingsScope::Global,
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

    /// Whether windows can be captured here.
    pub(crate) fn set_snap_shots(&mut self, available: bool) {
        self.snap_shots = available;
    }

    /// Whether a dictation engine is configured, and where its speech model stands.
    pub(crate) fn set_dictation(&mut self, available: bool, model: DictationModelView) {
        self.dictation_available = available;
        self.dictation_model = model;
    }

    /// What a Devices pane shares with Settings › Devices.
    pub(crate) const fn usage_consent(&self) -> &crate::usage_consent::UsageConsents {
        &self.usage_consent
    }

    pub(crate) const fn host_devices(&self) -> &DevicesSettings {
        &self.host_devices
    }

    /// This app cannot pair phones, for `reason`.
    pub(crate) fn set_pairing_unavailable(&mut self, reason: Option<String>) {
        self.mcp.set_read_only(reason.clone());
        self.source_control.set_read_only(reason.clone());
        self.issues.set_read_only(reason.clone());
        self.thread_permissions.set_read_only(reason.is_some());
        self.threads.set_read_only(reason.is_some());
        self.agent_switches.set_read_only(reason.is_some());
        self.host_devices.set_read_only(reason.is_some());
        self.secrets.set_read_only(reason.is_some());
        self.agent_clients.set_read_only(reason.clone());
        self.terminal.set_read_only(reason.clone());
        self.pairing_unavailable = reason;
    }

    /// The key typed in the section whose "Save key" `intent` is.
    fn typed_key(&self, intent: &crate::Intent) -> &str {
        match intent {
            crate::Intent::TextGen { .. } => self.textgen.typed_key(),
            crate::Intent::LocalModels { .. } => self.local_models.typed_key(),
            _ => "",
        }
    }

    /// Let `intent` through, or keep a save whose 1Password reference has to be checked first (see
    /// [`SecretsSettings::hold`]).
    pub(crate) fn hold_for_check(
        &mut self,
        intent: crate::Intent,
    ) -> Result<crate::Intent, Vec<Effect>> {
        let typed = self.typed_key(&intent).to_owned();
        self.secrets.hold(intent, &typed)
    }

    /// How the references typed in credential fields were checked.
    pub(crate) fn credential_checks(&self) -> Vec<secrets_settings::CredentialCheckView> {
        self.secrets.checks()
    }

    /// Whether this device may ask the daemon to check a reference.
    pub(crate) fn can_check_references(&self) -> bool {
        self.secrets.can_check()
    }

    /// The saves kept back whose references can be read, to go on with now.
    pub(crate) fn checked_saves(&mut self) -> Vec<crate::Intent> {
        let ready = self.secrets.release();
        ready
            .into_iter()
            .filter(|(references, intent)| {
                SecretsSettings::still_saves(references, intent, self.typed_key(intent))
            })
            .map(|(_, intent)| intent)
            .collect()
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
        self.utc_offset_secs = seconds;
        self.thread_permissions.set_utc_offset(seconds);
        self.diagnostics.set_utc_offset(seconds);
        self.set_environments_utc_offset(seconds);
    }

    /// Whether Settings › Diagnostics is on screen: it reads and follows only then.
    pub(crate) fn diagnostics_shown(&mut self, shown: bool) -> Vec<Effect> {
        let mut effects = self.diagnostics.set_shown(shown);
        effects.extend(self.agent_feedback.set_shown(shown, self.online));
        effects
    }

    /// Whether Settings › Open source licences is on screen: it reads its list only then.
    pub(crate) fn licenses_shown(&mut self, shown: bool) -> Vec<Effect> {
        self.licenses.set_shown(shown)
    }

    /// `agentFeedback.list` again: the daemon was reached, or says a report changed.
    pub(crate) fn reload_agent_feedback(&mut self) -> Vec<Effect> {
        self.agent_feedback.reload()
    }

    /// The report cards of a thread.
    pub(crate) fn agent_feedback_cards(
        &self,
        chat: ot_client::domain::ChatId,
        turns: &std::collections::BTreeSet<String>,
    ) -> Vec<crate::agent_feedback::AgentFeedbackThreadCard> {
        self.agent_feedback
            .thread_cards(chat, turns, self.agent_feedback_drawing())
    }

    fn agent_feedback_drawing(&self) -> crate::agent_feedback::Drawing<'_> {
        crate::agent_feedback::Drawing {
            local: !self.is_remote(),
            offline_reason: (!self.online).then_some(OFFLINE_REASON),
            utc_offset_secs: self.utc_offset_secs,
        }
    }

    pub(crate) fn set_worktrees_clock(&mut self, clock: crate::common::Clock) {
        self.agent_clients.set_clock(clock.clone());
        self.set_environments_clock(clock.clone());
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
    /// This device's favorites and this daemon's id among them.
    /// The ports forwarded to this device.
    pub(crate) fn port_forwards(&self) -> &[crate::port_forwards::Forward] {
        self.forwards.forwards()
    }

    /// Whether this app reaches its daemon over the network (a remote source).
    pub(crate) const fn is_remote(&self) -> bool {
        self.pairing_unavailable.is_some()
    }

    pub(crate) const fn environment_prefs(&self) -> &crate::environment_prefs::EnvironmentPrefs {
        &self.environment_prefs
    }

    pub(crate) fn set_environment_prefs(
        &mut self,
        id: String,
        prefs: crate::environment_prefs::EnvironmentPrefs,
    ) {
        self.environment_id = id;
        self.environment_prefs = prefs;
    }

    pub(crate) fn set_catalog(&mut self, catalog: &crate::catalog::Catalog) -> Vec<Effect> {
        self.environment = catalog.environment().cloned();
        self.catalog = catalog.clone();
        self.mcp.set_catalog(catalog);
        let mut effects = self.source_control.set_catalog(catalog);
        effects.extend(self.issues.set_catalog(catalog));
        effects.extend(self.thread_permissions.set_catalog(catalog));
        effects.extend(self.threads.set_catalog(catalog));
        effects.extend(self.agent_switches.set_catalog(catalog));
        effects.extend(self.worktrees.set_catalog(catalog));
        if crate::settings_scope::is_gone(catalog, self.scope) {
            self.scope = SettingsScope::Global;
        }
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

    /// The scoped pages will show `scope` when one next opens (the Issues screen's banner, a
    /// project's Settings link).
    pub(crate) const fn show_scope_here(&mut self, scope: SettingsScope) {
        self.scope = scope;
    }

    /// What the agents offer, to name a default agent: whichever page read it.
    fn capabilities_known(&self) -> &[ot_client::domain::DriverCapabilities] {
        if self.capabilities.is_empty() {
            self.threads.capabilities()
        } else {
            &self.capabilities
        }
    }

    /// The inspector's reads and Reset all, which the page on show then reads again.
    fn inspector_event(&mut self, event: setting_inspector::Event) -> Vec<Effect> {
        let cleared = match &event {
            setting_inspector::Event::Cleared { setting } => Some(setting.clone()),
            _ => None,
        };
        let scope = self.page_scope();
        let can_write = !self.is_remote();
        let mut effects = self.inspector.update(event, scope, self.online, can_write);
        if let Some(setting) = cleared {
            if self.showing {
                effects.extend(self.load_page());
            }
            effects.extend(new_thread_defaults(&setting));
        }
        effects
    }

    /// The scope bar's choice on the page on show, by its option's key: an override's row in the
    /// inspector sends it too, which closes it.
    pub(crate) fn choose_scope_here(&mut self, key: &str) -> Vec<Effect> {
        self.inspector.close();
        let Some(scope) = crate::settings_scope::parse_scope(key) else {
            return Vec::new();
        };
        let effects = match self.page {
            SettingsPage::Worktrees => self.worktrees.choose_scope(scope),
            SettingsPage::SourceControl => self.source_control.choose_scope(scope),
            SettingsPage::Issues => self.issues.choose_scope(scope),
            SettingsPage::Permissions => self.thread_permissions.choose_scope(scope),
            SettingsPage::Threads => self.threads.choose_scope(scope),
            SettingsPage::AgentClis => self.agent_switches.choose_scope(scope),
            _ => return Vec::new(),
        };
        self.keep_scope();
        effects
    }

    /// The scope the page on show is on; none on a page without a scope bar.
    const fn page_scope(&self) -> Option<SettingsScope> {
        match self.page {
            SettingsPage::Worktrees => Some(self.worktrees.scope()),
            SettingsPage::SourceControl => Some(self.source_control.scope()),
            SettingsPage::Issues => Some(self.issues.scope()),
            SettingsPage::Permissions => Some(self.thread_permissions.scope()),
            SettingsPage::Threads => Some(self.threads.scope()),
            SettingsPage::AgentClis => Some(self.agent_switches.scope()),
            _ => None,
        }
    }

    /// The page on show may have changed its scope (a choice, or what it showed was deleted): the
    /// next scoped page shows the same one.
    const fn keep_scope(&mut self) {
        if let Some(scope) = self.page_scope() {
            self.scope = scope;
        }
    }

    /// The scoped page that opens shows the chosen scope, whichever page it was chosen on.
    fn open_on_scope(&mut self) {
        match self.page {
            SettingsPage::Worktrees => self.worktrees.show_scope(self.scope),
            SettingsPage::SourceControl => self.source_control.show_scope(self.scope),
            SettingsPage::Issues => self.issues.show_scope(self.scope),
            SettingsPage::Permissions => self.thread_permissions.show_scope(self.scope),
            SettingsPage::Threads => self.threads.show_scope(self.scope),
            SettingsPage::AgentClis => self.agent_switches.show_scope(self.scope),
            _ => {}
        }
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

    /// The kind of route the connection runs over now.
    pub(crate) fn set_route(&mut self, route: Option<ot_client::route::RouteKind>) {
        self.route = route.map(|route| route.via().to_owned());
    }

    /// The running version this device last saw (from its prefs), before a status is taken in.
    pub(crate) fn set_known_version(&mut self, version: Option<String>) {
        self.updates.set_known_version(version);
    }

    /// What the updater left to do, from the prefs.
    pub(crate) fn restore_updates(&mut self, prefs: &crate::updates::UpdatesPrefs) {
        self.updates.restore(prefs);
    }

    /// What the updater wants remembered, once the prefs were read.
    pub(crate) fn update_prefs(&self) -> Option<crate::updates::UpdatesPrefs> {
        self.updates.prefs()
    }

    pub(crate) fn take_version_to_save(&mut self) -> Option<String> {
        self.updates.take_version_to_save()
    }

    /// The version of an update that is available, downloading or ready, for the tray line.
    #[must_use]
    pub fn update_available(&self) -> Option<String> {
        self.updates.available()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.worktrees.set_online(online);
        self.source_control.set_online(online);
        self.issues.set_online(online);
        self.thread_permissions.set_online(online);
        self.threads.set_online(online);
        self.agent_switches.set_online(online);
        self.import.set_online(online);
        self.terminal.set_online(online);
        self.automation_worktrees.set_online(online);
        self.storage.set_online(online);
        self.diagnostics.set_online(online);
        if !online {
            self.agent_feedback.offline();
        }
        self.automation_limit.set_online(online);
        self.updates.set_online(online);
        self.textgen.set_online(online);
        self.local_models.set_online(online);
        self.agent_models.set_online(online);
        self.browser.set_online(online);
        self.host_devices.set_online(online);
        self.usage_consent.set_online(online);
        self.usage_sources.set_online(online);
        self.secrets.set_online(online);
        self.agent_clients.set_online(online);
        self.mcp.set_online(online);
        self.online = online;
        if !online {
            self.latency = None;
            // A code fetched before the daemon went away may have expired by the time it is back.
            self.pairing = None;
            self.busy = false;
            self.phone_busy = false;
            self.keep_awake_change = None;
            self.power.offline();
            self.agents_refreshing = false;
            self.poll_generation += 1;
            self.requests_generation += 1;
            self.access_requests.clear();
        }
    }

    fn load(&self, delay: Duration, generation: u64) -> Effect {
        Effect::LoadDevices { delay, generation }
    }

    /// [`Self::update`] for this screen's own daemon, whichever environment is chosen.
    pub(crate) fn update_here(&mut self, event: Event) -> Vec<Effect> {
        match event {
            // The environments' own ([`Self::update`]).
            Event::Environments(_) => Vec::new(),
            Event::GlobalSettingsLoaded(read) => {
                self.globals
                    .retain(|held| !read.iter().any(|new| new.setting == held.setting));
                self.globals.extend(read);
                Vec::new()
            }
            Event::GlobalSettingWritten { setting, result } => {
                let mut effects = Vec::new();
                if result.is_ok() {
                    if self.showing {
                        effects.extend(self.load_page());
                    }
                    effects.extend(new_thread_defaults(&setting));
                }
                effects
            }
            Event::Opened { page } => {
                if page != SettingsPage::PairedDevices {
                    // Off Devices nothing watches for a new device, so a running poll stops.
                    self.poll_generation += 1;
                    self.requests_generation += 1;
                }
                if page != SettingsPage::Machines {
                    self.machines_generation += 1;
                }
                if page != SettingsPage::ConnectedAgents {
                    // Likewise a connection test.
                    self.agent_clients
                        .update(agent_clients_settings::Event::Left);
                }
                self.page = page;
                self.showing = true;
                self.inspector.close();
                self.open_on_scope();
                self.load_page()
            }
            Event::Left => {
                self.showing = false;
                self.machines_generation += 1;
                self.poll_generation += 1;
                self.requests_generation += 1;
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
            Event::MachinesLoaded {
                generation,
                machines,
                pending,
            } => {
                if generation != self.machines_generation {
                    return Vec::new();
                }
                self.machines = machines;
                self.machine_links = pending;
                self.machines_allowed = true;
                // A link waiting for its code to be approved is watched; nothing else changes by
                // itself.
                let waiting = self
                    .machine_links
                    .iter()
                    .any(|link| matches!(link.state, ot_client::LinkState::Waiting));
                if waiting && self.showing && self.page == SettingsPage::Machines {
                    vec![Effect::LoadMachines {
                        delay: self.poll,
                        generation,
                    }]
                } else {
                    Vec::new()
                }
            }
            Event::MachinesUnavailable {
                generation,
                message,
            } => {
                if generation == self.machines_generation {
                    self.machines.clear();
                    self.machine_links.clear();
                    self.machines_allowed = false;
                    self.machines_error = Some(message);
                }
                Vec::new()
            }
            Event::SshAliasesLoaded(aliases) => {
                self.ssh_aliases = aliases;
                Vec::new()
            }
            Event::SshTestTapped { target } => {
                let target = target.trim().to_owned();
                if !self.can_manage_machines() || target.is_empty() || self.ssh_busy() {
                    return Vec::new();
                }
                self.machines_error = None;
                self.machines_notice = None;
                self.ssh_check = Some(SshCheckView {
                    target: target.clone(),
                    busy: Some("Testing".to_owned()),
                    ..SshCheckView::default()
                });
                vec![Effect::SshTest { target }]
            }
            Event::SshTestDone { target, outcome } => {
                if self.ssh_check.as_ref().is_none_or(|c| c.target != target) {
                    return Vec::new();
                }
                self.ssh_check = Some(match outcome {
                    Ok(test) => SshCheckView {
                        target,
                        busy: None,
                        verdict: Some(if test.ok {
                            "Every check passed: this host can be added.".to_owned()
                        } else if test.needs_login {
                            "The host needs a sign-in first. Choose Sign in, answer its prompts, then test again."
                                .to_owned()
                        } else {
                            "A check failed.".to_owned()
                        }),
                        ok: test.ok,
                        needs_login: test.needs_login,
                        steps: test.steps.into_iter().map(ssh_step_view).collect(),
                    },
                    Err(message) => SshCheckView {
                        target,
                        busy: None,
                        steps: vec![SshStepView {
                            stage: "Reaching this computer's OpenThrottle".to_owned(),
                            ok: false,
                            detail: message,
                        }],
                        verdict: Some("The test could not run.".to_owned()),
                        ok: false,
                        needs_login: false,
                    },
                });
                Vec::new()
            }
            Event::SshLoginTapped { target } => {
                let target = target.trim().to_owned();
                if !self.can_manage_machines() || target.is_empty() {
                    return Vec::new();
                }
                self.machines_error = None;
                self.machines_notice =
                    Some("Answer the prompts in the terminal, then test again.".to_owned());
                vec![Effect::SshLogin { target }]
            }
            Event::SshLoginFailed { target, message } => {
                self.machines_notice = None;
                self.machines_error = Some(format!(
                    "Could not open the sign-in for {target}: {message}"
                ));
                Vec::new()
            }
            Event::SshAddTapped { target, name } => {
                let target = target.trim().to_owned();
                let name = name.trim();
                if !self.can_manage_machines() || target.is_empty() || self.ssh_busy() {
                    return Vec::new();
                }
                if !name.is_empty()
                    && let Err(why) = ot_client::clean_machine_name(name)
                {
                    self.machines_error = Some(why.to_owned());
                    return Vec::new();
                }
                self.machines_error = None;
                self.machines_notice = None;
                self.ssh_check = Some(SshCheckView {
                    target: target.clone(),
                    busy: Some("Adding".to_owned()),
                    ..SshCheckView::default()
                });
                vec![Effect::SshAdd {
                    target,
                    name: (!name.is_empty()).then(|| name.to_owned()),
                }]
            }
            Event::SshAddDone { target, outcome } => {
                match outcome {
                    Ok(machine) => {
                        let ok = |stage: &str, detail: &str| SshStepView {
                            stage: stage.to_owned(),
                            ok: true,
                            detail: detail.to_owned(),
                        };
                        self.ssh_check = Some(SshCheckView {
                            target,
                            busy: None,
                            steps: vec![
                                ok("Sign-in", "Reached the host"),
                                ok("OpenThrottle", "Installed or already current"),
                                ok("Running", "Started with no network listener"),
                                ok("Token", "Made for this computer"),
                                ok("Forward", "Reached through the SSH forward"),
                            ],
                            verdict: Some(format!("Added {}.", machine.name)),
                            ok: true,
                            needs_login: false,
                        });
                        self.machines_notice = Some(format!("Added {}.", machine.name));
                        self.machines_generation += 1;
                        return vec![Effect::LoadMachines {
                            delay: Duration::ZERO,
                            generation: self.machines_generation,
                        }];
                    }
                    Err(message) => {
                        let needs_login = message.to_lowercase().contains("sign in");
                        self.ssh_check = Some(SshCheckView {
                            target,
                            busy: None,
                            steps: vec![SshStepView {
                                stage: "Adding the host".to_owned(),
                                ok: false,
                                detail: message,
                            }],
                            verdict: Some("The host was not added.".to_owned()),
                            ok: false,
                            needs_login,
                        });
                    }
                }
                Vec::new()
            }
            Event::SshReconnectTapped { name } => {
                let Some(host) = self
                    .machines
                    .iter()
                    .find(|m| m.name == name)
                    .and_then(|m| m.addresses.iter().find_map(|a| ssh_host_of(a)))
                else {
                    return Vec::new();
                };
                self.update(Event::SshTestTapped { target: host })
            }
            Event::LinkMachineTapped { target, name } => {
                if !self.can_manage_machines() {
                    return Vec::new();
                }
                let name = name.trim();
                if !name.is_empty()
                    && let Err(why) = ot_client::clean_machine_name(name)
                {
                    self.machines_error = Some(why.to_owned());
                    return Vec::new();
                }
                self.machines_error = None;
                self.machines_notice = None;
                vec![Effect::LinkMachine {
                    target: target.trim().to_owned(),
                    name: (!name.is_empty()).then(|| name.to_owned()),
                }]
            }
            Event::RequestLinkTapped { address, name } => {
                if !self.can_manage_machines() {
                    return Vec::new();
                }
                let name = name.trim();
                if !name.is_empty()
                    && let Err(why) = ot_client::clean_machine_name(name)
                {
                    self.machines_error = Some(why.to_owned());
                    return Vec::new();
                }
                self.machines_error = None;
                self.machines_notice = None;
                vec![Effect::RequestMachineLink {
                    address: address.trim().to_owned(),
                    name: (!name.is_empty()).then(|| name.to_owned()),
                }]
            }
            Event::RenameMachineTapped { name, new_name } => {
                if !self.can_manage_machines() || !self.machines.iter().any(|m| m.name == name) {
                    return Vec::new();
                }
                match ot_client::clean_machine_name(&new_name) {
                    Ok(new_name) if new_name != name => {
                        self.machines_error = None;
                        self.machines_notice = None;
                        vec![Effect::RenameMachine { name, new_name }]
                    }
                    Ok(_) => Vec::new(),
                    Err(why) => {
                        self.machines_error = Some(why.to_owned());
                        Vec::new()
                    }
                }
            }
            Event::UnlinkMachineTapped { name } => {
                if !self.can_manage_machines() || !self.machines.iter().any(|m| m.name == name) {
                    return Vec::new();
                }
                self.machines_error = None;
                self.machines_notice = None;
                vec![Effect::UnlinkMachine { name }]
            }
            Event::CancelLinkTapped { id } => {
                if !self.can_manage_machines() {
                    return Vec::new();
                }
                self.machine_links.retain(|link| link.id != id);
                vec![Effect::CancelMachineLink { id }]
            }
            Event::MachineActionDone { notice } => {
                self.machines_notice = Some(notice);
                self.machines_generation += 1;
                vec![Effect::LoadMachines {
                    delay: Duration::ZERO,
                    generation: self.machines_generation,
                }]
            }
            Event::MachineActionFailed { message } => {
                self.machines_error = Some(message);
                self.machines_generation += 1;
                vec![Effect::LoadMachines {
                    delay: Duration::ZERO,
                    generation: self.machines_generation,
                }]
            }
            Event::RequestsLoaded {
                generation,
                requests,
            } => {
                if generation != self.requests_generation {
                    return Vec::new();
                }
                self.access_requests = requests;
                if self.watching_devices() {
                    vec![Effect::LoadAccessRequests {
                        delay: self.poll,
                        generation,
                    }]
                } else {
                    Vec::new()
                }
            }
            Event::RequestsUnavailable { generation } => {
                if generation == self.requests_generation {
                    self.access_requests.clear();
                }
                Vec::new()
            }
            Event::ApproveRequestTapped { request_id, preset } => {
                let Some(request) = self
                    .access_requests
                    .iter()
                    .find(|request| request.id == request_id)
                else {
                    return Vec::new();
                };
                if !self.online {
                    return Vec::new();
                }
                self.error = None;
                self.notice = None;
                vec![Effect::ApproveAccess {
                    code: request.code.clone(),
                    preset,
                }]
            }
            Event::DenyRequestTapped { request_id } => {
                if !self.online
                    || !self
                        .access_requests
                        .iter()
                        .any(|request| request.id == request_id)
                {
                    return Vec::new();
                }
                self.error = None;
                self.notice = None;
                vec![Effect::DenyAccess { request_id }]
            }
            Event::RequestApproved(device) => {
                self.notice = Some(format!(
                    "Let {} in as {}.",
                    device.name,
                    device.scopes.label()
                ));
                self.access_requests
                    .retain(|request| request.name != device.name);
                if !self.devices.iter().any(|d| d.id == device.id) {
                    self.devices.push(device);
                }
                // The list may hold others that arrived meanwhile.
                vec![Effect::LoadAccessRequests {
                    delay: Duration::ZERO,
                    generation: self.requests_generation,
                }]
            }
            Event::RequestDenied { request_id } => {
                self.access_requests
                    .retain(|request| request.id != request_id);
                self.notice = Some("Turned the device down.".to_owned());
                Vec::new()
            }
            Event::RequestFailed { message } => {
                self.error = message;
                vec![Effect::LoadAccessRequests {
                    delay: Duration::ZERO,
                    generation: self.requests_generation,
                }]
            }
            Event::PairTapped => {
                if !self.can_pair() || self.busy {
                    return Vec::new();
                }
                self.busy = true;
                self.error = None;
                self.notice = None;
                vec![Effect::BeginPairing {
                    preset: self.pairing_access,
                }]
            }
            Event::PairingAccessChosen(preset) => {
                self.pairing_access = preset;
                Vec::new()
            }
            Event::DeviceAccessChosen { device_id, preset } => {
                let known = self.devices.iter().any(|device| device.id == device_id);
                if self.online && known && self.pairing_unavailable.is_none() {
                    self.error = None;
                    self.notice = None;
                    vec![Effect::SetDeviceAccess { device_id, preset }]
                } else {
                    Vec::new()
                }
            }
            Event::DeviceAccessChanged(changed) => {
                self.notice = Some(format!(
                    "{} is now {}.",
                    changed.name,
                    changed.scopes.label()
                ));
                if let Some(device) = self.devices.iter_mut().find(|d| d.id == changed.id) {
                    *device = changed;
                }
                Vec::new()
            }
            Event::RenameEnvironmentTapped { name } => {
                if !self.online {
                    return Vec::new();
                }
                self.error = None;
                self.notice = None;
                // Empty goes back to the host's name.
                let name = Some(name.trim().to_owned()).filter(|name| !name.is_empty());
                if let Some(name) = &name
                    && let Err(why) = ot_client::clean_name(name)
                {
                    self.error = Some(why.to_owned());
                    return Vec::new();
                }
                vec![Effect::RenameEnvironment { name }]
            }
            Event::RenameDeviceTapped { device_id, name } => {
                if !self.online || !self.devices.iter().any(|device| device.id == device_id) {
                    return Vec::new();
                }
                self.error = None;
                self.notice = None;
                match ot_client::clean_name(&name) {
                    Ok(name) => vec![Effect::RenameDevice { device_id, name }],
                    Err(why) => {
                        self.error = Some(why.to_owned());
                        Vec::new()
                    }
                }
            }
            Event::EnvironmentRenamed(environment) => {
                self.notice = Some(format!("This computer is now {}.", environment.name));
                self.environment = Some(environment);
                Vec::new()
            }
            Event::DeviceRenamed(renamed) => {
                self.notice = Some(format!("Renamed to {}.", renamed.name));
                if let Some(device) = self.devices.iter_mut().find(|d| d.id == renamed.id) {
                    *device = renamed;
                }
                Vec::new()
            }
            Event::RenameFailed { message } => {
                self.error = message;
                vec![self.load(Duration::ZERO, 0)]
            }
            Event::FavoriteOf(id) => {
                self.environment_prefs.toggle(&id);
                vec![Effect::SaveEnvironmentPrefs {
                    prefs: self.environment_prefs.clone(),
                }]
            }
            Event::FavoriteToggled => {
                if self.environment_id.is_empty() {
                    return Vec::new();
                }
                self.environment_prefs.toggle(&self.environment_id);
                vec![Effect::SaveEnvironmentPrefs {
                    prefs: self.environment_prefs.clone(),
                }]
            }
            Event::DeviceAccessFailed { message } => {
                self.error = message;
                // The list may be out of date (revoked from the CLI meanwhile).
                vec![self.load(Duration::ZERO, 0)]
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
            Event::OffersLoaded(offers) => {
                // Keep a tick the user already changed.
                let before = std::mem::take(&mut self.offers);
                self.offers = offers
                    .into_iter()
                    .map(|offer| {
                        let on = before
                            .iter()
                            .find(|(old, _)| old.name == offer.name)
                            .is_none_or(|(_, on)| *on);
                        (offer, on)
                    })
                    .collect();
                Vec::new()
            }
            Event::OfferToggled { name } => {
                if let Some((_, on)) = self.offers.iter_mut().find(|(o, _)| o.name == name) {
                    *on = !*on;
                }
                Vec::new()
            }
            Event::AcceptOffersTapped => {
                let names = self.ticked_offers();
                if !self.online || self.busy || names.is_empty() {
                    return Vec::new();
                }
                self.busy = true;
                self.error = None;
                self.notice = None;
                vec![Effect::AcceptOffers { names }]
            }
            Event::DeclineOffersTapped => {
                let names: Vec<String> = self.offers.iter().map(|(o, _)| o.name.clone()).collect();
                if !self.online || self.busy || names.is_empty() {
                    return Vec::new();
                }
                self.busy = true;
                self.error = None;
                self.notice = None;
                vec![Effect::DeclineOffers { names }]
            }
            Event::OffersAnswered { notice, error } => {
                self.busy = false;
                self.notice = notice;
                self.error = error;
                vec![Effect::LoadOffers]
            }
            Event::TestConnectionTapped => {
                if self.pairing_unavailable.is_none() || matches!(self.connection_test, Some(None))
                {
                    return Vec::new();
                }
                self.connection_test = Some(None);
                vec![Effect::TestConnection]
            }
            Event::ForwardTapped { port, chat_id } => {
                let port = match crate::port_forwards::parse_port(&port) {
                    Ok(port) => port,
                    Err(why) => {
                        self.forwards.failed(why);
                        return Vec::new();
                    }
                };
                if self.pairing_unavailable.is_none() {
                    self.forwards.failed(
                        "This app runs on the same computer as the daemon: open the port \
                         directly."
                            .to_owned(),
                    );
                    return Vec::new();
                }
                if !self.forwards.begin(port) {
                    return Vec::new();
                }
                vec![Effect::ForwardPort {
                    port,
                    chat_id: crate::port_forwards::parse_chat(chat_id.as_deref()),
                }]
            }
            Event::ForwardOpened { remote, local } => {
                self.forwards
                    .opened(crate::port_forwards::Forward { remote, local });
                Vec::new()
            }
            Event::ForwardFailed { message } => {
                self.forwards.failed(message.clone());
                vec![Effect::Toast(crate::Toast::error(
                    "Could not forward the port",
                    message,
                ))]
            }
            Event::ForwardStopTapped { local } => {
                if self.forwards.stopped(local) {
                    vec![Effect::StopForward { local }]
                } else {
                    Vec::new()
                }
            }
            Event::ConnectionTested(attempts) => {
                self.connection_test = Some(Some(attempts));
                Vec::new()
            }
            Event::WebhookRelayLoaded(state) => {
                self.webhook_relay = Some(state);
                Vec::new()
            }
            Event::WebhookRelayFailed { message } => {
                self.webhook_relay_error = message;
                Vec::new()
            }
            Event::WebhookRelayUrlSaved { url } => {
                if !self.can_change_webhook_relay() {
                    return Vec::new();
                }
                self.webhook_relay_busy = true;
                self.webhook_relay_error = None;
                vec![Effect::SetWebhookRelay {
                    update: ot_client::WebhookRelayUpdate {
                        url: Some(url.trim().to_owned()),
                    },
                }]
            }
            Event::WebhookRelayGapDismissed => {
                if !self.can_change_webhook_relay() {
                    return Vec::new();
                }
                self.webhook_relay_busy = true;
                vec![Effect::DismissWebhookRelay {
                    automation_id: None,
                }]
            }
            Event::WebhookRelayChanged(state) => {
                self.webhook_relay_busy = false;
                self.webhook_relay_error = None;
                self.webhook_relay = Some(state);
                Vec::new()
            }
            Event::WebhookRelayChangeFailed { message } => {
                self.webhook_relay_busy = false;
                self.webhook_relay_error = message;
                vec![Effect::LoadWebhookRelay]
            }
            Event::RelayLoaded(state) => {
                self.relay = Some(state);
                Vec::new()
            }
            Event::RelayFailed { message } => {
                self.relay_error = message;
                Vec::new()
            }
            Event::RelayTapped { enabled } => {
                if !self.can_change_relay() {
                    return Vec::new();
                }
                self.relay_busy = true;
                self.relay_error = None;
                self.relay_notice = None;
                vec![Effect::SetRelay {
                    update: ot_client::RelayUpdate {
                        enabled: Some(enabled),
                        url: None,
                    },
                }]
            }
            Event::RelayUrlSaved { url } => {
                if !self.can_change_relay() {
                    return Vec::new();
                }
                self.relay_busy = true;
                self.relay_error = None;
                self.relay_notice = None;
                vec![Effect::SetRelay {
                    update: ot_client::RelayUpdate {
                        enabled: None,
                        url: Some(url),
                    },
                }]
            }
            Event::RelayChanged(state) => {
                self.relay_busy = false;
                self.relay_error = None;
                self.relay_notice = Some(
                    if state.connected {
                        "This Mac is connected to the relay."
                    } else if state.enabled {
                        "The relay is on, but this Mac is not connected to it."
                    } else {
                        "The relay is off."
                    }
                    .to_owned(),
                );
                self.relay = Some(state);
                Vec::new()
            }
            Event::RelayChangeFailed { message } => {
                self.relay_busy = false;
                self.relay_error = message;
                vec![Effect::LoadRelay]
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
            Event::Power(event) => {
                let watching = self.showing && self.page == SettingsPage::General;
                self.power.update(event, self.online, watching, self.poll)
            }
            Event::KeepAwakeLoaded(state) => {
                // A refused change stays on show: this read follows it.
                self.keep_awake = Some(state);
                Vec::new()
            }
            Event::KeepAwakeFailed { message } => {
                self.keep_awake_error = message;
                Vec::new()
            }
            Event::KeepAwakeTapped { enabled } => {
                if !self.can_change_keep_awake() {
                    return Vec::new();
                }
                self.keep_awake_change = Some(enabled);
                self.keep_awake_error = None;
                vec![Effect::SetKeepAwake { enabled }]
            }
            Event::KeepAwakeChanged(state) => {
                self.keep_awake_change = None;
                self.keep_awake_error = None;
                self.keep_awake = Some(state);
                Vec::new()
            }
            Event::KeepAwakeChangeFailed { message } => {
                self.keep_awake_change = None;
                self.keep_awake_error = message;
                // What is on screen may be out of date.
                vec![Effect::LoadKeepAwake]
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
            Event::WindowFocused => {
                let shown = self.showing
                    && self.page == SettingsPage::General
                    && self.pairing_unavailable.is_none();
                // A request reads the status itself once it is done.
                if shown && self.online && !self.permission_busy {
                    vec![Effect::LoadPermissions]
                } else {
                    Vec::new()
                }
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
                let effects = self.worktrees.update(event);
                self.keep_scope();
                with_overrides(effects, saved)
            }
            Event::SourceControl(event) => {
                let written = matches!(event, source_control::Event::Written { .. });
                let effects = self.source_control.update(event);
                self.keep_scope();
                with_overrides(effects, written)
            }
            Event::Issues(event) => {
                let written = matches!(event, issue_settings::Event::Written { .. });
                let effects = self.issues.update(event);
                self.keep_scope();
                with_overrides(effects, written)
            }
            Event::Permissions(event) => {
                let written = matches!(event, permission_settings::Event::Written { .. });
                let effects = self.thread_permissions.update(event);
                self.keep_scope();
                let mut effects = with_overrides(effects, written);
                // The composer previews the default, so it reads it again.
                if written {
                    effects.push(Effect::LoadNewThreadDefaults);
                }
                effects
            }
            Event::Threads(event) => {
                let written = matches!(event, thread_settings::Event::Written { .. });
                let effects = self.threads.update(event);
                self.keep_scope();
                let mut effects = with_overrides(effects, written);
                // The composer starts new threads on the default agent, so it reads it again.
                if written {
                    effects.push(Effect::LoadNewThreadDefaults);
                }
                effects
            }
            Event::AgentSwitches(event) => {
                let written = matches!(event, agent_switch_settings::Event::Written { .. });
                let effects = self.agent_switches.update(event);
                self.keep_scope();
                let mut effects = with_overrides(effects, written);
                // The pickers leave out agents that are off, so they read it again.
                if written {
                    effects.push(Effect::LoadNewThreadDefaults);
                }
                effects
            }
            Event::Inspector(event) => self.inspector_event(event),
            Event::HostDevices(event) => self.host_devices.update(event),
            Event::UsageConsent(event) => self.usage_consent.update(event),
            Event::UsageSources(event) => self.usage_sources.update(event),
            Event::Secrets(event) => self.secrets.update(event),
            Event::OverridesLoaded(overrides) => {
                self.thread_permissions.set_overrides(&overrides);
                self.threads.set_overrides(&overrides);
                self.agent_switches.set_overrides(&overrides);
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
            Event::AutomationWorktrees(event) => self.automation_worktrees.update(event),
            Event::Storage(event) => self.storage.update(event),
            Event::Diagnostics(event) => {
                let jump = matches!(
                    event,
                    crate::diagnostics::Event::Input(
                        crate::diagnostics::DiagnosticsInput::ShowFailure { .. }
                    )
                );
                let local = !self.is_remote();
                let effects = self.diagnostics.update(event, local);
                if jump {
                    self.reveal(&crate::settings_search::setting_key("Logs"));
                }
                effects
            }
            Event::AgentFeedback(event) => {
                let local = !self.is_remote();
                self.agent_feedback.update(event, self.online, local)
            }
            Event::AutomationLimit(event) => self.automation_limit.update(event),
            Event::Updates(event) => self.updates.update(event),
            Event::Licenses(event) => self.licenses.update(event),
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
                self.threads.set_agents(&agents);
                self.agent_switches.set_agents(&agents);
                self.usage_consent.set_agents(&agents);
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
            Event::UpdateAgentTapped { driver } => {
                let can = self.online
                    && self.agent_updating.is_none()
                    && self
                        .agents
                        .as_deref()
                        .and_then(|a| a.iter().find(|a| a.id == driver))
                        .is_some_and(|a| a.installed && a.update_command.is_some());
                if !can {
                    return Vec::new();
                }
                self.agent_updating = Some(driver.clone());
                vec![Effect::UpdateAgent { driver }]
            }
            Event::AgentUpdated(result) => {
                self.agent_updating = None;
                let name = self
                    .agents
                    .as_deref()
                    .and_then(|a| a.iter().find(|a| a.id == result.id))
                    .map_or_else(|| result.id.clone(), |a| a.name.clone());
                let toast = if result.ok {
                    let version = agents::version_number(result.version_after.as_deref());
                    Toast::success(match version {
                        Some(version) => format!("{name} updated to {version}"),
                        None => format!("{name} updated"),
                    })
                } else {
                    Toast::error(
                        format!("Could not update {name}"),
                        format!("`{}` failed.\n{}", result.command, result.output),
                    )
                };
                // The daemon forgot what it knew of the CLI: read the list again.
                vec![Effect::Toast(toast), Effect::LoadAgents]
            }
            Event::AgentUpdateFailed { driver, failure } => {
                self.agent_updating = None;
                let name = self
                    .agents
                    .as_deref()
                    .and_then(|a| a.iter().find(|a| a.id == driver))
                    .map_or(driver, |a| a.name.clone());
                vec![Effect::Toast(Toast::error_from(
                    format!("Could not update {name}"),
                    &failure,
                ))]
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

    fn machines_view(&self) -> MachinesView {
        MachinesView {
            rows: self
                .machines
                .iter()
                .map(|machine| MachineRowView {
                    name: machine.name.clone(),
                    route: route_label(machine.route).to_owned(),
                    addresses: machine.addresses.clone(),
                    access: machine
                        .scopes
                        .map_or_else(|| "Not known".to_owned(), |scopes| scopes.label()),
                    linked_at_ms: machine.linked_at.0,
                    last_seen_ms: machine.last_seen_at.map(|at| at.0),
                    ssh_host: machine.addresses.iter().find_map(|a| ssh_host_of(a)),
                })
                .collect(),
            pending: self
                .machine_links
                .iter()
                .map(|link| PendingLinkView {
                    id: link.id.clone(),
                    address: link.address.clone(),
                    code: link.code.clone(),
                    fingerprint: crate::pairing::short_fingerprint(&link.fingerprint),
                    expires_at_ms: link.expires_at.0,
                    status: match link.state {
                        ot_client::LinkState::Waiting => LinkStatus::Waiting,
                        ot_client::LinkState::Linked { .. } => LinkStatus::Linked,
                        ot_client::LinkState::Failed { .. } => LinkStatus::Failed,
                    },
                    message: match &link.state {
                        ot_client::LinkState::Waiting => None,
                        ot_client::LinkState::Linked { machine } => {
                            Some(format!("Linked as {machine}."))
                        }
                        ot_client::LinkState::Failed { message } => Some(message.clone()),
                    },
                })
                .collect(),
            can_manage: self.can_manage_machines(),
            empty_message: if self.online {
                "No machines are linked. Link one to start threads on it, or read its threads from here."
                    .to_owned()
            } else {
                "Not connected to the daemon.".to_owned()
            },
            error: self.machines_error.clone(),
            notice: self.machines_notice.clone(),
            aliases: self.ssh_aliases.clone(),
            ssh: self.ssh_check.clone(),
        }
    }

    fn ssh_busy(&self) -> bool {
        self.ssh_check.as_ref().is_some_and(|c| c.busy.is_some())
    }

    fn can_manage_machines(&self) -> bool {
        self.online && self.machines_allowed
    }

    fn ticked_offers(&self) -> Vec<String> {
        self.offers
            .iter()
            .filter(|(_, on)| *on)
            .map(|(offer, _)| offer.name.clone())
            .collect()
    }

    /// Devices is on screen, so the pairing poll may run.
    fn watching_devices(&self) -> bool {
        self.showing && self.page == SettingsPage::PairedDevices
    }

    /// What the page on show needs from the daemon, and nothing it does not show.
    fn load_page(&mut self) -> Vec<Effect> {
        self.secrets.forget_checks();
        if !self.online {
            return Vec::new();
        }
        match self.page {
            SettingsPage::General => {
                let mut effects = vec![Effect::Ping];
                if self.pairing_unavailable.is_none() {
                    effects.push(Effect::LoadPermissions);
                    self.keep_awake_error = None;
                    effects.push(Effect::LoadKeepAwake);
                }
                // The otd's own, so a paired device reads them too.
                effects.extend(self.power.open());
                effects
            }
            SettingsPage::Threads => {
                let mut effects = with_overrides(
                    self.threads
                        .update(thread_settings::Event::Input(ThreadSettingsInput::Open)),
                    self.online,
                );
                // Which agents can run, for the default agent's picker.
                effects.push(Effect::LoadAgents);
                effects
            }
            SettingsPage::Import => self
                .import
                .update(session_import::Event::Input(SessionImportInput::Open), true),
            // Held on the device: nothing to load.
            SettingsPage::Appearance => Vec::new(),
            // The shell is the daemon's; the font, size and theme are held on the device.
            SettingsPage::Terminal => self.terminal.update(terminal_settings::Event::Opened),
            // The speech model's state is the app's (`dictation_model`), checked as it opens.
            SettingsPage::Dictation => Vec::new(),
            // The app looks at the permissions.
            SettingsPage::SnapShots => Vec::new(),
            SettingsPage::AgentClis => {
                let mut effects = vec![Effect::LoadAgents];
                effects.extend(self.usage_consent.load());
                effects.extend(self.usage_sources.load());
                effects.extend(with_overrides(
                    self.agent_switches
                        .update(agent_switch_settings::Event::Input(AgentSwitchInput::Open)),
                    self.online,
                ));
                effects
            }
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
            SettingsPage::Devices => self
                .host_devices
                .update(devices_settings::Event::Input(DevicesSettingsInput::Open)),
            SettingsPage::Secrets => self
                .secrets
                .update(secrets_settings::Event::Input(SecretsInput::Open)),
            SettingsPage::Worktrees => with_overrides(
                self.worktrees.update(worktree_settings::Event::Opened),
                self.online,
            ),
            SettingsPage::Automations => {
                let mut effects = Vec::new();
                if self.pairing_unavailable.is_none() {
                    effects.push(Effect::LoadWake);
                    effects.extend(
                        self.automation_limit
                            .update(crate::automation_limit::Event::Opened),
                    );
                    effects.push(Effect::LoadWebhookRelay);
                }
                effects.extend(
                    self.automation_worktrees
                        .update(automation_worktrees::Event::Opened),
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
            SettingsPage::PairedDevices => {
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
                    effects.push(Effect::LoadRelay);
                }
                // Linked machines this device may take a token for (R3).
                effects.push(Effect::LoadOffers);
                // Devices asking to be let in: a device without `admin` is refused and the watch
                // ends.
                self.requests_generation += 1;
                effects.push(Effect::LoadAccessRequests {
                    delay: Duration::ZERO,
                    generation: self.requests_generation,
                });
                effects
            }
            SettingsPage::Storage => self.storage.update(crate::storage::Event::Opened),
            // Reads as it comes on screen (`diagnostics_shown`); this is the toolbar's Refresh,
            // which the model ignores until then.
            SettingsPage::Diagnostics => {
                let input = crate::diagnostics::DiagnosticsInput::Refresh;
                let local = !self.is_remote();
                self.diagnostics
                    .update(crate::diagnostics::Event::Input(input), local)
            }
            SettingsPage::Updates => self.updates.update(crate::updates::Event::Opened),
            // Reads as it comes on screen (`licenses_shown`), with or without otd.
            SettingsPage::Licenses => Vec::new(),
            SettingsPage::Machines => {
                self.machines_generation += 1;
                self.machines_error = None;
                vec![
                    Effect::LoadMachines {
                        delay: Duration::ZERO,
                        generation: self.machines_generation,
                    },
                    Effect::LoadSshAliases,
                ]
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

    fn can_change_relay(&self) -> bool {
        self.online
            && self.pairing_unavailable.is_none()
            && !self.relay_busy
            && self.relay.is_some()
    }

    fn can_change_webhook_relay(&self) -> bool {
        self.online
            && self.pairing_unavailable.is_none()
            && !self.webhook_relay_busy
            && self.webhook_relay.is_some()
    }

    fn webhook_relay_view(&self) -> Option<WebhookRelayView> {
        // A paired phone may not read or change it (local clients only).
        if self.pairing_unavailable.is_some() {
            return None;
        }
        let relay = self.webhook_relay.clone().unwrap_or_default();
        let (status, tone) = match &self.webhook_relay {
            None => ("Checking…".to_owned(), Tone::Neutral),
            Some(_) if relay.idle => (
                "Not in use: this Mac connects once there is a webhook automation".to_owned(),
                Tone::Neutral,
            ),
            Some(_) if relay.connected => ("Connected".to_owned(), Tone::Success),
            Some(_) => (
                format!(
                    "Not connected: {}",
                    relay.error.as_deref().unwrap_or("connecting…")
                ),
                Tone::Danger,
            ),
        };
        let gap = relay.gap.as_ref().and_then(|gap| {
            let lost = gap.expired + gap.dropped;
            (lost > 0).then(|| {
                let noun = if lost == 1 {
                    "delivery was"
                } else {
                    "deliveries were"
                };
                let why = if gap.dropped > 0 && gap.expired == 0 {
                    "refused: the relay's mailbox was full"
                } else {
                    "lost: held for 24 hours without this Mac pulling them"
                };
                format!("{lost} {noun} {why}.")
            })
        });
        let change_disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.webhook_relay.is_none() {
            Some("Waiting for the daemon".to_owned())
        } else {
            None
        };
        Some(WebhookRelayView {
            status,
            tone,
            url: relay.url.clone(),
            default_url: relay.default_url,
            account: relay.account.clone(),
            gap,
            can_change: self.can_change_webhook_relay(),
            change_disabled_reason,
            busy: self.webhook_relay_busy,
            error: self.webhook_relay_error.clone(),
            explanation: "A webhook automation's URL points at a relay, which holds each delivery for up to 24 hours, sealed so only this Mac can read it. This Mac pulls them from there, so nothing listens on a public port and a delivery sent while this Mac is off still arrives. Leave the address empty to use OpenThrottle's relay, or run your own (docs/relay.md).".to_owned(),
        })
    }

    fn relay_view(&self) -> Option<RelayView> {
        if self.pairing_unavailable.is_some() {
            return None;
        }
        let relay = self.relay.clone().unwrap_or_default();
        let (status, tone) = match &self.relay {
            None => ("Checking…".to_owned(), Tone::Neutral),
            Some(_) if relay.connected => (
                "On: this Mac is connected to the relay".to_owned(),
                Tone::Success,
            ),
            Some(_) if relay.enabled => (
                format!(
                    "On, but not connected: {}",
                    relay.error.as_deref().unwrap_or("connecting…")
                ),
                Tone::Danger,
            ),
            Some(_) => ("Off".to_owned(), Tone::Neutral),
        };
        let change_disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.relay.is_none() {
            Some("Waiting for the daemon".to_owned())
        } else {
            None
        };
        Some(RelayView {
            enabled: relay.enabled,
            status,
            tone,
            can_change: self.can_change_relay(),
            change_disabled_reason,
            busy: self.relay_busy,
            url: relay.url.clone(),
            account: relay.account.clone(),
            error: self.relay_error.clone(),
            notice: self.relay_notice.clone(),
            explanation: "Lets a paired device reach this Mac from anywhere through a relay you deploy yourself, with no router port opened. Traffic is end-to-end encrypted between this Mac and your device (the same pinned TLS and device token as on your network), so the relay cannot read it; it only passes bytes along. Off by default.".to_owned(),
        })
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

    fn can_change_keep_awake(&self) -> bool {
        self.online
            && self.pairing_unavailable.is_none()
            && self.keep_awake_change.is_none()
            && self.keep_awake.as_ref().is_some_and(|s| s.supported)
    }

    fn keep_awake_view(&self) -> Option<KeepAwakeView> {
        // A paired phone may not change it (the daemon refuses), so it is not shown there.
        if self.pairing_unavailable.is_some() {
            return None;
        }
        // Nor where the daemon's machine cannot be kept awake.
        if self.keep_awake.as_ref().is_some_and(|s| !s.supported) {
            return None;
        }
        let (status, tone) = match (self.keep_awake_change, &self.keep_awake) {
            (Some(true), _) => ("Turning on…", Tone::Neutral),
            (Some(false), _) => ("Turning off…", Tone::Neutral),
            (None, None) => ("Checking…", Tone::Neutral),
            (None, Some(s)) if !s.enabled => ("Off", Tone::Neutral),
            (None, Some(s)) if s.active => ("On", Tone::Success),
            (None, Some(_)) => ("On, but not working", Tone::Danger),
        };
        let change_disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.keep_awake_change.is_some() {
            Some("Saving…".to_owned())
        } else {
            self.keep_awake
                .is_none()
                .then(|| "Waiting for the daemon".to_owned())
        };
        let setting = self.keep_awake.as_ref();
        Some(KeepAwakeView {
            title: "Keep this Mac awake".to_owned(),
            explanation: KEEP_AWAKE_EXPLANATION.to_owned(),
            enabled: setting.is_some_and(|s| s.enabled),
            status: status.to_owned(),
            tone,
            can_change: self.can_change_keep_awake(),
            change_disabled_reason,
            busy: self.keep_awake_change.is_some(),
            error: self
                .keep_awake_error
                .clone()
                .or_else(|| setting.and_then(|s| s.error.clone())),
        })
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
        let tailscale = tailscale_text(&phone);
        let https = tailscale_https_text(&phone);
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
            routes: routes_text(&phone),
            tailscale: tailscale.as_ref().map(|(status, _, _)| status.clone()),
            tailscale_tone: tailscale.as_ref().map_or(Tone::Neutral, |(_, tone, _)| *tone),
            tailscale_fix: tailscale.and_then(|(_, _, fix)| fix),
            tailscale_https: https.as_ref().map(|(text, _, _)| text.clone()),
            tailscale_https_tone: https.as_ref().map_or(Tone::Neutral, |(_, tone, _)| *tone),
            tailscale_https_note: https.map(|(_, _, note)| note),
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
        let mut view = SettingsView {
            environments: None,
            page: self.page,
            pages: SettingsPage::entries(self.page, self.snap_shots),
            groups: SettingsPage::groups(self.page, self.snap_shots),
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
                    access: device.scopes.label(),
                    preset: device.scopes.preset(),
                    can_set_access: can_revoke,
                    can_rename: self.online,
                })
                .collect(),
            connection_test: self
                .pairing_unavailable
                .is_some()
                .then(|| connection_test_view(&self.connection_test, self.route.clone())),
            forwards: self
                .pairing_unavailable
                .is_some()
                .then(|| self.forwards.view()),
            access_requests: self
                .access_requests
                .iter()
                .map(|request| AccessRequestView {
                    id: request.id.clone(),
                    name: request.name.clone(),
                    code: request.code.clone(),
                    fingerprint: crate::pairing::short_fingerprint(&request.fingerprint),
                    expires_at_ms: request.expires_at.0,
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
            pairing_access: self.pairing_access,
            environment: self
                .environment
                .as_ref()
                .map(|environment| EnvironmentView {
                    name: environment.name.clone(),
                    host_name: environment.host_name.clone(),
                    can_rename: self.online,
                    favorite: self.environment_prefs.is_favorite(&self.environment_id),
                }),
            phone_access: self.phone_view(),
            relay: self.relay_view(),
            webhook_relay: self.webhook_relay_view(),
            permissions: self.permissions_view(),
            wake: self.wake_view(),
            keep_awake: self.keep_awake_view(),
            power: self.power.view((!self.online).then_some(OFFLINE_REASON)),
            notifications: self.notifications_view(),
            open_links_in: self.links.open_links_in,
            agents: self.agents.as_deref().map_or_else(Vec::new, |a| {
                agents::rows(
                    a,
                    &self.capabilities,
                    self.agent_updating.as_deref(),
                    self.online,
                )
            }),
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
            machines: self.machines_view(),
            machine_offers: self
                .offers
                .iter()
                .map(|(offer, on)| MachineOfferView {
                    name: offer.name.clone(),
                    route: offer.addresses.first().cloned().unwrap_or_default(),
                    selected: *on,
                })
                .collect(),
            worktrees: self.worktrees.view(),
            source_control: self.source_control.view(),
            issues: self.issues.view(),
            thread_permissions: self.thread_permissions.view(),
            threads: self.threads.view(),
            agent_switches: self.agent_switches.view(),
            usage_consent: self.usage_consent.settings_view(),
            usage_sources: self.usage_sources.view(),
            inspector: self.inspector.view(
                &self.catalog,
                self.capabilities_known(),
                self.online,
                !self.is_remote(),
            ),
            host_devices: {
                let mut view = self.host_devices.view();
                view.sources.aliases.clone_from(&self.ssh_aliases);
                view
            },
            secrets: self.secrets.view(),
            credential_checks: self.secrets.checks(),
            import: self.import.view(&self.capabilities),
            terminal: self.terminal.view(),
            automation_worktrees: self.automation_worktrees.view(),
            storage: self.storage.view(!self.is_remote()),
            diagnostics: self.diagnostics.view(!self.is_remote()),
            agent_feedback: self.agent_feedback.panel(self.agent_feedback_drawing()),
            automation_limit: (!self.is_remote()).then(|| self.automation_limit.view()),
            updates: self.updates.view(),
            licenses: self.licenses.view(),
            mcp: self.mcp.view(),
            dictation: dictation_settings::view(
                self.dictation_available,
                self.dictation_model.clone(),
                self.dictation_usage.clone(),
            ),
            snap_shots: crate::snap_shot::SnapShotsView::default(),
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
        };
        self.show_environments(&mut view);
        view
    }

    // What the environments read of a screen (`settings_environments`).

    pub(crate) const fn is_online(&self) -> bool {
        self.online
    }

    pub(crate) const fn is_showing(&self) -> bool {
        self.showing
    }

    pub(crate) fn read_only_reason(&self) -> Option<String> {
        self.pairing_unavailable.clone()
    }

    pub(crate) fn environment_name(&self) -> Option<&str> {
        self.environment.as_ref().map(|env| env.name.as_str())
    }

    pub(crate) fn global(
        &self,
        setting: &ScopedSetting,
    ) -> Option<settings_environments::GlobalSetting> {
        let ScopedSetting::Agent(driver) = setting else {
            return self.globals.iter().find(|g| g.setting == *setting).cloned();
        };
        // One agent's switch is read with all of them.
        let all = ScopedSetting::Key(SettingKey::AgentsEnabled);
        let held = self.globals.iter().find(|held| held.setting == all)?;
        Some(settings_environments::GlobalSetting {
            setting: setting.clone(),
            value: held
                .value
                .as_ref()
                .map_err(Clone::clone)
                .map(|(stored, _)| {
                    let own = stored.as_ref();
                    let own = own.and_then(|value| ScopedSetting::agent_in(driver, value));
                    (own, serde_json::Value::Bool(true))
                }),
        })
    }

    pub(crate) fn worktree_days(&self) -> u32 {
        self.worktrees.view().inactive.days
    }

    pub(crate) fn worktrees_view(&self) -> WorktreeSettingsView {
        self.worktrees.view()
    }

    pub(crate) fn source_control_view(&self) -> SourceControlView {
        self.source_control.view()
    }

    pub(crate) fn issues_view(&self) -> IssueSettingsView {
        self.issues.view()
    }

    pub(crate) fn permissions_page_view(&self) -> PermissionSettingsView {
        self.thread_permissions.view()
    }

    pub(crate) fn agent_switches_view(&self) -> AgentSwitchesView {
        self.agent_switches.view()
    }

    pub(crate) fn threads_view(&self) -> ThreadSettingsView {
        self.threads.view()
    }
}

/// The composer starts new threads on these, so it reads them again.
fn new_thread_defaults(setting: &ScopedSetting) -> Option<Effect> {
    matches!(
        setting,
        ScopedSetting::Key(
            SettingKey::ChatDefaultAccess
                | SettingKey::ChatDefaultAgent
                | SettingKey::ChatDefaultThreadMode
        ) | ScopedSetting::Agent(_)
    )
    .then_some(Effect::LoadNewThreadDefaults)
}

/// `effects`, plus a fresh read of who has settings of their own when `reload`:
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
    fn tailscale_https_says_the_name_it_is_on_for_or_why_it_is_off() {
        let phone = |status: ot_api::TailscaleStatus| PhoneAccess {
            tailscale: Some(status),
            ..PhoneAccess::default()
        };
        let mut up = ot_api::TailscaleStatus::of(TailscaleState::Up);
        up.https_name = Some("mac.tail1234.ts.net".to_owned());
        let (text, tone, _) = tailscale_https_text(&phone(up.clone())).expect("a row");
        assert_eq!(text, "On for mac.tail1234.ts.net");
        assert_eq!(tone, Tone::Success);

        up.https_name = None;
        up.https_off = Some("HTTPS is not enabled for your tailnet".to_owned());
        let (text, _, note) = tailscale_https_text(&phone(up)).expect("a row");
        assert_eq!(
            (text.as_str(), note.as_str()),
            ("Off", "HTTPS is not enabled for your tailnet")
        );

        let missing = ot_api::TailscaleStatus::of(TailscaleState::NotInstalled);
        let (text, _, note) = tailscale_https_text(&phone(missing)).expect("a row");
        assert_eq!(text, "Off");
        assert!(note.contains("not found"), "{note}");
        assert!(tailscale_https_text(&PhoneAccess::default()).is_none());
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
        screen.update(Event::OverridesLoaded(ot_client::SettingsOverrides {
            projects: Vec::new(),
            repositories: vec![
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
            ],
        }));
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
            [
                Effect::Ping,
                Effect::LoadPermissions,
                Effect::LoadKeepAwake,
                Effect::LoadPower {
                    delay: Duration::ZERO,
                    generation: 1
                },
            ]
        );
        assert_eq!(open(&mut screen, SettingsPage::Appearance), []);
        assert_eq!(
            open(&mut screen, SettingsPage::Terminal),
            [Effect::LoadTerminalSettings]
        );
        assert_eq!(open(&mut screen, SettingsPage::Dictation), []);
        assert_eq!(
            open(&mut screen, SettingsPage::AgentClis),
            [
                Effect::LoadAgents,
                Effect::LoadUsageConsent,
                Effect::LoadUsageSources,
                Effect::LoadAgentSwitches {
                    scope: SettingsScope::Global
                },
                Effect::LoadSettingsOverrides,
                Effect::ConnectSettingsEnvironments,
            ]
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
            open(&mut screen, SettingsPage::Devices),
            [
                Effect::LoadDevicesStatus,
                Effect::LoadAgentsUseDevices,
                Effect::LoadDeviceSources,
                Effect::LoadSshAliases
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
                Effect::ConnectSettingsEnvironments,
            ]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::Automations),
            [
                Effect::LoadWake,
                Effect::LoadAutomationLimit,
                Effect::LoadWebhookRelay,
                Effect::LoadAutomationWorktrees {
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
                Effect::ConnectSettingsEnvironments,
            ]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::Issues),
            [
                Effect::LoadIssueSettings {
                    scope: ot_client::domain::SettingsScope::Global
                },
                Effect::LoadSettingsOverrides,
                Effect::ConnectSettingsEnvironments,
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
        let opened = open(&mut screen, SettingsPage::PairedDevices);
        assert_eq!(
            opened[..3],
            [
                Effect::LoadDevices {
                    delay: Duration::ZERO,
                    generation: 0
                },
                Effect::LoadPhoneAccess,
                Effect::LoadRelay
            ]
        );
        // And it starts watching for devices that ask to be let in.
        assert!(
            matches!(
                opened[3..],
                [Effect::LoadOffers, Effect::LoadAccessRequests { delay, .. }] if delay.is_zero()
            ),
            "{opened:?}"
        );
        // Refresh reloads the page on show, nothing else, and starts a new watch (the old one
        // stops at its next answer).
        let refreshed = screen.update(Event::Refresh);
        assert_eq!(refreshed[..3], opened[..3]);
        assert!(matches!(
            refreshed[3..],
            [Effect::LoadOffers, Effect::LoadAccessRequests { .. }]
        ));
        assert_ne!(refreshed[4], opened[4]);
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
    fn the_window_coming_to_the_front_rereads_the_permissions_general_shows() {
        let focused = |screen: &mut SettingsScreen| screen.update(Event::WindowFocused);
        let general = || Event::Opened {
            page: SettingsPage::General,
        };
        let mut screen = online();
        assert_eq!(focused(&mut screen), [], "Devices shows no permissions");

        screen.update(general());
        assert_eq!(focused(&mut screen), [Effect::LoadPermissions]);

        // The request reads the status itself.
        screen.update(Event::PermissionsLoaded(vec![screen_recording(
            PermissionState::NotGranted,
        )]));
        screen.update(Event::ScreenRecordingAskTapped);
        assert_eq!(focused(&mut screen), [], "a request is in progress");
        screen.update(Event::ScreenRecordingAsked(screen_recording(
            PermissionState::NotGranted,
        )));

        // Back from the macOS prompt: the grant shows without a restart.
        assert_eq!(focused(&mut screen), [Effect::LoadPermissions]);
        screen.update(Event::PermissionsLoaded(vec![screen_recording(
            PermissionState::Granted,
        )]));
        let row = view(&screen).permissions.expect("shown").screen_recording;
        assert!(row.granted && !row.offer_restart);

        screen.set_online(false);
        assert_eq!(focused(&mut screen), [], "offline");
        screen.set_online(true);

        screen.update(Event::Left);
        assert_eq!(focused(&mut screen), [], "Settings is not on screen");

        screen.update(general());
        screen.set_pairing_unavailable(Some("a paired device".to_owned()));
        assert_eq!(focused(&mut screen), [], "a phone shows no permissions");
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

    fn keep_awake(enabled: bool, active: bool, error: Option<&str>) -> KeepAwakeSetting {
        KeepAwakeSetting {
            during_turns: true,
            enabled,
            supported: true,
            active,
            error: error.map(str::to_owned),
        }
    }

    #[test]
    fn keep_awake_is_off_until_turned_on_and_is_busy_until_the_daemon_answers() {
        let mut screen = online();
        let before = view(&screen).keep_awake.expect("shown");
        assert!(!before.can_change && !before.enabled && before.status == "Checking…");
        assert_eq!(screen.update(Event::KeepAwakeTapped { enabled: true }), []);

        screen.update(Event::KeepAwakeLoaded(keep_awake(false, false, None)));
        let off = view(&screen).keep_awake.expect("shown");
        assert!(off.can_change && !off.enabled && off.status == "Off");
        assert_eq!(off.title, "Keep this Mac awake");
        for said in ["battery", "anyone nearby", "lid", "administrator"] {
            assert!(off.explanation.contains(said), "{said}");
        }

        assert_eq!(
            screen.update(Event::KeepAwakeTapped { enabled: true }),
            [Effect::SetKeepAwake { enabled: true }]
        );
        let busy = view(&screen).keep_awake.expect("shown");
        assert!(busy.busy && !busy.can_change && busy.status == "Turning on…");
        assert_eq!(screen.update(Event::KeepAwakeTapped { enabled: true }), []);

        screen.update(Event::KeepAwakeChanged(keep_awake(true, true, None)));
        let on = view(&screen).keep_awake.expect("shown");
        assert!(on.enabled && on.can_change && !on.busy && on.error.is_none());
        assert_eq!((on.status.as_str(), on.tone), ("On", Tone::Success));
    }

    #[test]
    fn keep_awake_shows_a_failed_start_and_a_refused_change_and_reads_again() {
        let mut screen = online();
        screen.update(Event::KeepAwakeLoaded(keep_awake(
            true,
            false,
            Some("cannot start caffeinate"),
        )));
        let broken = view(&screen).keep_awake.expect("shown");
        assert!(broken.enabled && broken.can_change);
        assert_eq!(
            (broken.status.as_str(), broken.tone),
            ("On, but not working", Tone::Danger)
        );
        assert_eq!(broken.error.as_deref(), Some("cannot start caffeinate"));

        screen.update(Event::KeepAwakeTapped { enabled: false });
        let effects = screen.update(Event::KeepAwakeChangeFailed {
            message: Some("not allowed".to_owned()),
        });
        assert_eq!(effects, [Effect::LoadKeepAwake]);
        // The read that follows does not hide why the change was refused.
        screen.update(Event::KeepAwakeLoaded(keep_awake(true, true, None)));
        let refused = view(&screen).keep_awake.expect("shown");
        assert!(!refused.busy && refused.enabled);
        assert_eq!(refused.error.as_deref(), Some("not allowed"));

        // Opening the page again starts clean.
        open(&mut screen, SettingsPage::General);
        assert_eq!(view(&screen).keep_awake.expect("shown").error, None);
    }

    #[test]
    fn keep_awake_is_disabled_offline_and_off_macos_and_hidden_on_a_phone() {
        let mut screen = online();
        screen.update(Event::KeepAwakeLoaded(keep_awake(false, false, None)));
        screen.update(Event::KeepAwakeTapped { enabled: true });
        screen.set_online(false);
        let offline = view(&screen).keep_awake.expect("shown");
        assert!(!offline.can_change && !offline.busy);
        assert_eq!(
            offline.change_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );

        let mut elsewhere = online();
        elsewhere.update(Event::KeepAwakeLoaded(KeepAwakeSetting::default()));
        assert!(view(&elsewhere).keep_awake.is_none());
        assert_eq!(
            elsewhere.update(Event::KeepAwakeTapped { enabled: true }),
            []
        );

        let mut phone = online();
        phone.set_pairing_unavailable(Some("This app is a phone".to_owned()));
        assert!(view(&phone).keep_awake.is_none());
        let effects = open(&mut phone, SettingsPage::General);
        assert!(!effects.contains(&Effect::LoadKeepAwake));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadPower { .. }))
        );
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
    fn every_page_is_listed_in_six_groups_in_order() {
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
                    vec![
                        "General",
                        "Appearance",
                        "Terminal",
                        "Dictation",
                        "SnapShots",
                        "Import"
                    ]
                ),
                (
                    "Agents",
                    vec![
                        "Agent CLIs",
                        "Models",
                        "MCP & Skills",
                        "Browser",
                        "Devices",
                        "Connected agents"
                    ]
                ),
                (
                    "Repositories",
                    vec!["Worktrees", "Source control", "Issues", "Permissions"]
                ),
                ("Automation", vec!["Automations", "Threads"]),
                ("Access", vec!["Paired devices", "Machines", "Secrets"]),
                ("Data", vec!["Storage", "Updates", "Diagnostics"]),
            ]
        );
        // `ALL` is the groups' pages run together, so a flat list reads in the same order.
        let flat: Vec<_> = SettingsGroup::ALL
            .into_iter()
            .flat_map(SettingsGroup::pages)
            .collect();
        let listed: Vec<_> = SettingsPage::ALL
            .into_iter()
            .filter(|page| page.listed_as() == *page)
            .collect();
        assert_eq!(flat, listed);
        assert_eq!(SettingsPage::ALL[0], SettingsPage::default());
    }

    #[test]
    fn snap_shots_is_listed_only_where_windows_can_be_captured() {
        let listed = |available| {
            let mut screen = SettingsScreen::new("/tmp/otd.sock".to_owned(), None);
            screen.set_snap_shots(available);
            let view = screen.view(("", Tone::Neutral, None));
            let grouped: Vec<_> = view.groups.into_iter().flat_map(|g| g.pages).collect();
            assert_eq!(grouped, view.pages);
            view.pages.iter().any(|e| e.page == SettingsPage::SnapShots)
        };
        assert!(listed(true));
        assert!(!listed(false));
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
    fn the_scope_chosen_on_one_page_is_shown_on_the_next_until_it_is_deleted() {
        let project = ot_client::ProjectSummary {
            project: ot_client::domain::Project {
                id: ot_client::domain::ProjectId::new_v7(),
                name: "Apex".to_owned(),
                description: None,
                abbreviation: None,
                color: ot_client::domain::project_color_for("Apex"),
                avatar_version: None,
                title_style: None,
                commit_instructions: None,
                created_at: ot_client::domain::UnixMillis(1),
                updated_at: ot_client::domain::UnixMillis(1),
                pinned_at: None,
                archived_at: None,
            },
            repository_ids: Vec::new(),
            plan_count: 0,
            activity: ot_client::PlanActivity::default(),
        };
        let scope = SettingsScope::Project(project.project.id);
        let key = crate::settings_scope::scope_key(scope);
        let loaded = |projects| {
            let mut catalog = crate::catalog::Catalog::default();
            catalog.update(crate::catalog::Event::Loaded {
                projects,
                repositories: Vec::new(),
            });
            catalog
        };
        let mut screen = SettingsScreen::new("/tmp/otd.sock".to_owned(), None);
        screen.set_online(true);
        screen.set_catalog(&loaded(vec![project]));
        open(&mut screen, SettingsPage::Issues);
        assert_eq!(
            screen.choose_scope(&key),
            [Effect::LoadIssueSettings { scope }]
        );
        assert_eq!(screen.choose_scope("junk"), []);
        // Through a page with no scope bar, to each of the others.
        open(&mut screen, SettingsPage::General);
        assert_eq!(screen.choose_scope("all"), [], "no scope bar here");
        for page in [
            SettingsPage::Worktrees,
            SettingsPage::SourceControl,
            SettingsPage::Permissions,
            SettingsPage::Issues,
        ] {
            open(&mut screen, page);
            assert_eq!(screen.page_scope(), Some(scope), "{page:?}");
        }
        assert_eq!(
            screen
                .view(("", Tone::Neutral, None))
                .issues
                .scope_selected_label,
            "Apex"
        );
        // Deleted while on show: every page goes back to All repositories.
        screen.set_catalog(&loaded(Vec::new()));
        for page in [SettingsPage::Issues, SettingsPage::Worktrees] {
            open(&mut screen, page);
            assert_eq!(screen.page_scope(), Some(SettingsScope::Global), "{page:?}");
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
            ("scheduled-worktrees", SettingsPage::Automations),
            ("scheduled-runs", SettingsPage::Automations),
            ("worktrees", SettingsPage::Worktrees),
            ("source-control", SettingsPage::SourceControl),
            ("issues", SettingsPage::Issues),
            ("connected-agents", SettingsPage::ConnectedAgents),
            ("devices", SettingsPage::Devices),
            ("paired-devices", SettingsPage::PairedDevices),
            ("1password", SettingsPage::Secrets),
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
        screen.set_snap_shots(true);
        open(&mut screen, SettingsPage::Mcp);
        let view = view(&screen);
        assert_eq!(view.page, SettingsPage::Mcp);
        let pages: Vec<_> = view.pages.iter().map(|e| e.page).collect();
        let listed: Vec<_> = SettingsPage::ALL
            .into_iter()
            .filter(|page| page.listed_as() == *page)
            .collect();
        assert_eq!(pages, listed);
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
        open(&mut screen, SettingsPage::PairedDevices);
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
        let effects = open(&mut screen, SettingsPage::PairedDevices);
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

    fn linked(name: &str) -> ot_client::LinkedMachine {
        ot_client::LinkedMachine {
            name: name.to_owned(),
            addresses: vec!["100.64.0.7:7420".to_owned()],
            route: ot_client::EndpointKind::Tailscale,
            scopes: Some(ot_client::domain::DeviceScopes::FULL),
            linked_at: ot_client::domain::UnixMillis(1),
            last_seen_at: None,
        }
    }

    #[test]
    fn the_machines_page_lists_what_is_linked_and_manages_it() {
        let mut screen = online();
        let effects = open(&mut screen, SettingsPage::Machines);
        let Some(Effect::LoadMachines { generation, .. }) = effects.first().cloned() else {
            panic!("opening Machines reads the links: {effects:?}");
        };
        assert!(view(&screen).machines.rows.is_empty());
        assert!(view(&screen).machines.can_manage);
        // A machine linked by hand says its access is not known.
        let mut by_hand = linked("old");
        by_hand.scopes = None;
        assert_eq!(
            screen.update(Event::MachinesLoaded {
                generation,
                machines: vec![linked("studio"), by_hand],
                pending: vec![],
            }),
            []
        );
        let rows = view(&screen).machines.rows;
        assert_eq!(
            rows.iter()
                .map(|r| (r.name.as_str(), r.route.as_str(), r.access.as_str()))
                .collect::<Vec<_>>(),
            [
                ("studio", "Tailscale", "Full"),
                ("old", "Tailscale", "Not known")
            ]
        );

        // Renaming, unlinking and linking go to the daemon; a bad name never does.
        assert_eq!(
            screen.update(Event::RenameMachineTapped {
                name: "studio".to_owned(),
                new_name: "../x".to_owned(),
            }),
            []
        );
        assert!(view(&screen).machines.error.is_some());
        assert_eq!(
            screen.update(Event::RenameMachineTapped {
                name: "studio".to_owned(),
                new_name: "mini".to_owned(),
            }),
            [Effect::RenameMachine {
                name: "studio".to_owned(),
                new_name: "mini".to_owned(),
            }]
        );
        assert_eq!(
            screen.update(Event::UnlinkMachineTapped {
                name: "nowhere".to_owned()
            }),
            []
        );
        assert_eq!(
            screen.update(Event::UnlinkMachineTapped {
                name: "studio".to_owned()
            }),
            [Effect::UnlinkMachine {
                name: "studio".to_owned()
            }]
        );
        assert_eq!(
            screen.update(Event::RequestLinkTapped {
                address: " 100.64.0.9:7420 ".to_owned(),
                name: String::new(),
            }),
            [Effect::RequestMachineLink {
                address: "100.64.0.9:7420".to_owned(),
                name: None,
            }]
        );
        // Whatever finished, the list is read again.
        let [Effect::LoadMachines { .. }] = screen
            .update(Event::MachineActionDone {
                notice: "Unlinked studio.".to_owned(),
            })
            .as_slice()
        else {
            panic!("the list is read again");
        };
        assert_eq!(
            view(&screen).machines.notice.as_deref(),
            Some("Unlinked studio.")
        );
    }

    #[test]
    fn a_link_waiting_for_its_code_is_watched_until_it_settles() {
        let mut screen = online();
        let effects = open(&mut screen, SettingsPage::Machines);
        let Some(Effect::LoadMachines { generation, .. }) = effects.first().cloned() else {
            panic!("{effects:?}");
        };
        let waiting = ot_client::PendingLink {
            id: "1".to_owned(),
            address: "100.64.0.9:7420".to_owned(),
            code: "ABCD-EFGH".to_owned(),
            fingerprint: "ab".repeat(32),
            expires_at: ot_client::domain::UnixMillis(5),
            state: ot_client::LinkState::Waiting,
        };
        let again = screen.update(Event::MachinesLoaded {
            generation,
            machines: vec![],
            pending: vec![waiting.clone()],
        });
        assert!(
            matches!(again.as_slice(), [Effect::LoadMachines { delay, .. }] if !delay.is_zero())
        );
        let pending = view(&screen).machines.pending;
        assert_eq!(
            (pending[0].status, pending[0].code.as_str()),
            (LinkStatus::Waiting, "ABCD-EFGH")
        );
        // Approved: it is listed and the watch ends.
        let done = ot_client::PendingLink {
            state: ot_client::LinkState::Linked {
                machine: "mini".to_owned(),
            },
            ..waiting
        };
        assert_eq!(
            screen.update(Event::MachinesLoaded {
                generation,
                machines: vec![linked("mini")],
                pending: vec![done],
            }),
            []
        );
        assert_eq!(
            view(&screen).machines.pending[0].message.as_deref(),
            Some("Linked as mini.")
        );
        // Leaving the page stops a stale answer from starting another poll.
        open(&mut screen, SettingsPage::PairedDevices);
        assert_eq!(
            screen.update(Event::MachinesLoaded {
                generation,
                machines: vec![],
                pending: vec![],
            }),
            []
        );
    }

    #[test]
    fn a_device_without_admin_cannot_manage_machines() {
        let mut screen = online();
        let effects = open(&mut screen, SettingsPage::Machines);
        let Some(Effect::LoadMachines { generation, .. }) = effects.first().cloned() else {
            panic!("{effects:?}");
        };
        screen.update(Event::MachinesUnavailable {
            generation,
            message: "method not found".to_owned(),
        });
        assert!(!view(&screen).machines.can_manage);
        assert_eq!(
            screen.update(Event::LinkMachineTapped {
                target: "ot-pair://x".to_owned(),
                name: String::new(),
            }),
            []
        );
    }

    #[test]
    fn a_code_that_arrives_after_leaving_devices_is_not_polled() {
        let mut screen = online();
        open(&mut screen, SettingsPage::PairedDevices);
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
            scopes: DevicePreset::Full.scopes(),
        }
    }

    #[test]
    fn a_device_preset_is_picked_when_pairing_and_changed_later() {
        let mut screen = online();
        screen.update(Event::PairingAccessChosen(DevicePreset::ReadOnly));
        assert_eq!(
            screen.update(Event::PairTapped),
            [Effect::BeginPairing {
                preset: DevicePreset::ReadOnly
            }]
        );
        let phone = device("iPhone");
        let id = phone.id;
        screen.update(Event::DevicesLoaded {
            generation: 0,
            devices: vec![phone.clone()],
        });
        let row = &view(&screen).devices[0];
        assert_eq!(row.access, "Full");
        assert_eq!(row.preset, Some(DevicePreset::Full));
        assert_eq!(
            screen.update(Event::DeviceAccessChosen {
                device_id: id,
                preset: DevicePreset::Standard
            }),
            [Effect::SetDeviceAccess {
                device_id: id,
                preset: DevicePreset::Standard
            }]
        );
        let mut changed = phone;
        changed.scopes = DevicePreset::Standard.scopes();
        screen.update(Event::DeviceAccessChanged(changed));
        assert_eq!(view(&screen).devices[0].access, "Standard");
    }

    #[test]
    fn the_environment_and_a_device_are_renamed_and_the_star_is_saved() {
        let mut screen = online();
        screen.set_environment_prefs("remote:abc".to_owned(), Default::default());
        let mut catalog = crate::catalog::Catalog::default();
        catalog.update(crate::catalog::Event::EnvironmentLoaded {
            environment: ot_client::Environment {
                name: "Studio".to_owned(),
                host_name: "Studio".to_owned(),
            },
        });
        screen.set_catalog(&catalog);
        let shown = view(&screen).environment;
        assert_eq!(shown.as_ref().map(|e| e.name.as_str()), Some("Studio"));
        assert!(shown.is_some_and(|e| !e.favorite));
        assert_eq!(
            screen.update(Event::RenameEnvironmentTapped {
                name: "  Mac mini ".to_owned()
            }),
            [Effect::RenameEnvironment {
                name: Some("Mac mini".to_owned())
            }]
        );
        // Empty goes back to the host's name; a name too long is refused here.
        assert_eq!(
            screen.update(Event::RenameEnvironmentTapped {
                name: " ".to_owned()
            }),
            [Effect::RenameEnvironment { name: None }]
        );
        assert!(
            screen
                .update(Event::RenameEnvironmentTapped {
                    name: "x".repeat(200)
                })
                .is_empty()
        );
        assert!(view(&screen).devices_error.is_some());

        let phone = device("iPhone");
        let id = phone.id;
        screen.update(Event::DevicesLoaded {
            generation: 0,
            devices: vec![phone.clone()],
        });
        assert!(view(&screen).devices[0].can_rename);
        assert_eq!(
            screen.update(Event::RenameDeviceTapped {
                device_id: id,
                name: " Kitchen iPad ".to_owned()
            }),
            [Effect::RenameDevice {
                device_id: id,
                name: "Kitchen iPad".to_owned()
            }]
        );
        let mut renamed = phone;
        renamed.name = "Kitchen iPad".to_owned();
        screen.update(Event::DeviceRenamed(renamed));
        assert_eq!(view(&screen).devices[0].name, "Kitchen iPad");

        let saved = screen.update(Event::FavoriteToggled);
        let [Effect::SaveEnvironmentPrefs { prefs }] = saved.as_slice() else {
            panic!("no save: {saved:?}");
        };
        assert!(prefs.is_favorite("remote:abc"));
        assert!(view(&screen).environment.is_some_and(|e| e.favorite));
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
            page: SettingsPage::PairedDevices,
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

        assert_eq!(
            screen.update(Event::PairTapped),
            [Effect::BeginPairing {
                preset: DevicePreset::Full
            }]
        );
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
        assert_eq!(
            effects,
            [Effect::BeginPairing {
                preset: DevicePreset::Full
            }]
        );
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
        assert_eq!(
            screen.update(Event::PairTapped),
            [Effect::BeginPairing {
                preset: DevicePreset::Full
            }]
        );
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
                page: SettingsPage::PairedDevices
            }),
            [
                Effect::LoadDevices {
                    delay: Duration::ZERO,
                    generation: 0
                },
                Effect::LoadOffers,
                // A phone with `admin` may approve: it asks, and stops if refused.
                Effect::LoadAccessRequests {
                    delay: Duration::ZERO,
                    generation: 2
                }
            ]
        );
        // The section is read-only there: the daemon refuses MCP writes from a phone.
        assert!(!view(&phone_app).mcp.can_change);
    }

    fn waiting(id: &str, name: &str, code: &str) -> ot_client::AccessRequest {
        ot_client::AccessRequest {
            id: id.to_owned(),
            name: name.to_owned(),
            code: code.to_owned(),
            created_at: ot_client::domain::UnixMillis(0),
            expires_at: ot_client::domain::UnixMillis(600_000),
            fingerprint: "cd".repeat(32),
        }
    }

    #[test]
    fn a_device_that_asks_is_shown_with_its_code_and_approved_by_it() {
        let mut screen = online();
        let opened = screen.update(Event::Opened {
            page: SettingsPage::PairedDevices,
        });
        let Some(Effect::LoadAccessRequests { generation, .. }) = opened.last().cloned() else {
            panic!("no watch started: {opened:?}");
        };
        // A stale answer changes nothing.
        screen.update(Event::RequestsLoaded {
            generation: generation - 1,
            requests: vec![waiting("r0", "old", "AAAA-AAAA")],
        });
        assert!(view(&screen).access_requests.is_empty());

        // The answer is shown, and the watch asks again after the poll interval.
        let again = screen.update(Event::RequestsLoaded {
            generation,
            requests: vec![waiting("r1", "new iPad", "ABCD-EFGH")],
        });
        assert!(matches!(
            again.as_slice(),
            [Effect::LoadAccessRequests { delay, .. }] if !delay.is_zero()
        ));
        let shown = view(&screen).access_requests;
        assert_eq!(shown.len(), 1);
        assert_eq!(
            (shown[0].name.as_str(), shown[0].code.as_str()),
            ("new iPad", "ABCD-EFGH")
        );
        assert_eq!(shown[0].fingerprint, "cdcd cdcd cdcd cdcd");

        // Approving sends the code of the request it names, and nothing for an unknown one.
        assert_eq!(
            screen.update(Event::ApproveRequestTapped {
                request_id: "nope".to_owned(),
                preset: DevicePreset::Standard
            }),
            []
        );
        assert_eq!(
            screen.update(Event::ApproveRequestTapped {
                request_id: "r1".to_owned(),
                preset: DevicePreset::ReadOnly
            }),
            [Effect::ApproveAccess {
                code: "ABCD-EFGH".to_owned(),
                preset: DevicePreset::ReadOnly
            }]
        );
        screen.update(Event::RequestApproved(Device {
            id: ot_client::domain::DeviceId::new_v7(),
            name: "new iPad".to_owned(),
            created_at: ot_client::domain::UnixMillis(0),
            last_seen_at: None,
            scopes: DevicePreset::ReadOnly.scopes(),
        }));
        assert!(view(&screen).access_requests.is_empty());
        assert_eq!(
            view(&screen).devices_notice.as_deref(),
            Some("Let new iPad in as Read-only.")
        );
        assert_eq!(view(&screen).devices.len(), 1);
    }

    #[test]
    fn linked_machines_are_offered_ticked_and_answered_together() {
        let mut screen = online();
        let opened = screen.update(Event::Opened {
            page: SettingsPage::PairedDevices,
        });
        assert!(opened.contains(&Effect::LoadOffers), "{opened:?}");
        let offer = |name: &str| ot_client::MachineOffer {
            name: name.to_owned(),
            addresses: vec!["10.0.0.2:7421".to_owned()],
        };
        screen.update(Event::OffersLoaded(vec![offer("studio"), offer("attic")]));
        assert!(view(&screen).machine_offers.iter().all(|o| o.selected));
        screen.update(Event::OfferToggled {
            name: "attic".to_owned(),
        });
        // A reload keeps the user's tick.
        screen.update(Event::OffersLoaded(vec![offer("studio"), offer("attic")]));
        assert_eq!(
            screen.update(Event::AcceptOffersTapped),
            [Effect::AcceptOffers {
                names: vec!["studio".to_owned()]
            }]
        );
        // Nothing is sent twice while it waits.
        assert_eq!(screen.update(Event::AcceptOffersTapped), []);
        assert_eq!(
            screen.update(Event::OffersAnswered {
                notice: Some("Connected to 1 more machine.".to_owned()),
                error: None
            }),
            [Effect::LoadOffers]
        );
        assert_eq!(
            screen.update(Event::DeclineOffersTapped),
            [Effect::DeclineOffers {
                names: vec!["studio".to_owned(), "attic".to_owned()]
            }]
        );
    }

    #[test]
    fn a_device_without_admin_sees_no_requests_and_the_watch_ends() {
        let mut screen = online();
        let opened = screen.update(Event::Opened {
            page: SettingsPage::PairedDevices,
        });
        let Some(Effect::LoadAccessRequests { generation, .. }) = opened.last().cloned() else {
            panic!("no watch started: {opened:?}");
        };
        assert_eq!(screen.update(Event::RequestsUnavailable { generation }), []);
        assert!(view(&screen).access_requests.is_empty());
        // Leaving the page stops a watch that is still running.
        screen.update(Event::Left);
        assert_eq!(
            screen.update(Event::RequestsLoaded {
                generation,
                requests: vec![waiting("r1", "x", "ABCD-EFGH")]
            }),
            []
        );
        assert!(view(&screen).access_requests.is_empty());
    }

    #[test]
    fn update_asks_the_daemon_once_and_reads_the_list_again_when_it_is_done() {
        use crate::agents::tests::status;
        use ot_client::domain::{AgentUpdateResult, LoginStatus};
        let mut screen = online();
        let mut claude = status("claude", true, LoginStatus::Authenticated);
        claude.update_command = Some("claude update".to_owned());
        screen.update(Event::AgentsLoaded(vec![
            claude,
            status("codex", true, LoginStatus::Authenticated),
        ]));
        assert_eq!(
            screen.update(Event::UpdateAgentTapped {
                driver: "codex".to_owned()
            }),
            [],
            "no command: nothing to run"
        );
        assert_eq!(
            screen.update(Event::UpdateAgentTapped {
                driver: "claude".to_owned()
            }),
            [Effect::UpdateAgent {
                driver: "claude".to_owned()
            }]
        );
        assert!(view(&screen).agents[0].updating);
        assert_eq!(
            screen.update(Event::UpdateAgentTapped {
                driver: "claude".to_owned()
            }),
            [],
            "once at a time"
        );
        let effects = screen.update(Event::AgentUpdated(AgentUpdateResult {
            id: "claude".to_owned(),
            ok: true,
            command: "claude update".to_owned(),
            output: String::new(),
            version_before: Some("2.1.3 (Claude Code)".to_owned()),
            version_after: Some("2.1.9 (Claude Code)".to_owned()),
        }));
        assert!(effects.contains(&Effect::LoadAgents), "{effects:?}");
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::Toast(t) if t.0.title == "Claude updated to 2.1.9"))
        );
        assert!(!view(&screen).agents[0].updating);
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

#[cfg(test)]
mod connection_test_tests {
    use ot_client::{Attempt, Cause, Stage};

    use super::*;

    fn view(screen: &SettingsScreen) -> SettingsView {
        screen.view(("", Tone::Neutral, None))
    }

    #[test]
    fn test_connection_is_for_a_remote_source_and_shows_each_stage() {
        let mut screen = SettingsScreen::new("a:1".to_owned(), None);
        assert!(
            view(&screen).connection_test.is_none(),
            "this Mac has no such row"
        );
        assert!(screen.update(Event::TestConnectionTapped).is_empty());

        screen.set_pairing_unavailable(Some("Pair from the Mac".to_owned()));
        assert_eq!(view(&screen).connection_test.map(|t| t.busy), Some(false));
        assert_eq!(
            screen.update(Event::TestConnectionTapped),
            [Effect::TestConnection]
        );
        assert!(view(&screen).connection_test.is_some_and(|t| t.busy));
        assert!(
            screen.update(Event::TestConnectionTapped).is_empty(),
            "one at a time"
        );

        let mut attempt = Attempt::new("a:1");
        attempt.passed(Stage::Resolve, std::time::Duration::from_millis(1));
        attempt.failed(
            Stage::Connect,
            std::time::Duration::from_millis(2),
            Cause::Unreachable,
            "Connection refused",
        );
        screen.update(Event::ConnectionTested(vec![attempt]));
        let test = view(&screen).connection_test.expect("shown");
        assert!(!test.busy);
        assert_eq!(test.tone, Tone::Danger);
        assert!(
            test.summary
                .is_some_and(|s| s.contains("nothing answered at a:1"))
        );
        assert!(
            test.lines.iter().any(|l| l.contains("Connect: failed")),
            "{:?}",
            test.lines
        );
    }
}
