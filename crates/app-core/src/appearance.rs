//! Appearance: the colour scheme, palette, accent and fonts, and the Settings page that edits them
//! (plan 9be2c046 decisions 4 to 6).
//!
//! The choices are per device, like [`TextScale`]: each app stores an [`AppearancePrefs`] locally
//! (the Dioxus app in its prefs JSON under an `appearance` key, the SwiftUI app as the same JSON in
//! `UserDefaults`) and nothing goes to the daemon. Reading never fails: whatever is stored is
//! normalised, so an unknown palette is the default one, a bad accent is dropped and an empty custom
//! font is the system one.
//!
//! [`AppearancePrefs::view`] resolves the choice into the strings both UIs apply as they are
//! ([`AppearanceView`]); [`AppearancePrefs::page`] builds the page's rows ([`AppearancePageView`]).
//! The `with_*` functions are the only edits, each returning normalised prefs, so the two UIs
//! cannot disagree. The UIs decide nothing.

use std::sync::OnceLock;

use ot_design_tokens::{DEFAULT_PALETTE, Palette, Tokens};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::appearance_preview::{AppearancePreviewView, PreviewLanguage};
use crate::terminal_appearance::{
    TERMINAL_THEME_FOLLOW_APP, TerminalFont, clamp_terminal_font_size, default_terminal_font_size,
    normalised_terminal_theme,
};
use crate::text_scale::TextScale;

/// The system UI font stack: what `--ot-font-ui` defaults to in the tokens CSS.
pub const FONT_STACK_SYSTEM: &str =
    "-apple-system, BlinkMacSystemFont, \"Segoe UI\", system-ui, sans-serif";
/// The system monospace stack: what `--ot-font-mono` defaults to in the tokens CSS.
pub const FONT_STACK_SYSTEM_MONO: &str = "ui-monospace, \"SF Mono\", Menlo, monospace";
/// The serif stack.
pub const FONT_STACK_SERIF: &str = "ui-serif, \"New York\", Georgia, serif";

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

    const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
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

pub(crate) fn palette_of(id: &str) -> Option<&'static Palette> {
    let tokens = tokens()?;
    tokens
        .palette(id)
        .or_else(|| tokens.palette(DEFAULT_PALETTE))
}

/// What a device stores. Always normalised once it has been through [`AppearancePrefs::normalised`]
/// (which reading and every `with_*` do).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearancePrefs {
    pub scheme: AppearanceScheme,
    /// A palette id from the design tokens' registry.
    pub palette: String,
    /// `#RRGGBB`: recolours the active tone and the focus ring. None keeps the palette's own.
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
}

