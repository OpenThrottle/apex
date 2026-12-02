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
//! appears. Paired devices are listed with a revoke button. Only what the daemon exposes is shown:
//! it has no model-cache status call, so the only hint of the embedding model is how the last
//! search was answered.
//!
//! Settings is split into pages (OT plan a276701b), [`SettingsPage`]: General (connection, search,
//! offline cache and dictation), Agents, Worktrees, Source control, MCP Servers and Devices (phone access and
//! pairing). The page is part of the route; this screen keeps the one on show so that opening or
//! refreshing a page loads only what that page shows, and so the pairing poll runs only while
//! Devices is showing. The Worktrees (OT plan 4ae66d2c) and MCP servers sections are sub-models of
//! this screen, [`WorktreesSettings`] and [`McpSettings`]. See [`crate::worktree_settings`].

use std::collections::BTreeSet;
use std::time::Duration;

use ot_client::domain::{AgentStatus, Device, DeviceId, SearchMode};
use ot_client::{PairingInvite, PhoneAccess, PhoneAccessUpdate};

use crate::agents::{self, AgentRowView};
use crate::common::{OFFLINE_REASON, Tone};
use crate::dictation_model::DictationModelView;
use crate::dictation_settings::{self, DictationSettingsView};
use crate::effect::Effect;
use crate::mcp_settings::{self, McpSettings, McpSettingsView};
use crate::source_control::{self, SourceControl, SourceControlInput, SourceControlView};
use crate::worktree_settings::{self, WorktreeSettingsView, WorktreesSettings};

/// One page of Settings. The order of [`SettingsPage::ALL`] is the order both UIs list them in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SettingsPage {
    /// Connection, search, the offline cache and dictation: what opening Settings shows.
    #[default]
    General,
    /// The agent CLIs: versions, login and the billed account.
    Agents,
    /// Where worktrees go, how their branches are named and when they are cleaned up.
    Worktrees,
    /// The version control systems, forges and pull request defaults.
    SourceControl,
    /// The MCP servers agent runs can use.
    Mcp,
    /// Phone access, pairing and the paired devices.
    Devices,
}

impl SettingsPage {
    /// Every page, in the order they are listed.
    pub const ALL: [Self; 6] = [
        Self::General,
        Self::Agents,
        Self::Worktrees,
        Self::SourceControl,
        Self::Mcp,
        Self::Devices,
    ];

    /// The page's name, as the sidebar and the page's title show it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Agents => "Agents",
            Self::Worktrees => "Worktrees",
            Self::SourceControl => "Source control",
            Self::Mcp => "MCP Servers",
            Self::Devices => "Devices",
        }
    }

    /// The entries to list, with `selected` marked.
    #[must_use]
    pub fn entries(selected: Self) -> Vec<SettingsPageEntry> {
        Self::ALL
            .into_iter()
            .map(|page| SettingsPageEntry {
                page,
                label: page.label().to_owned(),
                selected: page == selected,
            })
            .collect()
    }
}

/// A page of Settings as a list shows it: the sidebar's sub-items under Settings, a narrow
/// layout's page picker and the phone's index list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsPageEntry {
    pub page: SettingsPage,
    pub label: String,
    /// It is the page on show.
    pub selected: bool,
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
    /// Something in the Worktrees section.
    Worktrees(worktree_settings::Event),
    /// Something in the MCP servers section.
    Mcp(mcp_settings::Event),
    /// Something in the Source control section.
    SourceControl(source_control::Event),
    /// The agent CLIs arrived.
    AgentsLoaded(Vec<AgentStatus>),
    /// They could not be read; `None` when the daemon is simply unreachable.
    AgentsFailed {
        message: Option<String>,
    },
    /// "Refresh" was tapped in the Agents section.
    RefreshAgentsTapped,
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
    /// until a search has run: the daemon has no model-cache status call.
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
    /// The MCP servers agent runs can use: what is on, where, and how to add and manage them.
    pub mcp: McpSettingsView,
    /// Dictation: the speech model, its download, and how dictation has been used (see
    /// [`crate::dictation_settings`]).
    pub dictation: DictationSettingsView,
    /// A section to scroll to, when another screen sent the user to it.
    pub reveal: Option<SettingsReveal>,
    /// Settings › Composer: the live Markdown editor is on (the app fills it from the composer's
    /// preferences; change it with `Intent::SetLiveMarkdown`).
    pub live_markdown: bool,
    /// The switch's label: "Live Markdown".
    pub live_markdown_label: String,
    /// What the switch does, under its label.
    pub live_markdown_description: String,
}

