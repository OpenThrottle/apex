//! Settings › Browser (plan 01a25310): where the dedicated browser profile lives, which
//! browser is installed, and the two things to do with it: open it in a visible window to sign in to a
//! site, and clear it. A sub-model of the settings screen, built like [`crate::local_models_settings`].
//!
//! The folder is the global `browser.location` setting, `~/.openthrottle/browser` unless changed, and
//! is drawn like the worktrees and repositories folders beside it. `otd` never reads cookies or
//! tokens out of the profile: this model only ever sees where it is and whether a browser runs on it.
//!
//! "Clear profile" asks first ([`BrowserConfirmView`]), since it signs the user out everywhere in the
//! profile; the daemon refuses it while the browser runs, and so does this model's `can_clear`.
//! No installed browser is a normal state (`installed` is none), shown with what to install.
//!
//! **Pages** (plan 01a27bad): the Browser pane's page defaults, the global settings
//! `browser.pageZoom`, `browser.pageColorScheme`, `browser.newWindowTarget` and
//! `browser.searchEngine` ([`crate::browser_pages`]). Each row is a choice saved as soon as it is
//! picked; a custom search engine is typed and saved with "Save", and the daemon's reason for
//! refusing it is shown under the row.

use ot_client::domain::{
    NewWindowTarget, OpenedLinkTarget, PAGE_ZOOM_LEVELS, PageColorScheme, RECORDING_FRAME_RATES,
    SEARCH_PRESETS, SearchEngine, SettingKey, check_search_template,
};
use std::collections::HashMap;

use ot_client::domain::BrowserProfileId;
use ot_client::{
    BrowserImportSites, BrowserImportSource, BrowserImported, BrowserOpened, BrowserProfile,
    BrowserStatus, SettingEntry,
};
use serde_json::Value;

use crate::browser_pages::{PageDefaults, zoom_label};
use crate::client::{BrowserProfileChange, ClientFailure};
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::sign_in_import::{BrowserImportView, ImportSheet};
use crate::worktree_settings::{
    WorktreeField, WorktreeFieldInfo, WorktreeSourceKind, WorktreeTextView,
};

/// The section's id: what a deep link scrolls to.
pub const ANCHOR: &str = "settings-browser";

/// What the section is for, under its title.
const EXPLANATION: &str = "Browser profiles of their own, kept apart from your everyday browser. Sign in to the sites agents should be able to use, then quit the browser: the sign-ins stay in the profile's folder, on this Mac.";

/// What the Profiles group is for.
const PROFILES_EXPLANATION: &str = "Each profile keeps its own sign-ins. Threads use the default profile unless they pick another beside their Browser switch; loop runs always use the default.";

/// Why the default profile cannot be deleted.
const DEFAULT_DELETE_REASON: &str = "Make another profile the default first.";

/// What to say when no browser is installed.
pub const NOT_INSTALLED: &str =
    "No Chromium-based browser found. Install Google Chrome, Chromium, Microsoft Edge or Brave.";

/// Why "Clear profile" waits for the browser to quit.
const RUNNING_REASON: &str = "Quit the browser first: it is running on this profile.";

/// What the user did in the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserInput {
    /// Read it again.
    Refresh,
    /// The folder box was committed. Empty means the default.
    LocationCommitted { text: String },
    /// "Reset": back to the default folder.
    ResetLocation,
    /// A profile's "Sign in": open it in a visible window.
    Open { id: String },
    /// A profile's "Clear": ask first.
    RequestClear { id: String },
    /// A profile's "Delete": ask first.
    RequestDelete { id: String },
    /// The question was dismissed.
    CancelConfirm,
    /// The question was accepted: clear or delete the profile.
    Confirm,
    /// "Add profile" with the typed name.
    AddProfile { name: String },
    /// A profile's "Rename": its name becomes a field.
    StartRename { id: String },
    /// The rename field was dismissed.
    CancelRename,
    /// The rename field was committed.
    Rename { id: String, name: String },
    /// A profile's "Make default".
    MakeDefault { id: String },
    /// Open the Import sign-ins sheet for a profile (plan 01a27bad-f70c).
    OpenImport { id: String },
    /// Close it.
    CloseImport,
    /// Pick the source: a [`crate::BrowserImportSourceView::key`].
    ChooseImportSource { key: String },
    /// Narrow its sites down.
    SetImportSearch { text: String },
    /// Tick or untick a site.
    ToggleImportSite { host: String },
    /// Copy the ticked sites' sign-ins.
    StartImport,
    /// A site was typed into the allowed-sites box and added (Enter or "Add").
    SiteAdded { text: String },
    /// A site was taken off the allowed-sites list.
    SiteRemoved { site: String },
    /// A page default was picked: `id` is the option's ([`BrowserChoiceView::id`]). The search
    /// row's `custom` shows the address field, saved with [`BrowserInput::SaveCustomSearch`].
    ChoosePageOption { row: BrowserPageRow, id: String },
    /// The custom search engine's field changed.
    SetCustomSearch { text: String },
    /// Save the typed custom search engine.
    SaveCustomSearch,
}

/// A row of the Pages group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BrowserPageRow {
    Zoom,
    ColorScheme,
    NewWindow,
    Search,
    /// Where a page opened from outside the app lands (plan 01a27bad).
    OpenedLinks,
    /// Where a thread agent's new tab shows (plan 01a27bad).
    AgentTabs,
    /// A recording's frames a second (plan 01a27bad).
    RecordingFrameRate,
    /// Whether a recording draws key presses and clicks into its frames.
    RecordingInput,
}

/// The Agent tabs row's options: [`BrowserChoiceView::id`]s.
pub const AGENT_TABS_FLOAT: &str = "float";
pub const AGENT_TABS_PANE: &str = "pane";

/// The Recording input row's options: [`BrowserChoiceView::id`]s.
pub const RECORDING_INPUT_SHOWN: &str = "shown";
pub const RECORDING_INPUT_HIDDEN: &str = "hidden";

impl BrowserPageRow {
    const fn key(self) -> SettingKey {
        match self {
            Self::Zoom => SettingKey::BrowserPageZoom,
            Self::ColorScheme => SettingKey::BrowserPageColorScheme,
            Self::NewWindow => SettingKey::BrowserNewWindowTarget,
            Self::Search => SettingKey::BrowserSearchEngine,
            Self::OpenedLinks => SettingKey::BrowserOpenedLinkTarget,
            Self::AgentTabs => SettingKey::BrowserAgentTabsFloat,
            Self::RecordingFrameRate => SettingKey::BrowserRecordingFrameRate,
            Self::RecordingInput => SettingKey::BrowserRecordingShowInput,
        }
    }
}

/// The search row's option that shows the custom address field.
pub const CUSTOM_SEARCH: &str = "custom";

/// What can happen to the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The page was opened or refreshed.
    Shown,
    Input(BrowserInput),
    Loaded(BrowserStatus),
    LoadFailed(ClientFailure),
    /// The folder was saved; this is how the browser stands now.
    Saved(BrowserStatus),
    SaveFailed(ClientFailure),
    /// The profiles were read, each with whether its browser runs.
    ProfilesLoaded {
        profiles: Vec<BrowserProfile>,
        running: Vec<(BrowserProfileId, bool)>,
    },
    ProfilesLoadFailed(ClientFailure),
    /// A profile was added, renamed, made the default or deleted; this is how they stand now.
    ProfilesChanged {
        profiles: Vec<BrowserProfile>,
        running: Vec<(BrowserProfileId, bool)>,
    },
    ProfileChangeFailed(ClientFailure),
    /// A profile's browser window was opened.
    BrowserOpened {
        id: BrowserProfileId,
        opened: BrowserOpened,
    },
    OpenFailed(ClientFailure),
    /// A profile was cleared.
    Cleared {
        id: BrowserProfileId,
        status: BrowserStatus,
    },
    ClearFailed(ClientFailure),
    /// The allowed sites were saved; this is how the browser stands now.
    SitesSaved(BrowserStatus),
    SitesSaveFailed(ClientFailure),
    /// The page defaults were read, one entry per key of [`crate::browser_pages::PAGE_KEYS`].
    PagesLoaded(Vec<SettingEntry>),
    PagesLoadFailed(ClientFailure),
    /// A page default was saved.
    PageWritten(SettingEntry),
    PageWriteFailed {
        key: SettingKey,
        failure: ClientFailure,
    },
    /// The browsers sign-ins can be imported from were read.
    ImportSourcesLoaded(Vec<BrowserImportSource>),
    ImportSourcesFailed(ClientFailure),
    /// A source's sites were read; `key` is the source's.
    ImportSitesLoaded {
        key: String,
        sites: BrowserImportSites,
    },
    ImportSitesFailed {
        key: String,
        failure: ClientFailure,
    },
    /// An import into `profile` finished.
    Imported {
        profile: BrowserProfileId,
        imported: BrowserImported,
    },
    ImportFailed(ClientFailure),
}

/// One option of a Pages row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// A row of the Pages group: a label, what it does, and its options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserChoiceRowView {
    pub row: BrowserPageRow,
    pub label: String,
    pub help: String,
    pub options: Vec<BrowserChoiceView>,
    /// This row is being saved.
    pub busy: bool,
    /// Why the daemon refused the last change.
    pub error: Option<String>,
}

