//! Import theme on Settings › Appearance (plan 01a2c5ba): files, or pasted text, read as themes and
//! shown before anything is saved. A [`ThemeImport`] is that preview with the user's answers, which
//! the UI holds until it is saved or cancelled. The formats are [`ot_themes::import`]'s.

use std::collections::BTreeSet;

use ot_themes::{ImportFormat, Imported, Theme, family_name, import, join_sides};

use crate::appearance::{AppearancePrefs, preview};
use crate::theme_catalogue::{CatalogueTheme, ThemeSide};
use crate::theme_editor::{free_name, prefs_after_save};
use crate::theme_library::ThemeLibrary;

/// A file the user chose, or what they pasted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportSource {
    /// None for pasted text.
    pub file: Option<String>,
    /// The text, or why it could not be read.
    pub text: Result<String, String>,
}

/// A source no theme came out of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportProblem {
    pub file: Option<String>,
    pub error: String,
}

/// Which theme of the preview is meant: one that was read, or a light and a dark one joined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ImportKey {
    One(usize),
    Pair(usize),
}

/// A light and a dark theme of one family, by their place among those read.
#[derive(Clone, Debug, PartialEq)]
struct Pair {
    members: [usize; 2],
    theme: Theme,
    joined: bool,
}

/// The themes read, and what the user chose for each.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeImport {
    read: Vec<Imported>,
    pairs: Vec<Pair>,
    problems: Vec<ImportProblem>,
    /// The themes to save over the one of the same name.
    replace: BTreeSet<ImportKey>,
    /// Saved already, when a later one failed.
    saved: BTreeSet<ImportKey>,
}

/// The preview, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeImportView {
    pub pairs: Vec<ImportPairView>,
    pub themes: Vec<ImportedThemeView>,
    pub problems: Vec<ImportProblem>,
    pub save_label: String,
}

/// Asks whether a light and a dark theme become one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportPairView {
    pub index: usize,
    pub question: String,
    pub joined: bool,
}

/// One theme as it will be saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedThemeView {
    pub key: ImportKey,
    /// The name it is saved under.
    pub name: String,
    /// `VS Code theme, dark`.
    pub detail: String,
    /// The five preview colours of a side, as on a theme's card; empty when it lacks the side.
    pub light: Vec<String>,
    pub dark: Vec<String>,
    /// What was dropped, left out or filled in, a sentence each.
    pub notes: Vec<String>,
    pub conflict: Option<ImportConflictView>,
}

/// Said when a theme of that name exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportConflictView {
    pub text: String,
    /// The other is the user's own, so it can be replaced.
    pub can_replace: bool,
    pub replaces: bool,
}

/// What a save left behind.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportSaved {
    pub library: ThemeLibrary,
    pub prefs: AppearancePrefs,
    /// Why it stopped; the themes before are saved.
    pub error: Option<String>,
}

/// A theme about to be saved, with its name settled.
struct Planned {
    key: ImportKey,
    theme: Theme,
    /// The user's theme it is saved over.
    over: Option<String>,
    conflict: Option<ImportConflictView>,
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

impl ThemeImport {
    #[must_use]
    pub fn read(sources: Vec<ImportSource>) -> Self {
        let mut read = Vec::new();
        let mut problems = Vec::new();
        for ImportSource { file, text } in sources {
            let imported = text.and_then(|text| {
                let imported =
                    import(&text, file.as_deref()).map_err(|err| capital(&err.to_string()))?;
                // Whatever cannot be a file of ours is refused here, not when it is saved.
                imported
                    .theme
                    .to_json()
                    .map_err(|err| capital(&err.to_string()))?;
                Ok(imported)
            });
            match imported {
                Ok(imported) => read.push(imported),
                Err(error) => problems.push(ImportProblem { file, error }),
            }
        }
        Self {
            pairs: pairs(&read),
            read,
            problems,
            replace: BTreeSet::new(),
            saved: BTreeSet::new(),
        }
    }

    /// Nothing could be read, so there is nothing to preview.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.read.is_empty()
    }

    #[must_use]
    pub fn problems(&self) -> &[ImportProblem] {
        &self.problems
    }

    /// Make the pair one theme, or leave it two.
    pub fn join(&mut self, index: usize, joined: bool) {
        if let Some(pair) = self.pairs.get_mut(index) {
            pair.joined = joined;
        }
    }

    /// Save it over the theme of the same name, or keep both.
    pub fn set_replace(&mut self, key: ImportKey, replace: bool) {
        if replace {
            self.replace.insert(key);
        } else {
            self.replace.remove(&key);
        }
    }