/// A request to scroll Settings to one section. `token` changes with every request, so a UI scrolls
/// once per request, and again when the same section is asked for a second time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsReveal {
    /// The section's id, such as [`dictation_settings::ANCHOR`].
    pub anchor: String,
    pub token: u64,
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
    worktrees: WorktreesSettings,
    source_control: SourceControl,
    mcp: McpSettings,
    /// The devices there were when the code was made: a new one means the code was used.
    baseline: BTreeSet<DeviceId>,
    busy: bool,
    poll_generation: u64,
    error: Option<String>,
    notice: Option<String>,
    /// `None` until `agents.list` has answered.
    agents: Option<Vec<AgentStatus>>,
    agents_refreshing: bool,
    agents_error: Option<String>,
    /// A dictation engine is configured.
    dictation_available: bool,
    /// The speech model, as the app's `DictationModel` last reported it.
    dictation_model: DictationModelView,
    /// How dictation has been used, one line, for debugging: sessions, outcomes, words and how
    /// often dictated text was edited before sending.
    dictation_usage: Option<String>,
    reveal: Option<SettingsReveal>,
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
            worktrees: WorktreesSettings::new(),
            source_control: SourceControl::new(),
            mcp: McpSettings::new(),
            baseline: BTreeSet::new(),
            busy: false,
            poll_generation: 0,
            error: None,
            notice: None,
            agents: None,
            agents_refreshing: false,
            agents_error: None,
            dictation_available: false,
            dictation_model: DictationModelView::default(),
            dictation_usage: None,
            reveal: None,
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
        let token = self.reveal.as_ref().map_or(1, |r| r.token + 1);
        self.reveal = Some(SettingsReveal {
            anchor: anchor.to_owned(),
            token,
        });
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
        effects.extend(self.worktrees.set_catalog(catalog));
        effects
    }

    /// A repository's screen opened: it shows its MCP servers, so read them.
    pub(crate) fn mcp_opened_for_repository(&mut self) -> Vec<Effect> {
        self.mcp.opened_for_repository()
    }

    /// The MCP block of a repository's screen.
    pub(crate) fn mcp_repository_view(
        &self,
        repository: ot_client::domain::RepositoryId,
    ) -> mcp_settings::McpRepositoryView {
        self.mcp.repository_view(repository)
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.worktrees.set_online(online);
        self.source_control.set_online(online);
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
                self.page = page;
                self.showing = true;
                self.load_page()
            }
            Event::Left => {
                self.showing = false;
                self.poll_generation += 1;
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
            Event::Worktrees(event) => self.worktrees.update(event),
            Event::SourceControl(event) => self.source_control.update(event),
            Event::Mcp(event) => self.mcp.update(event),
            Event::AgentsLoaded(agents) => {
                self.agents = Some(agents);
                self.agents_refreshing = false;
                self.agents_error = None;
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
                vec![Effect::LoadAgents]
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
            SettingsPage::General => vec![Effect::Ping],
            SettingsPage::Agents => vec![Effect::LoadAgents],
            SettingsPage::Worktrees => self.worktrees.update(worktree_settings::Event::Opened),
            // Reading it asks the forge CLIs what they are, so it waits until the page opens.
            SettingsPage::SourceControl => self
                .source_control
                .update(source_control::Event::Input(SourceControlInput::Open)),
            SettingsPage::Mcp => self.mcp.update(mcp_settings::Event::Opened),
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
            agents: self.agents.as_deref().map_or_else(Vec::new, agents::rows),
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
            mcp: self.mcp.view(),
            dictation: dictation_settings::view(
                self.dictation_available,
                self.dictation_model.clone(),
                self.dictation_usage.clone(),
            ),
            reveal: self.reveal.clone(),
            live_markdown: true,
            live_markdown_label: "Live Markdown".to_owned(),
            live_markdown_description: "Style Markdown as you type, continue lists and quotes on \
                Return, and turn pasted chat links into chips. Off, the composer is a plain text \
                field. Either way the message sent is the same Markdown."
                .to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(screen: &mut SettingsScreen, page: SettingsPage) -> Vec<Effect> {
        screen.update(Event::Opened { page })
    }

    #[test]
    fn each_page_loads_only_what_it_shows_and_only_when_online() {
        let mut screen = SettingsScreen::new("/tmp/otd.sock".to_owned(), None);
        assert_eq!(open(&mut screen, SettingsPage::General), []);
        screen.set_online(true);
        assert_eq!(open(&mut screen, SettingsPage::General), [Effect::Ping]);
        assert_eq!(
            open(&mut screen, SettingsPage::Agents),
            [Effect::LoadAgents]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::Worktrees),
            [Effect::LoadWorktreeSettings {
                scope: ot_client::domain::SettingsScope::Global
            }]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::SourceControl),
            [Effect::LoadSourceControl {
                scope: ot_client::domain::SettingsScope::Global,
                refresh: false
            }]
        );
        assert_eq!(
            open(&mut screen, SettingsPage::Mcp),
            [Effect::LoadMcpServers]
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
        open(&mut screen, SettingsPage::Agents);
        assert_eq!(screen.update(Event::Refresh), [Effect::LoadAgents]);
    }

    #[test]
    fn the_view_lists_every_page_with_the_one_on_show_selected() {
        let fresh = SettingsScreen::new("/tmp/otd.sock".to_owned(), None);
        assert_eq!(view(&fresh).page, SettingsPage::General);
        let mut screen = online();
        open(&mut screen, SettingsPage::Mcp);
        let view = view(&screen);
        assert_eq!(view.page, SettingsPage::Mcp);
        let labels: Vec<_> = view.pages.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "General",
                "Agents",
                "Worktrees",
                "Source control",
                "MCP Servers",
                "Devices"
            ]
        );
        let selected: Vec<_> = view.pages.iter().filter(|e| e.selected).collect();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].page, SettingsPage::Mcp);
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
        open(&mut screen, SettingsPage::Agents);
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
        assert!(v.agents[1].fix.is_some());

        assert_eq!(
            screen.update(Event::RefreshAgentsTapped),
            [Effect::LoadAgents]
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

        screen.set_online(false);
        let v = view(&screen);
        assert!(!v.can_refresh_agents);
        assert_eq!(
            v.refresh_agents_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
    }
}