/// The custom search engine's field, while Custom is picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserCustomSearchView {
    pub text: String,
    pub placeholder: String,
    pub help: String,
    pub save_label: String,
    /// The text is an http or https address with `%s` that is not the one saved.
    pub can_save: bool,
    /// Why the text cannot be saved, once typed.
    pub problem: Option<String>,
}

/// The Pages group: the Browser pane's page defaults. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserPagesView {
    pub title: String,
    pub explanation: String,
    /// The settings have been read.
    pub loaded: bool,
    pub zoom: BrowserChoiceRowView,
    pub color_scheme: BrowserChoiceRowView,
    pub new_window: BrowserChoiceRowView,
    pub search: BrowserChoiceRowView,
    pub custom_search: Option<BrowserCustomSearchView>,
    /// Where a page opened from outside the app lands: a Browser page, or the focused thread's
    /// Browser pane.
    pub opened_links: BrowserChoiceRowView,
    /// Where a thread agent's new tab shows: floating over the chat, or in the Browser pane.
    pub agent_tabs: BrowserChoiceRowView,
    /// The frame rate a recording of a tab is made at.
    pub recording_frame_rate: BrowserChoiceRowView,
    /// Whether a recording draws key presses and clicks into its frames.
    pub recording_input: BrowserChoiceRowView,
    /// The rows can be changed: online, read and nothing is saving.
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// One browser profile in the Profiles group. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserProfileRowView {
    pub id: String,
    pub name: String,
    /// The folder on disk (`~` expanded).
    pub folder: String,
    pub is_default: bool,
    /// "Default", beside the name of the default profile.
    pub default_badge: Option<String>,
    pub running: bool,
    /// "Running" or "Not running"; empty until known.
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
    /// The name is a field being edited.
    pub renaming: bool,
    pub delete_label: String,
    pub can_delete: bool,
    pub delete_reason: Option<String>,
    /// "Make default"; `None` on the default profile.
    pub make_default_label: Option<String>,
    pub can_make_default: bool,
    /// "Import sign-ins…": copy some sites' sign-ins from another browser into this profile.
    pub import_label: String,
    pub can_import: bool,
    pub import_reason: Option<String>,
}

/// The Profiles group: every profile, and a box to add one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserProfilesView {
    pub title: String,
    pub explanation: String,
    /// The profiles have been read.
    pub loaded: bool,
    pub rows: Vec<BrowserProfileRowView>,
    pub add_placeholder: String,
    pub add_label: String,
    pub can_add: bool,
    pub disabled_reason: Option<String>,
    /// Why the daemon refused the last add or rename.
    pub error: Option<String>,
}

/// The "clear the profile?" or "delete the profile?" question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserConfirmView {
    pub heading: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

/// What to say about the allowed sites: what an empty list means.
const SITES_DESCRIPTION: &str = "Agents can open only these sites, and their subdomains: claude.ai also allows www.claude.ai. An empty list allows any site.";

/// The allowed-sites list, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserSitesView {
    pub label: String,
    pub description: String,
    /// The hosts, in the order they were added.
    pub sites: Vec<String>,
    /// Said under an empty list: "Any site is allowed."
    pub empty_note: String,
    pub placeholder: String,
    pub add_label: String,
    pub remove_label: String,
    /// The list can be changed: online, loaded and nothing is saving.
    pub can_edit: bool,
    pub disabled_reason: Option<String>,
    /// Why the last entry was refused.
    pub error: Option<String>,
}

/// The section, ready to draw. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserSettingsView {
    /// The section's id ([`ANCHOR`]).
    pub anchor: String,
    pub title: String,
    pub explanation: String,
    /// The first read has arrived.
    pub loaded: bool,
    /// Where the original profile lives, drawn like the folder rows beside it.
    pub location: WorktreeTextView,
    /// The browser profiles, each with what can be done to it.
    pub profiles: BrowserProfilesView,
    /// The sites an agent's browser may open.
    pub sites: BrowserSitesView,
    /// The Browser pane's page defaults.
    pub pages: BrowserPagesView,
    /// The folder on disk (`~` expanded), once known: "where the profile lives".
    pub folder: Option<String>,
    /// A Chromium-family browser is installed.
    pub installed: bool,
    /// "Google Chrome", "Not installed", "Running".
    pub status_label: String,
    pub status_tone: Tone,
    /// The browser's path, or what to install.
    pub detail: String,
    /// Asked before a profile is cleared or deleted; `None` when nothing is pending.
    pub confirm: Option<BrowserConfirmView>,
    /// The Import sign-ins sheet, while it is open.
    pub import: Option<BrowserImportView>,
    /// A change, open or clear is in flight.
    pub busy: bool,
    /// What the last action did.
    pub notice: Option<String>,
    pub error: Option<String>,
}

/// What a question asks to do to a profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    Clear(BrowserProfileId),
    Delete(BrowserProfileId),
}

impl Pending {
    const fn id(self) -> BrowserProfileId {
        match self {
            Self::Clear(id) | Self::Delete(id) => id,
        }
    }
}

/// The state behind [`BrowserSettingsView`].
#[derive(Debug, Default)]
pub struct BrowserSettings {
    online: bool,
    status: Option<BrowserStatus>,
    busy: bool,
    /// The question being asked.
    confirming: Option<Pending>,
    /// The profiles, once read.
    profiles: Option<Vec<BrowserProfile>>,
    /// Whether each profile's browser runs, as last read.
    running: HashMap<BrowserProfileId, bool>,
    /// The profile whose name is a field.
    renaming: Option<BrowserProfileId>,
    /// Why the daemon refused the last add, rename, default or delete.
    profile_error: Option<String>,
    /// The folder text the daemon refused, to leave in the box beside its error.
    rejected: Option<String>,
    location_error: Option<String>,
    sites_error: Option<String>,
    notice: Option<String>,
    error: Option<String>,
    /// The page defaults, once read.
    pages: Option<PageDefaults>,
    /// The page default being saved.
    page_writing: Option<SettingKey>,
    /// The daemon's reason for refusing a page default, by its key.
    page_error: Option<(SettingKey, String)>,
    /// Reading the page defaults failed.
    pages_error: Option<String>,
    /// Custom is picked in the search row: its field shows.
    custom_search: bool,
    custom_search_text: String,
    /// The Import sign-ins sheet, while it is open.
    import: Option<ImportSheet>,
}