impl Default for AppearancePrefs {
    fn default() -> Self {
        Self {
            scheme: AppearanceScheme::System,
            palette: DEFAULT_PALETTE.to_owned(),
            accent: None,
            ui_font: FontChoice::System,
            mono_font: FontChoice::SystemMono,
            terminal_font: TerminalFont::SameAsAppMono,
            terminal_font_size: default_terminal_font_size(),
            terminal_theme: TERMINAL_THEME_FOLLOW_APP.to_owned(),
            preview_language: PreviewLanguage::default(),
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
        Self {
            scheme: text("scheme").map_or(defaults.scheme, AppearanceScheme::from_id),
            palette: text("palette").map_or(defaults.palette, str::to_owned),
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

    /// An unknown palette id becomes the default palette, a bad accent is dropped, an empty
    /// custom font is the system one, and the code font is system mono or a custom family.
    #[must_use]
    pub fn normalised(mut self) -> Self {
        if tokens().is_some_and(|tokens| tokens.palette(&self.palette).is_none()) {
            self.palette = DEFAULT_PALETTE.to_owned();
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
        self
    }

    #[must_use]
    pub fn with_scheme(mut self, scheme: AppearanceScheme) -> Self {
        self.scheme = scheme;
        self.normalised()
    }

    #[must_use]
    pub fn with_palette(mut self, id: &str) -> Self {
        id.clone_into(&mut self.palette);
        self.normalised()
    }

    /// `None` goes back to the palette's own colour.
    #[must_use]
    pub fn with_accent(mut self, accent: Option<String>) -> Self {
        self.accent = accent;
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
    pub fn view(&self) -> AppearanceView {
        let prefs = self.clone().normalised();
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
            palette: prefs.palette.clone(),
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

    /// The Settings page's rows for these prefs and this text size.
    #[must_use]
    pub fn page(&self, text_scale: TextScale) -> AppearancePageView {
        let prefs = self.clone().normalised();
        let default_palette = palette_of(&prefs.palette);
        let scheme = AppearanceScheme::ALL
            .into_iter()
            .map(|choice| SchemeChoiceView {
                scheme: choice,
                label: choice.label().to_owned(),
                selected: choice == prefs.scheme,
            })
            .collect();
        let palettes = tokens()
            .map(|tokens| {
                tokens
                    .palettes
                    .iter()
                    .map(|palette| PaletteSwatchView {
                        id: palette.id.clone(),
                        label: palette.label.clone(),
                        selected: palette.id == prefs.palette,
                        light: preview(palette, false),
                        dark: preview(palette, true),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let active = |dark: bool| {
            default_palette
                .and_then(|palette| palette.colors.get("tone-active"))
                .map(|color| if dark { &color.dark } else { &color.light })
                .map(|hex| hex.to_ascii_uppercase())
                .unwrap_or_default()
        };
        AppearancePageView {
            scheme_label: "Color scheme".to_owned(),
            scheme_help: "Follow the system, or always use light or dark.".to_owned(),
            scheme,
            palette_label: "Palette".to_owned(),
            palette_help: "The colors the app is drawn in.".to_owned(),
            palettes,
            accent_label: "Accent color".to_owned(),
            accent_help:
                "Recolors active states and the focus ring. Reset it to use the palette's own."
                    .to_owned(),
            accent: prefs.accent.clone(),
            accent_default_light: active(false),
            accent_default_dark: active(true),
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

/// The CSS stack for a choice, `fallback` being the stack the choice falls back to.
pub(crate) fn font_stack(font: &FontChoice, fallback: &str) -> String {
    match font {
        FontChoice::System => FONT_STACK_SYSTEM.to_owned(),
        FontChoice::SystemMono => FONT_STACK_SYSTEM_MONO.to_owned(),
        FontChoice::Serif => FONT_STACK_SERIF.to_owned(),
        FontChoice::Custom { name } => format!("{}, {fallback}", css_quoted(name)),
    }
}

fn preview(palette: &Palette, dark: bool) -> Vec<String> {
    PREVIEW_TOKENS
        .iter()
        .filter_map(|name| palette.colors.get(*name))
        .map(|color| if dark { &color.dark } else { &color.light })
        .map(|hex| hex.to_ascii_uppercase())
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
/// Dioxus sets `data-palette` to `palette`, `data-scheme` to `scheme_attribute` (removing it when
/// none) and `css_variables` as the root's inline style. SwiftUI uses `palette`, the scheme and
/// `accent`, and for fonts `Font.custom(family, ..)` when `ui_font_family` is set, else
/// `.system(design: ui_font_design)`; the code font is `Font.custom(mono_font_family, ..)` when set,
/// else `.system(design: .monospaced)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppearanceView {
    /// A palette id from the registry.
    pub palette: String,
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

/// One palette in the palette select, its chips from its own tokens. `light` and `dark` each hold
/// five colours as `#RRGGBB`:
/// surface, raised surface, text, active tone, success tone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteSwatchView {
    pub id: String,
    pub label: String,
    pub selected: bool,
    pub light: Vec<String>,
    pub dark: Vec<String>,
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
    pub accent_label: String,
    pub accent_help: String,
    /// The override, `#RRGGBB`; none uses the palette's own.
    pub accent: Option<String>,
    /// The selected palette's own active tone, for the picker to show when there is no override.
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
        assert_eq!(prefs.palette, "openthrottle");
        let view = prefs.view();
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
    fn unknown_palette_falls_back() {
        let prefs = AppearancePrefs::default().with_palette("nope");
        assert_eq!(prefs.palette, "openthrottle");
        let ids = tokens_palette_ids();
        let other = ids
            .iter()
            .find(|id| *id != "openthrottle")
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            AppearancePrefs::default().with_palette(&other).palette,
            other
        );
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
            prefs.view().mono_font_stack,
            format!("\"JetBrains Mono\", {FONT_STACK_SYSTEM_MONO}")
        );
        assert_eq!(
            prefs.view().mono_font_family.as_deref(),
            Some("JetBrains Mono")
        );
    }

    #[test]
    fn custom_ui_font_stack_falls_back_to_system() {
        let view = AppearancePrefs::default()
            .with_ui_font(FontChoice::custom("Inter"))
            .view();
        assert_eq!(
            view.ui_font_stack,
            format!("\"Inter\", {FONT_STACK_SYSTEM}")
        );
        assert_eq!(view.ui_font_family.as_deref(), Some("Inter"));
        let serif = AppearancePrefs::default()
            .with_ui_font(FontChoice::Serif)
            .view();
        assert_eq!(serif.ui_font_stack, FONT_STACK_SERIF);
        assert_eq!(serif.ui_font_design, FontDesign::Serif);
        let mono = AppearancePrefs::default()
            .with_ui_font(FontChoice::SystemMono)
            .view();
        assert_eq!(mono.ui_font_stack, FONT_STACK_SYSTEM_MONO);
        assert_eq!(mono.ui_font_design, FontDesign::Monospaced);
    }

    #[test]
    fn hostile_font_name_cannot_break_out() {
        let name = "x\"; background: url(//evil); } </style><script>\\\n";
        let view = AppearancePrefs::default()
            .with_ui_font(FontChoice::custom(name))
            .view();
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
            .view();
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
            .view();
        assert_eq!(light.scheme_attribute.as_deref(), Some("light"));
        assert!(!light.css_variables.contains("tone-active"));
    }

    #[test]
    fn json_round_trips_in_the_documented_shape() {
        let prefs = AppearancePrefs::default()
            .with_scheme(AppearanceScheme::Dark)
            .with_palette(&tokens_palette_ids()[1])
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
        assert_eq!(partial.palette, "openthrottle");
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
            .with_palette(&ids[1])
            .page(TextScale::default());
        assert_eq!(page.palettes.len(), ids.len());
        assert_eq!(page.palettes[0].id, "openthrottle");
        assert_eq!(page.palettes.iter().filter(|p| p.selected).count(), 1);
        assert!(page.palettes[1].selected);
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
        let page = AppearancePrefs::default().page(TextScale::default());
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
            .page(TextScale::from_percent(200));
        assert_eq!(page.accent.as_deref(), Some("#102030"));
        assert!(page.can_reset_accent);
        assert!(page.ui_font.choices[3].selected && page.ui_font.choices[3].custom);
        assert_eq!(page.ui_font.custom_name, "Inter");
        assert!(page.ui_font.choices[..3].iter().all(|c| !c.selected));
        assert!(!page.can_increase_text && page.can_decrease_text);
    }
}