    /// The themes still to save, a joined pair in the place of its first half.
    fn themes(&self) -> Vec<(ImportKey, &Theme)> {
        let mut themes = Vec::new();
        for (index, imported) in self.read.iter().enumerate() {
            let pair = self
                .pairs
                .iter()
                .enumerate()
                .find(|(_, pair)| pair.joined && pair.members.contains(&index));
            match pair {
                None => themes.push((ImportKey::One(index), &imported.theme)),
                Some((at, pair)) if pair.members[0] == index => {
                    themes.push((ImportKey::Pair(at), &pair.theme));
                }
                Some(_) => {}
            }
        }
        themes.retain(|(key, _)| !self.saved.contains(key));
        themes
    }

    fn plan(&self, library: &ThemeLibrary) -> Vec<Planned> {
        let mut names: Vec<String> = library
            .catalogue()
            .themes()
            .iter()
            .map(|theme| theme.label.clone())
            .collect();
        let known = names.len();
        let mut replaced = BTreeSet::new();
        let mut planned = Vec::new();
        for (key, theme) in self.themes() {
            let taken = |names: &[String], name: &str| names.iter().any(|n| same_name(n, name));
            let mut theme = theme.clone();
            let mut over = None;
            let mut conflict = None;
            if taken(&names, &theme.name) {
                let name = theme.name.clone();
                let own = library
                    .themes()
                    .iter()
                    .find(|own| same_name(&own.theme.name, &name) && !replaced.contains(&own.id));
                let replaces = own.is_some() && self.replace.contains(&key);
                let free = free_name(&name, |name| taken(&names, name));
                let text = match own {
                    Some(_) if replaces => format!("Your theme {name} is replaced."),
                    Some(_) => format!(
                        "You already have a theme called {name}. This one is added as {free}."
                    ),
                    None if taken(&names[..known], &name) && replaced.is_empty() => {
                        format!(
                            "OpenThrottle comes with a theme called {name}. This one is added as {free}."
                        )
                    }
                    None => format!(
                        "Another of these themes is called {name}. This one is added as {free}."
                    ),
                };
                conflict = Some(ImportConflictView {
                    text,
                    can_replace: own.is_some(),
                    replaces,
                });
                match own {
                    Some(own) if replaces => {
                        replaced.insert(own.id.clone());
                        over = Some(own.id.clone());
                    }
                    _ => theme.name = free,
                }
            }
            names.push(theme.name.clone());
            planned.push(Planned {
                key,
                theme,
                over,
                conflict,
            });
        }
        planned
    }

    #[must_use]
    pub fn view(&self, library: &ThemeLibrary) -> ThemeImportView {
        let themes: Vec<ImportedThemeView> = self
            .plan(library)
            .into_iter()
            .map(|planned| {
                let drawn = CatalogueTheme::new("import", &planned.theme, false);
                ImportedThemeView {
                    key: planned.key,
                    detail: self.detail(planned.key, &planned.theme),
                    light: preview(&drawn, ThemeSide::Light),
                    dark: preview(&drawn, ThemeSide::Dark),
                    notes: self.notes(planned.key),
                    name: planned.theme.name,
                    conflict: planned.conflict,
                }
            })
            .collect();
        ThemeImportView {
            pairs: self
                .pairs
                .iter()
                .enumerate()
                .filter(|(at, pair)| {
                    !self.saved.contains(&ImportKey::Pair(*at))
                        && !pair
                            .members
                            .iter()
                            .any(|member| self.saved.contains(&ImportKey::One(*member)))
                })
                .map(|(index, pair)| {
                    let [first, second] = pair.members.map(|at| &self.read[at].theme.name);
                    ImportPairView {
                        index,
                        question: format!(
                            "{first} and {second} look like the two sides of one theme. Import them as one?"
                        ),
                        joined: pair.joined,
                    }
                })
                .collect(),
            save_label: match themes.len() {
                1 => "Import theme".to_owned(),
                count => format!("Import {count} themes"),
            },
            themes,
            problems: self.problems.clone(),
        }
    }

    fn sources(&self, key: ImportKey) -> Vec<&Imported> {
        match key {
            ImportKey::One(at) => self.read.get(at).into_iter().collect(),
            ImportKey::Pair(at) => self
                .pairs
                .get(at)
                .into_iter()
                .flat_map(|pair| pair.members)
                .filter_map(|member| self.read.get(member))
                .collect(),
        }
    }

    fn detail(&self, key: ImportKey, theme: &Theme) -> String {
        let mut formats: Vec<&str> = self
            .sources(key)
            .iter()
            .map(|imported| match imported.format {
                ImportFormat::OpenThrottle => "OpenThrottle theme",
                ImportFormat::T3Code | ImportFormat::T3CodeShort => "T3 Code theme",
                ImportFormat::VsCode => "VS Code theme",
            })
            .collect();
        formats.dedup();
        let sides = match (&theme.light, &theme.dark) {
            (Some(_), Some(_)) => "light and dark",
            (Some(_), None) => "light",
            _ => "dark",
        };
        format!("{}, {sides}", formats.join(" and "))
    }