impl BrowserSettings {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.busy = false;
            self.confirming = None;
            self.renaming = None;
            self.page_writing = None;
        }
    }

    /// The page defaults as read, or the built-in ones before.
    #[must_use]
    pub fn page_defaults(&self) -> Option<&PageDefaults> {
        self.pages.as_ref()
    }

    fn can_change_pages(&self) -> bool {
        self.online && self.pages.is_some() && self.page_writing.is_none()
    }

    fn write_page(&mut self, key: SettingKey, value: Value) -> Vec<Effect> {
        if !self.can_change_pages() {
            return Vec::new();
        }
        self.page_writing = Some(key);
        self.page_error = None;
        vec![Effect::WriteBrowserPageSetting { key, value }]
    }

    fn choose_page_option(&mut self, row: BrowserPageRow, id: &str) -> Vec<Effect> {
        let value = match row {
            BrowserPageRow::Zoom => match id.parse::<u16>() {
                Ok(zoom) if PAGE_ZOOM_LEVELS.contains(&zoom) => Value::from(zoom),
                _ => return Vec::new(),
            },
            BrowserPageRow::ColorScheme => match PageColorScheme::parse(id) {
                Some(scheme) => Value::String(scheme.as_str().to_owned()),
                None => return Vec::new(),
            },
            BrowserPageRow::NewWindow => match NewWindowTarget::parse(id) {
                Some(target) => Value::String(target.as_str().to_owned()),
                None => return Vec::new(),
            },
            BrowserPageRow::OpenedLinks => match OpenedLinkTarget::parse(id) {
                Some(target) => Value::String(target.as_str().to_owned()),
                None => return Vec::new(),
            },
            BrowserPageRow::AgentTabs => match id {
                AGENT_TABS_FLOAT => Value::Bool(true),
                AGENT_TABS_PANE => Value::Bool(false),
                _ => return Vec::new(),
            },
            BrowserPageRow::RecordingFrameRate => match id.parse::<u8>() {
                Ok(fps) if RECORDING_FRAME_RATES.contains(&fps) => Value::from(fps),
                _ => return Vec::new(),
            },
            BrowserPageRow::RecordingInput => match id {
                RECORDING_INPUT_SHOWN => Value::Bool(true),
                RECORDING_INPUT_HIDDEN => Value::Bool(false),
                _ => return Vec::new(),
            },
            BrowserPageRow::Search if id == CUSTOM_SEARCH => {
                self.custom_search = true;
                return Vec::new();
            }
            BrowserPageRow::Search => match SEARCH_PRESETS.iter().find(|p| p.id == id) {
                Some(preset) => {
                    self.custom_search = false;
                    Value::String(preset.id.to_owned())
                }
                None => return Vec::new(),
            },
        };
        self.write_page(row.key(), value)
    }

    /// Take a page default the daemon answered with.
    fn adopt_page(&mut self, entry: &SettingEntry) {
        let pages = self.pages.get_or_insert_with(PageDefaults::default);
        pages.apply(entry);
        if entry.key == SettingKey::BrowserSearchEngine {
            match &pages.search {
                SearchEngine::Custom(template) => {
                    self.custom_search = true;
                    self.custom_search_text.clone_from(template);
                }
                SearchEngine::Preset(_) => self.custom_search = false,
            }
        }
    }

    /// The browser on profile `id` runs, as last read.
    fn running(&self, id: BrowserProfileId) -> bool {
        self.running.get(&id).copied().unwrap_or(false)
    }

    fn profile(&self, id: BrowserProfileId) -> Option<&BrowserProfile> {
        self.profiles
            .as_ref()?
            .iter()
            .find(|profile| profile.id == id)
    }

    /// The profiles as read, sorted as the daemon sent them.
    #[must_use]
    pub fn profiles(&self) -> Option<&[BrowserProfile]> {
        self.profiles.as_deref()
    }

    fn adopt_profiles(
        &mut self,
        profiles: Vec<BrowserProfile>,
        running: Vec<(BrowserProfileId, bool)>,
    ) {
        self.running = running.into_iter().collect();
        if let Some(id) = self.renaming
            && !profiles.iter().any(|profile| profile.id == id)
        {
            self.renaming = None;
        }
        self.profiles = Some(profiles);
        // A question about a profile that is gone, or whose browser started, is moot.
        if let Some(pending) = self.confirming
            && (self.profile(pending.id()).is_none()
                || (matches!(pending, Pending::Clear(_)) && self.running(pending.id())))
        {
            self.confirming = None;
        }
    }

    fn change_profile(&mut self, change: BrowserProfileChange) -> Vec<Effect> {
        if !self.can_act() || self.profiles.is_none() {
            return Vec::new();
        }
        self.busy = true;
        self.notice = None;
        self.error = None;
        self.profile_error = None;
        vec![Effect::ChangeBrowserProfile { change }]
    }

    fn installed(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|status| status.installed.is_some())
    }

    fn can_act(&self) -> bool {
        self.online && self.status.is_some() && !self.busy
    }

    /// Take a fresh status of the default profile: what the daemon says wins over anything shown.
    fn adopt(&mut self, status: BrowserStatus) {
        if let Some(default) = self
            .profiles
            .as_ref()
            .and_then(|profiles| profiles.iter().find(|profile| profile.is_default))
        {
            let id = default.id;
            self.running.insert(id, status.running);
            if status.running && self.confirming == Some(Pending::Clear(id)) {
                self.confirming = None;
            }
        }
        self.status = Some(status);
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Shown => vec![
                Effect::LoadBrowser,
                Effect::LoadBrowserProfiles,
                Effect::LoadBrowserPages,
            ],
            Event::ProfilesLoaded { profiles, running } => {
                self.adopt_profiles(profiles, running);
                Vec::new()
            }
            Event::ProfilesLoadFailed(failure) => {
                if !failure.is_unreachable() {
                    self.profile_error = Some(failure.message);
                }
                Vec::new()
            }
            Event::ProfilesChanged { profiles, running } => {
                self.busy = false;
                self.renaming = None;
                self.profile_error = None;
                self.adopt_profiles(profiles, running);
                // The default may have changed, and with it what `browser.status` describes.
                vec![Effect::LoadBrowser]
            }
            Event::ProfileChangeFailed(failure) => {
                self.busy = false;
                self.profile_error = Some(failure.message);
                vec![Effect::LoadBrowserProfiles]
            }
            Event::PagesLoaded(entries) => {
                self.pages_error = None;
                for entry in &entries {
                    self.adopt_page(entry);
                }
                Vec::new()
            }
            Event::PagesLoadFailed(failure) => {
                if !failure.is_unreachable() {
                    self.pages_error = Some(failure.message);
                }
                Vec::new()
            }
            Event::PageWritten(entry) => {
                self.page_writing = None;
                self.page_error = None;
                self.adopt_page(&entry);
                Vec::new()
            }
            Event::PageWriteFailed { key, failure } => {
                self.page_writing = None;
                if !failure.is_unreachable() {
                    self.page_error = Some((key, failure.message));
                }
                Vec::new()
            }
            Event::Loaded(status) => {
                self.adopt(status);
                Vec::new()
            }
            Event::LoadFailed(failure) => {
                if !failure.is_unreachable() {
                    self.error = Some(failure.message);
                }
                Vec::new()
            }
            Event::Saved(status) => {
                self.busy = false;
                self.error = None;
                self.location_error = None;
                self.rejected = None;
                self.adopt(status);
                Vec::new()
            }
            Event::SaveFailed(failure) => {
                self.busy = false;
                self.location_error = Some(failure.message);
                // Show the real state again: the daemon kept the old folder.
                vec![Effect::LoadBrowser]
            }
            Event::BrowserOpened { id, opened } => {
                self.busy = false;
                self.error = None;
                self.notice = Some(
                    if opened.new_window {
                        "Opened a new window in the running browser."
                    } else {
                        "Browser opened. Sign in to a site, then quit the browser when you are done: agents can use it once it has quit."
                    }
                    .to_owned(),
                );
                self.running.insert(id, opened.status.running);
                if self.profile(id).is_some_and(|profile| profile.is_default) {
                    self.adopt(opened.status);
                }
                Vec::new()
            }
            Event::OpenFailed(failure) => {
                self.busy = false;
                self.notice = None;
                self.error = Some(failure.message);
                Vec::new()
            }
            Event::Cleared { id, status } => {
                self.busy = false;
                self.confirming = None;
                self.error = None;
                let name = self.profile(id).map_or_else(
                    || "browser".to_owned(),
                    |profile| format!("\u{201c}{}\u{201d}", profile.name),
                );
                self.notice = Some(format!(
                    "The {name} profile was cleared. You are signed out of every site in it."
                ));
                self.running.insert(id, status.running);
                if self.profile(id).is_some_and(|profile| profile.is_default) {
                    self.adopt(status);
                }
                Vec::new()
            }
            Event::ClearFailed(failure) => {
                self.busy = false;
                self.confirming = None;
                self.notice = None;
                self.error = Some(failure.message);
                // It may be running after all: read it again.
                vec![Effect::LoadBrowser, Effect::LoadBrowserProfiles]
            }
            Event::SitesSaved(status) => {
                self.busy = false;
                self.sites_error = None;
                self.adopt(status);
                Vec::new()
            }
            Event::SitesSaveFailed(failure) => {
                self.busy = false;
                self.sites_error = Some(failure.message);
                // Show the real list again: the daemon kept the old one.
                vec![Effect::LoadBrowser]
            }
            Event::ImportSourcesLoaded(sources) => self
                .import
                .as_mut()
                .map(|sheet| sheet.sources_loaded(sources))
                .unwrap_or_default(),
            Event::ImportSourcesFailed(failure) => {
                if let Some(sheet) = &mut self.import {
                    sheet.sources_failed(failure);
                }
                Vec::new()
            }
            Event::ImportSitesLoaded { key, sites } => {
                if let Some(sheet) = &mut self.import {
                    sheet.sites_loaded(&key, sites);
                }
                Vec::new()
            }
            Event::ImportSitesFailed { key, failure } => {
                if let Some(sheet) = &mut self.import {
                    sheet.sites_failed(&key, failure);
                }
                Vec::new()
            }
            Event::Imported { profile, imported } => {
                if let Some(sheet) = self
                    .import
                    .as_mut()
                    .filter(|sheet| sheet.profile == profile)
                {
                    sheet.imported(imported);
                }
                // The import starts the profile's browser when it was not running.
                vec![Effect::LoadBrowserProfiles]
            }
            Event::ImportFailed(failure) => {
                if let Some(sheet) = &mut self.import {
                    sheet.import_failed(failure);
                }
                vec![Effect::LoadBrowserProfiles]
            }
            Event::Input(input) => self.input(input),
        }
    }

    /// The stored allowed sites.
    fn sites(&self) -> Vec<String> {
        self.status
            .as_ref()
            .map(|status| status.allowed_sites.clone())
            .unwrap_or_default()
    }

    fn save_sites(&mut self, sites: Vec<String>) -> Vec<Effect> {
        self.busy = true;
        self.error = None;
        self.sites_error = None;
        vec![Effect::SaveBrowserSites { sites }]
    }

    fn input(&mut self, input: BrowserInput) -> Vec<Effect> {
        let parse = |id: &str| id.parse::<BrowserProfileId>().ok();
        match input {
            BrowserInput::Refresh => self.update(Event::Shown),
            BrowserInput::LocationCommitted { text } => {
                let text = text.trim();
                let stored = self
                    .status
                    .as_ref()
                    .and_then(|status| status.profile.stored.clone())
                    .unwrap_or_default();
                if !self.can_act() || (text == stored && self.rejected.is_none()) {
                    return Vec::new();
                }
                self.save_location((!text.is_empty()).then(|| text.to_owned()), text)
            }
            BrowserInput::ResetLocation => {
                let stored = self
                    .status
                    .as_ref()
                    .is_some_and(|status| status.profile.stored.is_some());
                if !self.can_act() || !stored {
                    return Vec::new();
                }
                self.save_location(None, "")
            }
            BrowserInput::Open { id } => {
                let Some(id) = parse(&id) else {
                    return Vec::new();
                };
                if !self.can_act() || !self.installed() || self.profile(id).is_none() {
                    return Vec::new();
                }
                self.busy = true;
                self.notice = None;
                self.error = None;
                vec![Effect::OpenBrowser { profile: id }]
            }
            BrowserInput::RequestClear { id } => {
                let Some(id) = parse(&id) else {
                    return Vec::new();
                };
                if self.can_act() && self.profile(id).is_some() && !self.running(id) {
                    self.confirming = Some(Pending::Clear(id));
                    self.notice = None;
                    self.error = None;
                }
                Vec::new()
            }
            BrowserInput::RequestDelete { id } => {
                let Some(id) = parse(&id) else {
                    return Vec::new();
                };
                if self.can_act() && self.profile(id).is_some_and(|profile| !profile.is_default) {
                    self.confirming = Some(Pending::Delete(id));
                    self.notice = None;
                    self.error = None;
                }
                Vec::new()
            }
            BrowserInput::CancelConfirm => {
                self.confirming = None;
                Vec::new()
            }
            BrowserInput::AddProfile { name } => {
                let name = name.trim();
                if name.is_empty() {
                    return Vec::new();
                }
                self.change_profile(BrowserProfileChange::Create {
                    name: name.to_owned(),
                })
            }
            BrowserInput::StartRename { id } => {
                let Some(id) = parse(&id) else {
                    return Vec::new();
                };
                if self.can_act() && self.profile(id).is_some() {
                    self.renaming = Some(id);
                    self.profile_error = None;
                }
                Vec::new()
            }
            BrowserInput::CancelRename => {
                self.renaming = None;
                Vec::new()
            }
            BrowserInput::Rename { id, name } => {
                let Some(id) = parse(&id) else {
                    return Vec::new();
                };
                let name = name.trim();
                let Some(profile) = self.profile(id) else {
                    return Vec::new();
                };
                if name.is_empty() || name == profile.name {
                    self.renaming = None;
                    return Vec::new();
                }
                self.change_profile(BrowserProfileChange::Rename {
                    id,
                    name: name.to_owned(),
                })
            }
            BrowserInput::MakeDefault { id } => {
                let Some(id) = parse(&id) else {
                    return Vec::new();
                };
                if self.profile(id).is_none_or(|profile| profile.is_default) {
                    return Vec::new();
                }
                self.change_profile(BrowserProfileChange::SetDefault { id })
            }
            BrowserInput::SiteAdded { text } => {
                if !self.can_act() {
                    return Vec::new();
                }
                if text.trim().is_empty() {
                    return Vec::new();
                }
                match ot_client::domain::normalize_site(&text) {
                    Err(why) => {
                        self.sites_error = Some(format!("\"{}\" {why}", text.trim()));
                        Vec::new()
                    }
                    Ok(site) => {
                        let mut sites = self.sites();
                        if sites.contains(&site) {
                            self.sites_error = None;
                            return Vec::new();
                        }
                        sites.push(site);
                        self.save_sites(sites)
                    }
                }
            }
            BrowserInput::SiteRemoved { site } => {
                let mut sites = self.sites();
                if !self.can_act() || !sites.contains(&site) {
                    return Vec::new();
                }
                sites.retain(|kept| *kept != site);
                self.save_sites(sites)
            }
            BrowserInput::ChoosePageOption { row, id } => self.choose_page_option(row, &id),
            BrowserInput::OpenImport { id } => {
                let Some(id) = parse(&id) else {
                    return Vec::new();
                };
                if !self.can_act() || !self.installed() || self.profile(id).is_none() {
                    return Vec::new();
                }
                let (sheet, effects) = ImportSheet::open(id);
                self.import = Some(sheet);
                self.notice = None;
                self.error = None;
                effects
            }
            BrowserInput::CloseImport => {
                // Closing mid-import leaves the copy running in otd; its answer is dropped.
                self.import = None;
                Vec::new()
            }
            BrowserInput::ChooseImportSource { key } => self
                .import
                .as_mut()
                .map(|sheet| sheet.choose(&key))
                .unwrap_or_default(),
            BrowserInput::SetImportSearch { text } => {
                if let Some(sheet) = &mut self.import {
                    sheet.set_search(text);
                }
                Vec::new()
            }
            BrowserInput::ToggleImportSite { host } => {
                if let Some(sheet) = &mut self.import {
                    sheet.toggle(&host);
                }
                Vec::new()
            }
            BrowserInput::StartImport => {
                let online = self.online;
                self.import
                    .as_mut()
                    .map(|sheet| sheet.start(online))
                    .unwrap_or_default()
            }
            BrowserInput::SetCustomSearch { text } => {
                self.custom_search_text = text;
                if self
                    .page_error
                    .as_ref()
                    .is_some_and(|(key, _)| *key == SettingKey::BrowserSearchEngine)
                {
                    self.page_error = None;
                }
                Vec::new()
            }
            BrowserInput::SaveCustomSearch => {
                let text = self.custom_search_text.trim().to_owned();
                if check_search_template(&text).is_err() {
                    return Vec::new();
                }
                self.write_page(SettingKey::BrowserSearchEngine, Value::String(text))
            }
            BrowserInput::Confirm => {
                let Some(pending) = self.confirming.take() else {
                    return Vec::new();
                };
                if !self.can_act() {
                    return Vec::new();
                }
                match pending {
                    Pending::Clear(id) if !self.running(id) => {
                        self.busy = true;
                        vec![Effect::ClearBrowserProfile { profile: id }]
                    }
                    Pending::Clear(_) => Vec::new(),
                    Pending::Delete(id) => self.change_profile(BrowserProfileChange::Delete { id }),
                }
            }
        }
    }

    fn save_location(&mut self, value: Option<String>, typed: &str) -> Vec<Effect> {
        self.busy = true;
        self.error = None;
        self.location_error = None;
        self.rejected = (!typed.is_empty()).then(|| typed.to_owned());
        vec![Effect::SaveBrowserLocation { value }]
    }

    #[must_use]
    pub fn view(&self) -> BrowserSettingsView {
        let status = self.status.as_ref();
        let can_change = self.online && status.is_some() && !self.busy;
        // `browser.location` is the original profile's folder, whichever profile is the default.
        let original = self
            .profiles
            .as_ref()
            .and_then(|profiles| profiles.iter().find(|profile| profile.original));
        let original_location = original
            .map(|profile| &profile.location)
            .or_else(|| status.map(|status| &status.profile));
        let stored = original_location.and_then(|location| location.stored.clone());
        let own = stored.is_some();
        let (label, description) = match original {
            Some(profile) if self.profiles.as_ref().is_some_and(|all| all.len() > 1) => (
                format!("\u{201c}{}\u{201d} profile folder", profile.name),
                format!("Folder of the \u{201c}{}\u{201d} profile, the first one, which holds its sign-ins. Existing sign-ins stay in the old folder. Leave empty to use the default.", profile.name),
            ),
            _ => (
                "Browser profile".to_owned(),
                "Folder of the browser profile that holds your sign-ins. Existing sign-ins stay in the old folder. Leave empty to use the default.".to_owned(),
            ),
        };
        let location = WorktreeTextView {
            info: WorktreeFieldInfo {
                field: WorktreeField::BrowserLocation,
                label,
                description,
                source: if own {
                    WorktreeSourceKind::Own
                } else {
                    WorktreeSourceKind::Default
                },
                source_label: if own { "Changed from the default" } else { "" }.to_owned(),
                can_reset: can_change && own,
                reset_label: "Reset".to_owned(),
                enabled: can_change,
                error: self.location_error.clone(),
            },
            value: stored.unwrap_or_default(),
            placeholder: original_location.map_or_else(
                || ot_client::domain::DEFAULT_BROWSER_ROOT.to_owned(),
                |location| location.default.clone(),
            ),
            rejected_value: self
                .rejected
                .clone()
                .filter(|_| self.location_error.is_some()),
        };

        let installed = status.and_then(|status| status.installed.as_ref());
        let (status_label, status_tone, detail) = match (status, installed) {
            (None, _) => ("Checking…".to_owned(), Tone::Neutral, String::new()),
            (Some(_), None) => (
                "Not installed".to_owned(),
                Tone::Warning,
                NOT_INSTALLED.to_owned(),
            ),
            (Some(_), Some(browser)) => (
                browser.name.clone(),
                Tone::Neutral,
                format!("Opens with {}.", browser.path),
            ),
        };

        let offline = (!self.online).then(|| OFFLINE_REASON.to_owned());
        let folder = status.map(|status| status.profile.folder.clone());

        let sites = BrowserSitesView {
            label: "Allowed sites".to_owned(),
            description: SITES_DESCRIPTION.to_owned(),
            sites: self.sites(),
            empty_note: "Any site is allowed.".to_owned(),
            placeholder: "example.com".to_owned(),
            add_label: "Add".to_owned(),
            remove_label: "Remove".to_owned(),
            can_edit: can_change,
            disabled_reason: offline.clone(),
            error: self.sites_error.clone(),
        };

        BrowserSettingsView {
            anchor: ANCHOR.to_owned(),
            title: "Browser".to_owned(),
            explanation: EXPLANATION.to_owned(),
            loaded: status.is_some(),
            location,
            profiles: self.profiles_view(),
            sites,
            pages: self.pages_view(),
            confirm: self.confirm_view(),
            import: self.import.as_ref().and_then(|sheet| {
                let profile = self.profile(sheet.profile)?;
                Some(sheet.view(&profile.name, self.online))
            }),
            folder,
            installed: installed.is_some(),
            status_label,
            status_tone,
            detail,
            busy: self.busy,
            notice: self.notice.clone(),
            error: self.error.clone(),
        }
    }
}

