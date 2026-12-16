//! Wire types for the dedicated browser profile (plan 01a25310): where the profile lives, which
//! browser is installed, and whether the one `otd` started is running. Never cookies or tokens: the
//! daemon does not read them.

use ot_domain::{
    BrowserProfileId, BrowserTabId, ChatId, DEFAULT_BROWSER_PROFILES_ROOT, DEFAULT_BROWSER_ROOT,
    RunId,
};
use serde::{Deserialize, Serialize};

/// The variable `ot-mcp --browser` reads its grant from: an opaque token `otd` issued, which it
/// shows `browser.ensure`, `browser.checkGrant` and `browser.agentTabs.*`. A run's grant
/// (`--run-grant`, plan 01a2631d) holds it to the run's sites; a thread's (plan 01a27bad) only
/// names the chat its tabs are reported under.
pub const BROWSER_GRANT_ENV: &str = "OT_BROWSER_GRANT";

/// An installed Chromium-family browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInstall {
    /// "Google Chrome", "Microsoft Edge".
    pub name: String,
    /// The executable `otd` launches.
    pub path: String,
}

/// Where the profile folder is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserLocation {
    /// What is stored (`browser.location`); `None` uses the default.
    pub stored: Option<String>,
    /// What applies: the stored value, else the default. `~` is unexpanded.
    pub effective: String,
    /// `~/.openthrottle/browser`.
    pub default: String,
    /// `effective` with `~` expanded: the folder on disk.
    pub folder: String,
}

impl BrowserLocation {
    /// The location for a stored value (`None` when unset), `folder` being its expansion.
    #[must_use]
    pub fn new(stored: Option<String>, folder: String) -> Self {
        Self::with_default(stored, DEFAULT_BROWSER_ROOT.to_owned(), folder)
    }

    /// [`Self::new`] for a folder whose default is `default`, such as a browser profile's.
    #[must_use]
    pub fn with_default(stored: Option<String>, default: String, folder: String) -> Self {
        Self {
            effective: stored.clone().unwrap_or_else(|| default.clone()),
            stored,
            default,
            folder,
        }
    }
}

/// A browser profile as the store keeps it (plan 01a27bad-f70c): only its name, its folder
/// override and whether it is the default. Never what is inside the folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProfileRecord {
    pub id: BrowserProfileId,
    pub name: String,
    /// The folder override, `~` unexpanded; `None` uses [`Self::default_folder`]. Always `None`
    /// for the original profile, whose folder is the `browser.location` setting.
    pub folder: Option<String>,
    pub is_default: bool,
    /// The profile from before there were several: its folder is `browser.location` (default
    /// `~/.openthrottle/browser`), so its sign-ins stayed where they were.
    pub original: bool,
}

impl BrowserProfileRecord {
    /// Where the profile lives when its folder is not overridden, `~` unexpanded:
    /// `~/.openthrottle/browser` for the original profile, `~/.openthrottle/browser-profiles/<id>`
    /// for any other.
    #[must_use]
    pub fn default_folder(&self) -> String {
        if self.original {
            DEFAULT_BROWSER_ROOT.to_owned()
        } else {
            format!("{DEFAULT_BROWSER_PROFILES_ROOT}/{}", self.id)
        }
    }
}

/// A browser profile (plan 01a27bad-f70c): `browserProfiles.list` and the calls that change one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProfile {
    pub id: BrowserProfileId,
    pub name: String,
    /// Where its folder is. For the original profile `stored` is the `browser.location` setting.
    pub location: BrowserLocation,
    /// Threads that pick no profile, and loop runs, use the default one.
    pub is_default: bool,
    /// The profile from before there were several (see [`BrowserProfileRecord::original`]).
    pub original: bool,
}

/// `browserProfiles.create`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewBrowserProfile {
    /// Shown in Settings and beside a thread's Browser switch. Not empty; unique, ignoring case.
    pub name: String,
    /// A folder of the user's choice, absolute or under `~`; `None` uses
    /// `~/.openthrottle/browser-profiles/<id>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

/// `browser.status`: the profile, the browser and whether it runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserStatus {
    /// The browser `otd` would launch. `None` is a normal state (no Chromium-family browser is
    /// installed), not an error.
    pub installed: Option<BrowserInstall>,
    pub profile: BrowserLocation,
    /// A browser is running on the profile: one `otd` started, or one its lock names.
    pub running: bool,
    /// The DevTools port Chrome wrote to the profile's `DevToolsActivePort`, while one is running.
    pub debugging_port: Option<u16>,
    /// The profile folder exists and holds something: the browser was opened on it at least once.
    /// `false` means no site can be signed in yet. The daemon never looks at what is inside.
    #[serde(default)]
    pub profile_used: bool,
    /// The sites an agent's browser may open (`browser.allowedSites`); empty allows any site.
    #[serde(default)]
    pub allowed_sites: Vec<String>,
}