    fn notes(&self, key: ImportKey) -> Vec<String> {
        let sources = self.sources(key);
        let mut notes = Vec::new();
        for imported in &sources {
            // Of a pair, whose each is.
            let whose = if sources.len() > 1 {
                format!("{}: ", imported.theme.name)
            } else {
                String::new()
            };
            let dropped = match imported.dropped {
                0 => None,
                1 => Some("1 color has no counterpart in OpenThrottle and was dropped.".to_owned()),
                count => Some(format!(
                    "{count} colors have no counterpart in OpenThrottle and were dropped."
                )),
            };
            notes.extend(
                dropped
                    .iter()
                    .chain(&imported.notes)
                    .map(|note| format!("{whose}{note}")),
            );
        }
        notes
    }

    /// Write every theme to the library's folder. A single new theme is used at once, as a created
    /// one is; of several, none is.
    ///
    /// When one cannot be saved it stops there, and what is left can be saved again.
    #[must_use]
    pub fn save(&mut self, library: &ThemeLibrary, prefs: AppearancePrefs) -> ImportSaved {
        let planned = self.plan(library);
        let alone = planned.len() == 1 && self.saved.is_empty();
        let mut now = ImportSaved {
            library: library.clone(),
            prefs,
            error: None,
        };
        for Planned {
            key, theme, over, ..
        } in planned
        {
            match now.library.save(over.as_deref(), &theme) {
                Ok((library, id)) => {
                    now.library = library;
                    let used = alone && over.is_none();
                    now.prefs = prefs_after_save(&theme, used, now.prefs, &id);
                    self.saved.insert(key);
                }
                Err(reason) => {
                    now.error = Some(format!("{} was not imported. {reason}", theme.name));
                    break;
                }
            }
        }
        now
    }
}

