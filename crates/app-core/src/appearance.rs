//! Appearance: the colour scheme, themes, accent and fonts, and the Settings page that edits them
//! (plan 9be2c046 decisions 4 to 6).
//!
//! The choices are per device, like [`TextScale`]: each app stores an [`AppearancePrefs`] locally
//! (the Dioxus app in its prefs JSON under an `appearance` key, the SwiftUI app as the same JSON in
//! `UserDefaults`) and nothing goes to the daemon. Reading never fails: whatever is stored is
//! normalised: a bad accent is dropped and an empty custom font is the system one. A theme id is kept as
//! stored even when the [`ThemeCatalogue`] does not have it, and draws as the default palette until
//! it does (plan 01a2c5ba decision 8).
//!
//! [`AppearancePrefs::view`] resolves the choice into the strings both UIs apply as they are
//! ([`AppearanceView`]); [`AppearancePrefs::page`] builds the page's rows ([`AppearancePageView`]).
//! The `with_*` functions are the only edits, each returning normalised prefs, so the two UIs
//! cannot disagree. The UIs decide nothing.

use std::sync::OnceLock;

use ot_design_tokens::{DEFAULT_PALETTE, Tokens};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use ot_themes::Color;

use crate::appearance_preview::{AppearancePreviewView, PreviewLanguage};
use crate::terminal_appearance::{
    TERMINAL_THEME_FOLLOW_APP, TerminalFont, clamp_terminal_font_size, default_terminal_font_size,
    normalised_terminal_theme,
};
use crate::text_scale::TextScale;
use crate::theme_catalogue::{CatalogueTheme, ThemeCatalogue, ThemeImageLook, ThemeSide};
use crate::theme_image::ThemeImage;

/// The system UI font stack: what `--ot-font-ui` defaults to in the tokens CSS.
pub const FONT_STACK_SYSTEM: &str =
    "-apple-system, BlinkMacSystemFont, \"Segoe UI\", system-ui, sans-serif";
/// The system monospace stack: what `--ot-font-mono` defaults to in the tokens CSS.
pub const FONT_STACK_SYSTEM_MONO: &str = "ui-monospace, \"SF Mono\", Menlo, monospace";
/// The serif stack.
pub const FONT_STACK_SERIF: &str = "ui-serif, \"New York\", Georgia, serif";

/// The longest a panel may take to slide open or closed.
pub const PANEL_MS_MAX: u16 = 400;

/// The longest custom family name kept, in characters.
const MAX_FONT_NAME: usize = 100;

/// The colour tokens each swatch previews, in order: surface, raised surface, text, active, success.
const PREVIEW_TOKENS: [&str; 5] = [
    "surface",
    "surface-raised",
    "text",
    "tone-active",
    "tone-success",
];

/// Which appearance the app draws in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AppearanceScheme {
    /// Follow the operating system.
    #[default]
    System,
    Light,
    Dark,
}

impl AppearanceScheme {
    /// Every choice, in the order they are listed.
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    const fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// The one after this, as Change appearance cycles them.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }

    /// The side drawn: `system_dark` is what the operating system shows.
    #[must_use]
    pub const fn side(self, system_dark: bool) -> ThemeSide {
        match self {
            Self::System => ThemeSide::of(system_dark),
            Self::Light => ThemeSide::Light,
            Self::Dark => ThemeSide::Dark,
        }
    }

    /// The scheme for a stored id; anything unknown is [`AppearanceScheme::System`].
    fn from_id(id: &str) -> Self {
        match id {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
}

impl Serialize for AppearanceScheme {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.id())
    }
}

impl<'de> Deserialize<'de> for AppearanceScheme {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Value::deserialize(deserializer)?
            .as_str()
            .map_or(Self::System, Self::from_id))
    }
}

/// A font choice. Stored as one string: `system`, `system-mono`, `serif`, or any other non-empty
/// text, which is the name of an installed family.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontChoice {
    /// The system UI font.
    #[default]
    System,
    /// The system monospace font.
    SystemMono,
    /// The system serif font.
    Serif,
    /// An installed family, falling back to the system font when it is missing.
    Custom { name: String },
}

impl FontChoice {
    /// The choice for a stored string, as [`FontChoice::to_stored`] writes it. Empty text is
    /// [`FontChoice::System`].
    #[must_use]
    pub fn from_stored(stored: &str) -> Self {
        match stored.trim() {
            "" | "system" => Self::System,
            "system-mono" => Self::SystemMono,
            "serif" => Self::Serif,
            name => {
                let name = clean_font_name(name);
                if name.is_empty() {
                    Self::System
                } else {
                    Self::Custom { name }
                }
            }
        }
    }

    /// A custom family from what the user typed: empty text is [`FontChoice::System`] (and, for
    /// the code font, normalises to system mono).
    #[must_use]
    pub fn custom(name: &str) -> Self {
        let name = clean_font_name(name);
        if name.is_empty() {
            Self::System
        } else {
            Self::Custom { name }
        }
    }

    /// The stored form.
    #[must_use]
    pub fn to_stored(&self) -> String {
        match self {
            Self::System => "system".to_owned(),
            Self::SystemMono => "system-mono".to_owned(),
            Self::Serif => "serif".to_owned(),
            Self::Custom { name } => name.clone(),
        }
    }
}

impl Serialize for FontChoice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_stored())
    }
}

impl<'de> Deserialize<'de> for FontChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Value::deserialize(deserializer)?
            .as_str()
            .map_or(Self::System, Self::from_stored))
    }
}

