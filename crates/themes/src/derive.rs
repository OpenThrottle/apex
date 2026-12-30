//! A whole side from a canvas and an accent.

use std::collections::BTreeMap;

use crate::{Color, Side, Syntax, TOKENS};

/// The least contrast of text on what is behind it (WCAG AA).
pub(crate) const TEXT_CONTRAST: f64 = 4.5;
/// The least contrast of a chart line or a diff mark (WCAG's non-text contrast).
const MARK_CONTRAST: f64 = 3.0;

/// `color`, moved towards `ink` only as far as it takes to read at `least` on every background.
pub(crate) fn readable(color: Color, ink: Color, backgrounds: &[Color], least: f64) -> Color {
    (0..=100)
        .step_by(5)
        .map(|percent| color.mix(ink, percent))
        .find(|mixed| {
            backgrounds
                .iter()
                .all(|back| mixed.contrast(*back) >= least)
        })
        .unwrap_or(ink)
}

/// The colours settled so far: a given colour always wins over the derived one.
struct Palette<'a> {
    given: &'a BTreeMap<String, Color>,
    colors: BTreeMap<String, Color>,
}

impl Palette<'_> {
    fn settle(&mut self, token: &str, derived: Color) -> Color {
        let color = self.given.get(token).copied().unwrap_or(derived);
        self.colors.insert(token.to_owned(), color);
        color
    }
}

impl Side {
    /// Every colour token from the page's background and the accent. A colour in `given` (by token
    /// name) is used as it is, and the rest are derived around it; names that are no token are
    /// ignored.
    ///
    /// Whether the side is drawn light on dark follows from the canvas. Derived text reads at 4.5:1
    /// or more on the surface and on every derived background. The accent is never changed.
    #[must_use]
    pub fn derive(canvas: Color, accent: Color, given: &BTreeMap<String, Color>) -> Self {
        let mut palette = Palette {
            given,
            colors: BTreeMap::new(),
        };
        let surface = palette.settle("surface", canvas);
        let accent = palette.settle("tone-active", accent);
        let ink = surface.ink();
        // Slightly off black or white, unless the canvas leaves no room for it.
        let text = readable(ink.mix(surface, 6), ink, &[surface], 7.0);
        let text = palette.settle("text", text);

        // A background is the surface moved a little towards the text, as long as text still reads.
        let lifted = |percent: u8| {
            let color = surface.mix(text, percent);
            if color.contrast(text) >= TEXT_CONTRAST {
                color
            } else {
                surface
            }
        };
        let backgrounds = [
            surface,
            palette.settle("surface-raised", lifted(4)),
            palette.settle("log-background", lifted(3)),
            palette.settle("code-background", lifted(8)),
            palette.settle("input-background", surface),
        ];
        palette.settle("border", surface.mix(text, 14));
        palette.settle("input-border", surface.mix(text, 22));
        palette.settle("quote-rule", surface.mix(text, 22));
        palette.settle("input-border-focus", accent);
        palette.settle("on-accent", accent.ink());

        let muted = readable(text.mix(surface, 40), text, &backgrounds, TEXT_CONTRAST);
        let muted = palette.settle("text-muted", muted);
        palette.settle("tone-neutral", muted);

        // The rest keep the default palette's hues: status tones, diff marks and chart lines.
        let dark = ink == Color::WHITE;
        for (token, default) in &TOKENS.color {
            if palette.colors.contains_key(token) {
                continue;
            }
            let hex = if dark { &default.dark } else { &default.light };
            let least = if token.starts_with("tone-") {
                TEXT_CONTRAST
            } else {
                MARK_CONTRAST
            };
            let default = Color::from_hex(hex).unwrap_or(text);
            palette.settle(token, readable(default, text, &backgrounds, least));
        }
        Self {
            colors: palette.colors,
            syntax: Syntax::default(),
        }
    }
}
