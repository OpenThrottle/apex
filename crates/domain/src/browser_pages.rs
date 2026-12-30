//! The Browser pane's page defaults (plan 01a27bad), global settings that apply to native and
//! streamed tabs alike: the zoom a tab opens at (`browser.pageZoom`), the colour scheme pages see
//! (`browser.pageColorScheme`), where a link that opens a new window goes
//! (`browser.newWindowTarget`) and the search engine for address-bar text that is not an address
//! (`browser.searchEngine`). Their typed forms live here, shared by `otd` and the apps.

use serde_json::Value;

/// The zoom levels a tab steps through with ⌘+ and ⌘-, in percent, as browsers have them.
pub const PAGE_ZOOM_LEVELS: [u16; 17] = [
    25, 33, 50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500,
];

/// The zoom a tab opens at when `browser.pageZoom` is unset.
pub const DEFAULT_PAGE_ZOOM: u16 = 100;

/// The frame rates a Browser pane recording may be made at (`browser.recordingFrameRate`), in
/// frames a second.
pub const RECORDING_FRAME_RATES: [u8; 4] = [5, 10, 15, 24];

/// The frame rate a recording is made at when `browser.recordingFrameRate` is unset.
pub const DEFAULT_RECORDING_FRAME_RATE: u8 = 10;

/// The colour scheme pages see (`prefers-color-scheme`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PageColorScheme {
    /// The app's own: its light or dark appearance, or the system's when it follows the system.
    #[default]
    App,
    Light,
    Dark,
}

impl PageColorScheme {
    pub const ALL: [Self; 3] = [Self::App, Self::Light, Self::Dark];

    /// The stored form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// The scheme a stored string names.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|scheme| scheme.as_str() == text)
    }
}

/// Where a link that opens a new window (`target=_blank`, `window.open`) goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NewWindowTarget {
    /// A new tab in the thread's Browser pane.
    #[default]
    NewTab,
    /// The tab the link was in.
    SameTab,
}

impl NewWindowTarget {
    pub const ALL: [Self; 2] = [Self::NewTab, Self::SameTab];

    /// The stored form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NewTab => "newTab",
            Self::SameTab => "sameTab",
        }
    }

    /// The target a stored string names.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|target| target.as_str() == text)
    }
}

/// Where a page opened from outside the app lands (plan 01a27bad): a link macOS hands the app as
/// the default browser.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OpenedLinkTarget {
    /// A standalone Browser page in the window's tab strip.
    #[default]
    BrowserPage,
    /// The focused thread's Browser pane, or a Browser page when no thread is on screen.
    ThreadPane,
}

impl OpenedLinkTarget {
    pub const ALL: [Self; 2] = [Self::BrowserPage, Self::ThreadPane];

    /// The stored form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BrowserPage => "browserPage",
            Self::ThreadPane => "threadPane",
        }
    }

    /// The target a stored string names.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|target| target.as_str() == text)
    }
}

/// Where a page that a command in a terminal opens goes (plan 01a2bf4e): one opened through the
/// `BROWSER` launcher `otd` gives its terminals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CommandPageTarget {
    /// The Browser pane of the thread the terminal was opened from.
    #[default]
    Thread,
    /// The browser of the computer `otd` runs on.
    Computer,
}

impl CommandPageTarget {
    pub const ALL: [Self; 2] = [Self::Thread, Self::Computer];

    /// The stored form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Thread => "thread",
            Self::Computer => "computer",
        }
    }

    /// The target a stored string names.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|target| target.as_str() == text)
    }
}

/// A built-in search engine: its stored id, its name and its address, `%s` standing for the
/// query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub template: &'static str,
}