/// A family name without control characters, trimmed and capped.
fn clean_font_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(MAX_FONT_NAME)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// A CSS string for a family name: quoted, with everything that could end the string or the
/// style block written as a hex escape.
fn css_quoted(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 2);
    out.push('"');
    for c in name.chars() {
        match c {
            '"' | '\\' | '<' | '>' | '&' | '\'' | ';' | '{' | '}' => {
                out.push_str(&format!("\\{:x} ", u32::from(c)));
            }
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `#rrggbb` in any case as `#RRGGBB`; anything else is none.
fn normalised_accent(hex: &str) -> Option<String> {
    let digits = hex.trim().strip_prefix('#')?;
    (digits.len() == 6 && digits.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| format!("#{}", digits.to_ascii_uppercase()))
}

/// The design tokens, loaded once. None if they fail to load, which the committed file never does.
pub(crate) fn tokens() -> Option<&'static Tokens> {
    static TOKENS: OnceLock<Option<Tokens>> = OnceLock::new();
    TOKENS
        .get_or_init(|| {
            Tokens::load()
                .inspect_err(|err| tracing::warn!(%err, "design tokens did not load"))
                .ok()
        })
        .as_ref()
}

/// What a device stores. Always normalised once it has been through [`AppearancePrefs::normalised`]
/// (which reading and every `with_*` do).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearancePrefs {
    pub scheme: AppearanceScheme,
    /// The theme light is drawn in: a [`ThemeCatalogue`] id, kept when the catalogue lacks it.
    pub light_theme: String,
    /// The theme dark is drawn in, likewise.
    pub dark_theme: String,
    /// `#RRGGBB`: recolours the active tone and the focus ring, over both themes. None keeps each
    /// theme's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    pub ui_font: FontChoice,
    pub mono_font: FontChoice,
    /// The terminal's font family.
    pub terminal_font: TerminalFont,
    /// The terminal's font size in points, independent of the text size.
    pub terminal_font_size: u16,
    /// `follow-app` or a built-in terminal theme's id.
    pub terminal_theme: String,
    /// The language the Preview card's code sample shows.
    pub preview_language: PreviewLanguage,
    /// Math in replies and Markdown previews is typeset (plan 01a2c5ba decision 14).
    pub render_math: bool,
    /// How long a panel takes to slide open or closed, in milliseconds up to [`PANEL_MS_MAX`]; 0 is at
    /// once (plan 01a2c5ba decision 15).
    pub panel_ms: u16,
    /// Broadcast mode: sensitive text is hidden while the screen is shared ([`crate::broadcast`]).
    pub broadcast_mode: bool,
    /// The last default of `otd`'s this device switched to ([`AppearancePrefs::with_machine_default`]).
    pub theme_revision: u64,
    /// The CSS of published themes the user allowed on this device: the SHA-256 of each exact text,
    /// the latest last.
    pub allowed_css: Vec<String>,
}

impl Default for AppearancePrefs {
    fn default() -> Self {
        Self {
            scheme: AppearanceScheme::System,
            light_theme: DEFAULT_PALETTE.to_owned(),
            dark_theme: DEFAULT_PALETTE.to_owned(),
            accent: None,
            ui_font: FontChoice::System,
            mono_font: FontChoice::SystemMono,
            terminal_font: TerminalFont::SameAsAppMono,
            terminal_font_size: default_terminal_font_size(),
            terminal_theme: TERMINAL_THEME_FOLLOW_APP.to_owned(),
            preview_language: PreviewLanguage::default(),
            render_math: false,
            panel_ms: 0,
            broadcast_mode: false,
            theme_revision: 0,
            allowed_css: Vec::new(),
        }
    }
}

/// Reads whatever is there, field by field: a missing, mistyped or unknown value is that field's
/// default, and a value that is not an object at all is the defaults. Never an error, so a bad
/// `appearance` key cannot fail the whole prefs file.
impl<'de> Deserialize<'de> for AppearancePrefs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_value(&Value::deserialize(deserializer)?))
    }
}

