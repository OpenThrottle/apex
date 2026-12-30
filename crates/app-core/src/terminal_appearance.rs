//! The terminal's own appearance: its font, size and colour theme (plan 01a2445b decisions 3 to 5).
//!
//! The choices live in [`AppearancePrefs`], per device, beside the app's own. Reading never fails:
//! an unknown theme follows the app, a size off the range is clamped, and an empty custom family
//! uses the app's code font. [`AppearancePrefs::terminal_view`] resolves them, for one colour
//! scheme, into [`TerminalAppearanceView`]: the font, the size and the 20 colours both terminals
//! apply as they are. The UIs map nothing themselves.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::appearance::{AppearancePrefs, FONT_STACK_SYSTEM_MONO, FontChoice, tokens};
use crate::terminal_themes::{PRESETS, TerminalColors, TerminalPreset};
use crate::theme_catalogue::{ThemeCatalogue, ThemeSide};

/// The stored id of the theme that follows the app's palette, light or dark, and accent.
pub const TERMINAL_THEME_FOLLOW_APP: &str = "follow-app";
/// The smallest terminal font size, in points.
pub const TERMINAL_FONT_SIZE_MIN: u16 = 9;
/// The largest terminal font size, in points.
pub const TERMINAL_FONT_SIZE_MAX: u16 = 32;
/// The size when the design tokens lack a `mono` font size, which the committed file never does.
const FALLBACK_FONT_SIZE: u16 = 12;
/// How opaque the follow-app selection is over the terminal: the active tone at 35%, as the
/// Dioxus terminal drew it before this plan.
const SELECTION_ALPHA: &str = "59";

/// The design tokens each ANSI colour follows under [`TERMINAL_THEME_FOLLOW_APP`], in order (black,
/// red, green, yellow, blue, magenta, cyan, white, then the bright eight). `tone-active` follows the
/// accent when one is set.
const FOLLOW_APP_ANSI: [&str; 16] = [
    "surface",
    "tone-danger",
    "tone-success",
    "tone-warning",
    "tone-active",
    "chart-other",
    "chart-codex",
    "text-muted",
    "text-muted",
    "tone-danger",
    "tone-success",
    "tone-warning",
    "tone-active",
    "chart-other",
    "chart-codex",
    "text",
];

/// The terminal's font family. Stored as one string: `app-mono`, `system-mono`, or any other
/// non-empty text, the name of an installed family.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum TerminalFont {
    /// Whatever the app's code font is.
    #[default]
    SameAsAppMono,
    /// The system monospace font, whatever the app's code font is.
    SystemMono,
    /// An installed family, falling back to the system monospace font when it is missing.
    Custom { name: String },
}

impl TerminalFont {
    /// The choice for a stored string, as [`TerminalFont::to_stored`] writes it. Empty text is
    /// [`TerminalFont::SameAsAppMono`].
    #[must_use]
    pub fn from_stored(stored: &str) -> Self {
        match stored.trim() {
            "" | "app-mono" => Self::SameAsAppMono,
            "system-mono" => Self::SystemMono,
            name => Self::custom(name),
        }
    }

    /// A custom family from what the user typed; empty text is [`TerminalFont::SameAsAppMono`].
    #[must_use]
    pub fn custom(name: &str) -> Self {
        match FontChoice::custom(name) {
            FontChoice::Custom { name } => Self::Custom { name },
            _ => Self::SameAsAppMono,
        }
    }

    /// The stored form.
    #[must_use]
    pub fn to_stored(&self) -> String {
        match self {
            Self::SameAsAppMono => "app-mono".to_owned(),
            Self::SystemMono => "system-mono".to_owned(),
            Self::Custom { name } => name.clone(),
        }
    }

    pub(crate) fn normalised(self) -> Self {
        match self {
            Self::Custom { name } => Self::custom(&name),
            other => other,
        }
    }

    /// What it resolves to for an app whose code font is `app_mono`.
    fn resolve(&self, app_mono: &FontChoice) -> FontChoice {
        match self {
            Self::SameAsAppMono => app_mono.clone(),
            Self::SystemMono => FontChoice::SystemMono,
            Self::Custom { name } => FontChoice::Custom { name: name.clone() },
        }
    }
}

impl Serialize for TerminalFont {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_stored())
    }
}

impl<'de> Deserialize<'de> for TerminalFont {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Value::deserialize(deserializer)?
            .as_str()
            .map_or(Self::SameAsAppMono, Self::from_stored))
    }
}

/// The default terminal font size: the `mono` token at 100% text size.
#[must_use]
pub fn default_terminal_font_size() -> u16 {
    tokens()
        .and_then(|tokens| tokens.font_size.get("mono"))
        .and_then(|size| u16::try_from(*size).ok())
        .unwrap_or(FALLBACK_FONT_SIZE)
}