/// `browser.open`: what opening the sign-in window did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserOpened {
    /// The profile's browser was already running and was asked for a new window, not started.
    pub new_window: bool,
    pub status: BrowserStatus,
}

/// A browser profile sign-ins can be imported from (plan 01a27bad-f70c): one profile of a browser
/// the user already uses, on this machine. Never one of OpenThrottle's own profiles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserImportSource {
    /// A stable key: `chrome`, `chromium`, `edge`, `brave`, `arc`, `helium`, `firefox`, `zen`,
    /// `safari`.
    pub browser: String,
    /// "Google Chrome", "Firefox".
    pub browser_name: String,
    /// The profile's folder name (`Default`, `Profile 1`, `abcd.default-release`); Safari's is
    /// `Safari`.
    pub profile: String,
    /// The profile's name as its browser shows it.
    pub profile_name: String,
}

/// A site in an import source: a cookie domain and how many cookies it has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserImportSite {
    /// The cookie domain without its leading dot, lower case. Importing it takes its subdomains'
    /// cookies too.
    pub host: String,
    pub cookies: u32,
}

/// `browser.importSites`: a source's sites, or that macOS needs Full Disk Access to read them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserImportSites {
    /// Sorted by host. Empty when `needs_full_disk_access`.
    pub sites: Vec<BrowserImportSite>,
    /// macOS refused to let `otd` read the store: it needs Full Disk Access (Safari's always does).
    #[serde(default)]
    pub needs_full_disk_access: bool,
}

/// `browser.importCookies`: what one import did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserImported {
    /// Cookies copied into the profile's browser.
    pub copied: u32,
    /// Cookies of the ticked sites left out: expired, not decryptable here, or refused by the
    /// browser.
    pub skipped: u32,
}

/// `browser.ensure`: where the running browser listens for DevTools. Agents get this, and the port is
/// all they get: `ot-mcp --browser` connects to `ws://127.0.0.1:<port>` itself, so `otd` never relays
/// or reads a page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserEndpoint {
    /// The DevTools port, from the profile's `DevToolsActivePort`.
    pub port: u16,
    /// The sites the agent may open (`browser.allowedSites`), normalized hosts; each also allows its
    /// subdomains. Empty allows any site. Read fresh by each `ot-mcp --browser` session when it
    /// connects.
    #[serde(default)]
    pub allowed_sites: Vec<String>,
    /// For a call with a run's grant: the run's own sites, which a URL must match as well as
    /// `allowed_sites`. Empty allows none. Absent for a call without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_sites: Option<Vec<String>>,
}

/// One of a thread's browser tabs (plan 01a27bad): what is kept of it, and, while the profile's
/// browser has it open, how its page is doing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTab {
    pub id: BrowserTabId,
    pub chat_id: ChatId,
    /// The page's address: the last one it showed, or where it opens again.
    pub url: String,
    /// The page's title; empty until it has one.
    #[serde(default)]
    pub title: String,
    /// The tab the thread's Browser pane shows.
    #[serde(default)]
    pub selected: bool,
    /// `None` while the tab is not open in the browser: it was never shown since `otd` started,
    /// or the browser quit. Streaming it (`browser.tabs.stream`) opens it again at `url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<BrowserTabLive>,
}

/// How an open tab's page is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTabLive {
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// The page is a bot check (Cloudflare's "Just a moment..."), which loops forever in this
    /// browser: a client offers **Open in sign-in window** (`browser.open`) instead.
    pub bot_check: bool,
}

/// A thread's browser tabs, in their order. `browser.tabs.subscribe` sends this whenever it
/// changes: a tab opened, closed, moved or selected, or a page's address, title or state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTabs {
    pub chat_id: ChatId,
    pub tabs: Vec<BrowserTab>,
}

impl BrowserTabs {
    /// The selected tab, if the thread has any.
    #[must_use]
    pub fn selected(&self) -> Option<&BrowserTab> {
        self.tabs.iter().find(|tab| tab.selected)
    }
}

/// The area a client shows a tab in, in its points, and its device scale (2 on a Retina screen).
/// The page is laid out to it and frames come at its size. `mobile` lays it out as a phone or a
/// tablet would (a viewport preset in the Browser pane: `meta viewport` honoured, overlay
/// scrollbars), which `Emulation.setDeviceMetricsOverride` calls its mobile flag.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserViewport {
    pub width: f64,
    pub height: f64,
    #[serde(default = "one")]
    pub scale: f64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mobile: bool,
    /// The colour scheme the page sees (`prefers-color-scheme`, by `Emulation.setEmulatedMedia`);
    /// `None` leaves it to the browser, which follows the system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_scheme: Option<BrowserColorScheme>,
}