impl AppearancePrefs {
    /// The prefs in a JSON value (the `appearance` key of the prefs file), normalised.
    #[must_use]
    pub fn from_value(value: &Value) -> Self {
        let text = |key: &str| value.get(key).and_then(Value::as_str);
        let defaults = Self::default();
        // Before the two sides were split, one `palette` was both.
        let theme = |key: &str| {
            text(key)
                .or_else(|| text("palette"))
                .unwrap_or_default()
                .to_owned()
        };
        Self {
            scheme: text("scheme").map_or(defaults.scheme, AppearanceScheme::from_id),
            light_theme: theme("lightTheme"),
            dark_theme: theme("darkTheme"),
            accent: text("accent").map(str::to_owned),
            ui_font: text("uiFont").map_or(defaults.ui_font, FontChoice::from_stored),
            mono_font: text("monoFont").map_or(defaults.mono_font, FontChoice::from_stored),
            terminal_font: text("terminalFont")
                .map_or(defaults.terminal_font, TerminalFont::from_stored),
            terminal_font_size: value
                .get("terminalFontSize")
                .and_then(|size| {
                    // A float (or an integer past i64) rounds, saturating, then clamps.
                    size.as_i64()
                        .or_else(|| size.as_f64().map(|f| f.round() as i64))
                })
                .map_or(defaults.terminal_font_size, clamp_terminal_font_size),
            terminal_theme: text("terminalTheme").map_or(defaults.terminal_theme, str::to_owned),
            preview_language: text("previewLanguage")
                .map_or(defaults.preview_language, PreviewLanguage::from_id),
            render_math: value
                .get("renderMath")
                .and_then(Value::as_bool)
                .unwrap_or_default(),
            panel_ms: value
                .get("panelMs")
                .and_then(Value::as_u64)
                .map_or(0, |ms| u16::try_from(ms).unwrap_or(PANEL_MS_MAX)),
            broadcast_mode: value
                .get("broadcastMode")
                .and_then(Value::as_bool)
                .unwrap_or_default(),
            theme_revision: value
                .get("themeRevision")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            allowed_css: value
                .get("allowedCss")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|hash| hash.as_str().map(str::to_owned))
                .collect(),
        }
        .normalised()
    }

    /// The prefs in stored JSON text. Unparseable text is the defaults.
    #[must_use]
    pub fn from_json(json: &str) -> Self {
        serde_json::from_str::<Value>(json)
            .map_or_else(|_| Self::default(), |v| Self::from_value(&v))
    }

    /// The stored JSON text.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.clone().normalised()).unwrap_or_else(|_| "{}".to_owned())
    }

    /// An empty theme id becomes the default palette, a bad accent is dropped, an empty custom
    /// font is the system one, and the code font is system mono or a custom family.
    #[must_use]
    pub fn normalised(mut self) -> Self {
        for id in [&mut self.light_theme, &mut self.dark_theme] {
            if id.trim().is_empty() {
                DEFAULT_PALETTE.clone_into(id);
            }
        }
        self.accent = self.accent.as_deref().and_then(normalised_accent);
        self.ui_font = match self.ui_font {
            FontChoice::Custom { name } => FontChoice::custom(&name),
            other => other,
        };
        self.mono_font = match self.mono_font {
            FontChoice::Custom { name } => match FontChoice::custom(&name) {
                custom @ FontChoice::Custom { .. } => custom,
                _ => FontChoice::SystemMono,
            },
            _ => FontChoice::SystemMono,
        };
        self.terminal_font = self.terminal_font.normalised();
        self.terminal_font_size = clamp_terminal_font_size(i64::from(self.terminal_font_size));
        self.terminal_theme = normalised_terminal_theme(&self.terminal_theme);
        self.panel_ms = self.panel_ms.min(PANEL_MS_MAX);
        self
    }

    #[must_use]
    pub fn with_scheme(mut self, scheme: AppearanceScheme) -> Self {
        self.scheme = scheme;
        self.normalised()
    }

    #[must_use]
    pub fn with_side_theme(
        mut self,
        catalogue: &ThemeCatalogue,
        side: ThemeSide,
        id: &str,
    ) -> Self {
        // A theme with one side can be chosen only for that one.
        if catalogue.get(id).is_none_or(|theme| theme.has(side)) {
            id.clone_into(match side {
                ThemeSide::Light => &mut self.light_theme,
                ThemeSide::Dark => &mut self.dark_theme,
            });
        }
        self.normalised()
    }

    /// The theme for both sides, or for the only one it has.
    #[must_use]
    pub fn with_theme(self, catalogue: &ThemeCatalogue, id: &str) -> Self {
        ThemeSide::ALL.into_iter().fold(self, |prefs, side| {
            prefs.with_side_theme(catalogue, side, id)
        })
    }

    /// The default palette on each side that is `id`: the theme was deleted.
    #[must_use]
    pub fn without_theme(mut self, id: &str) -> Self {
        for chosen in [&mut self.light_theme, &mut self.dark_theme] {
            if chosen == id {
                DEFAULT_PALETTE.clone_into(chosen);
            }
        }
        self
    }

    /// The stored theme id for a side.
    #[must_use]
    pub fn theme(&self, side: ThemeSide) -> &str {
        match side {
            ThemeSide::Light => &self.light_theme,
            ThemeSide::Dark => &self.dark_theme,
        }
    }

    /// `None` goes back to each theme's own colour.
    #[must_use]
    pub fn with_accent(mut self, accent: Option<String>) -> Self {
        self.accent = accent;
        self.normalised()
    }

    #[must_use]
    pub fn with_render_math(mut self, on: bool) -> Self {
        self.render_math = on;
        self.normalised()
    }

    #[must_use]
    pub fn with_broadcast_mode(mut self, on: bool) -> Self {
        self.broadcast_mode = on;
        self.normalised()
    }

    /// Milliseconds, 0 for no panel animations.
    #[must_use]
    pub fn with_panel_ms(mut self, ms: u16) -> Self {
        self.panel_ms = ms;
        self.normalised()
    }

    #[must_use]
    pub fn with_ui_font(mut self, font: FontChoice) -> Self {
        self.ui_font = font;
        self.normalised()
    }

    #[must_use]
    pub fn with_mono_font(mut self, font: FontChoice) -> Self {
        self.mono_font = font;
        self.normalised()
    }

    #[must_use]
    pub fn with_terminal_font(mut self, font: TerminalFont) -> Self {
        self.terminal_font = font;
        self.normalised()
    }

    /// Points, clamped to the allowed range.
    #[must_use]
    pub fn with_terminal_font_size(mut self, points: i64) -> Self {
        self.terminal_font_size = clamp_terminal_font_size(points);
        self.normalised()
    }

    /// A built-in theme's id, or `follow-app`; anything unknown follows the app.
    #[must_use]
    pub fn with_terminal_theme(mut self, id: &str) -> Self {
        id.clone_into(&mut self.terminal_theme);
        self.normalised()
    }

    #[must_use]
    pub fn with_preview_language(mut self, language: PreviewLanguage) -> Self {
        self.preview_language = language;
        self.normalised()
    }

    /// The Appearance page's Preview card, showing the chosen language.
    #[must_use]
    pub fn preview(&self) -> AppearancePreviewView {
        AppearancePreviewView::new(self.preview_language)
    }

    /// What both UIs apply.
    #[must_use]
    pub fn view(&self, catalogue: &ThemeCatalogue) -> AppearanceView {
        let prefs = self.clone().normalised();
        let shown = |side| catalogue.resolve(prefs.theme(side), side);
        let theme_id =
            |side| shown(side).map_or_else(|| DEFAULT_PALETTE.to_owned(), |theme| theme.id.clone());
        let ui_stack = font_stack(&prefs.ui_font, FONT_STACK_SYSTEM);
        let mono_stack = font_stack(&prefs.mono_font, FONT_STACK_SYSTEM_MONO);
        let scheme_attribute = match prefs.scheme {
            AppearanceScheme::System => None,
            scheme => Some(scheme.id().to_owned()),
        };
        let mut css = format!("--ot-font-ui: {ui_stack}; --ot-font-mono: {mono_stack};");
        if let Some(accent) = &prefs.accent {
            // The focus ring is drawn in the active tone, so one variable recolours both.
            css.push_str(&format!(" --ot-color-tone-active: {accent};"));
        }
        let family = |font: &FontChoice| match font {
            FontChoice::Custom { name } => Some(name.clone()),
            _ => None,
        };
        AppearanceView {
            palette: theme_id(ThemeSide::Light),
            light_theme: theme_id(ThemeSide::Light),
            dark_theme: theme_id(ThemeSide::Dark),
            theme_css: ThemeSide::ALL
                .into_iter()
                .filter_map(|side| Some(shown(side)?.css(side)))
                .collect(),
            scheme_attribute,
            focus_ring: prefs.accent.clone(),
            accent: prefs.accent.clone(),
            ui_font_stack: ui_stack,
            mono_font_stack: mono_stack,
            ui_font_family: family(&prefs.ui_font),
            ui_font_design: match prefs.ui_font {
                FontChoice::SystemMono => FontDesign::Monospaced,
                FontChoice::Serif => FontDesign::Serif,
                _ => FontDesign::Default,
            },
            mono_font_family: family(&prefs.mono_font),
            css_variables: css,
        }
    }

    /// The own CSS of the theme `side` is drawn in, for the app's page only; empty when it has none,
    /// and while it waits for the user ([`AppearancePrefs::held_css`]).
    /// It is not in [`AppearanceView`], so no sandboxed visual can get it. CSS that is not allowed,
    /// which only a theme being edited can hold, is left out.
    #[must_use]
    pub fn custom_css(&self, catalogue: &ThemeCatalogue, side: ThemeSide) -> String {
        let prefs = self.clone().normalised();
        catalogue
            .resolve(prefs.theme(side), side)
            .filter(|theme| prefs.held_css(theme).is_none())
            .and_then(|theme| theme.theme().css.clone())
            .filter(|css| ot_themes::check_css(css).is_ok())
            .unwrap_or_default()
    }

    /// The background image of the theme this side is drawn in. It is for the app's page only, as
    /// the CSS is. Nothing else of the prefs changes it, so it is loaded once.
    #[must_use]
    pub fn theme_image(&self, catalogue: &ThemeCatalogue, side: ThemeSide) -> Option<ThemeImage> {
        let prefs = self.clone().normalised();
        catalogue.resolve(prefs.theme(side), side)?.image().cloned()
    }

    /// Whether light text reads better than dark on `side`'s page: for what the system draws over it.
    /// A theme's light side can have a dark background, so the side alone does not say.
    #[must_use]
    pub fn on_dark(&self, catalogue: &ThemeCatalogue, side: ThemeSide) -> bool {
        let prefs = self.clone().normalised();
        let surface = catalogue
            .resolve(prefs.theme(side), side)
            .and_then(|theme| theme.color(side, "surface"))
            .and_then(Color::from_hex);
        surface.map_or(side == ThemeSide::Dark, |surface| {
            let (white, black) = (Color::new(255, 255, 255), Color::new(0, 0, 0));
            surface.contrast(white) > surface.contrast(black)
        })
    }

    /// How [`AppearancePrefs::theme_image`] is drawn.
    #[must_use]
    pub fn theme_image_look(
        &self,
        catalogue: &ThemeCatalogue,
        side: ThemeSide,
    ) -> Option<ThemeImageLook> {
        let prefs = self.clone().normalised();
        let theme = catalogue.resolve(prefs.theme(side), side)?;
        theme.image_look(side, prefs.held_css(theme).is_none())
    }

    /// The Settings page's rows for these prefs and this text size.
    #[must_use]
    pub fn page(&self, catalogue: &ThemeCatalogue, text_scale: TextScale) -> AppearancePageView {
        let prefs = self.clone().normalised();
        let shown = |side| catalogue.resolve(prefs.theme(side), side);
        let shows = |theme: &CatalogueTheme, side| shown(side).is_some_and(|s| s.id == theme.id);
        let scheme = AppearanceScheme::ALL
            .into_iter()
            .map(|choice| SchemeChoiceView {
                scheme: choice,
                label: choice.label().to_owned(),
                selected: choice == prefs.scheme,
            })
            .collect();
        let palettes = catalogue
            .themes()
            .iter()
            .map(|theme| {
                let selected_light = shows(theme, ThemeSide::Light);
                let selected_dark = shows(theme, ThemeSide::Dark);
                PaletteSwatchView {
                    id: theme.id.clone(),
                    label: theme.label.clone(),
                    selected: (selected_light || !theme.has(ThemeSide::Light))
                        && (selected_dark || !theme.has(ThemeSide::Dark)),
                    selected_light,
                    selected_dark,
                    light: preview(theme, ThemeSide::Light),
                    dark: preview(theme, ThemeSide::Dark),
                }
            })
            .collect();
        let active = |side| {
            shown(side)
                .and_then(|theme| theme.color(side, "tone-active"))
                .unwrap_or_default()
                .to_owned()
        };
        AppearancePageView {
            scheme_label: "Color scheme".to_owned(),
            scheme_help: "Follow the system, or always use light or dark.".to_owned(),
            scheme,
            palette_label: "Theme".to_owned(),
            palette_help: "The colors the app is drawn in. Pick a theme for both, or its light or dark preview for that one alone."
                .to_owned(),
            palettes,
            theme_sides: ThemeSide::ALL
                .into_iter()
                .map(|side| ThemeSideView {
                    label: side.label().to_owned(),
                    theme: shown(side).map_or_else(String::new, |theme| theme.label.clone()),
                    missing: catalogue
                        .available(prefs.theme(side), side)
                        .is_none()
                        .then(|| missing_theme(prefs.theme(side))),
                })
                .collect(),
            accent_label: "Accent color".to_owned(),
            accent_help:
                "Recolors active states and the focus ring. Reset it to use the theme's own."
                    .to_owned(),
            accent: prefs.accent.clone(),
            accent_default_light: active(ThemeSide::Light),
            accent_default_dark: active(ThemeSide::Dark),
            can_reset_accent: prefs.accent.is_some(),
            ui_font: font_row(
                "Interface font",
                "The font for text across the app.",
                &prefs.ui_font,
                &[
                    FontChoice::System,
                    FontChoice::SystemMono,
                    FontChoice::Serif,
                ],
                FONT_STACK_SYSTEM,
            ),
            mono_font: font_row(
                "Code font",
                "The font for code, paths and logs.",
                &prefs.mono_font,
                &[FontChoice::SystemMono],
                FONT_STACK_SYSTEM_MONO,
            ),
            text_size_label: "Text size".to_owned(),
            text_size_help: "Scales text and the spacing around it. Also Cmd + and Cmd −."
                .to_owned(),
            text_size_percent: text_scale.percent,
            can_increase_text: text_scale.can_increase(),
            can_decrease_text: text_scale.can_decrease(),
            text_size_is_default: text_scale.is_default(),
        }
    }
}

