//! The theme editor of Settings › Appearance (plan 01a2c5ba): a [`ThemeDraft`] is the theme being
//! edited, which the UI holds until it is saved or cancelled.
//!
//! Nothing is stored while it is open. [`ThemeDraft::preview`] gives the prefs and the catalogue the
//! app is drawn in meanwhile, made from the stored ones, so dropping the draft puts everything back.

use ot_design_tokens::DEFAULT_PALETTE;
use ot_themes::{Color, Side, SyntaxPart, Theme, check_css};

use crate::appearance::{AppearancePrefs, AppearanceScheme};
use crate::theme_catalogue::{CatalogueTheme, ThemeCatalogue, ThemeSide, has_css};
use crate::theme_image::ThemeImage;
use crate::theme_library::OwnTheme;

/// The id the draft is drawn under; never stored.
const DRAFT_ID: &str = "theme-draft";
/// The least contrast text should have on what is behind it (WCAG AA).
const TEXT_CONTRAST: f64 = 4.5;
/// The longest name the editor takes, in characters.
pub const THEME_NAME_MAX: usize = 60;

/// One colour of a side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorKey {
    /// A colour token, by name.
    Token(&'static str),
    Syntax(SyntaxPart),
}

/// The theme being edited.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeDraft {
    /// The theme it is saved over; none for a new one.
    id: Option<String>,
    theme: Theme,
    /// Its background image, whose file is written, or deleted, when the theme is saved.
    image: Option<ThemeImage>,
    /// The side whose colours are listed, which the app is drawn in meanwhile. The theme has it.
    side: ThemeSide,
    /// The side that was switched off, to come back as it was.
    aside: Option<Side>,
}

/// The editor, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeEditorView {
    pub title: String,
    pub name: String,
    /// Why it cannot be saved yet.
    pub name_problem: Option<String>,
    pub sides: Vec<EditorSideView>,
    /// `Light` or `Dark`: the side the colours below are of.
    pub side: ThemeSide,
    /// Said when the accent of the Appearance page covers the theme's own.
    pub accent_note: Option<String>,
    pub groups: Vec<ColorGroupView>,
    pub image: ImageRowView,
    /// The theme's own CSS, as typed.
    pub css: String,
    /// Why the CSS cannot be saved, with its line. It is not applied meanwhile.
    pub css_problem: Option<String>,
    /// How many of the side's text colours are hard to read, in words.
    pub hard_to_read: Option<String>,
    pub can_save: bool,
}

