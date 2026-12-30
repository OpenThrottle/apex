//! The themes a device can choose from (plan 01a2c5ba): the built-in palettes, and any
//! [`ot_themes::Theme`] added to them. Everything that draws in a theme (the page root, sandboxed
//! visuals, the terminal, the Appearance page) looks its id up here.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use ot_design_tokens::{DEFAULT_PALETTE, theme_side_css};
use ot_themes::{Side, Syntax, SyntaxPart, Theme};

use crate::theme_image::ThemeImage;

/// The half of a theme, and of the user's choice, for one colour scheme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeSide {
    Light,
    Dark,
}

impl ThemeSide {
    /// Both, in the order they are listed.
    pub const ALL: [Self; 2] = [Self::Light, Self::Dark];

    #[must_use]
    pub const fn of(dark: bool) -> Self {
        if dark { Self::Dark } else { Self::Light }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

/// Every colour token of one side, as `#RRGGBB` by token name.
type Colors = BTreeMap<String, String>;

/// One theme of the catalogue. It has a light side, a dark side or both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogueTheme {
    pub id: String,
    pub label: String,
    /// Its colours are in the generated tokens CSS already.
    built_in: bool,
    light: Option<Colors>,
    dark: Option<Colors>,
    /// The same theme as a file holds it, for a copy or an export.
    theme: Theme,
    image: Option<ThemeImage>,
    /// The machine whose `otd` publishes it; none for a built-in theme and the user's own.
    machine: Option<String>,
}

impl CatalogueTheme {
    pub(crate) fn new(id: &str, theme: &Theme, built_in: bool) -> Self {
        let colors = |side: &Side| {
            side.colors()
                .iter()
                .map(|(token, color)| (token.clone(), color.to_string()))
                .collect()
        };
        Self {
            id: id.to_owned(),
            label: theme.name.clone(),
            built_in,
            light: theme.light.as_ref().map(colors),
            dark: theme.dark.as_ref().map(colors),
            theme: theme.clone(),
            image: None,
            machine: None,
        }
    }

    /// It comes with the app, so it cannot be edited or deleted.
    #[must_use]
    pub const fn is_built_in(&self) -> bool {
        self.built_in
    }

    #[must_use]
    pub const fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Its background image.
    #[must_use]
    pub const fn image(&self) -> Option<&ThemeImage> {
        self.image.as_ref()
    }

    /// The machine whose `otd` publishes it.
    #[must_use]
    pub fn machine(&self) -> Option<&str> {
        self.machine.as_deref()
    }

    /// The same theme without its own CSS.
    #[must_use]
    pub fn without_css(&self) -> Self {
        let mut theme = self.clone();
        theme.theme.css = None;
        theme
    }

    /// How its image is drawn on this side, `css` saying whether its own CSS is applied; none when
    /// it has none.
    pub(crate) fn image_look(&self, side: ThemeSide, css: bool) -> Option<ThemeImageLook> {
        self.image.as_ref()?;
        let own = match side {
            ThemeSide::Light => self.theme.light.as_ref(),
            ThemeSide::Dark => self.theme.dark.as_ref(),
        }?;
        Some(ThemeImageLook {
            overlay: self
                .theme
                .image_overlay
                .unwrap_or_else(|| own.default_image_overlay()),
            by_css: css && has_css(&self.theme),
        })
    }

    fn colors(&self, side: ThemeSide) -> Option<&Colors> {
        match side {
            ThemeSide::Light => self.light.as_ref(),
            ThemeSide::Dark => self.dark.as_ref(),
        }
    }

    /// Whether it can be chosen for this side.
    #[must_use]
    pub fn has(&self, side: ThemeSide) -> bool {
        self.colors(side).is_some()
    }

    /// A colour token's `#RRGGBB`; none when the theme lacks the side or there is no such token.
    #[must_use]
    pub fn color(&self, side: ThemeSide, token: &str) -> Option<&str> {
        self.colors(side)?.get(token).map(String::as_str)
    }

    /// The CSS the root needs to show this side: empty for a built-in theme, whose block is in the
    /// tokens CSS.
    pub(crate) fn css(&self, side: ThemeSide) -> String {
        match self.colors(side) {
            Some(colors) if !self.built_in => {
                let mut css = theme_side_css(
                    &self.id,
                    side == ThemeSide::Dark,
                    colors.iter().map(|(token, hex)| (token.as_str(), &**hex)),
                );
                let own = match side {
                    ThemeSide::Light => self.theme.light.as_ref(),
                    ThemeSide::Dark => self.theme.dark.as_ref(),
                };
                if let Some(own) = own {
                    css.push_str(&syntax_css(&self.id, side, own.syntax));
                }
                css
            }
            _ => String::new(),
        }
    }
}

/// How a theme's background image is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeImageLook {
    /// How much of the surface colour covers it, in percent.
    pub overlay: u8,
    /// The theme has CSS of its own, which draws the image where it wants: the app does not.
    pub by_css: bool,
}