/// Why a side is not in the theme chosen for it.
fn missing_theme(id: &str) -> String {
    match id.strip_prefix(crate::published_themes::ID_PREFIX) {
        Some(id) => format!("{id}, published by otd, is not available"),
        None => format!("{id} is not available"),
    }
}

/// The CSS stack for a choice, `fallback` being the stack the choice falls back to.
pub(crate) fn font_stack(font: &FontChoice, fallback: &str) -> String {
    match font {
        FontChoice::System => FONT_STACK_SYSTEM.to_owned(),
        FontChoice::SystemMono => FONT_STACK_SYSTEM_MONO.to_owned(),
        FontChoice::Serif => FONT_STACK_SERIF.to_owned(),
        FontChoice::Custom { name } => format!("{}, {fallback}", css_quoted(name)),
    }
}

pub(crate) fn preview(theme: &CatalogueTheme, side: ThemeSide) -> Vec<String> {
    PREVIEW_TOKENS
        .iter()
        .filter_map(|token| theme.color(side, token))
        .map(str::to_owned)
        .collect()
}

fn font_row(
    label: &str,
    help: &str,
    current: &FontChoice,
    presets: &[FontChoice],
    custom_fallback: &str,
) -> FontRowView {
    let label_of = |font: &FontChoice| match font {
        FontChoice::System => "System",
        FontChoice::SystemMono => "System mono",
        FontChoice::Serif => "Serif",
        FontChoice::Custom { .. } => "Custom",
    };
    let mut choices: Vec<FontChoiceView> = presets
        .iter()
        .map(|font| FontChoiceView {
            id: font.to_stored(),
            label: label_of(font).to_owned(),
            selected: font == current,
            custom: false,
            stack: font_stack(font, custom_fallback),
        })
        .collect();
    let custom_name = match current {
        FontChoice::Custom { name } => name.clone(),
        _ => String::new(),
    };
    choices.push(FontChoiceView {
        id: "custom".to_owned(),
        label: "Custom".to_owned(),
        selected: matches!(current, FontChoice::Custom { .. }),
        custom: true,
        stack: String::new(),
    });
    FontRowView {
        label: label.to_owned(),
        help: help.to_owned(),
        choices,
        custom_name,
        custom_placeholder: "Installed font family".to_owned(),
        custom_help: "Falls back to the system font if it is not installed.".to_owned(),
    }
}

