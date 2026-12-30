//! The built-in terminal themes (plan 01a2445b decision 4): each a light and a dark set of the
//! 20 terminal colours, picked by the colour scheme. There is no editor and no import.
//!
//! Every theme keeps its foreground at 7:1 or more against its background and its colours (red to
//! cyan, normal and bright) at 3:1 or more; the high-contrast theme keeps its colours at 7:1. The
//! tests check both.

/// One scheme's colours, `#RRGGBB` except `selection`, which is `#RRGGBBAA`.
#[derive(Debug)]
pub struct TerminalColors {
    pub foreground: &'static str,
    pub background: &'static str,
    pub cursor: &'static str,
    pub selection: &'static str,
    /// Black, red, green, yellow, blue, magenta, cyan, white, then the bright eight.
    pub ansi: [&'static str; 16],
}

impl TerminalColors {
    /// The swatch: background, foreground, red, green and blue.
    #[must_use]
    pub fn preview(&self) -> Vec<String> {
        [
            self.background,
            self.foreground,
            self.ansi[1],
            self.ansi[2],
            self.ansi[4],
        ]
        .iter()
        .map(|hex| hex.to_ascii_uppercase())
        .collect()
    }
}

/// A built-in theme.
#[derive(Debug)]
pub struct TerminalPreset {
    /// The stored id.
    pub id: &'static str,
    pub label: &'static str,
    pub light: TerminalColors,
    pub dark: TerminalColors,
    /// Whether it is the high-contrast theme, held to 7:1 for every colour.
    pub high_contrast: bool,
}

/// Every built-in theme, in the order they are listed.
pub const PRESETS: &[TerminalPreset] = &[
    TerminalPreset {
        id: "graphite",
        label: "Graphite",
        light: TerminalColors {
            foreground: "#1F2328",
            background: "#F7F7F5",
            cursor: "#3B6FD9",
            selection: "#3B6FD940",
            ansi: [
                "#24292F", "#C2362F", "#2D7D3A", "#8A6100", "#2F5FC4", "#8E44AD", "#1B7C83",
                "#6E7781", "#57606A", "#A4262C", "#1F6A2E", "#735200", "#1F4FA8", "#76338F",
                "#136970", "#8C959F",
            ],
        },
        dark: TerminalColors {
            foreground: "#D6D9DE",
            background: "#16181B",
            cursor: "#7AA2F7",
            selection: "#7AA2F74D",
            ansi: [
                "#2A2E33", "#E06C66", "#8CC27A", "#D9B45F", "#6FA0EB", "#C38DDB", "#5FC0C4",
                "#B8BEC6", "#5C636B", "#F08A84", "#A6D995", "#EBCB7E", "#92B8F5", "#D6A8EA",
                "#84D4D7", "#EEF0F3",
            ],
        },
        high_contrast: false,
    },
    TerminalPreset {
        id: "dune",
        label: "Dune",
        light: TerminalColors {
            foreground: "#3C3A33",
            background: "#FBF5E6",
            cursor: "#B5651D",
            selection: "#B5651D40",
            ansi: [
                "#3C3A33", "#B83A2E", "#5F7A1C", "#966A00", "#2F6A9E", "#9C3F78", "#2D7D74",
                "#8A8270", "#6B6555", "#9A2C22", "#4C6414", "#7C5700", "#255783", "#823263",
                "#22675F", "#A69E8A",
            ],
        },
        dark: TerminalColors {
            foreground: "#E3D9C3",
            background: "#1E1C17",
            cursor: "#E0A458",
            selection: "#E0A4584D",
            ansi: [
                "#34312A", "#E2725F", "#A9BF63", "#E3B65A", "#77A6D1", "#CF86B3", "#73C2B5",
                "#C9BFA8", "#6A6456", "#F08E7C", "#C0D47E", "#F0CB78", "#96BDE0", "#E0A2C8",
                "#93D6CB", "#F4ECDA",
            ],
        },
        high_contrast: false,
    },
    TerminalPreset {
        id: "high-contrast",
        label: "High contrast",
        light: TerminalColors {
            foreground: "#000000",
            background: "#FFFFFF",
            cursor: "#0033CC",
            selection: "#0033CC4D",
            ansi: [
                "#000000", "#B00000", "#006400", "#6B4E00", "#0033CC", "#8B008B", "#005F6B",
                "#4D4D4D", "#333333", "#8B0000", "#004D00", "#574000", "#002699", "#6B006B",
                "#004852", "#1A1A1A",
            ],
        },
        dark: TerminalColors {
            foreground: "#FFFFFF",
            background: "#000000",
            cursor: "#FFD700",
            selection: "#FFD70059",
            ansi: [
                "#3A3A3A", "#FF6B6B", "#5CFF5C", "#FFE14D", "#6CA8FF", "#FF7AFF", "#4DFFFF",
                "#E6E6E6", "#8C8C8C", "#FF9999", "#99FF99", "#FFF099", "#A3C8FF", "#FFA8FF",
                "#A8FFFF", "#FFFFFF",
            ],
        },
        high_contrast: true,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::AppearancePrefs;
    use crate::theme_catalogue::ThemeCatalogue;

    fn channel(hex: &str, at: usize) -> f64 {
        let value = u8::from_str_radix(&hex[at..at + 2], 16).unwrap_or_default();
        let c = f64::from(value) / 255.0;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance(hex: &str) -> f64 {
        0.2126 * channel(hex, 1) + 0.7152 * channel(hex, 3) + 0.0722 * channel(hex, 5)
    }

    /// The WCAG contrast ratio of two `#RRGGBB` colours.
    fn contrast(a: &str, b: &str) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn is_hex(color: &str, digits: usize) -> bool {
        color
            .strip_prefix('#')
            .is_some_and(|d| d.len() == digits && d.chars().all(|c| c.is_ascii_hexdigit()))
    }

    #[test]
    fn there_are_a_few_presets_with_unique_ids() {
        assert!((3..=4).contains(&PRESETS.len()));
        let mut ids: Vec<&str> = PRESETS.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), PRESETS.len());
        assert!(!ids.contains(&crate::terminal_appearance::TERMINAL_THEME_FOLLOW_APP));
    }

    #[test]
    fn every_preset_has_all_twenty_colours_in_both_variants() {
        for preset in PRESETS {
            for colors in [&preset.light, &preset.dark] {
                for color in [colors.foreground, colors.background, colors.cursor] {
                    assert!(is_hex(color, 6), "{} {color}", preset.id);
                }
                assert!(is_hex(colors.selection, 8), "{}", preset.id);
                assert_eq!(colors.ansi.len(), 16);
                for color in colors.ansi {
                    assert!(is_hex(color, 6), "{} {color}", preset.id);
                }
                assert_eq!(colors.preview().len(), 5);
            }
        }
    }

    #[test]
    fn every_preset_is_readable() {
        for preset in PRESETS {
            for (scheme, colors) in [("light", &preset.light), ("dark", &preset.dark)] {
                let bg = colors.background;
                let fg = contrast(colors.foreground, bg);
                assert!(fg >= 7.0, "{} {scheme}: foreground {fg:.2}", preset.id);
                let cursor = contrast(colors.cursor, bg);
                assert!(cursor >= 3.0, "{} {scheme}: cursor {cursor:.2}", preset.id);
                let floor = if preset.high_contrast { 7.0 } else { 3.0 };
                for at in (1..=6).chain(9..=14) {
                    let ratio = contrast(colors.ansi[at], bg);
                    assert!(
                        ratio >= floor,
                        "{} {scheme}: ansi {at} {ratio:.2}",
                        preset.id
                    );
                }
            }
        }
    }

    #[test]
    fn the_view_picks_the_variant_for_the_scheme() {
        for preset in PRESETS {
            let prefs = AppearancePrefs::default().with_terminal_theme(preset.id);
            assert_eq!(prefs.terminal_theme, preset.id);
            let light = prefs.terminal_view(ThemeCatalogue::built_in(), false);
            let dark = prefs.terminal_view(ThemeCatalogue::built_in(), true);
            assert_eq!(light.background, preset.light.background);
            assert_eq!(light.selection, preset.light.selection);
            assert_eq!(dark.foreground, preset.dark.foreground);
            assert_eq!(dark.ansi, preset.dark.ansi.map(str::to_owned).to_vec());
        }
    }

    #[test]
    fn a_preset_ignores_the_accent() {
        let preset = &PRESETS[0];
        let view = AppearancePrefs::default()
            .with_accent(Some("#112233".into()))
            .with_terminal_theme(preset.id)
            .terminal_view(ThemeCatalogue::built_in(), false);
        assert_eq!(view.cursor, preset.light.cursor);
    }
}