/// The theme's background image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageRowView {
    /// Its file's name; none when the theme has no image.
    pub file: Option<String>,
    /// How much of the background colour covers it, in percent.
    pub overlay: u8,
    /// The theme sets the percentage itself, so it can go back to the default.
    pub can_reset: bool,
    /// Said when text may not read over it.
    pub warning: Option<String>,
    /// Said when the theme's own CSS has to draw it.
    pub css_note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorSideView {
    pub side: ThemeSide,
    pub label: String,
    /// The theme has it.
    pub on: bool,
    /// It can be switched: a theme keeps at least one side.
    pub can_switch: bool,
    /// Its colours are listed.
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorGroupView {
    pub title: String,
    pub help: Option<String>,
    pub rows: Vec<ColorRowView>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorRowView {
    pub key: ColorKey,
    /// Unique on the page, for the row's element ids: `surface`, `syntax-comment`.
    pub id: String,
    pub label: String,
    /// `#RRGGBB`.
    pub value: String,
    /// `Same as Secondary text`, while a syntax colour borrows another.
    pub borrowed: Option<String>,
    /// Said when text in this colour is hard to read; it can be saved all the same.
    pub warning: Option<String>,
}

/// The colour tokens in groups, with what each is called.
const GROUPS: [(&str, &[(&str, &str)]); 5] = [
    (
        "Surfaces",
        &[
            ("surface", "Background"),
            ("surface-raised", "Raised background"),
            ("log-background", "Log background"),
            ("code-background", "Code background"),
            ("border", "Borders"),
            ("quote-rule", "Line beside a quote"),
        ],
    ),
    (
        "Text",
        &[("text", "Text"), ("text-muted", "Secondary text")],
    ),
    (
        "Text fields",
        &[
            ("input-background", "Field background"),
            ("input-border", "Field border"),
            ("input-border-focus", "Field border while typing"),
        ],
    ),
    (
        "Accent and status",
        &[
            ("tone-active", "Accent"),
            ("on-accent", "Text on the accent"),
            ("tone-success", "Success"),
            ("tone-warning", "Warning"),
            ("tone-danger", "Error"),
            ("tone-neutral", "Neutral status"),
        ],
    ),
    (
        "Charts and changes",
        &[
            ("chart-claude", "Claude in charts"),
            ("chart-codex", "Codex in charts"),
            ("chart-other", "Other agents in charts"),
            ("diff-added-alt", "Added lines, colorblind colors"),
            ("diff-removed-alt", "Removed lines, colorblind colors"),
        ],
    ),
];

/// What each syntax colour is called, and the token it borrows, as `app.css` does.
const SYNTAX: [(SyntaxPart, &str, &str); 4] = [
    (SyntaxPart::Comment, "Comments", "text-muted"),
    (SyntaxPart::Text, "Strings", "tone-success"),
    (SyntaxPart::Number, "Numbers", "tone-warning"),
    (SyntaxPart::Keyword, "Keywords", "tone-active"),
];

/// What body text is laid on.
const TEXT_BACKGROUNDS: &[&str] = &[
    "surface",
    "surface-raised",
    "log-background",
    "code-background",
    "input-background",
];

/// What text in this colour is laid on; nothing for a colour that is not one for text.
fn backgrounds(key: ColorKey) -> &'static [&'static str] {
    match key {
        ColorKey::Token("text" | "text-muted") => TEXT_BACKGROUNDS,
        ColorKey::Token("on-accent") => &["tone-active"],
        ColorKey::Token(_) => &[],
        ColorKey::Syntax(_) => &["surface", "code-background"],
    }
}

fn token_label(token: &str) -> &str {
    GROUPS
        .iter()
        .flat_map(|(_, rows)| *rows)
        .find(|(name, _)| *name == token)
        .map_or(token, |(_, label)| label)
}

/// `line 3: …` as `Line 3: …`.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// `#1A2B3C`, with or without the `#` and in either case.
#[must_use]
pub fn color_from_text(text: &str) -> Option<Color> {
    let text = text.trim();
    Color::from_hex(text).or_else(|| Color::from_hex(&format!("#{text}")))
}

/// The file an export of `theme` is saved as.
#[must_use]
pub fn export_file_name(theme: &Theme) -> String {
    format!("{}.json", ot_themes::id_for_name(&theme.name))
}

const fn side_of(theme: &Theme, side: ThemeSide) -> Option<&Side> {
    match side {
        ThemeSide::Light => theme.light.as_ref(),
        ThemeSide::Dark => theme.dark.as_ref(),
    }
}

const fn slot_of(theme: &mut Theme, side: ThemeSide) -> &mut Option<Side> {
    match side {
        ThemeSide::Light => &mut theme.light,
        ThemeSide::Dark => &mut theme.dark,
    }
}

const fn other(side: ThemeSide) -> ThemeSide {
    match side {
        ThemeSide::Light => ThemeSide::Dark,
        ThemeSide::Dark => ThemeSide::Light,
    }
}

impl ThemeDraft {
    /// `side` is the one on screen; the other is listed when the theme lacks it.
    fn new(id: Option<String>, theme: Theme, image: Option<ThemeImage>, side: ThemeSide) -> Self {
        let side = if side_of(&theme, side).is_some() {
            side
        } else {
            other(side)
        };
        Self {
            id,
            theme,
            image,
            side,
            aside: None,
        }
    }

    /// A new theme that starts as what light and dark are drawn in now.
    #[must_use]
    pub fn create(prefs: &AppearancePrefs, catalogue: &ThemeCatalogue, side: ThemeSide) -> Self {
        let shown = |side| {
            let theme = catalogue.resolve(prefs.theme(side), side)?;
            side_of(theme.theme(), side).cloned()
        };
        let theme = Theme {
            name: free_name("My theme", in_catalogue(catalogue)),
            light: shown(ThemeSide::Light),
            dark: shown(ThemeSide::Dark),
            css: None,
            image_overlay: None,
        };
        Self::new(None, theme, None, side)
    }

    /// A copy of any theme, new until it is saved.
    #[must_use]
    pub fn duplicate(of: &CatalogueTheme, catalogue: &ThemeCatalogue, side: ThemeSide) -> Self {
        let name: String = of.label.chars().take(THEME_NAME_MAX - 8).collect();
        let theme = Theme {
            name: free_name(&format!("{name} copy"), in_catalogue(catalogue)),
            ..of.theme().clone()
        };
        Self::new(None, theme, of.image().cloned(), side)
    }

    #[must_use]
    pub fn edit(own: &OwnTheme, side: ThemeSide) -> Self {
        Self::new(
            Some(own.id.clone()),
            own.theme.clone(),
            own.image.clone(),
            side,
        )
    }

    /// The theme it is saved over; none for a new one.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// The theme as it is saved.
    #[must_use]
    pub fn theme(&self) -> Theme {
        Theme {
            name: self.theme.name.trim().to_owned(),
            css: self.theme.css.clone().filter(|css| !css.trim().is_empty()),
            ..self.theme.clone()
        }
    }

    pub fn set_name(&mut self, name: &str) {
        self.theme.name = name.chars().take(THEME_NAME_MAX).collect();
    }

    pub fn set_css(&mut self, css: &str) {
        self.theme.css = Some(css.to_owned());
    }

    /// Its background image.
    #[must_use]
    pub const fn image(&self) -> Option<&ThemeImage> {
        self.image.as_ref()
    }

    /// Another background image, or none.
    pub fn set_image(&mut self, image: Option<ThemeImage>) {
        self.image = image;
    }

    /// How much of the background colour covers the image, in percent; none is each side's default.
    pub fn set_image_overlay(&mut self, percent: Option<u8>) {
        self.theme.image_overlay = percent.map(|percent| percent.min(100));
    }

    /// List a side's colours, and draw the app in it; nothing when the theme lacks it.
    pub fn select_side(&mut self, side: ThemeSide) {
        if side_of(&self.theme, side).is_some() {
            self.side = side;
        }
    }

    /// Give the theme a side or take it away, but never its last. One that comes back is as it was;
    /// a first one is the default palette's background with the other side's accent.
    pub fn switch_side(&mut self, side: ThemeSide, on: bool) {
        let has = side_of(&self.theme, side).is_some();
        if on == has {
            return;
        }
        if on {
            let made = self.aside.take().or_else(|| self.made_side(side));
            *slot_of(&mut self.theme, side) = made;
            self.select_side(side);
        } else if side_of(&self.theme, other(side)).is_some() {
            self.aside = slot_of(&mut self.theme, side).take();
            self.side = other(side);
        }
    }

    fn made_side(&self, side: ThemeSide) -> Option<Side> {
        let default = ThemeCatalogue::built_in().get(DEFAULT_PALETTE)?;
        let canvas = side_of(default.theme(), side)?.color("surface")?;
        let accent = side_of(&self.theme, other(side))?.color("tone-active")?;
        Some(Side::derive(
            canvas,
            accent,
            &std::collections::BTreeMap::new(),
        ))
    }

    pub fn set_color(&mut self, key: ColorKey, color: Color) {
        let Some(side) = slot_of(&mut self.theme, self.side) else {
            return;
        };
        match key {
            ColorKey::Token(token) => {
                side.set_color(token, color);
            }
            ColorKey::Syntax(part) => side.syntax.set(part, Some(color)),
        }
    }

    /// A syntax colour borrows its token's again.
    pub fn reset_syntax(&mut self, part: SyntaxPart) {
        if let Some(side) = slot_of(&mut self.theme, self.side) {
            side.syntax.set(part, None);
        }
    }

    /// What the app is drawn in while the draft is open: the draft, on the side being edited, in its
    /// own accent. Neither is stored.
    #[must_use]
    pub fn preview(
        &self,
        prefs: &AppearancePrefs,
        catalogue: &ThemeCatalogue,
    ) -> (AppearancePrefs, ThemeCatalogue) {
        let mut catalogue = catalogue.clone();
        catalogue.put(DRAFT_ID, &self.theme, self.image.clone());
        let scheme = match self.side {
            ThemeSide::Light => AppearanceScheme::Light,
            ThemeSide::Dark => AppearanceScheme::Dark,
        };
        let prefs = prefs
            .clone()
            .with_theme(&catalogue, DRAFT_ID)
            .with_scheme(scheme)
            .with_accent(None);
        (prefs, catalogue)
    }

    /// The prefs once the draft was saved as `id`: a new theme is used at once, and a side that a
    /// theme lost goes back to the default palette.
    #[must_use]
    pub fn chosen(&self, prefs: AppearancePrefs, id: &str) -> AppearancePrefs {
        prefs_after_save(&self.theme, self.id.is_none(), prefs, id)
    }

    #[must_use]
    pub fn view(&self, prefs: &AppearancePrefs) -> ThemeEditorView {
        let blank = self.theme.name.trim().is_empty();
        let css = self.theme.css.clone().unwrap_or_default();
        let css_problem = check_css(&css).err().map(|err| sentence(&err.to_string()));
        let groups = self.groups();
        let hard = groups
            .iter()
            .flat_map(|group| &group.rows)
            .filter(|row| row.warning.is_some())
            .count();
        ThemeEditorView {
            title: if self.id.is_some() {
                "Edit theme"
            } else {
                "New theme"
            }
            .to_owned(),
            name: self.theme.name.clone(),
            name_problem: blank.then(|| "Give the theme a name to save it.".to_owned()),
            sides: ThemeSide::ALL
                .into_iter()
                .map(|side| {
                    let on = side_of(&self.theme, side).is_some();
                    EditorSideView {
                        side,
                        label: side.label().to_owned(),
                        on,
                        can_switch: !on || side_of(&self.theme, other(side)).is_some(),
                        selected: side == self.side,
                    }
                })
                .collect(),
            side: self.side,
            accent_note: prefs.accent.as_ref().map(|accent| {
                format!(
                    "Your accent color, {accent}, replaces this theme's accent once you leave the editor. \
                     Reset it on this page to see the theme's own."
                )
            }),
            groups,
            image: self.image_row(),
            hard_to_read: match hard {
                0 => None,
                1 => Some("1 text color is hard to read".to_owned()),
                hard => Some(format!("{hard} text colors are hard to read")),
            },
            can_save: !blank && css_problem.is_none(),
            css,
            css_problem,
        }
    }

    fn image_row(&self) -> ImageRowView {
        let side = side_of(&self.theme, self.side);
        let overlay = self
            .theme
            .image_overlay
            .or_else(|| side.map(Side::default_image_overlay))
            .unwrap_or(100);
        let by_css = has_css(&self.theme);
        ImageRowView {
            file: self.image.as_ref().map(|image| image.name().to_owned()),
            overlay,
            can_reset: self.theme.image_overlay.is_some(),
            // The CSS may put it anywhere, or cover it otherwise.
            warning: (!by_css && !side.is_some_and(|side| side.reads_over_image(overlay)))
                .then(|| "Text can be hard to read over parts of an image.".to_owned()),
            css_note: by_css.then(|| {
                "This theme has custom CSS, so the image shows only where the CSS uses \
                 var(--ot-theme-background-image)."
                    .to_owned()
            }),
        }
    }

    fn groups(&self) -> Vec<ColorGroupView> {
        let Some(side) = side_of(&self.theme, self.side) else {
            return Vec::new();
        };
        let mut groups: Vec<ColorGroupView> = GROUPS
            .iter()
            .map(|(title, rows)| ColorGroupView {
                title: (*title).to_owned(),
                help: None,
                rows: rows
                    .iter()
                    .filter_map(|&(token, label)| {
                        let color = side.color(token)?;
                        let key = ColorKey::Token(token);
                        Some(ColorRowView {
                            key,
                            id: token.to_owned(),
                            label: label.to_owned(),
                            value: color.to_string(),
                            borrowed: None,
                            warning: warning(side, key, color),
                        })
                    })
                    .collect(),
            })
            .collect();
        groups.push(ColorGroupView {
            title: "Code".to_owned(),
            help: Some("Each follows another color until you give it its own.".to_owned()),
            rows: SYNTAX
                .iter()
                .filter_map(|&(part, label, token)| {
                    let own = side.syntax.get(part);
                    let color = own.or_else(|| side.color(token))?;
                    let key = ColorKey::Syntax(part);
                    Some(ColorRowView {
                        key,
                        id: format!("syntax-{}", part.key()),
                        label: label.to_owned(),
                        value: color.to_string(),
                        borrowed: own
                            .is_none()
                            .then(|| format!("Same as {}", token_label(token))),
                        // A borrowed colour is its own row's to warn about.
                        warning: own.and_then(|color| warning(side, key, color)),
                    })
                })
                .collect(),
        });
        groups
    }
}

/// The background `color` reads worst on, when that is under [`TEXT_CONTRAST`].
fn warning(side: &Side, key: ColorKey, color: Color) -> Option<String> {
    let (token, contrast) = backgrounds(key)
        .iter()
        .filter_map(|token| Some((*token, color.contrast(side.color(token)?))))
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    (contrast < TEXT_CONTRAST).then(|| {
        // Rounded down, so 4.49 does not read as enough.
        let shown = (contrast * 10.0).floor() / 10.0;
        format!(
            "Hard to read on {}: contrast {shown:.1}:1, and text needs 4.5:1",
            token_label(token)
        )
    })
}

fn in_catalogue(catalogue: &ThemeCatalogue) -> impl Fn(&str) -> bool {
    |name| catalogue.themes().iter().any(|theme| theme.label == name)
}

/// `name`, or with the first number that makes it one that is not `taken`.
pub(crate) fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut free = name.to_owned();
    let mut number = 2_u32;
    while taken(&free) {
        free = format!("{name} {number}");
        number += 1;
    }
    free
}

