//! The Browser pane's page defaults (plan 01a27bad), as the pane applies them: the zoom a tab
//! opens at and the steps ⌘+ and ⌘- take, the colour scheme pages see, where a link that opens a
//! new window goes, what the address bar does with text that is not an address (it searches), and
//! where a page opened from outside the app lands.
//!
//! The values are otd's global settings (`browser.pageZoom`, `browser.pageColorScheme`,
//! `browser.newWindowTarget`, `browser.searchEngine`, `browser.openedLinkTarget`,
//! `browser.agentTabsFloat`, where an
//! agent's tabs show, and the recording's `browser.recordingFrameRate` and
//! `browser.recordingShowInput`), edited in Settings › Browser
//! ([`crate::browser_settings`]) and read into [`PageDefaults`].

use ot_client::SettingEntry;
use ot_client::domain::{
    DEFAULT_PAGE_ZOOM, DEFAULT_RECORDING_FRAME_RATE, NewWindowTarget, OpenedLinkTarget,
    PAGE_ZOOM_LEVELS, PageColorScheme, SearchEngine, SettingKey, new_window_target,
    opened_link_target, page_color_scheme, page_zoom, recording_frame_rate, search_engine,
};

use crate::browser_pane::{ONLY_WEB, normalize_address};

/// The keys [`PageDefaults`] is read from, in the order Settings › Browser lists them.
pub const PAGE_KEYS: [SettingKey; 8] = [
    SettingKey::BrowserPageZoom,
    SettingKey::BrowserPageColorScheme,
    SettingKey::BrowserNewWindowTarget,
    SettingKey::BrowserSearchEngine,
    SettingKey::BrowserOpenedLinkTarget,
    SettingKey::BrowserAgentTabsFloat,
    SettingKey::BrowserRecordingFrameRate,
    SettingKey::BrowserRecordingShowInput,
];

/// What every Browser pane tab starts with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageDefaults {
    /// Percent, one of [`PAGE_ZOOM_LEVELS`].
    pub zoom: u16,
    pub color_scheme: PageColorScheme,
    pub new_window: NewWindowTarget,
    pub search: SearchEngine,
    /// Where a page opened from outside the app lands (`browser.openedLinkTarget`): a Browser
    /// page, or the focused thread's Browser pane.
    pub opened_links: OpenedLinkTarget,
    /// A thread agent's new tab floats over the chat as a live preview; off, it opens in the
    /// thread's Browser pane (`browser.agentTabsFloat`, [`crate::agent_preview`]).
    pub agent_tabs_float: bool,
    /// A recording's frames a second (`browser.recordingFrameRate`).
    pub recording_fps: u8,
    /// A recording draws key presses and clicks into its frames (`browser.recordingShowInput`).
    pub recording_show_input: bool,
}

impl Default for PageDefaults {
    fn default() -> Self {
        Self {
            zoom: DEFAULT_PAGE_ZOOM,
            color_scheme: PageColorScheme::default(),
            new_window: NewWindowTarget::default(),
            search: SearchEngine::default(),
            opened_links: OpenedLinkTarget::default(),
            agent_tabs_float: true,
            recording_fps: DEFAULT_RECORDING_FRAME_RATE,
            recording_show_input: true,
        }
    }
}

impl PageDefaults {
    /// Take one setting's entry; any other key is ignored.
    pub fn apply(&mut self, entry: &SettingEntry) {
        match entry.key {
            SettingKey::BrowserPageZoom => self.zoom = page_zoom(&entry.value),
            SettingKey::BrowserPageColorScheme => {
                self.color_scheme = page_color_scheme(&entry.value);
            }
            SettingKey::BrowserNewWindowTarget => {
                self.new_window = new_window_target(&entry.value);
            }
            SettingKey::BrowserSearchEngine => self.search = search_engine(&entry.value),
            SettingKey::BrowserOpenedLinkTarget => {
                self.opened_links = opened_link_target(&entry.value);
            }
            SettingKey::BrowserAgentTabsFloat => {
                self.agent_tabs_float = entry.value.as_bool().unwrap_or(true);
            }
            SettingKey::BrowserRecordingFrameRate => {
                self.recording_fps = recording_frame_rate(&entry.value);
            }
            SettingKey::BrowserRecordingShowInput => {
                self.recording_show_input = entry.value.as_bool().unwrap_or(true);
            }
            _ => {}
        }
    }

    /// The defaults the entries say, the built-in ones for any missing.
    #[must_use]
    pub fn from_entries(entries: &[SettingEntry]) -> Self {
        let mut defaults = Self::default();
        for entry in entries {
            defaults.apply(entry);
        }
        defaults
    }
}

/// What the address bar makes of what was typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressText {
    /// An address to open, made whole (`localhost:3000` is `http://localhost:3000`).
    Url(String),
    /// Words to search for.
    Search(String),
}

/// Whether `text` is an address or a search. An http or https address, a host with a dot
/// (`example.com/docs`) or a local one (`localhost:5173`) is an address; anything with a space,
/// a single word (`rust`) or text after a leading `?` is a search. Another scheme (`file:`,
/// `javascript:`) and empty text are refused, with the reason.
pub fn classify_address(text: &str) -> Result<AddressText, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Type an address or a search".to_owned());
    }
    if let Some(query) = text.strip_prefix('?') {
        let query = query.trim();
        return if query.is_empty() {
            Err("Type what to search for after ?".to_owned())
        } else {
            Ok(AddressText::Search(query.to_owned()))
        };
    }
    match normalize_address(text) {
        Ok(url) => Ok(AddressText::Url(url)),
        // `ftp://…`, `javascript:…`: never searched for, so a pasted script is never run either.
        Err(reason) if reason == ONLY_WEB && !text.contains(char::is_whitespace) => Err(reason),
        Err(_) => Ok(AddressText::Search(text.to_owned())),
    }
}

/// The address the address bar opens for `text`: the address itself, or `engine`'s search for it.
pub fn address_or_search(text: &str, engine: &SearchEngine) -> Result<String, String> {
    Ok(match classify_address(text)? {
        AddressText::Url(url) => url,
        AddressText::Search(query) => engine.search_url(&query),
    })
}

/// The zoom level after `zoom` going in (`true`, ⌘+) or out (⌘-): the next of
/// [`PAGE_ZOOM_LEVELS`], or `zoom` itself at either end.
#[must_use]
pub fn step_zoom(zoom: u16, zoom_in: bool) -> u16 {
    if zoom_in {
        PAGE_ZOOM_LEVELS
            .into_iter()
            .find(|level| *level > zoom)
            .unwrap_or(zoom)
    } else {
        PAGE_ZOOM_LEVELS
            .into_iter()
            .rev()
            .find(|level| *level < zoom)
            .unwrap_or(zoom)
    }
}

/// "125%".
#[must_use]
pub fn zoom_label(zoom: u16) -> String {
    format!("{zoom}%")
}

#[cfg(test)]
mod tests;
