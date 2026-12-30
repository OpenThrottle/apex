//! The theme picker (plan 01a2c5ba decision 13): a filter over the themes of the side on screen,
//! each previewed live while it is highlighted, then kept or put back.
//!
//! [`crate::app::AppView::theme_picker`] says whether it is open. The themes are the device's
//! ([`AppearancePrefs`]), which the UI holds, so the UI also holds the open [`ThemePicker`]: it draws
//! [`ThemePicker::view`], applies [`ThemePicker::preview`] after every change without saving it, and
//! ends with [`ThemePicker::keep`] or [`ThemePicker::restore`].

use crate::appearance::{AppearancePrefs, preview};
use crate::theme_catalogue::{CatalogueTheme, ThemeCatalogue, ThemeSide};

/// An open picker. `side` is the one on screen: the other keeps its theme unless
/// [`ThemePicker::keep`] is asked for both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemePicker {
    /// The stored light and dark themes when it opened, in that order.
    before: [String; 2],
    side: ThemeSide,
    query: String,
    /// The theme previewed; none until one is picked when the stored one is not available, and
    /// while nothing matches the filter.
    highlighted: Option<String>,
}

/// One theme of the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemePickerRow {
    pub id: String,
    pub label: String,
    pub highlighted: bool,
    /// The machine that publishes it.
    pub machine: Option<String>,
    /// What the side was drawn in when the picker opened.
    pub in_use: bool,
    /// The side's colours as `#RRGGBB`, as in [`crate::PaletteSwatchView`].
    pub colors: Vec<String>,
}

/// The open picker, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemePickerView {
    pub placeholder: String,
    pub rows: Vec<ThemePickerRow>,
    /// Said in place of the rows when none match.
    pub empty: Option<String>,
    /// A theme is highlighted, so it can be kept.
    pub can_keep: bool,
    /// "Use for dark": the return key.
    pub keep_label: String,
    /// "Use for light and dark": ⇧ and the return key.
    pub keep_both_label: String,
}

impl ThemePicker {
    #[must_use]
    pub fn open(prefs: &AppearancePrefs, catalogue: &ThemeCatalogue, side: ThemeSide) -> Self {
        let mut picker = Self {
            before: ThemeSide::ALL.map(|side| prefs.theme(side).to_owned()),
            side,
            query: String::new(),
            highlighted: None,
        };
        picker.highlighted = picker.stored(catalogue);
        picker
    }

    fn before(&self, side: ThemeSide) -> &str {
        let [light, dark] = &self.before;
        match side {
            ThemeSide::Light => light,
            ThemeSide::Dark => dark,
        }
    }

    /// The stored theme of the side on screen, if it is available and matches the filter.
    fn stored(&self, catalogue: &ThemeCatalogue) -> Option<String> {
        let id = self.before(self.side);
        self.matches(catalogue)
            .any(|theme| theme.id == id)
            .then(|| id.to_owned())
    }

