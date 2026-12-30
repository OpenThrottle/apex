//! The theme format: one JSON file with a name, light colours, dark colours or both, optional
//! syntax colours and optional CSS. Pure functions with no I/O; the caller reads and writes files.
//!
//! A file takes one of two forms. The full form has a `light` and/or a `dark` object. The short
//! form has `appearance`, `canvas` and `accent`, from which [`Side::derive`] makes the rest. Both
//! parse to the same [`Theme`], and [`Theme::to_json`] always writes the full form. The published
//! schema is `schemas/theme.schema.json`.
//!
//! [`import`] also reads T3 Code's themes and VS Code's colour themes.

mod built_in;
mod color;
mod css;
mod derive;
mod file;
pub mod files;
mod id;
mod import;
mod overlay;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use ot_design_tokens::Tokens;

pub use built_in::{built_in_theme, built_in_themes};
pub use color::Color;
pub use css::{CssError, MAX_CSS_BYTES, check_css};
pub use file::{MAX_THEME_BYTES, SCHEMA_URL, ThemeError};
pub use id::{id_for_file, id_for_name, is_built_in, is_reserved_id};
pub use import::{
    ImportError, ImportFormat, Imported, MAX_IMPORT_BYTES, family_name, import, join_sides,
};

/// The built-in tokens: which colours a theme has, and which ids are taken.
static TOKENS: LazyLock<Tokens> =
    LazyLock::new(|| Tokens::load().expect("tokens.toml is compiled in, and its crate tests it"));

/// A theme. It has at least one side when it came from [`Theme::parse`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    pub name: String,
    pub light: Option<Side>,
    pub dark: Option<Side>,
    /// The theme's own CSS as written in the file. [`Theme::parse`] and [`Theme::to_json`] refuse
    /// what [`check_css`] does; a theme made any other way holds it unchecked.
    pub css: Option<String>,
    /// How much of the surface colour covers the theme's background image, in percent; none is
    /// [`Side::default_image_overlay`]. The image itself is a file beside the theme's, never in it.
    pub image_overlay: Option<u8>,
}

/// A theme's colours in one appearance: always every colour token, and nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    colors: BTreeMap<String, Color>,
    pub syntax: Syntax,
}

impl Side {
    /// Every colour token with its colour, sorted by name.
    #[must_use]
    pub fn colors(&self) -> &BTreeMap<String, Color> {
        &self.colors
    }

    /// The colour of a token such as `surface-raised`; `None` when there is no such token.
    #[must_use]
    pub fn color(&self, token: &str) -> Option<Color> {
        self.colors.get(token).copied()
    }

    /// Changes one token's colour. False, changing nothing, when there is no such token.
    pub fn set_color(&mut self, token: &str, color: Color) -> bool {
        let Some(slot) = self.colors.get_mut(token) else {
            return false;
        };
        *slot = color;
        true
    }
}

/// The colours of highlighted code. One that is `None` keeps the colour the app borrows from the
/// other tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Syntax {
    pub comment: Option<Color>,
    pub text: Option<Color>,
    pub number: Option<Color>,
    pub keyword: Option<Color>,
}

/// One of the [`Syntax`] colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SyntaxPart {
    Comment,
    Text,
    Number,
    Keyword,
}

impl SyntaxPart {
    pub const ALL: [Self; 4] = [Self::Comment, Self::Text, Self::Number, Self::Keyword];

    /// Its key in a theme file, and the end of its CSS variable (`--ot-syntax-comment`).
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Comment => "comment",
            Self::Text => "text",
            Self::Number => "number",
            Self::Keyword => "keyword",
        }
    }
}

impl Syntax {
    #[must_use]
    pub const fn get(&self, part: SyntaxPart) -> Option<Color> {
        match part {
            SyntaxPart::Comment => self.comment,
            SyntaxPart::Text => self.text,
            SyntaxPart::Number => self.number,
            SyntaxPart::Keyword => self.keyword,
        }
    }

    pub const fn set(&mut self, part: SyntaxPart, color: Option<Color>) {
        *match part {
            SyntaxPart::Comment => &mut self.comment,
            SyntaxPart::Text => &mut self.text,
            SyntaxPart::Number => &mut self.number,
            SyntaxPart::Keyword => &mut self.keyword,
        } = color;
    }
}

#[cfg(test)]
mod tests;