/// How SwiftUI picks a system font when no family is named.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontDesign {
    #[default]
    Default,
    Serif,
    Monospaced,
}

/// The appearance resolved to what each UI applies, exactly.
///
/// Dioxus sets `data-theme-light` to `light_theme`, `data-theme-dark` to `dark_theme`, `data-scheme`
/// to `scheme_attribute` (removing it when none) and `css_variables` as the root's inline style, and
/// puts `theme_css` in a style element. SwiftUI, frozen with one palette, uses `palette`, the scheme and
/// `accent`, and for fonts `Font.custom(family, ..)` when `ui_font_family` is set, else
/// `.system(design: ui_font_design)`; the code font is `Font.custom(mono_font_family, ..)` when set,
/// else `.system(design: .monospaced)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppearanceView {
    /// `light_theme` again: the one palette SwiftUI draws both schemes in.
    pub palette: String,
    /// The id of the theme light shows: the chosen one, or the default while that is unavailable.
    pub light_theme: String,
    /// The id of the theme dark shows, likewise.
    pub dark_theme: String,
    /// The rules for the shown themes that are not in the tokens CSS; empty for built-in ones.
    pub theme_css: String,
    /// `light` or `dark`; none follows the system.
    pub scheme_attribute: Option<String>,
    /// `#RRGGBB` for the active tone, when set.
    pub accent: Option<String>,
    /// The same accent as the focus ring's colour.
    pub focus_ring: Option<String>,
    /// The `--ot-font-ui` value.
    pub ui_font_stack: String,
    /// The `--ot-font-mono` value.
    pub mono_font_stack: String,
    /// The custom UI family, for SwiftUI.
    pub ui_font_family: Option<String>,
    pub ui_font_design: FontDesign,
    /// The custom code family, for SwiftUI.
    pub mono_font_family: Option<String>,
    /// Declarations for the root element's `style`: the font stacks and, with an accent, the
    /// active tone and focus ring colours.
    pub css_variables: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemeChoiceView {
    pub scheme: AppearanceScheme,
    pub label: String,
    pub selected: bool,
}

/// One theme on the page, previewed in its own colours. `light` and `dark` each hold five colours as
/// `#RRGGBB` (surface, raised surface, text, active tone, success tone), or none when the theme lacks
/// that side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteSwatchView {
    pub id: String,
    pub label: String,
    /// Shown for every side it has.
    pub selected: bool,
    /// Light is drawn in it.
    pub selected_light: bool,
    /// Dark is drawn in it.
    pub selected_dark: bool,
    pub light: Vec<String>,
    pub dark: Vec<String>,
}

/// Which theme one side uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeSideView {
    /// `Light` or `Dark`.
    pub label: String,
    /// The name of the theme it is drawn in.
    pub theme: String,
    /// Said when the chosen theme is unavailable, so `theme` is the default in its place.
    pub missing: Option<String>,
}

/// One option of a font row. The `custom` option has no stack: it shows a text field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
    pub custom: bool,
    /// The CSS stack, for previewing the option in its own font.
    pub stack: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontRowView {
    pub label: String,
    pub help: String,
    pub choices: Vec<FontChoiceView>,
    /// The custom family in use; empty when another choice is.
    pub custom_name: String,
    pub custom_placeholder: String,
    pub custom_help: String,
}

