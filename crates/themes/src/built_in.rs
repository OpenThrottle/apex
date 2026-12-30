//! The palettes that come with the app, as themes.

use std::collections::BTreeMap;

use ot_design_tokens::Palette;

use crate::{Color, Side, TOKENS, Theme};

/// The built-in themes with their ids, in the order they are listed, the default first.
#[must_use]
pub fn built_in_themes() -> Vec<(String, Theme)> {
    TOKENS
        .palettes
        .iter()
        .map(|palette| (palette.id.clone(), theme(palette)))
        .collect()
}

/// The built-in theme called `id`.
#[must_use]
pub fn built_in_theme(id: &str) -> Option<Theme> {
    TOKENS.palette(id).map(theme)
}

fn theme(palette: &Palette) -> Theme {
    let side = |pick: fn(&ot_design_tokens::Color) -> &String| {
        let colors: BTreeMap<String, Color> = palette
            .colors
            .iter()
            .filter_map(|(token, color)| Some((token.clone(), Color::from_hex(pick(color))?)))
            .collect();
        // A palette has every token, so nothing is derived.
        let (surface, accent) = (*colors.get("surface")?, *colors.get("tone-active")?);
        Some(Side::derive(surface, accent, &colors))
    };
    Theme {
        name: palette.label.clone(),
        light: side(|color| &color.light),
        dark: side(|color| &color.dark),
        css: None,
        image_overlay: None,
    }
}