/// The built-in search engines, the default first.
pub const SEARCH_PRESETS: [SearchPreset; 5] = [
    SearchPreset {
        id: "google",
        name: "Google",
        template: "https://www.google.com/search?q=%s",
    },
    SearchPreset {
        id: "duckduckgo",
        name: "DuckDuckGo",
        template: "https://duckduckgo.com/?q=%s",
    },
    SearchPreset {
        id: "bing",
        name: "Bing",
        template: "https://www.bing.com/search?q=%s",
    },
    SearchPreset {
        id: "kagi",
        name: "Kagi",
        template: "https://kagi.com/search?q=%s",
    },
    SearchPreset {
        id: "brave",
        name: "Brave Search",
        template: "https://search.brave.com/search?q=%s",
    },
];

/// The search engine for address-bar text that is not an address.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SearchEngine {
    /// One of [`SEARCH_PRESETS`], by id.
    Preset(&'static str),
    /// An http or https address with `%s` where the query goes.
    Custom(String),
}

impl Default for SearchEngine {
    fn default() -> Self {
        Self::Preset(SEARCH_PRESETS[0].id)
    }
}

impl SearchEngine {
    /// The engine a stored string names: a preset's id, else a custom address. `None` for
    /// neither.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some(preset) = SEARCH_PRESETS.iter().find(|preset| preset.id == text) {
            return Some(Self::Preset(preset.id));
        }
        check_search_template(text).ok()?;
        Some(Self::Custom(text.to_owned()))
    }

    /// The stored form.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Preset(id) => id,
            Self::Custom(template) => template,
        }
    }

    /// What to call it: a preset's name, a custom engine's host ("search.example").
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Preset(id) => SEARCH_PRESETS
                .iter()
                .find(|preset| preset.id == *id)
                .map_or(SEARCH_PRESETS[0].name, |preset| preset.name),
            Self::Custom(template) => template
                .split_once("://")
                .map_or(template.as_str(), |(_, rest)| rest)
                .split(['/', '?', '#'])
                .next()
                .unwrap_or_default(),
        }
    }

    /// The address with `%s`.
    #[must_use]
    pub fn template(&self) -> &str {
        match self {
            Self::Preset(id) => SEARCH_PRESETS
                .iter()
                .find(|preset| preset.id == *id)
                .map_or(SEARCH_PRESETS[0].template, |preset| preset.template),
            Self::Custom(template) => template,
        }
    }

    /// The address that searches for `query`: the template with every `%s` replaced by the query,
    /// percent-encoded (a space as `+`).
    #[must_use]
    pub fn search_url(&self, query: &str) -> String {
        self.template().replace("%s", &encode_query(query.trim()))
    }
}

/// Why `template` cannot be a custom search engine: it must be an http or https address with
/// `%s` in it.
pub fn check_search_template(template: &str) -> Result<(), &'static str> {
    let template = template.trim();
    let lower = template.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or("must be an http or https address")?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() || host.contains("%s") {
        return Err("must name a host before %s");
    }
    if template.chars().any(char::is_whitespace) {
        return Err("must not contain spaces");
    }
    if !template.contains("%s") {
        return Err("must contain %s where the search goes");
    }
    Ok(())
}

