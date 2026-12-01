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

/// Every token, by group, each group sorted by name.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Tokens {
    pub color: BTreeMap<String, Color>,
    pub space: BTreeMap<String, u32>,
    pub radius: BTreeMap<String, u32>,
    pub layout: BTreeMap<String, u32>,
    #[serde(rename = "font-size")]
    pub font_size: BTreeMap<String, u32>,
    /// Unitless multiples of the font size.
    #[serde(rename = "line-height")]
    pub line_height: BTreeMap<String, f64>,
}

/// Whether a size group follows the user's text size (ADR-26): everything measured in text does,
/// the chrome (radii) does not.
fn scales(group: &str) -> bool {
    group != "radius"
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
        let tokens: Self = toml::from_str(source)?;
        for (name, color) in &tokens.color {
            for hex in [&color.light, &color.dark] {
                if rgb(hex).is_none() {
                    return Err(TokenError::BadColor(name.clone(), hex.clone()));
                }
            }
        }
        Ok(tokens)
    }

    /// CSS custom properties: `--ot-<group>-<name>`, dark colours under `prefers-color-scheme`.
    #[must_use]
    pub fn to_css(&self) -> String {
        let mut css = format!("/* {HEADER} */\n\n:root {{\n");
        for (name, color) in &self.color {
            let _ = writeln!(css, "  --ot-color-{name}: {};", color.light);
        }
        // The user's text size (Cmd+ / Cmd−, `ot_app_core::TextScale`): the app sets it on the
        // root element, and every size measured in text follows it (ADR-26).
        css.push_str("  --ot-text-scale: 1;\n");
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
        css.push_str("}\n\n@media (prefers-color-scheme: dark) {\n  :root {\n");
        for (name, color) in &self.color {
            let _ = writeln!(css, "    --ot-color-{name}: {};", color.dark);
        }
        css.push_str("  }\n}\n");
        css
    }

    /// A Swift `enum Tokens` with SwiftUI colours that follow the system appearance.
    #[must_use]
    pub fn to_swift(&self) -> String {
        let mut swift = format!(
            "// {HEADER}\n\nimport SwiftUI\n\npublic enum Tokens {{\n    public enum Colors {{\n"
        );
        for (name, color) in &self.color {
            let (lr, lg, lb) = rgb(&color.light).unwrap_or_default();
            let (dr, dg, db) = rgb(&color.dark).unwrap_or_default();
            let _ = writeln!(
                swift,
                "        public static let {} = Color(light: (0x{lr:02X}, 0x{lg:02X}, 0x{lb:02X}), dark: (0x{dr:02X}, 0x{dg:02X}, 0x{db:02X}))",
                camel(name)
            );
        }
        swift.push_str("    }\n");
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
        swift.push_str(SWIFT_COLOR_HELPER);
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

const SWIFT_COLOR_HELPER: &str = r"}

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
        assert!(css.contains("--ot-color-tone-active: #0A66D8;"));
        assert!(css.contains("--ot-color-tone-active: #4C9AFF;"));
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
    fn swift_names_are_camel_case() -> Result<(), TokenError> {
        let swift = Tokens::load()?.to_swift();
        assert!(swift.contains(
            "static let toneActive = Color(light: (0x0A, 0x66, 0xD8), dark: (0x4C, 0x9A, 0xFF))"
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
                .contains("static let chartClaude = Color(")
        );
        Ok(())
    }

    #[test]
    fn a_bad_colour_is_refused() {
        let bad = SOURCE.replacen("#FFFFFF", "white", 1);
        assert!(matches!(Tokens::parse(&bad), Err(TokenError::BadColor(..))));
    }
}