pub(crate) fn has_css(theme: &Theme) -> bool {
    theme.css.as_ref().is_some_and(|css| !css.trim().is_empty())
}

/// The syntax variables a side sets; the stylesheet falls back to the tone tokens for the others.
/// Unlike the light colours, which the dark ones cover, light's rules hold only while light shows:
/// a dark theme without syntax colours would not cover them.
fn syntax_css(id: &str, side: ThemeSide, syntax: Syntax) -> String {
    let variables: String = SyntaxPart::ALL
        .into_iter()
        .filter_map(|part| {
            Some(format!(
                "--ot-syntax-{}: {};",
                part.key(),
                syntax.get(part)?
            ))
        })
        .collect();
    if variables.is_empty() {
        return String::new();
    }
    let (media, name, other) = match side {
        ThemeSide::Light => ("not all and (prefers-color-scheme: dark)", "light", "dark"),
        ThemeSide::Dark => ("(prefers-color-scheme: dark)", "dark", "light"),
    };
    let root = format!(":root[data-theme-{name}=\"{id}\"]");
    format!(
        "@media {media} {{\n  {root}:not([data-scheme=\"{other}\"]) {{ {variables} }}\n}}\n\
         {root}[data-scheme=\"{name}\"] {{ {variables} }}\n"
    )
}

/// The themes to choose from, in the order they are listed, the default first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeCatalogue {
    themes: Vec<CatalogueTheme>,
}

