//! Design tokens as data, generated into CSS and Swift.
//!
//! `tokens.toml` is the one source (keep-the-door-open rule 4). [`Tokens::load`] parses it, and
//! [`Tokens::to_css`] and [`Tokens::to_swift`] render it for each UI. `cargo xtask tokens` writes
//! the outputs and checks them for drift.

use std::collections::BTreeMap;
use std::fmt::Write;

use serde::Deserialize;

/// The committed token file.
pub const SOURCE: &str = include_str!("../tokens.toml");

/// A colour in each appearance.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Color {
    pub light: String,
    pub dark: String,
}

/// The palette a page or window uses until the user picks one; also the first in the registry.
pub const DEFAULT_PALETTE: &str = "openthrottle";

/// The font stacks `--ot-font-ui` and `--ot-font-mono` default to (plan 9be2c046 decision 6).
const FONT_UI: &str = "-apple-system, BlinkMacSystemFont, \"Segoe UI\", system-ui, sans-serif";
const FONT_MONO: &str = "ui-monospace, \"SF Mono\", Menlo, monospace";

/// A named set of the colour tokens, each in both appearances.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    pub id: String,
    pub label: String,
    /// Exactly the base `[color]` token set, sorted by name.
    pub colors: BTreeMap<String, Color>,
}

#[derive(Deserialize)]
struct RawPalette {
    label: String,
    color: BTreeMap<String, Color>,
}

#[derive(Deserialize)]
struct Raw {
    color: BTreeMap<String, Color>,
    space: BTreeMap<String, u32>,
    radius: BTreeMap<String, u32>,
    layout: BTreeMap<String, u32>,
    #[serde(rename = "font-size")]
    font_size: BTreeMap<String, u32>,
    #[serde(rename = "line-height")]
    line_height: BTreeMap<String, f64>,
    opacity: BTreeMap<String, f64>,
    #[serde(default)]
    palette: BTreeMap<String, RawPalette>,
}

/// Every token, by group, each group sorted by name.
#[derive(Clone, Debug, PartialEq)]
pub struct Tokens {
    /// The base colours: the default palette's values, used where no palette is chosen.
    pub color: BTreeMap<String, Color>,
    /// The palette registry, in file order; the first is [`DEFAULT_PALETTE`].
    pub palettes: Vec<Palette>,
    pub space: BTreeMap<String, u32>,
    pub radius: BTreeMap<String, u32>,
    pub layout: BTreeMap<String, u32>,
    pub font_size: BTreeMap<String, u32>,
    /// Unitless multiples of the font size.
    pub line_height: BTreeMap<String, f64>,
    /// Unitless alphas (0 to 1) for a tone or text colour laid over a surface: a selection fill,
    /// a hover chip, a disabled control. They apply to whatever colour they wrap, so an accent
    /// override tints them too.
    pub opacity: BTreeMap<String, f64>,
}

/// Whether a size group follows the user's text size (ADR-26): everything measured in text does,
/// the chrome (radii) does not.
fn scales(group: &str) -> bool {
    group != "radius"
}

fn write_dark(out: &mut String, colors: &BTreeMap<String, Color>, indent: &str) {
    for (name, color) in colors {
        let _ = writeln!(out, "{indent}--ot-color-{name}: {};", color.dark);
    }
}

/// The CSS that shows one side of a theme on a root naming it in `data-theme-light` or
/// `data-theme-dark`: `colors` are token names with their `#RRGGBB`.
///
/// The light side always applies; the dark side is more specific and applies when the scheme in
/// force is dark (`data-scheme`, or with none the system's `prefers-color-scheme`). So with both
/// attributes set the system switches between the two sides with no script.
#[must_use]
pub fn theme_side_css<'a>(
    id: &str,
    dark: bool,
    colors: impl Iterator<Item = (&'a str, &'a str)> + Clone,
) -> String {
    let block = |out: &mut String, indent: &str| {
        for (name, hex) in colors.clone() {
            let _ = writeln!(out, "{indent}--ot-color-{name}: {hex};");
        }
    };
    let mut css = String::new();
    if dark {
        let _ = writeln!(
            css,
            "@media (prefers-color-scheme: dark) {{\n  :root[data-theme-dark=\"{id}\"]:not([data-scheme=\"light\"]) {{"
        );
        block(&mut css, "    ");
        let _ = writeln!(
            css,
            "  }}\n}}\n:root[data-theme-dark=\"{id}\"][data-scheme=\"dark\"] {{"
        );
    } else {
        let _ = writeln!(css, ":root[data-theme-light=\"{id}\"] {{");
    }
    block(&mut css, "  ");
    css.push_str("}\n");
    css
}