/// A size clamped to [`TERMINAL_FONT_SIZE_MIN`]..=[`TERMINAL_FONT_SIZE_MAX`].
#[must_use]
pub fn clamp_terminal_font_size(points: i64) -> u16 {
    let clamped = points.clamp(
        i64::from(TERMINAL_FONT_SIZE_MIN),
        i64::from(TERMINAL_FONT_SIZE_MAX),
    );
    u16::try_from(clamped).unwrap_or(FALLBACK_FONT_SIZE)
}

/// The preset a theme id names, if any. [`TERMINAL_THEME_FOLLOW_APP`] names none.
#[must_use]
pub fn terminal_preset(id: &str) -> Option<&'static TerminalPreset> {
    PRESETS.iter().find(|preset| preset.id == id)
}

/// A theme id as it is kept: a preset's id, else [`TERMINAL_THEME_FOLLOW_APP`].
#[must_use]
pub fn normalised_terminal_theme(id: &str) -> String {
    let id = id.trim();
    terminal_preset(id).map_or_else(|| TERMINAL_THEME_FOLLOW_APP.to_owned(), |p| p.id.to_owned())
}

/// The terminal's appearance for one colour scheme, resolved to what each terminal applies.
///
/// Dioxus hands xterm.js `font_stack`, `font_size` and a theme of these colours (`cursorAccent`
/// being the background). SwiftUI uses `Font.custom(font_family, ..)` when set, else the system
/// monospaced font, at `font_size`, and installs the colours as they are. Every colour is
/// `#RRGGBB`, except `selection`, which is `#RRGGBBAA`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalAppearanceView {
    /// The CSS font stack.
    pub font_stack: String,
    /// The custom family, for SwiftUI; none is the system monospaced font.
    pub font_family: Option<String>,
    /// Points, independent of the app's text size.
    pub font_size: u16,
    pub foreground: String,
    pub background: String,
    pub cursor: String,
    pub selection: String,
    /// The 16 ANSI colours: black, red, green, yellow, blue, magenta, cyan, white, then the bright
    /// eight in the same order.
    pub ansi: Vec<String>,
}

/// One theme in the terminal theme row. `light` and `dark` each hold five colours as `#RRGGBB`:
/// background, foreground, red, green and blue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalThemeSwatchView {
    /// `follow-app` or a preset's id.
    pub id: String,
    pub label: String,
    pub selected: bool,
    pub light: Vec<String>,
    pub dark: Vec<String>,
}

impl AppearancePrefs {
    /// The terminal theme row's choices: "Follow app" (previewing the app's themes as the terminal
    /// draws it), then every built-in theme.
    #[must_use]
    pub fn terminal_themes(&self, catalogue: &ThemeCatalogue) -> Vec<TerminalThemeSwatchView> {
        let prefs = self.clone().normalised();
        let follow = |dark: bool| {
            let colors = follow_app(&prefs, catalogue, dark);
            vec![
                colors.background,
                colors.foreground,
                colors.ansi[1].clone(),
                colors.ansi[2].clone(),
                colors.ansi[4].clone(),
            ]
        };
        let mut themes = vec![TerminalThemeSwatchView {
            id: TERMINAL_THEME_FOLLOW_APP.to_owned(),
            label: "Follow app".to_owned(),
            selected: prefs.terminal_theme == TERMINAL_THEME_FOLLOW_APP,
            light: follow(false),
            dark: follow(true),
        }];
        themes.extend(PRESETS.iter().map(|preset| TerminalThemeSwatchView {
            id: preset.id.to_owned(),
            label: preset.label.to_owned(),
            selected: prefs.terminal_theme == preset.id,
            light: preset.light.preview(),
            dark: preset.dark.preview(),
        }));
        themes
    }

    /// The terminal's appearance, `dark` saying which colour scheme is showing (the UI knows it
    /// when the scheme follows the system).
    #[must_use]
    pub fn terminal_view(&self, catalogue: &ThemeCatalogue, dark: bool) -> TerminalAppearanceView {
        let prefs = self.clone().normalised();
        let font = prefs.terminal_font.resolve(&prefs.mono_font);
        let (font_stack, font_family) = match &font {
            FontChoice::Custom { name } => (
                crate::appearance::font_stack(&font, FONT_STACK_SYSTEM_MONO),
                Some(name.clone()),
            ),
            _ => (FONT_STACK_SYSTEM_MONO.to_owned(), None),
        };
        let colors = terminal_preset(&prefs.terminal_theme).map_or_else(
            || follow_app(&prefs, catalogue, dark),
            |preset| {
                let colors = if dark { &preset.dark } else { &preset.light };
                owned(colors)
            },
        );
        TerminalAppearanceView {
            font_stack,
            font_family,
            font_size: prefs.terminal_font_size,
            foreground: colors.foreground,
            background: colors.background,
            cursor: colors.cursor,
            selection: colors.selection,
            ansi: colors.ansi,
        }
    }
}