/// The families with exactly one light and one dark theme among those read.
fn pairs(read: &[Imported]) -> Vec<Pair> {
    let mut pairs = Vec::new();
    for (first, a) in read.iter().enumerate() {
        let family = family_name(&a.theme.name);
        let members: Vec<usize> = read
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                same_name(&family_name(&b.theme.name), &family)
                    && (b.theme.light.is_some() != b.theme.dark.is_some())
            })
            .map(|(at, _)| at)
            .collect();
        if let [one, two] = members[..]
            && one == first
            && let Some(theme) = join_sides(&a.theme, &read[two].theme)
        {
            pairs.push(Pair {
                members: [one, two],
                theme,
                joined: true,
            });
        }
    }
    pairs
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ot_design_tokens::DEFAULT_PALETTE;

    use super::*;

    const DARK: &str = include_str!("../../themes/fixtures/harbor-dark-color-theme.json");
    const LIGHT: &str = include_str!("../../themes/fixtures/harbor-light-color-theme.json");
    const NOT_A_THEME: &str = include_str!("../../themes/fixtures/not-a-theme.json");

    fn file(name: &str, text: &str) -> ImportSource {
        ImportSource {
            file: Some(name.to_owned()),
            text: Ok(text.to_owned()),
        }
    }

    fn named(name: &str) -> ImportSource {
        file(
            "a.json",
            &format!(
                r##"{{"name":"{name}","appearance":"dark","canvas":"#101820","accent":"#FFAA00"}}"##
            ),
        )
    }

    fn files(folder: &Path) -> Vec<String> {
        ThemeLibrary::load(folder)
            .themes()
            .iter()
            .map(|own| own.file.clone())
            .collect()
    }

    #[test]
    fn a_light_and_a_dark_file_become_one_theme_when_joined() {
        let dir = tempfile::tempdir().expect("dir");
        let library = ThemeLibrary::load(dir.path());
        let mut import = ThemeImport::read(vec![file("d.json", DARK), file("l.json", LIGHT)]);
        let view = import.view(&library);
        assert_eq!(view.pairs.len(), 1);
        assert!(view.pairs[0].joined);
        assert_eq!(view.themes.len(), 1);
        assert_eq!(view.themes[0].name, "Harbor");
        assert_eq!(view.themes[0].detail, "VS Code theme, light and dark");
        assert_eq!(
            (view.themes[0].light.len(), view.themes[0].dark.len()),
            (5, 5)
        );
        assert_eq!(
            view.themes[0].notes,
            ["Harbor Dark: 2 colors have no counterpart in OpenThrottle and were dropped."]
        );
        // Asked for two instead.
        import.join(0, false);
        let view = import.view(&library);
        assert_eq!(view.save_label, "Import 2 themes");
        assert_eq!(view.pairs.len(), 1, "the question stays");
        import.join(0, true);
        let saved = import.save(&library, AppearancePrefs::default());
        assert_eq!(saved.error, None);
        assert_eq!(files(dir.path()), ["harbor.json"]);
        // The one new theme is used, for both its sides.
        assert_eq!(saved.prefs.light_theme, "harbor");
        assert_eq!(saved.prefs.dark_theme, "harbor");
    }

    #[test]
    fn several_themes_are_saved_and_none_is_used() {
        let dir = tempfile::tempdir().expect("dir");
        let library = ThemeLibrary::load(dir.path());
        let mut import = ThemeImport::read(vec![named("Dusk"), named("Dusk"), named("Nord")]);
        let view = import.view(&library);
        let names: Vec<&str> = view.themes.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Dusk", "Dusk 2", "Nord 2"]);
        let said = |at: usize| view.themes[at].conflict.clone().expect("a conflict");
        assert!(said(1).text.contains("Another of these"), "{:?}", said(1));
        assert!(said(2).text.contains("comes with"), "{:?}", said(2));
        assert!(!said(1).can_replace && !said(2).can_replace);
        let prefs = AppearancePrefs::default();
        let saved = import.save(&library, prefs.clone());
        assert_eq!(saved.prefs, prefs);
        assert_eq!(saved.library.themes().len(), 3);
    }

    #[test]
    fn a_taken_name_keeps_both_or_replaces() {
        let dir = tempfile::tempdir().expect("dir");
        let library = ThemeLibrary::load(dir.path());
        let first =
            ThemeImport::read(vec![named("Dusk")]).save(&library, AppearancePrefs::default());
        let exported = first.library.themes()[0].theme.clone();
        let json = exported.to_json().expect("json");

        let mut again = ThemeImport::read(vec![file("dusk.json", &json)]);
        let view = again.view(&first.library);
        assert_eq!(view.themes[0].name, "Dusk 2");
        assert!(
            view.themes[0]
                .conflict
                .as_ref()
                .is_some_and(|c| c.can_replace && !c.replaces)
        );
        again.set_replace(ImportKey::One(0), true);
        assert_eq!(again.view(&first.library).themes[0].name, "Dusk");
        let replaced = again.clone().save(&first.library, first.prefs.clone());
        // The same theme under the same id: nothing changed.
        assert_eq!(replaced.library, first.library);
        assert_eq!(replaced.prefs, first.prefs);

        again.set_replace(ImportKey::One(0), false);
        let both = again.save(&first.library, first.prefs);
        assert_eq!(both.library.themes().len(), 2);
        assert_eq!(both.prefs.dark_theme, "dusk-2");
    }

    #[test]
    fn replacing_a_theme_in_use_lets_go_of_a_side_it_lost() {
        let dir = tempfile::tempdir().expect("dir");
        let library = ThemeLibrary::load(dir.path());
        let mut both = ThemeImport::read(vec![file("d.json", DARK), file("l.json", LIGHT)]);
        let used = both.save(&library, AppearancePrefs::default());
        let one = DARK.replace("Harbor Dark", "Harbor");
        let mut import = ThemeImport::read(vec![file("d.json", &one)]);
        import.set_replace(ImportKey::One(0), true);
        let saved = import.save(&used.library, used.prefs);
        assert_eq!(saved.prefs.light_theme, DEFAULT_PALETTE);
        assert_eq!(saved.prefs.dark_theme, "harbor");
    }

    #[test]
    fn what_is_not_a_theme_says_so_and_saves_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let library = ThemeLibrary::load(dir.path());
        let mut import = ThemeImport::read(vec![
            file("package.json", NOT_A_THEME),
            ImportSource {
                file: None,
                text: Err("It is not text".to_owned()),
            },
        ]);
        assert!(import.is_empty());
        assert_eq!(import.problems()[0].file.as_deref(), Some("package.json"));
        assert!(
            import.problems()[0]
                .error
                .starts_with("This is not an OpenThrottle")
        );
        assert_eq!(import.problems()[1].error, "It is not text");
        let saved = import.save(&library, AppearancePrefs::default());
        assert_eq!(saved.library, library);
        assert_eq!(files(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn a_save_that_fails_can_be_tried_again_without_doubling() {
        let mut import = ThemeImport::read(vec![named("Dusk"), named("Dawn")]);
        // A device with no folder for themes.
        let failed = import.save(&ThemeLibrary::default(), AppearancePrefs::default());
        assert!(
            failed
                .error
                .is_some_and(|error| error.starts_with("Dusk was not imported"))
        );
        let dir = tempfile::tempdir().expect("dir");
        let saved = import.save(&ThemeLibrary::load(dir.path()), AppearancePrefs::default());
        assert_eq!(saved.library.themes().len(), 2);
        assert!(
            import.view(&saved.library).themes.is_empty(),
            "nothing left"
        );
    }
}