/// A ratio as the shortest decimal that keeps a fractional part (`1.0`, `1.25`).
fn ratio(value: f64) -> String {
    let text = value.to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    #[error("tokens.toml: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("color {0}: {1:?} is not #RRGGBB")]
    BadColor(String, String),
    #[error("palette {0}: missing colour token {1}")]
    PaletteMissingToken(String, String),
    #[error("palette {0}: {1} is not a colour token")]
    PaletteExtraToken(String, String),
    #[error("palette {0}: colour {1}: {2:?} is not #RRGGBB")]
    PaletteBadColor(String, String, String),
    #[error("the first palette must be {DEFAULT_PALETTE}")]
    NoDefaultPalette,
    #[error("palette {0}: its table header is not a plain `[palette.<id>]`")]
    PaletteOrder(String),
}

/// The palette ids in the order their `[palette.<id>]` headers appear in the source. A TOML map
/// does not keep order, and the registry order is the file's (the default first).
fn palette_order(source: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for line in source.lines() {
        let Some(inner) = line
            .trim()
            .strip_prefix("[palette.")
            .and_then(|rest| rest.strip_suffix(']'))
        else {
            continue;
        };
        if !inner.contains('.') && !ids.iter().any(|id| id == inner) {
            ids.push(inner.to_string());
        }
    }
    ids
}

const HEADER: &str =
    "Generated from crates/design-tokens/tokens.toml by `cargo xtask tokens`. Do not edit.";