/// `query` as a URL query value: unreserved characters kept, a space as `+`, the rest
/// percent-encoded as UTF-8.
fn encode_query(query: &str) -> String {
    let mut out = String::with_capacity(query.len());
    for byte in query.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The typed form of a `browser.pageZoom` value, in percent; [`DEFAULT_PAGE_ZOOM`] when it is
/// not one of [`PAGE_ZOOM_LEVELS`] (which a validated value always is).
#[must_use]
pub fn page_zoom(value: &Value) -> u16 {
    value
        .as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .filter(|n| PAGE_ZOOM_LEVELS.contains(n))
        .unwrap_or(DEFAULT_PAGE_ZOOM)
}

/// The typed form of a `browser.recordingFrameRate` value, in frames a second;
/// [`DEFAULT_RECORDING_FRAME_RATE`] when it is not one of [`RECORDING_FRAME_RATES`].
#[must_use]
pub fn recording_frame_rate(value: &Value) -> u8 {
    value
        .as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .filter(|n| RECORDING_FRAME_RATES.contains(n))
        .unwrap_or(DEFAULT_RECORDING_FRAME_RATE)
}

/// The typed form of a `browser.pageColorScheme` value.
#[must_use]
pub fn page_color_scheme(value: &Value) -> PageColorScheme {
    value
        .as_str()
        .and_then(PageColorScheme::parse)
        .unwrap_or_default()
}

/// The typed form of a `browser.newWindowTarget` value.
#[must_use]
pub fn new_window_target(value: &Value) -> NewWindowTarget {
    value
        .as_str()
        .and_then(NewWindowTarget::parse)
        .unwrap_or_default()
}

/// The typed form of a `browser.openedLinkTarget` value.
#[must_use]
pub fn opened_link_target(value: &Value) -> OpenedLinkTarget {
    value
        .as_str()
        .and_then(OpenedLinkTarget::parse)
        .unwrap_or_default()
}

/// The typed form of a `terminal.openPagesIn` value.
#[must_use]
pub fn command_page_target(value: &Value) -> CommandPageTarget {
    value
        .as_str()
        .and_then(CommandPageTarget::parse)
        .unwrap_or_default()
}

/// The typed form of a `browser.searchEngine` value.
#[must_use]
pub fn search_engine(value: &Value) -> SearchEngine {
    value
        .as_str()
        .and_then(SearchEngine::parse)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_search_puts_the_encoded_query_where_percent_s_is() {
        let google = SearchEngine::default();
        assert_eq!(
            google.search_url(" rust borrow checker "),
            "https://www.google.com/search?q=rust+borrow+checker"
        );
        assert_eq!(
            SearchEngine::Preset("duckduckgo").search_url("a&b=c/é"),
            "https://duckduckgo.com/?q=a%26b%3Dc%2F%C3%A9"
        );
        let custom = SearchEngine::parse("https://search.example/find?q=%s&src=ot");
        assert_eq!(
            custom.as_ref().map(SearchEngine::name),
            Some("search.example")
        );
        assert_eq!(google.name(), "Google");
        assert_eq!(
            custom.map(|engine| engine.search_url("x y")),
            Some("https://search.example/find?q=x+y&src=ot".to_owned())
        );
    }

    #[test]
    fn a_custom_engine_is_an_http_address_with_percent_s() {
        assert!(check_search_template("https://s.example/?q=%s").is_ok());
        assert!(check_search_template("http://localhost:8080/search?q=%s").is_ok());
        assert!(check_search_template("https://s.example/?q=").is_err());
        assert!(check_search_template("ftp://s.example/?q=%s").is_err());
        assert!(check_search_template("s.example/?q=%s").is_err());
        assert!(check_search_template("https://%s.example/").is_err());
        assert!(check_search_template("https://s.example/?q=%s and").is_err());
        assert_eq!(
            SearchEngine::parse("bing"),
            Some(SearchEngine::Preset("bing"))
        );
        assert_eq!(SearchEngine::parse("nonsense"), None);
    }

    #[test]
    fn stored_values_read_back_with_defaults_for_anything_else() {
        assert_eq!(page_zoom(&json!(125)), 125);
        assert_eq!(page_zoom(&json!(123)), DEFAULT_PAGE_ZOOM);
        assert_eq!(page_zoom(&Value::Null), DEFAULT_PAGE_ZOOM);
        assert_eq!(page_color_scheme(&json!("dark")), PageColorScheme::Dark);
        assert_eq!(page_color_scheme(&json!("x")), PageColorScheme::App);
        assert_eq!(
            new_window_target(&json!("sameTab")),
            NewWindowTarget::SameTab
        );
        assert_eq!(new_window_target(&Value::Null), NewWindowTarget::NewTab);
        assert_eq!(search_engine(&json!("kagi")), SearchEngine::Preset("kagi"));
        assert_eq!(search_engine(&json!(3)), SearchEngine::default());
    }
}