/// A colour scheme a streamed page is shown in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserColorScheme {
    Light,
    Dark,
}

const fn one() -> f64 {
    1.0
}

/// What `browser.tabs.stream` sends, in this order: `attached` once, `state` now and whenever the
/// page changes, `frame`s while it is followed, and `closed` last.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BrowserTabStream {
    /// The stream is up. `viewer` names it to `browser.tabs.resize`.
    Attached { viewer: u64 },
    /// The page's address, title and state.
    State {
        url: String,
        title: String,
        #[serde(flatten)]
        live: BrowserTabLive,
    },
    /// One screencast frame: a base64 JPEG of the page, whose viewport is `pageWidth` ×
    /// `pageHeight` CSS pixels.
    Frame {
        data: String,
        page_width: f64,
        page_height: f64,
        /// When the browser drew it, in seconds, when it says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timestamp: Option<f64>,
    },
    /// The tab is gone from the browser: closed, or the browser quit. A tab still in
    /// `browser.tabs.list` opens again when streamed again.
    Closed,
}

/// What `browser.tabs.find` found on a tab's page and in its same-origin frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFound {
    /// Matches, all highlighted.
    pub count: u32,
    /// The marked match, counted from 0 through the frames (the page first); `None` when there
    /// are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<u32>,
}

/// What `browser.tabs.pick` does at its point (the element picker, plan 01a27bad).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserPickAction {
    /// Draw the overlay over the element under the point, with its tag and size.
    Hover,
    /// Remove the overlay and describe the element under the point, with a crop of it.
    Pick,
    /// Remove the overlay: picking ended.
    Clear,
}

/// What the overlay labels: the hovered element's tag and size, in CSS pixels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPickHover {
    pub tag: String,
    pub width: u32,
    pub height: u32,
}

/// The element the user picked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPickedElement {
    pub url: String,
    /// A CSS selector that finds it: its id, its `data-testid`, else a short `nth-of-type` path.
    pub selector: String,
    /// Its rendered text.
    pub text: String,
    /// Its outer HTML, as long as the page script keeps.
    pub outer_html: String,
    /// Where it is, in whole CSS pixels from the document's top left.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// A PNG of its part on screen, base64; `None` when none of it is on screen or the browser
    /// could not take one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<String>,
}

/// What `browser.tabs.pick` answered: `hover` for a hover over an element, `element` for a
/// pick on one; neither over no element, and for a clear.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserPicked {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hover: Option<BrowserPickHover>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element: Option<BrowserPickedElement>,
}

/// What `browser.tabs.capture` answered: a region the user marked on a streamed tab (region
/// annotations, plan 01a27bad).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserCaptured {
    pub url: String,
    /// Where it is, in whole CSS pixels from the document's top left.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// A PNG of it, base64; `None` when the browser could not take one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<String>,
}

/// What `browser.tabs.recordStart` answered: a recording of a streamed tab began (plan
/// 01a27bad), made as Settings › Browser says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserRecordingStarted {
    /// Frames a second.
    pub fps: u8,
    /// Key presses and clicks are drawn into the frames.
    pub show_input: bool,
    /// The longest a recording runs: otd stops taking frames after it.
    pub max_seconds: u32,
}

/// What `browser.tabs.recordStop` answered: the recording, saved under its thread as an
/// animated GIF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserRecording {
    /// The file's absolute path on otd's machine.
    pub path: String,
    pub duration_ms: u64,
    /// The frames written: a page that did not change between two is one longer frame.
    pub frames: u32,
    pub bytes: u64,
    /// The size of the frames, in pixels.
    pub width: u32,
    pub height: u32,
}