fn camel(name: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in name.chars() {
        if c == '-' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// A palette checked against the base colour token set: every token, no extras, valid hexes.
fn validate_palette(
    id: String,
    raw: RawPalette,
    base: &BTreeMap<String, Color>,
) -> Result<Palette, TokenError> {
    for token in base.keys() {
        if !raw.color.contains_key(token) {
            return Err(TokenError::PaletteMissingToken(id, token.clone()));
        }
    }
    for (token, color) in &raw.color {
        if !base.contains_key(token) {
            return Err(TokenError::PaletteExtraToken(id, token.clone()));
        }
        for hex in [&color.light, &color.dark] {
            if rgb(hex).is_none() {
                return Err(TokenError::PaletteBadColor(id, token.clone(), hex.clone()));
            }
        }
    }
    Ok(Palette {
        id,
        label: raw.label,
        colors: raw.color,
    })
}

fn rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let hex = hex.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    Some((byte(0)?, byte(2)?, byte(4)?))
}

impl Tokens {
    /// Parse and validate the committed tokens.
    pub fn load() -> Result<Self, TokenError> {
        Self::parse(SOURCE)
    }

    pub fn parse(source: &str) -> Result<Self, TokenError> {
        let raw: Raw = toml::from_str(source)?;
        for (name, color) in &raw.color {
            for hex in [&color.light, &color.dark] {
                if rgb(hex).is_none() {
                    return Err(TokenError::BadColor(name.clone(), hex.clone()));
                }
            }
        }
        let mut by_id = raw.palette;
        let mut palettes = Vec::new();
        for id in palette_order(source) {
            let Some(found) = by_id.remove(&id) else {
                return Err(TokenError::PaletteOrder(id));
            };
            palettes.push(validate_palette(id, found, &raw.color)?);
        }
        if let Some(id) = by_id.into_keys().next() {
            return Err(TokenError::PaletteOrder(id));
        }
        if palettes
            .first()
            .is_none_or(|first| first.id != DEFAULT_PALETTE)
        {
            return Err(TokenError::NoDefaultPalette);
        }
        Ok(Self {
            color: raw.color,
            palettes,
            space: raw.space,
            radius: raw.radius,
            layout: raw.layout,
            font_size: raw.font_size,
            line_height: raw.line_height,
            opacity: raw.opacity,
        })
    }

    /// The default palette (the first of the registry).
    ///
    /// # Panics
    ///
    /// Never for tokens that parsed: [`Tokens::parse`] refuses an empty registry.
    #[must_use]
    pub fn default_palette(&self) -> &Palette {
        &self.palettes[0]
    }

    /// A palette by id.
    #[must_use]
    pub fn palette(&self, id: &str) -> Option<&Palette> {
        self.palettes.iter().find(|palette| palette.id == id)
    }

    /// CSS custom properties: `--ot-<group>-<name>`.
    ///
    /// The base `:root` holds the default palette's light colours, so a page with no attributes
    /// looks right. The root's attributes then pick the rest (plan 9be2c046 decision 7):
    /// `data-theme-light` and `data-theme-dark` the palette of each side, `data-scheme` `dark` or
    /// `light` forcing an appearance, and with no `data-scheme` the system's
    /// `prefers-color-scheme` decides (see [`theme_side_css`]). The palette blocks come after the
    /// base ones and are never less specific.
    #[must_use]
    pub fn to_css(&self) -> String {
        let mut css = format!("/* {HEADER} */\n\n:root {{\n");
        for (name, color) in &self.color {
            let _ = writeln!(css, "  --ot-color-{name}: {};", color.light);
        }
        // The user's text size (Cmd+ / Cmd−, `ot_app_core::TextScale`): the app sets it on the
        // root element, and every size measured in text follows it (ADR-26).
        css.push_str("  --ot-text-scale: 1;\n");
        // Default font stacks; the user's choice replaces them on the root.
        let _ = writeln!(css, "  --ot-font-ui: {FONT_UI};");
        let _ = writeln!(css, "  --ot-font-mono: {FONT_MONO};");
        for (group, values) in self.sizes() {
            for (name, value) in values {
                if scales(group) {
                    let _ = writeln!(
                        css,
                        "  --ot-{group}-{name}: calc({value}px * var(--ot-text-scale));"
                    );
                } else {
                    let _ = writeln!(css, "  --ot-{group}-{name}: {value}px;");
                }
            }
        }
        // Unitless, so a line height scales with its own font size.
        for (name, value) in &self.line_height {
            let _ = writeln!(css, "  --ot-line-height-{name}: {};", ratio(*value));
        }
        for (name, value) in &self.opacity {
            let _ = writeln!(css, "  --ot-opacity-{name}: {};", ratio(*value));
        }
        css.push_str("}\n");
        // The default palette's dark colours, with no `data-theme-dark` set.
        css.push_str(
            "\n@media (prefers-color-scheme: dark) {\n  :root:not([data-scheme=\"light\"]) {\n",
        );
        write_dark(&mut css, &self.color, "    ");
        css.push_str("  }\n}\n\n:root[data-scheme=\"dark\"] {\n");
        write_dark(&mut css, &self.color, "  ");
        css.push_str("}\n");
        for palette in &self.palettes {
            let _ = write!(css, "\n/* {} */\n", palette.label);
            for dark in [false, true] {
                let colors = palette.colors.iter().map(|(name, color)| {
                    let hex = if dark { &color.dark } else { &color.light };
                    (name.as_str(), hex.as_str())
                });
                css.push_str(&theme_side_css(&palette.id, dark, colors));
            }
        }
        css
    }

    /// A Swift `enum Tokens`: `Tokens.Colors.*` resolve through the current palette, so call sites
    /// need not know which palette is chosen; `Tokens.palettes` is the registry in file order.
    #[must_use]
    pub fn to_swift(&self) -> String {
        let mut swift = format!(
            "// {HEADER}\n\nimport SwiftUI\n\npublic enum Tokens {{\n    public enum Colors {{\n"
        );
        swift.push_str(
            "        // Each reads `Tokens.currentPaletteId` on every access. Setting it does not redraw\n\
             \x20       // anything: the app's appearance store sets it and then refreshes the root view.\n",
        );
        for name in self.color.keys() {
            let _ = writeln!(
                swift,
                "        public static var {}: Color {{ Tokens.color(\"{name}\") }}",
                camel(name)
            );
        }
        swift.push_str("    }\n");
        swift.push_str(&self.swift_palettes());
        for (group, values) in self.sizes() {
            let _ = writeln!(
                swift,
                "\n    public enum {} {{",
                camel(&format!("-{group}"))
            );
            for (name, value) in values {
                let _ = writeln!(
                    swift,
                    "        public static let {}: CGFloat = {value}",
                    camel(name)
                );
            }
            swift.push_str("    }\n");
        }
        swift.push_str("\n    public enum LineHeight {\n");
        for (name, value) in &self.line_height {
            let _ = writeln!(
                swift,
                "        public static let {}: CGFloat = {}",
                camel(name),
                ratio(*value)
            );
        }
        swift.push_str("    }\n");
        swift.push_str("\n    public enum Opacity {\n");
        for (name, value) in &self.opacity {
            let _ = writeln!(
                swift,
                "        public static let {}: Double = {}",
                camel(name),
                ratio(*value)
            );
        }
        swift.push_str("    }\n");
        swift.push_str(SWIFT_COLOR_HELPER);
        swift
    }

    fn swift_palettes(&self) -> String {
        let quote = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
        let mut swift = format!(
            "\n    /// The palette used when none is chosen, and the fallback for an unknown id.\n    \
             public static let defaultPaletteId = \"{DEFAULT_PALETTE}\"\n\n    \
             /// The id of the palette `Tokens.Colors` resolves through. Nothing observes it: the\n    \
             /// appearance store sets it, then refreshes the root view.\n    \
             nonisolated(unsafe) public static var currentPaletteId = defaultPaletteId\n\n    \
             /// Every palette, in registry order: the default first.\n    \
             public static let palettes: [TokensPalette] = [\n"
        );
        for palette in &self.palettes {
            let _ = writeln!(
                swift,
                "        TokensPalette(id: \"{}\", label: \"{}\", colors: [",
                quote(&palette.id),
                quote(&palette.label)
            );
            for (name, color) in &palette.colors {
                let (lr, lg, lb) = rgb(&color.light).unwrap_or_default();
                let (dr, dg, db) = rgb(&color.dark).unwrap_or_default();
                let _ = writeln!(
                    swift,
                    "            \"{name}\": Color(light: (0x{lr:02X}, 0x{lg:02X}, 0x{lb:02X}), dark: (0x{dr:02X}, 0x{dg:02X}, 0x{db:02X})),"
                );
            }
            swift.push_str("        ]),\n");
        }
        swift.push_str("    ]\n");
        swift.push_str(SWIFT_PALETTE_LOOKUP);
        swift
    }

    fn sizes(&self) -> [(&'static str, &BTreeMap<String, u32>); 4] {
        [
            ("space", &self.space),
            ("radius", &self.radius),
            ("layout", &self.layout),
            ("font-size", &self.font_size),
        ]
    }
}

const SWIFT_PALETTE_LOOKUP: &str = r"
    private static let palettesById: [String: TokensPalette] =
        Dictionary(uniqueKeysWithValues: palettes.map { ($0.id, $0) })

    /// The palette `currentPaletteId` names, or the default one for an unknown id.
    public static var currentPalette: TokensPalette {
        palettesById[currentPaletteId] ?? palettes[0]
    }

    static func color(_ name: String) -> Color {
        currentPalette.colors[name] ?? palettes[0].colors[name] ?? .clear
    }
";

const SWIFT_COLOR_HELPER: &str = r"}

/// A named set of colours, each following the light or dark appearance.
public struct TokensPalette: Identifiable, Sendable {
    public let id: String
    public let label: String
    let colors: [String: Color]
}

extension Color {
    /// A colour that follows the light or dark appearance.
    init(light: (Int, Int, Int), dark: (Int, Int, Int)) {
        func components(_ rgb: (Int, Int, Int)) -> (CGFloat, CGFloat, CGFloat) {
            (CGFloat(rgb.0) / 255, CGFloat(rgb.1) / 255, CGFloat(rgb.2) / 255)
        }
        let (lr, lg, lb) = components(light)
        let (dr, dg, db) = components(dark)
        #if os(macOS)
        self.init(nsColor: NSColor(name: nil) { appearance in
            appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
                ? NSColor(srgbRed: dr, green: dg, blue: db, alpha: 1)
                : NSColor(srgbRed: lr, green: lg, blue: lb, alpha: 1)
        })
        #else
        self.init(uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(red: dr, green: dg, blue: db, alpha: 1)
                : UIColor(red: lr, green: lg, blue: lb, alpha: 1)
        })
        #endif
    }
}
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_committed_tokens_parse() -> Result<(), TokenError> {
        let tokens = Tokens::load()?;
        assert!(tokens.color.contains_key("tone-active"));
        assert_eq!(tokens.space.get("md"), Some(&12));
        Ok(())
    }

    #[test]
    fn css_has_both_appearances() -> Result<(), TokenError> {
        let css = Tokens::load()?.to_css();
        assert!(css.contains("--ot-color-tone-active: #0088FF;"));
        assert!(css.contains("--ot-color-surface: #0B0D0F;"));
        assert!(css.contains("--ot-radius-md: 10px;"));
        Ok(())
    }

    #[test]
    fn css_sizes_follow_the_text_scale_but_radii_do_not() -> Result<(), TokenError> {
        let css = Tokens::load()?.to_css();
        assert!(css.contains("--ot-text-scale: 1;"));
        assert!(css.contains("--ot-font-size-body: calc(13px * var(--ot-text-scale));"));
        assert!(css.contains("--ot-space-md: calc(12px * var(--ot-text-scale));"));
        assert!(css.contains("--ot-layout-sidebar: calc(188px * var(--ot-text-scale));"));
        assert!(css.contains("--ot-radius-md: 10px;"));
        Ok(())
    }

    #[test]
    fn line_heights_are_unitless() -> Result<(), TokenError> {
        let tokens = Tokens::load()?;
        let css = tokens.to_css();
        assert!(css.contains("--ot-line-height-none: 1.0;"));
        assert!(css.contains("--ot-line-height-tight: 1.25;"));
        let swift = tokens.to_swift();
        assert!(swift.contains("public enum LineHeight {"));
        assert!(swift.contains("static let body: CGFloat = 1.5"));
        Ok(())
    }

    #[test]
    fn opacities_are_unitless() -> Result<(), TokenError> {
        let tokens = Tokens::load()?;
        assert!(tokens.to_css().contains("--ot-opacity-selection: 0.12;"));
        let swift = tokens.to_swift();
        assert!(swift.contains("public enum Opacity {"));
        assert!(swift.contains("static let selection: Double = 0.12"));
        Ok(())
    }

    #[test]
    fn swift_names_are_camel_case() -> Result<(), TokenError> {
        let swift = Tokens::load()?.to_swift();
        assert!(
            swift.contains("public static var toneActive: Color { Tokens.color(\"tone-active\") }")
        );
        assert!(swift.contains(
            "\"tone-active\": Color(light: (0x00, 0x88, 0xFF), dark: (0x00, 0x88, 0xFF)),"
        ));
        assert!(swift.contains("public enum FontSize {"));
        assert!(swift.contains("static let title: CGFloat = 20"));
        Ok(())
    }

    #[test]
    fn every_usage_provider_has_a_chart_colour() -> Result<(), TokenError> {
        let tokens = Tokens::load()?;
        for name in ["chart-claude", "chart-codex", "chart-other"] {
            assert!(tokens.color.contains_key(name), "{name}");
        }
        assert!(
            tokens
                .to_swift()
                .contains("static var chartClaude: Color {")
        );
        Ok(())
    }

    const IDS: [&str; 11] = [
        "openthrottle",
        "one-dark-pro",
        "dracula",
        "nord",
        "tokyo-night",
        "catppuccin",
        "monokai",
        "solarized",
        "github",
        "gruvbox",
        "night-owl",
    ];

    #[test]
    fn the_registry_is_in_file_order_with_the_default_first() -> Result<(), TokenError> {
        let tokens = Tokens::load()?;
        let ids: Vec<&str> = tokens.palettes.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, IDS);
        assert_eq!(tokens.default_palette().id, DEFAULT_PALETTE);
        assert_eq!(tokens.default_palette().colors, tokens.color);
        assert_eq!(
            tokens.palette("nord").map(|p| p.label.as_str()),
            Some("Nord")
        );
        Ok(())
    }

    #[test]
    fn a_palette_missing_a_token_is_refused() {
        let bad = SOURCE.replacen(
            "[palette.dracula.color.tone-danger]",
            "[palette.dracula.color.tone-dangerous]",
            1,
        );
        match Tokens::parse(&bad) {
            Err(TokenError::PaletteMissingToken(palette, token)) => {
                assert_eq!(
                    (palette.as_str(), token.as_str()),
                    ("dracula", "tone-danger")
                );
            }
            other => panic!("expected a missing token, got {other:?}"),
        }
    }

    #[test]
    fn a_palette_with_a_bad_hex_is_refused() {
        let header = "[palette.nord.color.surface]\nlight = \"";
        let at = SOURCE.find(header).expect("nord surface") + header.len();
        let mut bad = SOURCE.to_string();
        bad.replace_range(at..at + 7, "not-hex");
        match Tokens::parse(&bad) {
            Err(TokenError::PaletteBadColor(palette, token, hex)) => {
                assert_eq!(
                    (palette.as_str(), token.as_str(), hex.as_str()),
                    ("nord", "surface", "not-hex")
                );
            }
            other => panic!("expected a bad hex, got {other:?}"),
        }
    }

    #[test]
    fn the_default_palette_must_come_first() {
        let bad = SOURCE.replacen("[palette.openthrottle]", "[palette.first]", 1);
        assert!(Tokens::parse(&bad).is_err());
        let swapped = SOURCE
            .replacen("[palette.openthrottle]", "[palette.zz-tmp]", 1)
            .replacen("[palette.dracula]", "[palette.openthrottle]", 1);
        assert!(Tokens::parse(&swapped).is_err());
    }

    #[test]
    fn css_switches_palette_and_scheme_by_root_attribute() -> Result<(), TokenError> {
        let css = Tokens::load()?.to_css();
        assert!(css.contains(":root[data-theme-light=\"dracula\"] {"));
        assert!(css.contains(
            "@media (prefers-color-scheme: dark) {\n  :root[data-theme-dark=\"dracula\"]:not([data-scheme=\"light\"]) {"
        ));
        assert!(css.contains(":root[data-theme-dark=\"dracula\"][data-scheme=\"dark\"] {"));
        assert!(css.contains(":root:not([data-scheme=\"light\"]) {"));
        assert!(css.contains(":root[data-scheme=\"dark\"] {"));
        assert!(css.contains("--ot-font-ui: -apple-system,"));
        assert!(css.contains("--ot-font-mono: ui-monospace, \"SF Mono\", Menlo, monospace;"));
        Ok(())
    }

    #[test]
    fn swift_has_the_palette_table() -> Result<(), TokenError> {
        let swift = Tokens::load()?.to_swift();
        assert!(swift.contains("public static let defaultPaletteId = \"openthrottle\""));
        assert!(swift.contains("nonisolated(unsafe) public static var currentPaletteId"));
        assert!(swift.contains("TokensPalette(id: \"night-owl\", label: \"Night Owl\", colors: ["));
        let first = swift.find("TokensPalette(id: \"openthrottle\"");
        let second = swift.find("TokensPalette(id: \"one-dark-pro\"");
        assert!(first < second);
        Ok(())
    }

    #[test]
    fn a_bad_colour_is_refused() {
        let bad = SOURCE.replacen("#FFFFFF", "white", 1);
        assert!(matches!(Tokens::parse(&bad), Err(TokenError::BadColor(..))));
    }
}