impl ThemeCatalogue {
    /// The palettes that come with the app.
    #[must_use]
    pub fn built_in() -> &'static Self {
        static BUILT_IN: OnceLock<ThemeCatalogue> = OnceLock::new();
        BUILT_IN.get_or_init(|| Self {
            themes: ot_themes::built_in_themes()
                .iter()
                .map(|(id, theme)| CatalogueTheme::new(id, theme, true))
                .collect(),
        })
    }

    /// Add a theme under `id`, last. False, changing nothing, when the id is taken or is not a
    /// slug (lower-case letters, digits and dashes): ids end up in a CSS selector.
    pub fn add(&mut self, id: &str, theme: &Theme) -> bool {
        self.add_with_image(id, theme, None)
    }

    /// As [`ThemeCatalogue::add`], with the theme's background image.
    pub(crate) fn add_with_image(
        &mut self,
        id: &str,
        theme: &Theme,
        image: Option<ThemeImage>,
    ) -> bool {
        let slug = !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !slug || ot_themes::is_reserved_id(id) || self.get(id).is_some() {
            return false;
        }
        self.themes.push(CatalogueTheme {
            image,
            ..CatalogueTheme::new(id, theme, false)
        });
        true
    }

    /// As [`ThemeCatalogue::add`], for a theme the `otd` of `machine` publishes.
    pub(crate) fn add_published(
        &mut self,
        id: &str,
        theme: &Theme,
        image: Option<ThemeImage>,
        machine: &str,
    ) {
        if self.add_with_image(id, theme, image)
            && let Some(added) = self.themes.last_mut()
        {
            added.machine = Some(machine.to_owned());
        }
    }

    /// Show `theme` under `id`, in place of any other: the theme being edited.
    pub(crate) fn put(&mut self, id: &str, theme: &Theme, image: Option<ThemeImage>) {
        self.themes.retain(|other| other.id != id);
        self.add_with_image(id, theme, image);
    }

    #[must_use]
    pub fn themes(&self) -> &[CatalogueTheme] {
        &self.themes
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&CatalogueTheme> {
        self.themes.iter().find(|theme| theme.id == id)
    }

    /// The theme `id` names if it has this side; none otherwise.
    #[must_use]
    pub fn available(&self, id: &str, side: ThemeSide) -> Option<&CatalogueTheme> {
        self.get(id).filter(|theme| theme.has(side))
    }

    /// The theme to draw this side in: the one `id` names, or the default palette when it is not
    /// available. None only if the design tokens did not load, which the committed file always does.
    #[must_use]
    pub fn resolve(&self, id: &str, side: ThemeSide) -> Option<&CatalogueTheme> {
        self.available(id, side)
            .or_else(|| self.get(DEFAULT_PALETTE))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::appearance::tokens;

    /// The built-in themes and `dusk`, which has only a dark side.
    pub(crate) fn with_dusk() -> ThemeCatalogue {
        let theme = Theme::parse(
            r##"{"name":"Dusk","appearance":"dark","canvas":"#101820","accent":"#FFAA00"}"##,
        )
        .expect("a short-form theme");
        let mut catalogue = ThemeCatalogue::built_in().clone();
        assert!(catalogue.add("dusk", &theme));
        catalogue
    }

    #[test]
    fn the_built_in_palettes_have_both_sides_and_need_no_css() {
        let catalogue = ThemeCatalogue::built_in();
        assert_eq!(catalogue.themes()[0].id, DEFAULT_PALETTE);
        assert_eq!(
            catalogue.themes().len(),
            tokens().map_or(0, |t| t.palettes.len())
        );
        for theme in catalogue.themes() {
            for side in ThemeSide::ALL {
                assert!(theme.has(side), "{}", theme.id);
                assert_eq!(theme.css(side), "", "{}", theme.id);
            }
        }
    }

    #[test]
    fn an_unavailable_theme_resolves_to_the_default() {
        let catalogue = with_dusk();
        let id = |id: &str, side| catalogue.resolve(id, side).map(|theme| theme.id.as_str());
        assert_eq!(id("nord", ThemeSide::Light), Some("nord"));
        assert_eq!(id("gone", ThemeSide::Light), Some(DEFAULT_PALETTE));
        assert_eq!(id("dusk", ThemeSide::Dark), Some("dusk"));
        assert_eq!(id("dusk", ThemeSide::Light), Some(DEFAULT_PALETTE));
    }

    #[test]
    fn an_added_theme_brings_its_own_css() {
        let catalogue = with_dusk();
        let dusk = catalogue.get("dusk").expect("dusk");
        let css = dusk.css(ThemeSide::Dark);
        assert!(css.contains(":root[data-theme-dark=\"dusk\"][data-scheme=\"dark\"]"));
        assert!(css.contains("--ot-color-surface: #101820;"), "{css}");
        assert_eq!(dusk.css(ThemeSide::Light), "");
    }

    #[test]
    fn a_built_in_theme_keeps_its_colors_and_exports() {
        for (theme, palette) in ThemeCatalogue::built_in()
            .themes()
            .iter()
            .zip(&tokens().expect("tokens").palettes)
        {
            assert_eq!(theme.label, palette.label);
            for (token, color) in &palette.colors {
                let shown = |side| theme.color(side, token).map(str::to_ascii_lowercase);
                assert_eq!(
                    shown(ThemeSide::Light),
                    Some(color.light.to_ascii_lowercase())
                );
                assert_eq!(
                    shown(ThemeSide::Dark),
                    Some(color.dark.to_ascii_lowercase())
                );
            }
            let json = theme.theme().to_json().expect("a theme file");
            assert_eq!(&Theme::parse(&json).expect("the same theme"), theme.theme());
        }
    }

    #[test]
    fn syntax_colors_hold_only_while_their_side_shows() {
        let mut catalogue = with_dusk();
        let theme = Theme::parse(
            r##"{"name":"X","appearance":"light","canvas":"#FFFFFF","accent":"#0000FF",
                "syntax":{"comment":"#112233"}}"##,
        )
        .expect("a short-form theme");
        assert!(catalogue.add("x", &theme));
        let css = catalogue.get("x").expect("x").css(ThemeSide::Light);
        assert!(css.contains(
            "@media not all and (prefers-color-scheme: dark) {\n  \
             :root[data-theme-light=\"x\"]:not([data-scheme=\"dark\"]) { --ot-syntax-comment: #112233; }\n}"
        ), "{css}");
        assert!(css.contains(
            ":root[data-theme-light=\"x\"][data-scheme=\"light\"] { --ot-syntax-comment: #112233; }"
        ));
        let dusk = catalogue.get("dusk").expect("dusk").css(ThemeSide::Dark);
        assert!(!dusk.contains("--ot-syntax"), "{dusk}");
    }

    #[test]
    fn a_taken_or_unsafe_id_is_refused() {
        let mut catalogue = with_dusk();
        let theme = Theme::parse(
            r##"{"name":"X","appearance":"light","canvas":"#FFFFFF","accent":"#0000FF"}"##,
        )
        .expect("a short-form theme");
        for id in ["dusk", "nord", "system", "", "a\"]{}", "</style>", "Upper"] {
            assert!(!catalogue.add(id, &theme), "{id}");
        }
        assert!(catalogue.add("x-1", &theme));
    }
}