impl BrowserSettings {
    fn confirm_view(&self) -> Option<BrowserConfirmView> {
        let pending = self.confirming?;
        let profile = self.profile(pending.id())?;
        let name = &profile.name;
        let folder = &profile.location.folder;
        Some(match pending {
            Pending::Clear(_) => BrowserConfirmView {
                heading: format!("Clear the \u{201c}{name}\u{201d} profile?"),
                message: format!(
                    "This signs you out of every site in the profile at {folder} and deletes its cookies, history and saved data. It cannot be undone."
                ),
                confirm_label: "Clear profile".to_owned(),
                cancel_label: "Cancel".to_owned(),
            },
            Pending::Delete(_) => BrowserConfirmView {
                heading: format!("Delete the \u{201c}{name}\u{201d} profile?"),
                message: format!(
                    "This quits its browser, deletes {folder} with every sign-in in it, and forgets the profile. Threads that use it switch to the default profile. It cannot be undone."
                ),
                confirm_label: "Delete profile".to_owned(),
                cancel_label: "Cancel".to_owned(),
            },
        })
    }

    fn profiles_view(&self) -> BrowserProfilesView {
        let offline = (!self.online).then(|| OFFLINE_REASON.to_owned());
        let ready = self.can_act() && self.profiles.is_some();
        let missing = self.status.is_some() && !self.installed();
        let rows = self
            .profiles
            .iter()
            .flatten()
            .map(|profile| {
                let id = profile.id;
                let running = self.running(id);
                let known = self.running.contains_key(&id);
                let sign_in_reason = offline
                    .clone()
                    .or_else(|| missing.then(|| NOT_INSTALLED.to_owned()));
                let clear_reason = offline
                    .clone()
                    .or_else(|| running.then(|| RUNNING_REASON.to_owned()));
                // Sign-ins are copied into the profile's own browser, so one must be installed.
                let sign_in_reason_for_import = offline
                    .clone()
                    .or_else(|| missing.then(|| NOT_INSTALLED.to_owned()));
                let delete_reason = offline
                    .clone()
                    .or_else(|| profile.is_default.then(|| DEFAULT_DELETE_REASON.to_owned()));
                BrowserProfileRowView {
                    id: id.to_string(),
                    name: profile.name.clone(),
                    folder: profile.location.folder.clone(),
                    is_default: profile.is_default,
                    default_badge: profile.is_default.then(|| "Default".to_owned()),
                    running,
                    status_label: match (known, running) {
                        (false, _) => String::new(),
                        (true, true) => "Running".to_owned(),
                        (true, false) => "Not running".to_owned(),
                    },
                    status_tone: if running {
                        Tone::Success
                    } else {
                        Tone::Neutral
                    },
                    sign_in_label: "Sign in".to_owned(),
                    can_sign_in: ready && sign_in_reason.is_none(),
                    sign_in_reason,
                    clear_label: "Clear".to_owned(),
                    can_clear: ready && clear_reason.is_none(),
                    clear_reason,
                    rename_label: "Rename".to_owned(),
                    can_rename: ready,
                    renaming: self.renaming == Some(id),
                    delete_label: "Delete".to_owned(),
                    can_delete: ready && delete_reason.is_none(),
                    delete_reason,
                    make_default_label: (!profile.is_default).then(|| "Make default".to_owned()),
                    can_make_default: ready && !profile.is_default,
                    import_label: "Import sign-ins…".to_owned(),
                    can_import: ready && sign_in_reason_for_import.is_none(),
                    import_reason: sign_in_reason_for_import,
                }
            })
            .collect();
        BrowserProfilesView {
            title: "Profiles".to_owned(),
            explanation: PROFILES_EXPLANATION.to_owned(),
            loaded: self.profiles.is_some(),
            rows,
            add_placeholder: "Profile name, such as Work".to_owned(),
            add_label: "Add profile".to_owned(),
            can_add: ready,
            disabled_reason: offline,
            error: self.profile_error.clone(),
        }
    }