/// `Input.dispatch*Event` modifier bits, for [`BrowserInput`]'s `modifiers`.
pub mod browser_modifiers {
    pub const ALT: u32 = 1;
    pub const CTRL: u32 = 2;
    pub const META: u32 = 4;
    pub const SHIFT: u32 = 8;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserMouseKind {
    Move,
    Press,
    Release,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserMouseButton {
    #[default]
    None,
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserKeyKind {
    /// A key that types `text` when it has some.
    Down,
    Up,
    /// A key with no text of its own (arrows, Backspace).
    RawDown,
    Char,
}

/// Input for a streamed tab, from a client showing it in a [`BrowserViewport`]. Points count from
/// the frame's top-left corner, in the client's points.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BrowserInput {
    Mouse {
        event: BrowserMouseKind,
        x: f64,
        y: f64,
        #[serde(default)]
        button: BrowserMouseButton,
        #[serde(default)]
        click_count: u32,
        /// [`browser_modifiers`] bits.
        #[serde(default)]
        modifiers: u32,
    },
    /// A wheel or trackpad scroll at (`x`, `y`) by (`deltaX`, `deltaY`).
    Wheel {
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        #[serde(default)]
        modifiers: u32,
    },
    /// A key, in the DOM's terms (`key` "a", `code` "KeyA").
    Key {
        event: BrowserKeyKind,
        key: String,
        #[serde(default)]
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// The Windows virtual key code, which Chrome needs for Enter and the arrows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key_code: Option<u32>,
        #[serde(default)]
        modifiers: u32,
    },
    /// Text typed where the page's focus is, as an input method would (a paste, an emoji).
    Text { text: String },
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn stream_items_and_input_have_their_wire_shape() -> serde_json::Result<()> {
        let state = BrowserTabStream::State {
            url: "https://a.example/".to_owned(),
            title: "A".to_owned(),
            live: BrowserTabLive {
                loading: true,
                bot_check: true,
                ..BrowserTabLive::default()
            },
        };
        let wire = serde_json::to_value(&state)?;
        assert_eq!(
            wire,
            json!({
                "kind": "state", "url": "https://a.example/", "title": "A", "loading": true,
                "canGoBack": false, "canGoForward": false, "botCheck": true,
            })
        );
        assert_eq!(serde_json::from_value::<BrowserTabStream>(wire)?, state);
        assert_eq!(
            serde_json::to_value(BrowserTabStream::Frame {
                data: "AA==".to_owned(),
                page_width: 800.0,
                page_height: 600.0,
                timestamp: None,
            })?,
            json!({ "kind": "frame", "data": "AA==", "pageWidth": 800.0, "pageHeight": 600.0 })
        );
        assert_eq!(
            serde_json::to_value(BrowserTabStream::Closed)?,
            json!({ "kind": "closed" })
        );

        let click: BrowserInput = serde_json::from_value(json!({
            "kind": "mouse", "event": "press", "x": 1.0, "y": 2.0, "button": "left", "clickCount": 1,
        }))?;
        assert_eq!(
            click,
            BrowserInput::Mouse {
                event: BrowserMouseKind::Press,
                x: 1.0,
                y: 2.0,
                button: BrowserMouseButton::Left,
                click_count: 1,
                modifiers: 0,
            }
        );
        let key: BrowserInput = serde_json::from_value(
            json!({ "kind": "key", "event": "rawDown", "key": "Enter", "keyCode": 13 }),
        )?;
        assert!(matches!(
            key,
            BrowserInput::Key {
                key_code: Some(13),
                ..
            }
        ));
        let viewport: BrowserViewport =
            serde_json::from_value(json!({ "width": 10.0, "height": 20.0 }))?;
        assert!((viewport.scale - 1.0).abs() < f64::EPSILON);
        Ok(())
    }
}

/// Whose agent opened a tab (plan 01a27bad): a thread's turn or a loop run. `otd` takes it from the
/// grant the reporting `ot-mcp --browser` holds, never from what that process says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserAgentOwner {
    Chat(ChatId),
    Run(RunId),
}

/// A tab an agent's `ot-mcp --browser` has open in the profile's browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserAgentTab {
    /// The browser's DevTools target id: what `browser.agentTabs.stream` takes.
    pub target_id: String,
    /// The page's address, as last reported.
    pub url: String,
    #[serde(default)]
    pub title: String,
    /// The user has taken control of it (`browser.agentTabs.takeControl`): the agent's input
    /// tools refuse it until the user hands it back.
    #[serde(default)]
    pub held: bool,
}

/// A thread's (or run's) agent tabs, oldest first. `browser.agentTabs.subscribe` sends this
/// whenever one opens, changes or closes, or the process that opened them exits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserAgentTabs {
    pub owner: BrowserAgentOwner,
    pub tabs: Vec<BrowserAgentTab>,
}

/// What `ot-mcp --browser` tells `otd` about one of its tabs (`browser.agentTabs.report`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BrowserAgentTabReport {
    /// A tab opened, or its page's address or title changed.
    Opened {
        target_id: String,
        url: String,
        #[serde(default)]
        title: String,
    },
    /// The tab is closed (or the process no longer has it).
    Closed { target_id: String },
}

/// What `browser.agentTabs.attach` sends: `attached` once, naming the process to
/// `browser.agentTabs.report`. The process's tabs are kept while the subscription is open. Then
/// `held` and `handedBack` as the user takes control of one of its tabs and hands it back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BrowserAgentPresence {
    Attached {
        process: u64,
    },
    /// The user took control of the tab: input to it is the user's until it is handed back.
    Held {
        target_id: String,
    },
    /// The user handed the tab back (or the lock ended with the thread), on `url`.
    HandedBack {
        target_id: String,
        url: String,
    },
}