/// Colours with owned strings.
struct Resolved {
    foreground: String,
    background: String,
    cursor: String,
    selection: String,
    ansi: Vec<String>,
}

fn owned(colors: &TerminalColors) -> Resolved {
    let hex = |s: &str| s.to_ascii_uppercase();
    Resolved {
        foreground: hex(colors.foreground),
        background: hex(colors.background),
        cursor: hex(colors.cursor),
        selection: hex(colors.selection),
        ansi: colors.ansi.iter().map(|c| hex(c)).collect(),
    }
}

/// The tokens of the theme the app shows in this scheme, mapped onto the terminal.
fn follow_app(prefs: &AppearancePrefs, catalogue: &ThemeCatalogue, dark: bool) -> Resolved {
    let side = ThemeSide::of(dark);
    let theme = catalogue.resolve(prefs.theme(side), side);
    let token = |name: &str| -> String {
        if name == "tone-active"
            && let Some(accent) = &prefs.accent
        {
            return accent.clone();
        }
        theme
            .and_then(|theme| theme.color(side, name))
            .unwrap_or(if dark { "#FFFFFF" } else { "#000000" })
            .to_owned()
    };
    Resolved {
        foreground: token("text"),
        background: token("log-background"),
        cursor: token("tone-active"),
        selection: format!("{}{SELECTION_ALPHA}", token("tone-active")),
        ansi: FOLLOW_APP_ANSI.iter().map(|name| token(name)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::AppearanceScheme;

    #[test]
    fn defaults_follow_the_app_at_the_mono_token() {
        let prefs = AppearancePrefs::default();
        assert_eq!(prefs.terminal_font, TerminalFont::SameAsAppMono);
        assert_eq!(prefs.terminal_font_size, 12);
        assert_eq!(prefs.terminal_theme, TERMINAL_THEME_FOLLOW_APP);
        let view = prefs.terminal_view(ThemeCatalogue::built_in(), false);
        assert_eq!(view.font_stack, FONT_STACK_SYSTEM_MONO);
        assert_eq!(view.font_family, None);
        assert_eq!(view.font_size, 12);
        assert_eq!(view.ansi.len(), 16);
    }

    #[test]
    fn follow_app_reproduces_the_old_token_mapping() {
        let token = |name: &str, dark: bool| {
            ThemeCatalogue::built_in()
                .get("openthrottle")
                .and_then(|theme| theme.color(ThemeSide::of(dark), name))
                .unwrap_or_default()
                .to_owned()
        };
        for dark in [false, true] {
            let view = AppearancePrefs::default().terminal_view(ThemeCatalogue::built_in(), dark);
            assert_eq!(view.foreground, token("text", dark));
            assert_eq!(view.background, token("log-background", dark));
            assert_eq!(view.cursor, token("tone-active", dark));
            assert_eq!(view.selection, format!("{}59", token("tone-active", dark)));
            let expected: Vec<String> = FOLLOW_APP_ANSI.iter().map(|n| token(n, dark)).collect();
            assert_eq!(view.ansi, expected);
            assert_eq!(view.ansi[0], token("surface", dark));
            assert_eq!(view.ansi[7], token("text-muted", dark));
            assert_eq!(view.ansi[15], token("text", dark));
        }
    }

    #[test]
    fn follow_app_takes_each_scheme_from_its_own_theme() {
        let catalogue = ThemeCatalogue::built_in();
        let split = AppearancePrefs::default()
            .with_side_theme(catalogue, ThemeSide::Light, "solarized")
            .with_side_theme(catalogue, ThemeSide::Dark, "dracula");
        for (dark, id) in [(false, "solarized"), (true, "dracula")] {
            let whole = AppearancePrefs::default().with_theme(catalogue, id);
            assert_eq!(
                split.terminal_view(catalogue, dark),
                whole.terminal_view(catalogue, dark)
            );
        }
        assert_ne!(
            split.terminal_view(catalogue, false).background,
            AppearancePrefs::default()
                .terminal_view(catalogue, false)
                .background
        );
    }

    #[test]
    fn follow_app_uses_the_accent_for_the_active_tone() {
        let prefs = AppearancePrefs::default().with_accent(Some("#112233".into()));
        let view = prefs.terminal_view(ThemeCatalogue::built_in(), true);
        assert_eq!(view.cursor, "#112233");
        assert_eq!(view.ansi[4], "#112233");
        assert_eq!(view.ansi[12], "#112233");
        assert_eq!(view.selection, "#11223359");
    }

    #[test]
    fn the_font_follows_the_app_code_font_unless_chosen() {
        let prefs = AppearancePrefs::default().with_mono_font(FontChoice::custom("Fira Code"));
        let view = prefs.terminal_view(ThemeCatalogue::built_in(), false);
        assert_eq!(view.font_family.as_deref(), Some("Fira Code"));
        assert!(
            view.font_stack.starts_with("\"Fira Code\", "),
            "{}",
            view.font_stack
        );
        let system = prefs
            .clone()
            .with_terminal_font(TerminalFont::SystemMono)
            .terminal_view(ThemeCatalogue::built_in(), false);
        assert_eq!(system.font_family, None);
        assert_eq!(system.font_stack, FONT_STACK_SYSTEM_MONO);
        let custom = prefs
            .with_terminal_font(TerminalFont::custom("JetBrains Mono"))
            .terminal_view(ThemeCatalogue::built_in(), false);
        assert_eq!(custom.font_family.as_deref(), Some("JetBrains Mono"));
    }

    #[test]
    fn the_theme_row_lists_follow_app_then_the_presets() {
        let themes = AppearancePrefs::default().terminal_themes(ThemeCatalogue::built_in());
        assert_eq!(themes.len(), PRESETS.len() + 1);
        assert_eq!(themes[0].id, TERMINAL_THEME_FOLLOW_APP);
        assert!(themes[0].selected);
        assert!(themes[1..].iter().all(|theme| !theme.selected));
        let view = AppearancePrefs::default().terminal_view(ThemeCatalogue::built_in(), true);
        assert_eq!(themes[0].dark[0], view.background);
        assert_eq!(themes[0].dark[1], view.foreground);
        let picked = AppearancePrefs::default()
            .with_terminal_theme(PRESETS[1].id)
            .terminal_themes(ThemeCatalogue::built_in());
        assert!(picked[2].selected && !picked[0].selected);
        for theme in &picked {
            assert_eq!(
                (theme.light.len(), theme.dark.len()),
                (5, 5),
                "{}",
                theme.id
            );
        }
    }

    #[test]
    fn edits_are_normalised() {
        let prefs = AppearancePrefs::default()
            .with_terminal_font(TerminalFont::Custom { name: "  ".into() })
            .with_terminal_font_size(3)
            .with_terminal_theme("no-such-theme");
        assert_eq!(prefs.terminal_font, TerminalFont::SameAsAppMono);
        assert_eq!(prefs.terminal_font_size, TERMINAL_FONT_SIZE_MIN);
        assert_eq!(prefs.terminal_theme, TERMINAL_THEME_FOLLOW_APP);
        assert_eq!(
            prefs.with_terminal_font_size(400).terminal_font_size,
            TERMINAL_FONT_SIZE_MAX
        );
    }

    #[test]
    fn stored_font_strings_round_trip() {
        for font in [
            TerminalFont::SameAsAppMono,
            TerminalFont::SystemMono,
            TerminalFont::custom("Iosevka"),
        ] {
            assert_eq!(TerminalFont::from_stored(&font.to_stored()), font);
        }
        assert_eq!(TerminalFont::from_stored(""), TerminalFont::SameAsAppMono);
    }

    #[test]
    fn json_round_trips_and_old_json_still_loads() {
        let prefs = AppearancePrefs::default()
            .with_scheme(AppearanceScheme::Dark)
            .with_terminal_font(TerminalFont::custom("Iosevka"))
            .with_terminal_font_size(15);
        let json = prefs.to_json();
        let value: Value = serde_json::from_str(&json).unwrap_or_default();
        assert_eq!(value["terminalFont"], "Iosevka");
        assert_eq!(value["terminalFontSize"], 15);
        assert_eq!(value["terminalTheme"], "follow-app");
        assert_eq!(AppearancePrefs::from_json(&json), prefs);

        let old = AppearancePrefs::from_json("{\"scheme\":\"dark\",\"monoFont\":\"system-mono\"}");
        assert_eq!(old.scheme, AppearanceScheme::Dark);
        assert_eq!(old.terminal_font, TerminalFont::SameAsAppMono);
        assert_eq!(old.terminal_font_size, default_terminal_font_size());
        assert_eq!(old.terminal_theme, TERMINAL_THEME_FOLLOW_APP);

        let junk = AppearancePrefs::from_json(
            "{\"terminalFont\":7,\"terminalFontSize\":\"big\",\"terminalTheme\":[]}",
        );
        assert_eq!(junk, AppearancePrefs::default());
        let huge = AppearancePrefs::from_json("{\"terminalFontSize\":99999999999}");
        assert_eq!(huge.terminal_font_size, TERMINAL_FONT_SIZE_MAX);
    }
}