    /// The themes listed: those with this side whose name holds every word of the filter.
    fn matches<'a>(
        &self,
        catalogue: &'a ThemeCatalogue,
    ) -> impl Iterator<Item = &'a CatalogueTheme> + use<'a> {
        let side = self.side;
        let query = self.query.to_lowercase();
        catalogue.themes().iter().filter(move |theme| {
            let label = theme.label.to_lowercase();
            theme.has(side)
                && query
                    .split_whitespace()
                    .all(|word| label.contains(word) || theme.id.contains(word))
        })
    }

    /// The filter changed: the highlighted theme stays while it matches, else the first that does.
    pub fn set_query(&mut self, catalogue: &ThemeCatalogue, query: &str) {
        if query == self.query {
            return;
        }
        query.clone_into(&mut self.query);
        let kept = self
            .highlighted
            .take()
            .filter(|id| self.matches(catalogue).any(|theme| theme.id == *id));
        self.highlighted =
            kept.or_else(|| self.matches(catalogue).next().map(|theme| theme.id.clone()));
    }

    /// Highlight the theme `delta` rows on, wrapping around.
    pub fn step(&mut self, catalogue: &ThemeCatalogue, delta: i32) {
        let ids: Vec<&str> = self
            .matches(catalogue)
            .map(|theme| theme.id.as_str())
            .collect();
        let at = self
            .highlighted
            .as_deref()
            .and_then(|id| ids.iter().position(|row| *row == id))
            .and_then(|at| i64::try_from(at).ok())
            // From no row, down is the first and up the last.
            .unwrap_or(if delta > 0 { -1 } else { 0 });
        let len = i64::try_from(ids.len()).unwrap_or(i64::MAX);
        if len > 0 {
            let next = (at + i64::from(delta)).rem_euclid(len);
            self.highlighted = usize::try_from(next)
                .ok()
                .and_then(|next| ids.get(next))
                .map(|id| (*id).to_owned());
        }
    }

    /// Highlight one of the rows.
    pub fn highlight(&mut self, catalogue: &ThemeCatalogue, id: &str) {
        if self.matches(catalogue).any(|theme| theme.id == id) {
            self.highlighted = Some(id.to_owned());
        }
    }

    /// The other side came on screen (the system or the user switched): its themes are listed, from
    /// the one it has.
    pub fn set_side(&mut self, catalogue: &ThemeCatalogue, side: ThemeSide) {
        if side != self.side {
            self.side = side;
            self.highlighted = self.stored(catalogue);
        }
    }

    /// `prefs` with the themes from before the picker opened; whatever else changed stays.
    #[must_use]
    pub fn restore(&self, mut prefs: AppearancePrefs) -> AppearancePrefs {
        let [light, dark] = &self.before;
        light.clone_into(&mut prefs.light_theme);
        dark.clone_into(&mut prefs.dark_theme);
        prefs
    }

    /// `prefs` with the highlighted theme on the side on screen.
    #[must_use]
    pub fn preview(&self, prefs: AppearancePrefs, catalogue: &ThemeCatalogue) -> AppearancePrefs {
        let prefs = self.restore(prefs);
        match &self.highlighted {
            Some(id) => prefs.with_side_theme(catalogue, self.side, id),
            None => prefs,
        }
    }

    /// `prefs` with the highlighted theme for good: on the side on screen, or on `both` (the sides
    /// it has). None when no theme is highlighted.
    #[must_use]
    pub fn keep(
        &self,
        prefs: AppearancePrefs,
        catalogue: &ThemeCatalogue,
        both: bool,
    ) -> Option<AppearancePrefs> {
        let id = self.highlighted.as_deref()?;
        Some(if both {
            self.restore(prefs).with_theme(catalogue, id)
        } else {
            self.preview(prefs, catalogue)
        })
    }

    #[must_use]
    pub fn view(&self, catalogue: &ThemeCatalogue) -> ThemePickerView {
        let side = self.side.label().to_lowercase();
        let in_use = catalogue
            .resolve(self.before(self.side), self.side)
            .map(|theme| theme.id.as_str());
        let rows: Vec<ThemePickerRow> = self
            .matches(catalogue)
            .map(|theme| ThemePickerRow {
                id: theme.id.clone(),
                label: theme.label.clone(),
                highlighted: self.highlighted.as_deref() == Some(theme.id.as_str()),
                machine: theme.machine().map(str::to_owned),
                in_use: in_use == Some(theme.id.as_str()),
                colors: preview(theme, self.side),
            })
            .collect();
        ThemePickerView {
            placeholder: format!("Choose a theme for {side}"),
            empty: rows.is_empty().then(|| "No theme matches".to_owned()),
            rows,
            can_keep: self.highlighted.is_some(),
            keep_label: format!("Use for {side}"),
            keep_both_label: "Use for light and dark".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::AppearanceScheme;
    use crate::theme_catalogue::tests::with_dusk;

    fn prefs() -> AppearancePrefs {
        let catalogue = ThemeCatalogue::built_in();
        AppearancePrefs::default()
            .with_side_theme(catalogue, ThemeSide::Light, "solarized")
            .with_side_theme(catalogue, ThemeSide::Dark, "dracula")
    }

    fn ids(picker: &ThemePicker, catalogue: &ThemeCatalogue) -> Vec<String> {
        let rows = picker.view(catalogue).rows;
        rows.into_iter().map(|row| row.id).collect()
    }

    #[test]
    fn arrows_preview_the_side_on_screen_and_restore_puts_it_back() {
        let catalogue = ThemeCatalogue::built_in();
        let mut picker = ThemePicker::open(&prefs(), catalogue, ThemeSide::Dark);
        assert_eq!(picker.preview(prefs(), catalogue), prefs());
        picker.step(catalogue, 1);
        let shown = picker.preview(prefs(), catalogue);
        assert_ne!(shown.dark_theme, "dracula");
        assert_eq!(shown.light_theme, "solarized");
        picker.step(catalogue, 1);
        // Only the themes go back: a scheme changed meanwhile stays.
        let shown = picker
            .preview(shown, catalogue)
            .with_scheme(AppearanceScheme::Dark);
        assert_eq!(
            picker.restore(shown),
            prefs().with_scheme(AppearanceScheme::Dark)
        );
    }

    #[test]
    fn a_theme_is_kept_for_one_side_or_both() {
        let catalogue = ThemeCatalogue::built_in();
        let mut picker = ThemePicker::open(&prefs(), catalogue, ThemeSide::Light);
        picker.set_query(catalogue, "  NORD ");
        assert_eq!(ids(&picker, catalogue), ["nord"]);
        let themes = |both| {
            let kept = picker.keep(prefs(), catalogue, both).expect("highlighted");
            (kept.light_theme, kept.dark_theme)
        };
        assert_eq!(themes(false), ("nord".to_owned(), "dracula".to_owned()));
        assert_eq!(themes(true), ("nord".to_owned(), "nord".to_owned()));
    }

    #[test]
    fn a_filter_with_no_match_previews_the_theme_from_before() {
        let catalogue = ThemeCatalogue::built_in();
        let mut picker = ThemePicker::open(&prefs(), catalogue, ThemeSide::Dark);
        picker.set_query(catalogue, "no such theme");
        let view = picker.view(catalogue);
        assert!(view.rows.is_empty() && view.empty.is_some() && !view.can_keep);
        picker.step(catalogue, 1);
        assert_eq!(picker.keep(prefs(), catalogue, true), None);
        assert_eq!(picker.preview(prefs(), catalogue), prefs());
    }

    #[test]
    fn the_arrows_wrap_around() {
        let catalogue = ThemeCatalogue::built_in();
        let mut picker =
            ThemePicker::open(&AppearancePrefs::default(), catalogue, ThemeSide::Light);
        let all = ids(&picker, catalogue);
        picker.step(catalogue, -1);
        assert_eq!(picker.highlighted.as_ref(), all.last());
        picker.step(catalogue, 1);
        assert_eq!(picker.highlighted.as_ref(), all.first());
    }

    #[test]
    fn a_theme_that_is_not_available_stays_stored_until_another_is_picked() {
        let catalogue = with_dusk();
        let gone = AppearancePrefs {
            dark_theme: "gone".to_owned(),
            ..prefs()
        };
        let mut picker = ThemePicker::open(&gone, &catalogue, ThemeSide::Dark);
        assert_eq!(picker.preview(gone.clone(), &catalogue), gone);
        assert_eq!(picker.keep(gone.clone(), &catalogue, false), None);
        picker.step(&catalogue, 1);
        assert_eq!(
            picker.highlighted,
            ids(&picker, &catalogue).first().cloned()
        );
        assert_eq!(picker.restore(gone.clone()), gone);
    }

    #[test]
    fn switching_sides_lists_that_side_from_its_own_theme() {
        let catalogue = with_dusk();
        let mut picker = ThemePicker::open(&prefs(), &catalogue, ThemeSide::Dark);
        assert!(ids(&picker, &catalogue).contains(&"dusk".to_owned()));
        picker.highlight(&catalogue, "dusk");
        picker.set_side(&catalogue, ThemeSide::Light);
        assert!(!ids(&picker, &catalogue).contains(&"dusk".to_owned()));
        assert_eq!(picker.preview(prefs(), &catalogue), prefs());
        assert_eq!(picker.view(&catalogue).keep_label, "Use for light");
    }
}