/// The prefs once `theme` was saved as `id`: one to `use_it` is chosen for the sides it has, and a
/// side that it lost goes back to the default palette.
pub(crate) fn prefs_after_save(
    theme: &Theme,
    use_it: bool,
    prefs: AppearancePrefs,
    id: &str,
) -> AppearancePrefs {
    ThemeSide::ALL.into_iter().fold(prefs, |mut prefs, side| {
        let has = side_of(theme, side).is_some();
        let slot = match side {
            ThemeSide::Light => &mut prefs.light_theme,
            ThemeSide::Dark => &mut prefs.dark_theme,
        };
        if has && use_it {
            id.clone_into(slot);
        } else if !has && slot == id {
            DEFAULT_PALETTE.clone_into(slot);
        }
        prefs
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::tokens;
    use crate::theme_catalogue::tests::with_dusk;
    use crate::theme_image::tests::PNG;

    fn color(hex: &str) -> Color {
        color_from_text(hex).expect("a colour")
    }

    fn row<'a>(view: &'a ThemeEditorView, id: &str) -> &'a ColorRowView {
        view.groups
            .iter()
            .flat_map(|group| &group.rows)
            .find(|row| row.id == id)
            .expect("the row")
    }

    #[test]
    fn every_token_has_one_row() {
        let mut listed: Vec<&str> = GROUPS
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|(token, _)| *token))
            .collect();
        listed.sort_unstable();
        let tokens: Vec<&str> = tokens()
            .expect("tokens")
            .color
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(listed, tokens);
    }

    #[test]
    fn a_new_theme_starts_as_what_is_on_screen() {
        let catalogue = with_dusk();
        let prefs = AppearancePrefs::default()
            .with_side_theme(&catalogue, ThemeSide::Light, "nord")
            .with_side_theme(&catalogue, ThemeSide::Dark, "dusk");
        let draft = ThemeDraft::create(&prefs, &catalogue, ThemeSide::Dark);
        let theme = draft.theme();
        assert_eq!(
            theme.light,
            catalogue.get("nord").expect("nord").theme().light
        );
        assert_eq!(
            theme.dark,
            catalogue.get("dusk").expect("dusk").theme().dark
        );
        assert_eq!(theme.name, "My theme");
        assert_eq!(draft.view(&prefs).side, ThemeSide::Dark);
        assert_eq!(draft.id(), None);
        assert!(theme.to_json().is_ok());
    }

    #[test]
    fn the_preview_draws_the_edit_and_leaves_the_stored_choice() {
        let catalogue = with_dusk();
        let prefs = AppearancePrefs::default().with_accent(Some("#FF0000".to_owned()));
        let before = (prefs.clone(), catalogue.clone());
        let nord = catalogue.get("nord").expect("nord");
        let mut draft = ThemeDraft::duplicate(nord, &catalogue, ThemeSide::Light);
        assert_eq!(draft.theme().name, "Nord copy");
        draft.select_side(ThemeSide::Dark);
        draft.set_color(ColorKey::Token("surface"), color("#123456"));
        draft.set_color(ColorKey::Syntax(SyntaxPart::Comment), color("#abcdef"));
        let (shown, themes) = draft.preview(&prefs, &catalogue);
        let view = shown.view(&themes);
        assert_eq!(view.scheme_attribute.as_deref(), Some("dark"));
        assert_eq!(view.accent, None);
        assert!(
            view.theme_css.contains("--ot-color-surface: #123456;"),
            "{}",
            view.theme_css
        );
        assert!(view.theme_css.contains("--ot-syntax-comment: #ABCDEF;"));
        assert_eq!((prefs, catalogue), before);
    }

    #[test]
    fn css_is_previewed_and_saved_only_while_it_is_allowed() {
        let catalogue = with_dusk();
        let prefs = AppearancePrefs::default();
        let dusk = catalogue.get("dusk").expect("dusk");
        let mut draft = ThemeDraft::duplicate(dusk, &catalogue, ThemeSide::Dark);
        let applied = |draft: &ThemeDraft| {
            let (prefs, themes) = draft.preview(&prefs, &catalogue);
            prefs.custom_css(&themes, ThemeSide::Dark)
        };
        assert_eq!(draft.view(&prefs).css, "");
        draft.set_css("[data-slot=header] { color: red }");
        assert_eq!(applied(&draft), "[data-slot=header] { color: red }");
        assert!(draft.view(&prefs).can_save);
        // It is in the file, and comes back from it.
        let json = draft.theme().to_json().expect("a theme file");
        assert_eq!(Theme::parse(&json).expect("a theme"), draft.theme());

        draft.set_css("a {}\n@import 'x.css';");
        let view = draft.view(&prefs);
        let problem = view.css_problem.expect("a problem");
        assert!(problem.starts_with("Line 2: `@import`"), "{problem}");
        assert!(!view.can_save);
        assert_eq!(applied(&draft), "");
        // Blank is none at all.
        draft.set_css(" \n");
        assert_eq!(draft.theme().css, None);
    }

    #[test]
    fn an_image_is_previewed_and_only_its_own_changes_make_it_another() {
        let catalogue = with_dusk();
        let prefs = AppearancePrefs::default();
        let dusk = catalogue.get("dusk").expect("dusk");
        let mut draft = ThemeDraft::duplicate(dusk, &catalogue, ThemeSide::Dark);
        let drawn = |draft: &ThemeDraft, prefs: &AppearancePrefs| {
            let (prefs, themes) = draft.preview(prefs, &catalogue);
            (
                prefs.theme_image(&themes, ThemeSide::Dark),
                prefs.theme_image_look(&themes, ThemeSide::Dark),
            )
        };
        assert_eq!(drawn(&draft, &prefs), (None, None));
        assert_eq!(draft.view(&prefs).image.file, None);

        let image = ThemeImage::chosen("sky.png", PNG.to_vec()).expect("a PNG");
        draft.set_image(Some(image.clone()));
        let (shown, look) = drawn(&draft, &prefs);
        let look = look.expect("drawn");
        assert_eq!(shown, Some(image.clone()));
        assert!(look.overlay >= 85 && !look.by_css, "{look:?}");
        let row = draft.view(&prefs).image;
        assert_eq!(row.file.as_deref(), Some("sky.png"));
        assert_eq!((row.overlay, row.can_reset), (look.overlay, false));
        assert_eq!((row.warning, row.css_note), (None, None));

        // Neither a colour, the accent nor the overlay is a reason to load it again.
        draft.set_color(ColorKey::Token("tone-active"), color("#00FF00"));
        draft.set_image_overlay(Some(10));
        let accented = prefs.clone().with_accent(Some("#FF0000".to_owned()));
        let (shown, look) = drawn(&draft, &accented);
        assert_eq!(shown, Some(image.clone()));
        assert_eq!(look.expect("drawn").overlay, 10);
        let row = draft.view(&prefs).image;
        assert!(row.can_reset && row.warning.is_some());
        assert_eq!(draft.theme().image_overlay, Some(10));

        // CSS of the theme's own draws it instead of the app.
        draft.set_css("[data-slot=details] { background: var(--ot-theme-background-image) }");
        assert!(drawn(&draft, &prefs).1.expect("drawn").by_css);
        assert!(draft.view(&prefs).image.css_note.is_some());

        draft.set_image(None);
        assert_eq!(drawn(&draft, &prefs), (None, None));
    }

    #[test]
    fn a_duplicate_starts_with_the_same_image() {
        let mut catalogue = with_dusk();
        let theme = catalogue.get("dusk").expect("dusk").theme().clone();
        let image = ThemeImage::chosen("sky.png", PNG.to_vec()).expect("a PNG");
        catalogue.put("sky", &theme, Some(image.clone()));
        let sky = catalogue.get("sky").expect("sky");
        let copy = ThemeDraft::duplicate(sky, &catalogue, ThemeSide::Dark);
        assert_eq!(copy.image(), Some(&image));
        // A new theme starts from the colours alone.
        let prefs = AppearancePrefs::default().with_theme(&catalogue, "sky");
        let new = ThemeDraft::create(&prefs, &catalogue, ThemeSide::Dark);
        assert_eq!(new.image(), None);
    }

    #[test]
    fn a_side_switched_off_and_on_again_is_as_it_was() {
        let catalogue = with_dusk();
        let prefs = AppearancePrefs::default();
        let nord = catalogue.get("nord").expect("nord");
        let mut draft = ThemeDraft::duplicate(nord, &catalogue, ThemeSide::Dark);
        draft.set_color(ColorKey::Token("surface"), color("#123456"));
        let whole = draft.theme();
        draft.switch_side(ThemeSide::Dark, false);
        assert_eq!(draft.view(&prefs).side, ThemeSide::Light);
        assert!(draft.theme().dark.is_none());
        // The last side stays.
        draft.switch_side(ThemeSide::Light, false);
        assert!(draft.theme().light.is_some());
        assert!(!draft.view(&prefs).sides[0].can_switch);
        draft.switch_side(ThemeSide::Dark, true);
        assert_eq!(draft.theme(), whole);
        // A side the theme never had is made from the other's accent.
        let dusk = catalogue.get("dusk").expect("dusk");
        let mut draft = ThemeDraft::duplicate(dusk, &catalogue, ThemeSide::Light);
        assert_eq!(draft.view(&prefs).side, ThemeSide::Dark);
        draft.switch_side(ThemeSide::Light, true);
        let light = draft.theme().light.expect("a light side");
        assert_eq!(light.color("tone-active"), Some(color("#FFAA00")));
    }

    #[test]
    fn hard_to_read_text_is_warned_about_and_can_be_saved() {
        let catalogue = with_dusk();
        let prefs = AppearancePrefs::default();
        let dusk = catalogue.get("dusk").expect("dusk");
        let mut draft = ThemeDraft::duplicate(dusk, &catalogue, ThemeSide::Dark);
        assert_eq!(draft.view(&prefs).hard_to_read, None);
        draft.set_color(ColorKey::Token("text"), color("#404040"));
        draft.set_color(ColorKey::Syntax(SyntaxPart::Number), color("#202020"));
        let view = draft.view(&prefs);
        let warning = row(&view, "text").warning.as_deref().expect("a warning");
        assert!(warning.contains("Hard to read on"), "{warning}");
        assert!(row(&view, "syntax-number").warning.is_some());
        // Not text: a border may be as faint as it likes.
        assert!(row(&view, "border").warning.is_none());
        assert_eq!(
            view.hard_to_read.as_deref(),
            Some("2 text colors are hard to read")
        );
        assert!(view.can_save);
        draft.set_name("  ");
        assert!(!draft.view(&prefs).can_save);
    }

    #[test]
    fn a_syntax_color_borrows_until_it_has_its_own() {
        let catalogue = with_dusk();
        let prefs = AppearancePrefs::default();
        let dusk = catalogue.get("dusk").expect("dusk");
        let mut draft = ThemeDraft::duplicate(dusk, &catalogue, ThemeSide::Dark);
        let view = draft.view(&prefs);
        let comment = row(&view, "syntax-comment");
        assert_eq!(comment.value, row(&view, "text-muted").value);
        assert_eq!(comment.borrowed.as_deref(), Some("Same as Secondary text"));
        draft.set_color(ColorKey::Syntax(SyntaxPart::Comment), color("99aabb"));
        let own = draft.view(&prefs);
        assert_eq!(row(&own, "syntax-comment").value, "#99AABB");
        assert_eq!(row(&own, "syntax-comment").borrowed, None);
        draft.reset_syntax(SyntaxPart::Comment);
        assert_eq!(draft.view(&prefs), view);
    }

    #[test]
    fn saving_uses_a_new_theme_and_lets_go_of_a_lost_side() {
        let catalogue = with_dusk();
        let prefs = AppearancePrefs::default().with_theme(&catalogue, "nord");
        let dusk = catalogue.get("dusk").expect("dusk");
        let new = ThemeDraft::duplicate(dusk, &catalogue, ThemeSide::Dark);
        let chosen = new.chosen(prefs.clone(), "dusk-copy");
        assert_eq!(chosen.light_theme, "nord");
        assert_eq!(chosen.dark_theme, "dusk-copy");
        let own = OwnTheme {
            id: "mine".to_owned(),
            file: "mine.json".to_owned(),
            theme: catalogue.get("nord").expect("nord").theme().clone(),
            image: None,
        };
        let mut edit = ThemeDraft::edit(&own, ThemeSide::Light);
        assert_eq!(edit.chosen(prefs.clone(), "mine"), prefs, "not in use");
        let mut used = prefs;
        used.light_theme = "mine".to_owned();
        used.dark_theme = "mine".to_owned();
        edit.switch_side(ThemeSide::Light, false);
        let chosen = edit.chosen(used, "mine");
        assert_eq!(chosen.light_theme, DEFAULT_PALETTE);
        assert_eq!(chosen.dark_theme, "mine");
    }
}