/// The Appearance page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppearancePageView {
    pub scheme_label: String,
    pub scheme_help: String,
    pub scheme: Vec<SchemeChoiceView>,
    pub palette_label: String,
    pub palette_help: String,
    pub palettes: Vec<PaletteSwatchView>,
    /// What light and dark use now.
    pub theme_sides: Vec<ThemeSideView>,
    pub accent_label: String,
    pub accent_help: String,
    /// The override, `#RRGGBB`; none uses the palette's own.
    pub accent: Option<String>,
    /// Each side's theme's own active tone, for the picker to show when there is no override.
    pub accent_default_light: String,
    pub accent_default_dark: String,
    pub can_reset_accent: bool,
    pub ui_font: FontRowView,
    pub mono_font: FontRowView,
    pub text_size_label: String,
    pub text_size_help: String,
    pub text_size_percent: u16,
    pub can_increase_text: bool,
    pub can_decrease_text: bool,
    pub text_size_is_default: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens_palette_ids() -> Vec<String> {
        tokens()
            .map(|t| t.palettes.iter().map(|p| p.id.clone()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn defaults_are_system_openthrottle() {
        let prefs = AppearancePrefs::default();
        assert_eq!(prefs.light_theme, "openthrottle");
        assert_eq!(prefs.dark_theme, "openthrottle");
        let view = prefs.view(ThemeCatalogue::built_in());
        assert_eq!(view.scheme_attribute, None);
        assert_eq!(view.ui_font_stack, FONT_STACK_SYSTEM);
        assert_eq!(view.mono_font_stack, FONT_STACK_SYSTEM_MONO);
        assert_eq!(view.accent, None);
        assert_eq!(view.ui_font_design, FontDesign::Default);
    }

    #[test]
    fn stacks_match_the_tokens_css() {
        let css = tokens().map(Tokens::to_css).unwrap_or_default();
        assert!(css.contains(&format!("--ot-font-ui: {FONT_STACK_SYSTEM};")));
        assert!(css.contains(&format!("--ot-font-mono: {FONT_STACK_SYSTEM_MONO};")));
    }

    #[test]
    fn an_old_palette_is_both_sides() {
        let old = AppearancePrefs::from_json("{\"palette\":\"nord\",\"scheme\":\"dark\"}");
        assert_eq!((&*old.light_theme, &*old.dark_theme), ("nord", "nord"));
        let view = old.view(ThemeCatalogue::built_in());
        assert_eq!((&*view.light_theme, &*view.dark_theme), ("nord", "nord"));
        // Once saved, the two sides are what is read.
        let json = old
            .with_side_theme(ThemeCatalogue::built_in(), ThemeSide::Dark, "dracula")
            .to_json();
        assert!(!json.contains("palette"), "{json}");
        let read = AppearancePrefs::from_json(&json);
        assert_eq!((&*read.light_theme, &*read.dark_theme), ("nord", "dracula"));
    }

    #[test]
    fn an_unknown_theme_is_kept_and_shows_the_default() {
        let catalogue = ThemeCatalogue::built_in();
        let stored = AppearancePrefs::from_json("{\"lightTheme\":\"nord\",\"darkTheme\":\"dusk\"}");
        let prefs = AppearancePrefs::from_json(&stored.to_json())
            .with_scheme(AppearanceScheme::Dark)
            .with_side_theme(catalogue, ThemeSide::Light, "github");
        assert_eq!(prefs.dark_theme, "dusk");
        let view = prefs.view(catalogue);
        assert_eq!(
            (&*view.light_theme, &*view.dark_theme),
            ("github", "openthrottle")
        );
        let page = prefs.page(catalogue, TextScale::default());
        assert_eq!(page.theme_sides[0].theme, "GitHub");
        assert_eq!(page.theme_sides[0].missing, None);
        assert_eq!(page.theme_sides[1].theme, "OpenThrottle");
        assert_eq!(
            page.theme_sides[1].missing.as_deref(),
            Some("dusk is not available")
        );
        // Once the theme is there, the same prefs show it, with the CSS it needs.
        let view = prefs.view(&crate::theme_catalogue::tests::with_dusk());
        assert_eq!(view.dark_theme, "dusk");
        assert!(view.theme_css.contains("data-theme-dark=\"dusk\""));
        assert!(!view.theme_css.contains("github"));
    }

    #[test]
    fn a_one_sided_theme_is_chosen_only_for_its_side() {
        let catalogue = crate::theme_catalogue::tests::with_dusk();
        let prefs = AppearancePrefs::default()
            .with_theme(&catalogue, "nord")
            .with_theme(&catalogue, "dusk")
            .with_side_theme(&catalogue, ThemeSide::Light, "dusk");
        assert_eq!((&*prefs.light_theme, &*prefs.dark_theme), ("nord", "dusk"));
        let page = prefs.page(&catalogue, TextScale::default());
        let dusk = page.palettes.last().expect("dusk");
        assert!(dusk.selected && dusk.selected_dark && !dusk.selected_light);
        assert!(dusk.light.is_empty());
        assert_eq!(dusk.dark.len(), 5);
    }

    #[test]
    fn bad_accent_is_dropped_and_good_one_uppercased() {
        for bad in ["red", "#12345", "#1234567", "#GGGGGG", "123456", ""] {
            assert_eq!(
                AppearancePrefs::default()
                    .with_accent(Some(bad.to_owned()))
                    .accent,
                None,
                "{bad}"
            );
        }
        let prefs = AppearancePrefs::default().with_accent(Some(" #a1b2c3 ".to_owned()));
        assert_eq!(prefs.accent.as_deref(), Some("#A1B2C3"));
        assert_eq!(prefs.with_accent(None).accent, None);
    }

    #[test]
    fn empty_custom_font_is_system() {
        let prefs = AppearancePrefs::default()
            .with_ui_font(FontChoice::Custom { name: "  ".into() })
            .with_mono_font(FontChoice::Custom {
                name: String::new(),
            });
        assert_eq!(prefs.ui_font, FontChoice::System);
        assert_eq!(prefs.mono_font, FontChoice::SystemMono);
    }

    #[test]
    fn code_font_is_system_mono_or_custom() {
        let prefs = AppearancePrefs::default().with_mono_font(FontChoice::Serif);
        assert_eq!(prefs.mono_font, FontChoice::SystemMono);
        let prefs = prefs.with_mono_font(FontChoice::custom("JetBrains Mono"));
        assert_eq!(
            prefs.view(ThemeCatalogue::built_in()).mono_font_stack,
            format!("\"JetBrains Mono\", {FONT_STACK_SYSTEM_MONO}")
        );
        assert_eq!(
            prefs
                .view(ThemeCatalogue::built_in())
                .mono_font_family
                .as_deref(),
            Some("JetBrains Mono")
        );
    }

    #[test]
    fn custom_ui_font_stack_falls_back_to_system() {
        let view = AppearancePrefs::default()
            .with_ui_font(FontChoice::custom("Inter"))
            .view(ThemeCatalogue::built_in());
        assert_eq!(
            view.ui_font_stack,
            format!("\"Inter\", {FONT_STACK_SYSTEM}")
        );
        assert_eq!(view.ui_font_family.as_deref(), Some("Inter"));
        let serif = AppearancePrefs::default()
            .with_ui_font(FontChoice::Serif)
            .view(ThemeCatalogue::built_in());
        assert_eq!(serif.ui_font_stack, FONT_STACK_SERIF);
        assert_eq!(serif.ui_font_design, FontDesign::Serif);
        let mono = AppearancePrefs::default()
            .with_ui_font(FontChoice::SystemMono)
            .view(ThemeCatalogue::built_in());
        assert_eq!(mono.ui_font_stack, FONT_STACK_SYSTEM_MONO);
        assert_eq!(mono.ui_font_design, FontDesign::Monospaced);
    }

    #[test]
    fn hostile_font_name_cannot_break_out() {
        let name = "x\"; background: url(//evil); } </style><script>\\\n";
        let view = AppearancePrefs::default()
            .with_ui_font(FontChoice::custom(name))
            .view(ThemeCatalogue::built_in());
        let stack = &view.ui_font_stack;
        let inner = stack
            .strip_prefix('"')
            .and_then(|s| s.split_once("\", "))
            .map(|(inner, rest)| (inner.to_owned(), rest.to_owned()));
        let (inner, rest) = inner.unwrap_or_default();
        assert_eq!(rest, FONT_STACK_SYSTEM);
        // Nothing that ends a string, a declaration, a rule or the style element survives.
        for banned in ['"', ';', '{', '}', '<', '>', '\n'] {
            assert!(!inner.contains(banned), "{banned} in {inner}");
        }
        // Every backslash starts a hex escape.
        let mut chars = inner.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\\' {
                assert!(chars.next().is_some_and(|d| d.is_ascii_hexdigit()));
            }
        }
        assert!(!view.css_variables.contains("</style>"));
    }

    #[test]
    fn long_custom_name_is_capped() {
        let prefs = AppearancePrefs::default().with_ui_font(FontChoice::custom(&"a".repeat(500)));
        assert_eq!(
            prefs.ui_font,
            FontChoice::Custom {
                name: "a".repeat(MAX_FONT_NAME)
            }
        );
    }

    #[test]
    fn scheme_attribute_and_accent_css() {
        let view = AppearancePrefs::default()
            .with_scheme(AppearanceScheme::Dark)
            .with_accent(Some("#ff8800".into()))
            .view(ThemeCatalogue::built_in());
        assert_eq!(view.scheme_attribute.as_deref(), Some("dark"));
        assert_eq!(view.accent.as_deref(), Some("#FF8800"));
        assert_eq!(view.focus_ring, view.accent);
        assert!(
            view.css_variables
                .contains("--ot-color-tone-active: #FF8800;")
        );
        assert!(view.css_variables.contains("--ot-font-ui:"));
        let light = AppearancePrefs::default()
            .with_scheme(AppearanceScheme::Light)
            .view(ThemeCatalogue::built_in());
        assert_eq!(light.scheme_attribute.as_deref(), Some("light"));
        assert!(!light.css_variables.contains("tone-active"));
    }

    #[test]
    fn json_round_trips_in_the_documented_shape() {
        let prefs = AppearancePrefs::default()
            .with_scheme(AppearanceScheme::Dark)
            .with_theme(ThemeCatalogue::built_in(), &tokens_palette_ids()[1])
            .with_accent(Some("#112233".into()))
            .with_ui_font(FontChoice::Serif)
            .with_mono_font(FontChoice::custom("Fira Code"));
        let json = prefs.to_json();
        let value: Value = serde_json::from_str(&json).unwrap_or_default();
        assert_eq!(value["scheme"], "dark");
        assert_eq!(value["accent"], "#112233");
        assert_eq!(value["uiFont"], "serif");
        assert_eq!(value["monoFont"], "Fira Code");
        assert_eq!(AppearancePrefs::from_json(&json), prefs);
        let plain = AppearancePrefs::default().to_json();
        assert!(!plain.contains("accent"));
        assert!(plain.contains("\"monoFont\":\"system-mono\""));
        assert!(plain.contains("\"previewLanguage\":\"rust\""));
    }

    #[test]
    fn math_is_off_until_it_is_turned_on() {
        let prefs = AppearancePrefs::default();
        assert!(
            !prefs.render_math && !AppearancePrefs::from_json("{\"renderMath\": 1}").render_math
        );
        let on = prefs.with_render_math(true);
        assert_eq!(AppearancePrefs::from_json(&on.to_json()), on);
        assert!(on.render_math);
    }

    #[test]
    fn broadcast_mode_is_off_until_it_is_turned_on_and_survives_a_restart() {
        let prefs = AppearancePrefs::default();
        assert!(!prefs.broadcast_mode);
        let on = prefs.with_broadcast_mode(true);
        assert!(AppearancePrefs::from_json(&on.to_json()).broadcast_mode);
    }

    #[test]
    fn panel_animations_are_off_at_first_and_stay_within_their_range() {
        assert_eq!(AppearancePrefs::default().panel_ms, 0);
        for (stored, ms) in [
            ("200", 200),
            ("4000", PANEL_MS_MAX),
            ("99999999", PANEL_MS_MAX),
            ("-1", 0),
            ("true", 0),
        ] {
            let prefs = AppearancePrefs::from_json(&format!("{{\"panelMs\": {stored}}}"));
            assert_eq!(prefs.panel_ms, ms, "{stored}");
            assert_eq!(AppearancePrefs::from_json(&prefs.to_json()), prefs);
        }
        let prefs = AppearancePrefs::default().with_panel_ms(500);
        assert_eq!(prefs.panel_ms, PANEL_MS_MAX);
    }

    #[test]
    fn the_background_says_whether_the_status_bar_is_on_dark() {
        let mut catalogue = ThemeCatalogue::built_in().clone();
        let night = ot_themes::Theme::parse(
            r##"{"name":"Night","light":{"colors":{"surface":"#101820","tone-active":"#FFAA00"}}}"##,
        )
        .expect("a theme");
        assert!(catalogue.add("night", &night));
        let prefs = AppearancePrefs::default();
        assert!(!prefs.on_dark(&catalogue, ThemeSide::Light));
        assert!(prefs.on_dark(&catalogue, ThemeSide::Dark));
        let prefs = prefs.with_side_theme(&catalogue, ThemeSide::Light, "night");
        assert!(prefs.on_dark(&catalogue, ThemeSide::Light));
    }

    #[test]
    fn the_preview_language_is_remembered() {
        let prefs = AppearancePrefs::default().with_preview_language(PreviewLanguage::CSharp);
        let json = prefs.to_json();
        let value: Value = serde_json::from_str(&json).unwrap_or_default();
        assert_eq!(value["previewLanguage"], "csharp");
        assert_eq!(AppearancePrefs::from_json(&json), prefs);
        assert_eq!(prefs.preview().file_name, "Retry.cs");
        // An unknown or mistyped language reads as the default, without touching the rest.
        let odd = AppearancePrefs::from_json("{\"scheme\":\"dark\",\"previewLanguage\":\"cobol\"}");
        assert_eq!(odd.preview_language, PreviewLanguage::Rust);
        assert_eq!(odd.scheme, AppearanceScheme::Dark);
        let typed = AppearancePrefs::from_json("{\"previewLanguage\":7}");
        assert_eq!(typed.preview_language, PreviewLanguage::Rust);
    }

    #[test]
    fn garbage_reads_as_defaults() {
        let defaults = AppearancePrefs::default();
        for json in [
            "",
            "nope",
            "[]",
            "42",
            "null",
            "{\"scheme\": 7, \"palette\": [], \"uiFont\": {}}",
        ] {
            assert_eq!(AppearancePrefs::from_json(json), defaults, "{json}");
        }
        let partial = AppearancePrefs::from_json(
            "{\"scheme\":\"dark\",\"palette\":\"gone\",\"accent\":\"x\"}",
        );
        assert_eq!(partial.scheme, AppearanceScheme::Dark);
        assert_eq!(partial.light_theme, "gone");
        assert_eq!(partial.accent, None);
        assert_eq!(
            AppearancePrefs::from_json("{\"scheme\":\"purple\"}").scheme,
            AppearanceScheme::System
        );
    }

    #[test]
    fn inside_a_larger_prefs_file_garbage_does_not_fail_it() {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct File {
            text_scale: u16,
            #[serde(default)]
            appearance: AppearancePrefs,
        }
        let file: File = serde_json::from_str("{\"textScale\":115,\"appearance\":\"junk\"}")
            .unwrap_or(File {
                text_scale: 0,
                appearance: AppearancePrefs::default(),
            });
        assert_eq!(file.text_scale, 115);
        assert_eq!(file.appearance, AppearancePrefs::default());
        let missing: File = serde_json::from_str("{\"textScale\":100}").unwrap_or(File {
            text_scale: 0,
            appearance: AppearancePrefs::default(),
        });
        assert_eq!(missing.appearance, AppearancePrefs::default());
    }

    #[test]
    fn page_lists_every_palette_with_previews() {
        let ids = tokens_palette_ids();
        assert!(ids.len() >= 2);
        let page = AppearancePrefs::default()
            .with_theme(ThemeCatalogue::built_in(), &ids[1])
            .page(ThemeCatalogue::built_in(), TextScale::default());
        assert_eq!(page.palettes.len(), ids.len());
        assert_eq!(page.palettes[0].id, "openthrottle");
        assert_eq!(page.palettes.iter().filter(|p| p.selected).count(), 1);
        assert!(page.palettes[1].selected);
        assert!(page.palettes[1].selected_light && page.palettes[1].selected_dark);
        for swatch in &page.palettes {
            assert_eq!(swatch.light.len(), 5, "{}", swatch.id);
            assert_eq!(swatch.dark.len(), 5, "{}", swatch.id);
            for hex in swatch.light.iter().chain(&swatch.dark) {
                assert_eq!(normalised_accent(hex).as_deref(), Some(hex.as_str()));
            }
            assert!(!swatch.label.is_empty());
        }
        assert_ne!(page.palettes[0].light, page.palettes[1].light);
    }

    #[test]
    fn page_rows_follow_the_prefs() {
        let page =
            AppearancePrefs::default().page(ThemeCatalogue::built_in(), TextScale::default());
        assert_eq!(
            page.scheme
                .iter()
                .map(|c| (c.label.as_str(), c.selected))
                .collect::<Vec<_>>(),
            [("System", true), ("Light", false), ("Dark", false)]
        );
        assert_eq!(page.accent, None);
        assert!(!page.can_reset_accent);
        assert!(page.accent_default_light.starts_with('#'));
        assert_eq!(
            page.ui_font
                .choices
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["system", "system-mono", "serif", "custom"]
        );
        assert!(page.ui_font.choices[0].selected);
        assert!(!page.ui_font.choices[3].selected);
        assert_eq!(
            page.mono_font
                .choices
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["system-mono", "custom"]
        );
        assert!(page.mono_font.choices[0].selected);
        assert_eq!(page.text_size_percent, 100);
        assert!(page.text_size_is_default);

        let page = AppearancePrefs::default()
            .with_accent(Some("#102030".into()))
            .with_ui_font(FontChoice::custom("Inter"))
            .page(ThemeCatalogue::built_in(), TextScale::from_percent(200));
        assert_eq!(page.accent.as_deref(), Some("#102030"));
        assert!(page.can_reset_accent);
        assert!(page.ui_font.choices[3].selected && page.ui_font.choices[3].custom);
        assert_eq!(page.ui_font.custom_name, "Inter");
        assert!(page.ui_font.choices[..3].iter().all(|c| !c.selected));
        assert!(!page.can_increase_text && page.can_decrease_text);
    }
}