    fn pages_view(&self) -> BrowserPagesView {
        let pages = self.pages.clone().unwrap_or_default();
        let can_change = self.can_change_pages();
        let row = |row: BrowserPageRow,
                   label: &str,
                   help: &str,
                   options: Vec<(String, String)>,
                   selected: &str| BrowserChoiceRowView {
            row,
            label: label.to_owned(),
            help: help.to_owned(),
            options: options
                .into_iter()
                .map(|(id, label)| BrowserChoiceView {
                    selected: id == selected,
                    id,
                    label,
                })
                .collect(),
            busy: self.page_writing == Some(row.key()),
            error: self
                .page_error
                .as_ref()
                .filter(|(key, _)| *key == row.key())
                .map(|(_, message)| message.clone()),
        };
        let owned = |id: &str, label: &str| (id.to_owned(), label.to_owned());
        let zoom = row(
            BrowserPageRow::Zoom,
            "Default zoom",
            "The zoom a tab opens at. \u{2318}+, \u{2318}- and \u{2318}0 change one tab.",
            PAGE_ZOOM_LEVELS
                .iter()
                .map(|zoom| (zoom.to_string(), zoom_label(*zoom)))
                .collect(),
            &pages.zoom.to_string(),
        );
        let color_scheme = row(
            BrowserPageRow::ColorScheme,
            "Page appearance",
            "The colour scheme pages are shown in, for sites that have a light and a dark one.",
            vec![
                owned(PageColorScheme::App.as_str(), "Follow the app"),
                owned(PageColorScheme::Light.as_str(), "Light"),
                owned(PageColorScheme::Dark.as_str(), "Dark"),
            ],
            pages.color_scheme.as_str(),
        );
        let new_window = row(
            BrowserPageRow::NewWindow,
            "Links that open a new window",
            "Where a link opens when a page asks for a new window.",
            vec![
                owned(NewWindowTarget::NewTab.as_str(), "New tab"),
                owned(NewWindowTarget::SameTab.as_str(), "Same tab"),
            ],
            pages.new_window.as_str(),
        );
        let search_selected = if self.custom_search {
            CUSTOM_SEARCH
        } else {
            pages.search.as_str()
        };
        let mut search_options: Vec<(String, String)> = SEARCH_PRESETS
            .iter()
            .map(|preset| owned(preset.id, preset.name))
            .collect();
        search_options.push(owned(CUSTOM_SEARCH, "Custom"));
        let search = row(
            BrowserPageRow::Search,
            "Search engine",
            "Used when what you type in the address bar is not an address.",
            search_options,
            search_selected,
        );
        // A new no-project thread joins these once scratch threads exist (plan 01a27bad).
        let opened_links = row(
            BrowserPageRow::OpenedLinks,
            "Links opened from other apps",
            "Where a page lands when another app opens a link in OpenThrottle. With the pane picked and no thread on screen, a page opens in a Browser tab.",
            vec![
                owned(OpenedLinkTarget::BrowserPage.as_str(), "Browser tab"),
                owned(
                    OpenedLinkTarget::ThreadPane.as_str(),
                    "Focused thread's pane",
                ),
            ],
            pages.opened_links.as_str(),
        );
        let agent_tabs = row(
            BrowserPageRow::AgentTabs,
            "Agent tabs",
            "Where a page or a device the thread's agent opens shows while you watch it. A loop run's pages show on its run page.",
            vec![
                owned(AGENT_TABS_FLOAT, "Float over the chat"),
                owned(AGENT_TABS_PANE, "Browser or Devices pane"),
            ],
            if pages.agent_tabs_float {
                AGENT_TABS_FLOAT
            } else {
                AGENT_TABS_PANE
            },
        );
        let rates: Vec<(String, String)> = RECORDING_FRAME_RATES
            .iter()
            .map(|fps| (fps.to_string(), format!("{fps} fps")))
            .collect();
        let recording_frame_rate = row(
            BrowserPageRow::RecordingFrameRate,
            "Recording frame rate",
            "How many frames a second a recording of a tab keeps. More is smoother and makes a bigger file.",
            rates,
            &pages.recording_fps.to_string(),
        );
        let recording_input = row(
            BrowserPageRow::RecordingInput,
            "Keys and clicks in recordings",
            "Draw the keys you press and a ripple where you click into a recording's frames.",
            vec![
                owned(RECORDING_INPUT_SHOWN, "Show"),
                owned(RECORDING_INPUT_HIDDEN, "Hide"),
            ],
            if pages.recording_show_input {
                RECORDING_INPUT_SHOWN
            } else {
                RECORDING_INPUT_HIDDEN
            },
        );
        let custom_search = self.custom_search.then(|| {
            let text = self.custom_search_text.trim();
            let problem = (!text.is_empty())
                .then(|| check_search_template(text).err())
                .flatten()
                .map(|why| format!("The address {why}."));
            BrowserCustomSearchView {
                text: self.custom_search_text.clone(),
                placeholder: "https://search.example/?q=%s".to_owned(),
                help: "An http or https address, with %s where the search goes.".to_owned(),
                save_label: "Save".to_owned(),
                can_save: can_change
                    && !text.is_empty()
                    && problem.is_none()
                    && pages.search.as_str() != text,
                problem,
            }
        });
        BrowserPagesView {
            title: "Pages".to_owned(),
            explanation: "How pages open in a thread's Browser pane, drawn here or streamed from the profile.".to_owned(),
            loaded: self.pages.is_some(),
            zoom,
            color_scheme,
            new_window,
            search,
            custom_search,
            opened_links,
            agent_tabs,
            recording_frame_rate,
            recording_input,
            can_change,
            disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            error: self.pages_error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::SettingsScope;
    use ot_client::{BrowserInstall, BrowserLocation};
    use serde_json::json;

    use super::*;
    use crate::client::FailureKind;

    fn status(installed: bool, running: bool, stored: Option<&str>) -> BrowserStatus {
        BrowserStatus {
            installed: installed.then(|| BrowserInstall {
                name: "Google Chrome".to_owned(),
                path: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_owned(),
            }),
            profile: BrowserLocation::new(
                stored.map(str::to_owned),
                "/Users/me/.openthrottle/browser".to_owned(),
            ),
            running,
            debugging_port: None,
            profile_used: true,
            allowed_sites: Vec::new(),
        }
    }

    fn ready(status: BrowserStatus) -> BrowserSettings {
        let mut model = BrowserSettings::new();
        model.set_online(true);
        model.update(Event::Loaded(status));
        model
    }

    fn input(model: &mut BrowserSettings, input: BrowserInput) -> Vec<Effect> {
        model.update(Event::Input(input))
    }

    fn failure(message: &str) -> ClientFailure {
        ClientFailure::new(FailureKind::Invalid, message)
    }

    fn profile(name: &str, is_default: bool, original: bool) -> BrowserProfile {
        let id = BrowserProfileId::new_v7();
        let folder = if original {
            "/Users/me/.openthrottle/browser".to_owned()
        } else {
            format!("/Users/me/.openthrottle/browser-profiles/{id}")
        };
        BrowserProfile {
            id,
            name: name.to_owned(),
            location: BrowserLocation::new(None, folder),
            is_default,
            original,
        }
    }

    /// A model with the original profile (the default) and "Work", neither running.
    fn two_profiles() -> (BrowserSettings, BrowserProfile, BrowserProfile) {
        let mut model = ready(status(true, false, None));
        let first = profile("Default", true, true);
        let work = profile("Work", false, false);
        model.update(Event::ProfilesLoaded {
            profiles: vec![first.clone(), work.clone()],
            running: vec![(first.id, false), (work.id, false)],
        });
        (model, first, work)
    }

    fn row(model: &BrowserSettings, id: BrowserProfileId) -> BrowserProfileRowView {
        model
            .view()
            .profiles
            .rows
            .into_iter()
            .find(|row| row.id == id.to_string())
            .expect("a row for the profile")
    }

    #[test]
    fn showing_the_section_reads_the_daemon() {
        let mut model = BrowserSettings::new();
        model.set_online(true);
        assert_eq!(
            model.update(Event::Shown),
            [
                Effect::LoadBrowser,
                Effect::LoadBrowserProfiles,
                Effect::LoadBrowserPages
            ]
        );
        let view = model.view();
        assert!(!view.loaded);
        assert_eq!(view.status_label, "Checking…");
        assert!(!view.profiles.loaded && !view.profiles.can_add);
        assert!(!view.location.info.enabled);
    }

    #[test]
    fn the_folder_shows_its_default_and_where_it_lives() {
        let model = ready(status(true, false, None));
        let view = model.view();
        assert_eq!(view.location.placeholder, "~/.openthrottle/browser");
        assert_eq!(view.location.value, "");
        assert_eq!(view.location.info.label, "Browser profile");
        assert_eq!(view.location.info.field, WorktreeField::BrowserLocation);
        assert!(!view.location.info.can_reset);
        assert_eq!(
            view.folder.as_deref(),
            Some("/Users/me/.openthrottle/browser")
        );
        assert_eq!(view.status_label, "Google Chrome");
    }

    #[test]
    fn each_profile_shows_its_folder_whether_it_runs_and_what_can_be_done() {
        let (mut model, first, work) = two_profiles();
        let view = model.view();
        assert!(view.profiles.loaded && view.profiles.can_add);
        assert_eq!(view.profiles.rows.len(), 2);
        // With several profiles the folder row names the one it belongs to.
        assert_eq!(
            view.location.info.label,
            "\u{201c}Default\u{201d} profile folder"
        );

        let default = row(&model, first.id);
        assert_eq!(default.default_badge.as_deref(), Some("Default"));
        assert_eq!(default.status_label, "Not running");
        assert_eq!(default.folder, "/Users/me/.openthrottle/browser");
        assert!(default.can_sign_in && default.can_clear && default.can_rename);
        assert!(!default.can_delete, "the default profile cannot be deleted");
        assert_eq!(
            default.delete_reason.as_deref(),
            Some(DEFAULT_DELETE_REASON)
        );
        assert_eq!(default.make_default_label, None);

        let other = row(&model, work.id);
        assert_eq!(other.default_badge, None);
        assert!(other.folder.contains("browser-profiles"));
        assert!(other.can_delete && other.can_make_default);

        // A running browser blocks clearing that profile only.
        model.update(Event::ProfilesLoaded {
            profiles: vec![first.clone(), work.clone()],
            running: vec![(first.id, false), (work.id, true)],
        });
        let other = row(&model, work.id);
        assert_eq!(other.status_label, "Running");
        assert_eq!(other.status_tone, Tone::Success);
        assert!(!other.can_clear && other.can_sign_in);
        assert_eq!(other.clear_reason.as_deref(), Some(RUNNING_REASON));
        assert!(row(&model, first.id).can_clear);
        assert_eq!(
            input(
                &mut model,
                BrowserInput::RequestClear {
                    id: work.id.to_string()
                }
            ),
            []
        );
        assert_eq!(model.view().confirm, None);
    }

    #[test]
    fn a_missing_browser_is_a_state_that_explains_itself_and_offers_nothing_to_open() {
        let (mut model, first, _) = two_profiles();
        model.update(Event::Loaded(status(false, false, None)));
        let view = model.view();
        assert!(!view.installed);
        assert_eq!(view.status_label, "Not installed");
        assert_eq!(view.status_tone, Tone::Warning);
        assert_eq!(view.detail, NOT_INSTALLED);
        assert_eq!(view.error, None);
        let default = row(&model, first.id);
        assert!(!default.can_sign_in);
        assert_eq!(default.sign_in_reason.as_deref(), Some(NOT_INSTALLED));
        // The folder is still settable, and the profile can still be cleared (there is no browser
        // to run on it).
        assert!(view.location.info.enabled);
        assert!(default.can_clear);
        assert_eq!(
            input(
                &mut model,
                BrowserInput::Open {
                    id: first.id.to_string()
                }
            ),
            []
        );
        assert!(!model.view().busy);
    }

    #[test]
    fn sign_in_opens_that_profile_once_and_reports_how_it_went() {
        let (mut model, _, work) = two_profiles();
        let open = || BrowserInput::Open {
            id: work.id.to_string(),
        };
        assert_eq!(
            input(&mut model, open()),
            [Effect::OpenBrowser { profile: work.id }]
        );
        assert!(model.view().busy);
        assert!(
            !row(&model, work.id).can_sign_in,
            "no second open while one is in flight"
        );
        assert_eq!(input(&mut model, open()), []);

        model.update(Event::BrowserOpened {
            id: work.id,
            opened: BrowserOpened {
                new_window: false,
                status: status(true, true, None),
            },
        });
        let view = model.view();
        assert!(!view.busy);
        assert_eq!(row(&model, work.id).status_label, "Running");
        assert!(
            view.notice
                .as_deref()
                .is_some_and(|n| n.contains("Sign in"))
        );

        input(&mut model, open());
        model.update(Event::BrowserOpened {
            id: work.id,
            opened: BrowserOpened {
                new_window: true,
                status: status(true, true, None),
            },
        });
        assert!(
            model
                .view()
                .notice
                .is_some_and(|n| n.contains("new window"))
        );
    }

    #[test]
    fn a_refused_open_shows_the_daemons_reason() {
        let (mut model, first, _) = two_profiles();
        input(
            &mut model,
            BrowserInput::Open {
                id: first.id.to_string(),
            },
        );
        model.update(Event::OpenFailed(failure(
            "the browser could not be started",
        )));
        let view = model.view();
        assert!(!view.busy);
        assert_eq!(
            view.error.as_deref(),
            Some("the browser could not be started")
        );
    }

    #[test]
    fn clearing_asks_first_and_only_the_confirmation_deletes() {
        let (mut model, _, work) = two_profiles();
        let request = || BrowserInput::RequestClear {
            id: work.id.to_string(),
        };
        assert_eq!(input(&mut model, request()), []);
        let view = model.view();
        let confirm = view.confirm.expect("a question");
        assert_eq!(confirm.heading, "Clear the \u{201c}Work\u{201d} profile?");
        assert_eq!(confirm.confirm_label, "Clear profile");
        assert!(confirm.message.contains("signs you out of every site"));
        assert!(confirm.message.contains("browser-profiles"));
        assert!(!view.busy, "asking deletes nothing");

        // Cancelling leaves everything as it was.
        assert_eq!(input(&mut model, BrowserInput::CancelConfirm), []);
        assert_eq!(model.view().confirm, None);
        // A confirmation with no question pending does nothing.
        assert_eq!(input(&mut model, BrowserInput::Confirm), []);

        input(&mut model, request());
        assert_eq!(
            input(&mut model, BrowserInput::Confirm),
            [Effect::ClearBrowserProfile { profile: work.id }]
        );
        let view = model.view();
        assert!(view.busy);
        assert_eq!(view.confirm, None);

        model.update(Event::Cleared {
            id: work.id,
            status: status(true, false, None),
        });
        let view = model.view();
        assert!(!view.busy);
        assert!(
            view.notice
                .is_some_and(|n| n.contains("Work") && n.contains("signed out"))
        );
    }

    #[test]
    fn a_browser_that_starts_under_the_question_withdraws_it() {
        let (mut model, first, work) = two_profiles();
        input(
            &mut model,
            BrowserInput::RequestClear {
                id: first.id.to_string(),
            },
        );
        model.update(Event::Loaded(status(true, true, None)));
        assert_eq!(model.view().confirm, None);
        assert_eq!(input(&mut model, BrowserInput::Confirm), []);

        input(
            &mut model,
            BrowserInput::RequestClear {
                id: work.id.to_string(),
            },
        );
        model.update(Event::ProfilesLoaded {
            profiles: vec![first.clone(), work.clone()],
            running: vec![(first.id, true), (work.id, true)],
        });
        assert_eq!(model.view().confirm, None);
    }

    #[test]
    fn a_refused_clear_shows_the_reason_and_reads_the_state_again() {
        let (mut model, first, _) = two_profiles();
        input(
            &mut model,
            BrowserInput::RequestClear {
                id: first.id.to_string(),
            },
        );
        input(&mut model, BrowserInput::Confirm);
        let effects = model.update(Event::ClearFailed(failure("the browser is running")));
        assert_eq!(effects, [Effect::LoadBrowser, Effect::LoadBrowserProfiles]);
        let view = model.view();
        assert!(!view.busy);
        assert_eq!(view.error.as_deref(), Some("the browser is running"));
    }

    #[test]
    fn a_profile_is_added_renamed_made_default_and_deleted() {
        let (mut model, first, work) = two_profiles();
        assert_eq!(
            input(
                &mut model,
                BrowserInput::AddProfile {
                    name: "  ".to_owned()
                }
            ),
            []
        );
        assert_eq!(
            input(
                &mut model,
                BrowserInput::AddProfile {
                    name: " Testing ".to_owned()
                }
            ),
            [Effect::ChangeBrowserProfile {
                change: BrowserProfileChange::Create {
                    name: "Testing".to_owned()
                }
            }]
        );
        assert!(model.view().busy && !model.view().profiles.can_add);
        let testing = profile("Testing", false, false);
        let all = vec![first.clone(), work.clone(), testing.clone()];
        assert_eq!(
            model.update(Event::ProfilesChanged {
                profiles: all.clone(),
                running: Vec::new(),
            }),
            [Effect::LoadBrowser]
        );
        assert_eq!(model.view().profiles.rows.len(), 3);
        assert_eq!(row(&model, testing.id).status_label, "", "not yet known");

        // Rename: the name becomes a field; an unchanged name saves nothing.
        let id = work.id.to_string();
        input(&mut model, BrowserInput::StartRename { id: id.clone() });
        assert!(row(&model, work.id).renaming);
        assert_eq!(
            input(
                &mut model,
                BrowserInput::Rename {
                    id: id.clone(),
                    name: "Work".to_owned()
                }
            ),
            []
        );
        assert!(!row(&model, work.id).renaming);
        input(&mut model, BrowserInput::StartRename { id: id.clone() });
        assert_eq!(
            input(
                &mut model,
                BrowserInput::Rename {
                    id: id.clone(),
                    name: "Client".to_owned()
                }
            ),
            [Effect::ChangeBrowserProfile {
                change: BrowserProfileChange::Rename {
                    id: work.id,
                    name: "Client".to_owned()
                }
            }]
        );
        model.update(Event::ProfileChangeFailed(failure(
            "a profile named \"Client\" already exists",
        )));
        let view = model.view();
        assert!(!view.busy);
        assert_eq!(
            view.profiles.error.as_deref(),
            Some("a profile named \"Client\" already exists")
        );

        // Make default: never for the one that already is.
        assert_eq!(
            input(
                &mut model,
                BrowserInput::MakeDefault {
                    id: first.id.to_string()
                }
            ),
            []
        );
        assert_eq!(
            input(&mut model, BrowserInput::MakeDefault { id: id.clone() }),
            [Effect::ChangeBrowserProfile {
                change: BrowserProfileChange::SetDefault { id: work.id }
            }]
        );
        model.update(Event::ProfilesChanged {
            profiles: all.clone(),
            running: Vec::new(),
        });

        // Delete asks first, and never offers the default profile.
        assert_eq!(
            input(
                &mut model,
                BrowserInput::RequestDelete {
                    id: first.id.to_string()
                }
            ),
            []
        );
        assert_eq!(model.view().confirm, None);
        input(
            &mut model,
            BrowserInput::RequestDelete {
                id: testing.id.to_string(),
            },
        );
        let confirm = model.view().confirm.expect("a question");
        assert_eq!(confirm.confirm_label, "Delete profile");
        assert!(confirm.message.contains("switch to the default profile"));
        assert_eq!(
            input(&mut model, BrowserInput::Confirm),
            [Effect::ChangeBrowserProfile {
                change: BrowserProfileChange::Delete { id: testing.id }
            }]
        );
        model.update(Event::ProfilesChanged {
            profiles: vec![first, work],
            running: Vec::new(),
        });
        assert_eq!(model.view().profiles.rows.len(), 2);
    }

    #[test]
    fn an_unknown_profile_id_does_nothing() {
        let (mut model, _, _) = two_profiles();
        for input_ in [
            BrowserInput::Open {
                id: "nope".to_owned(),
            },
            BrowserInput::RequestClear {
                id: BrowserProfileId::new_v7().to_string(),
            },
            BrowserInput::MakeDefault { id: String::new() },
        ] {
            assert_eq!(input(&mut model, input_), []);
        }
        assert_eq!(model.view().confirm, None);
    }

    #[test]
    fn the_folder_saves_when_committed_and_resets_to_the_default() {
        let mut model = ready(status(true, false, None));
        assert_eq!(
            input(
                &mut model,
                BrowserInput::LocationCommitted {
                    text: "  ~/profiles/work ".to_owned()
                }
            ),
            [Effect::SaveBrowserLocation {
                value: Some("~/profiles/work".to_owned())
            }]
        );
        model.update(Event::Saved(status(true, false, Some("~/profiles/work"))));
        let view = model.view();
        assert_eq!(view.location.value, "~/profiles/work");
        assert!(view.location.info.can_reset);
        assert_eq!(view.location.info.source_label, "Changed from the default");

        // Committing the same text again is not a change.
        assert_eq!(
            input(
                &mut model,
                BrowserInput::LocationCommitted {
                    text: "~/profiles/work".to_owned()
                }
            ),
            []
        );
        assert_eq!(
            input(&mut model, BrowserInput::ResetLocation),
            [Effect::SaveBrowserLocation { value: None }]
        );
        model.update(Event::Saved(status(true, false, None)));
        assert_eq!(model.view().location.value, "");
        // Nothing stored: nothing to reset.
        assert_eq!(input(&mut model, BrowserInput::ResetLocation), []);
        // An empty box with nothing stored is no change either.
        assert_eq!(
            input(
                &mut model,
                BrowserInput::LocationCommitted {
                    text: " ".to_owned()
                }
            ),
            []
        );
    }

    #[test]
    fn a_refused_folder_keeps_what_was_typed_beside_the_reason() {
        let mut model = ready(status(true, false, None));
        input(
            &mut model,
            BrowserInput::LocationCommitted {
                text: "relative".to_owned(),
            },
        );
        let effects = model.update(Event::SaveFailed(failure("must be an absolute path")));
        assert_eq!(effects, [Effect::LoadBrowser]);
        let view = model.view();
        assert_eq!(
            view.location.info.error.as_deref(),
            Some("must be an absolute path")
        );
        assert_eq!(view.location.rejected_value.as_deref(), Some("relative"));
        assert_eq!(view.location.value, "");
    }

    #[test]
    fn offline_every_control_is_disabled_with_the_offline_reason() {
        let (mut model, first, _) = two_profiles();
        let id = first.id.to_string();
        input(&mut model, BrowserInput::RequestClear { id: id.clone() });
        model.set_online(false);
        let view = model.view();
        assert_eq!(view.confirm, None);
        assert!(!view.location.info.enabled && !view.profiles.can_add);
        let default = row(&model, first.id);
        assert!(!default.can_sign_in && !default.can_clear && !default.can_rename);
        assert_eq!(default.sign_in_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(default.clear_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(input(&mut model, BrowserInput::Open { id }), []);
    }
    fn with_sites(sites: &[&str]) -> BrowserStatus {
        let mut status = status(true, false, None);
        status.allowed_sites = sites.iter().map(|site| (*site).to_owned()).collect();
        status
    }

    #[test]
    fn an_empty_list_says_any_site_is_allowed_and_a_site_is_added_normalized() {
        let mut model = ready(with_sites(&[]));
        let view = model.view().sites;
        assert!(view.sites.is_empty() && view.can_edit);
        assert_eq!(view.empty_note, "Any site is allowed.");
        assert!(view.description.contains("empty list allows any site"));

        let effects = input(
            &mut model,
            BrowserInput::SiteAdded {
                text: " https://WWW.Claude.ai:443/chat ".to_owned(),
            },
        );
        assert_eq!(
            effects,
            [Effect::SaveBrowserSites {
                sites: vec!["www.claude.ai".to_owned()]
            }]
        );
        assert!(model.view().busy && !model.view().sites.can_edit);
        model.update(Event::SitesSaved(with_sites(&["www.claude.ai"])));
        assert_eq!(model.view().sites.sites, ["www.claude.ai"]);
        // The same site again changes nothing.
        assert_eq!(
            input(
                &mut model,
                BrowserInput::SiteAdded {
                    text: "WWW.claude.ai".to_owned()
                }
            ),
            []
        );
    }

    #[test]
    fn an_invalid_or_empty_site_is_refused_with_a_reason_and_saves_nothing() {
        let mut model = ready(with_sites(&["claude.ai"]));
        assert_eq!(
            input(
                &mut model,
                BrowserInput::SiteAdded {
                    text: "  ".to_owned()
                }
            ),
            []
        );
        assert_eq!(model.view().sites.error, None);
        assert_eq!(
            input(
                &mut model,
                BrowserInput::SiteAdded {
                    text: "not a host".to_owned()
                }
            ),
            []
        );
        assert!(model.view().sites.error.is_some());
        assert_eq!(model.view().sites.sites, ["claude.ai"]);
    }

    #[test]
    fn a_site_is_removed_and_an_emptied_list_saves_as_empty() {
        let mut model = ready(with_sites(&["claude.ai", "example.com"]));
        assert_eq!(
            input(
                &mut model,
                BrowserInput::SiteRemoved {
                    site: "claude.ai".to_owned()
                }
            ),
            [Effect::SaveBrowserSites {
                sites: vec!["example.com".to_owned()]
            }]
        );
        model.update(Event::SitesSaved(with_sites(&["example.com"])));
        assert_eq!(
            input(
                &mut model,
                BrowserInput::SiteRemoved {
                    site: "example.com".to_owned()
                }
            ),
            [Effect::SaveBrowserSites { sites: Vec::new() }]
        );
        assert_eq!(
            input(
                &mut model,
                BrowserInput::SiteRemoved {
                    site: "gone.com".to_owned()
                }
            ),
            [],
            "busy or unknown"
        );
    }

    #[test]
    fn a_refused_save_shows_the_reason_and_reads_the_list_again_and_offline_blocks_edits() {
        let mut model = ready(with_sites(&["claude.ai"]));
        input(
            &mut model,
            BrowserInput::SiteAdded {
                text: "example.com".to_owned(),
            },
        );
        let effects = model.update(Event::SitesSaveFailed(failure("nope")));
        assert_eq!(effects, [Effect::LoadBrowser]);
        assert_eq!(model.view().sites.error.as_deref(), Some("nope"));
        model.set_online(false);
        let view = model.view().sites;
        assert!(!view.can_edit);
        assert_eq!(view.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(
            input(
                &mut model,
                BrowserInput::SiteAdded {
                    text: "example.org".to_owned()
                }
            ),
            []
        );
    }

    fn page(key: SettingKey, value: serde_json::Value) -> SettingEntry {
        SettingEntry {
            scope: SettingsScope::Global,
            key,
            is_set: true,
            value,
        }
    }

    fn with_pages() -> BrowserSettings {
        let mut model = ready(status(true, false, None));
        model.update(Event::PagesLoaded(
            crate::browser_pages::PAGE_KEYS
                .into_iter()
                .map(|key| SettingEntry {
                    scope: SettingsScope::Global,
                    key,
                    is_set: false,
                    value: key.default_value(),
                })
                .collect(),
        ));
        model
    }

    fn selected(row: &BrowserChoiceRowView) -> Vec<&str> {
        row.options
            .iter()
            .filter(|option| option.selected)
            .map(|option| option.label.as_str())
            .collect()
    }

    #[test]
    fn the_pages_rows_show_the_defaults_and_save_a_pick_at_once() {
        let mut model = with_pages();
        let view = model.view().pages;
        assert!(view.loaded && view.can_change);
        assert_eq!(selected(&view.zoom), ["100%"]);
        assert_eq!(selected(&view.color_scheme), ["Follow the app"]);
        assert_eq!(selected(&view.new_window), ["New tab"]);
        assert_eq!(selected(&view.search), ["Google"]);
        assert!(view.custom_search.is_none());

        let effects = input(
            &mut model,
            BrowserInput::ChoosePageOption {
                row: BrowserPageRow::Zoom,
                id: "125".to_owned(),
            },
        );
        assert_eq!(
            effects,
            [Effect::WriteBrowserPageSetting {
                key: SettingKey::BrowserPageZoom,
                value: json!(125),
            }]
        );
        let view = model.view().pages;
        assert!(view.zoom.busy && !view.can_change);
        model.update(Event::PageWritten(page(
            SettingKey::BrowserPageZoom,
            json!(125),
        )));
        assert_eq!(selected(&model.view().pages.zoom), ["125%"]);
        assert_eq!(model.page_defaults().map(|p| p.zoom), Some(125));

        // An option that is not one is ignored.
        assert!(
            input(
                &mut model,
                BrowserInput::ChoosePageOption {
                    row: BrowserPageRow::ColorScheme,
                    id: "sepia".to_owned(),
                },
            )
            .is_empty()
        );
    }

    #[test]
    fn opened_links_land_in_a_browser_tab_until_the_pane_is_picked() {
        let mut model = with_pages();
        let view = model.view().pages;
        assert_eq!(selected(&view.opened_links), ["Browser tab"]);
        assert_eq!(
            view.opened_links
                .options
                .iter()
                .map(|option| option.label.as_str())
                .collect::<Vec<_>>(),
            ["Browser tab", "Focused thread's pane"]
        );
        let effects = input(
            &mut model,
            BrowserInput::ChoosePageOption {
                row: BrowserPageRow::OpenedLinks,
                id: OpenedLinkTarget::ThreadPane.as_str().to_owned(),
            },
        );
        assert_eq!(
            effects,
            [Effect::WriteBrowserPageSetting {
                key: SettingKey::BrowserOpenedLinkTarget,
                value: json!("threadPane"),
            }]
        );
        model.update(Event::PageWritten(page(
            SettingKey::BrowserOpenedLinkTarget,
            json!("threadPane"),
        )));
        assert_eq!(
            selected(&model.view().pages.opened_links),
            ["Focused thread's pane"]
        );
        assert_eq!(
            model.page_defaults().map(|p| p.opened_links),
            Some(OpenedLinkTarget::ThreadPane)
        );
    }

    #[test]
    fn a_custom_search_engine_is_typed_checked_and_saved() {
        let mut model = with_pages();
        assert!(
            input(
                &mut model,
                BrowserInput::ChoosePageOption {
                    row: BrowserPageRow::Search,
                    id: CUSTOM_SEARCH.to_owned(),
                },
            )
            .is_empty()
        );
        let view = model.view().pages;
        assert_eq!(selected(&view.search), ["Custom"]);
        let custom = view.custom_search.expect("the field");
        assert!(!custom.can_save && custom.problem.is_none());

        input(
            &mut model,
            BrowserInput::SetCustomSearch {
                text: "https://s.example/?q=".to_owned(),
            },
        );
        let custom = model.view().pages.custom_search.expect("the field");
        assert_eq!(
            custom.problem.as_deref(),
            Some("The address must contain %s where the search goes.")
        );
        assert!(input(&mut model, BrowserInput::SaveCustomSearch).is_empty());

        input(
            &mut model,
            BrowserInput::SetCustomSearch {
                text: "https://s.example/?q=%s".to_owned(),
            },
        );
        assert!(model.view().pages.custom_search.is_some_and(|c| c.can_save));
        assert_eq!(
            input(&mut model, BrowserInput::SaveCustomSearch),
            [Effect::WriteBrowserPageSetting {
                key: SettingKey::BrowserSearchEngine,
                value: json!("https://s.example/?q=%s"),
            }]
        );
        model.update(Event::PageWritten(page(
            SettingKey::BrowserSearchEngine,
            json!("https://s.example/?q=%s"),
        )));
        let view = model.view().pages;
        assert_eq!(selected(&view.search), ["Custom"]);
        assert!(view.custom_search.is_some_and(|c| !c.can_save));

        // A preset again hides the field.
        input(
            &mut model,
            BrowserInput::ChoosePageOption {
                row: BrowserPageRow::Search,
                id: "kagi".to_owned(),
            },
        );
        model.update(Event::PageWritten(page(
            SettingKey::BrowserSearchEngine,
            json!("kagi"),
        )));
        let view = model.view().pages;
        assert_eq!(selected(&view.search), ["Kagi"]);
        assert!(view.custom_search.is_none());
    }

    #[test]
    fn a_refused_page_default_says_why_under_its_row() {
        let mut model = with_pages();
        input(
            &mut model,
            BrowserInput::ChoosePageOption {
                row: BrowserPageRow::NewWindow,
                id: "sameTab".to_owned(),
            },
        );
        model.update(Event::PageWriteFailed {
            key: SettingKey::BrowserNewWindowTarget,
            failure: failure("settings cannot be changed from a phone"),
        });
        let view = model.view().pages;
        assert!(view.can_change);
        assert_eq!(
            view.new_window.error.as_deref(),
            Some("settings cannot be changed from a phone")
        );
        assert_eq!(selected(&view.new_window), ["New tab"]);
        assert!(view.zoom.error.is_none());
    }
}
