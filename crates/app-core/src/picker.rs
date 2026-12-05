//! The shared multi-select picker (OT plan 389a511d, decision g): one model behind the composer's
//! target picker and the issue pickers (assignees, labels, type, milestone), so every popover
//! filters, highlights, moves and checks the same way.
//!
//! [`Picker`] is the state: the query, the highlighted row and the checked ids, in the order they
//! were checked. It holds no rows of its own; the caller passes the candidates as
//! [`PickerItem`]s each time (they come from the tracker, or from the catalog) and gets a
//! [`PickerView`] back. With a query, rows are ranked by `ot_commander::score` (the title first,
//! then the subtitle) and carry its highlight spans; without one they keep the caller's order.
//! A single-select picker ([`Picker::single`]) keeps at most one id checked, and checking a row
//! replaces the old one; checking the checked row clears it.
//!
//! The picker applies nothing: what a UI does with the checked ids when the popover closes is the
//! owner's business (the issues screen sends one write; the composer toggles on every click).
//!
//! [`chip_color`] picks readable text for a colour a tracker gives a label, from the design
//! tokens, so neither UI computes one of its own.

use std::sync::OnceLock;

use ot_commander::score;

use crate::commander::HighlightRange;

/// One candidate row, before the query and the checks are applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerItem {
    /// What is checked and sent: a login, a label name, a type id.
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub avatar_url: Option<String>,
    /// A colour swatch's hex (`RRGGBB`, with or without `#`), where the tracker has one.
    pub color: Option<String>,
    /// Why the row cannot be toggled now.
    pub disabled_reason: Option<String>,
}

impl PickerItem {
    #[must_use]
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: None,
            avatar_url: None,
            color: None,
            disabled_reason: None,
        }
    }

    #[must_use]
    pub fn subtitle(mut self, subtitle: Option<String>) -> Self {
        self.subtitle = subtitle.filter(|s| !s.trim().is_empty());
        self
    }

    #[must_use]
    pub fn avatar(mut self, avatar_url: Option<String>) -> Self {
        self.avatar_url = avatar_url.filter(|u| !u.is_empty());
        self
    }

    #[must_use]
    pub fn color(mut self, color: Option<String>) -> Self {
        self.color = color.filter(|c| !c.trim().is_empty());
        self
    }
}

/// A background and the text colour to draw over it, both `#RRGGBB`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChipColorView {
    pub background: String,
    pub foreground: String,
}

/// One row, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerRowView {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    /// The person's picture.
    pub avatar_url: Option<String>,
    /// The colour swatch, with readable text over it.
    pub swatch: Option<ChipColorView>,
    pub checked: bool,
    /// The keyboard's row: the one Return toggles.
    pub highlighted: bool,
    /// Char ranges of `title` the query matched.
    pub title_highlights: Vec<HighlightRange>,
    /// Char ranges of `subtitle` the query matched.
    pub subtitle_highlights: Vec<HighlightRange>,
    pub disabled_reason: Option<String>,
}

/// The picker, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerView {
    /// The search box's text.
    pub query: String,
    /// Ranked by the query, or in the caller's order without one.
    pub rows: Vec<PickerRowView>,
    /// The highlighted row's id; the first row until the keyboard moves it.
    pub highlighted: Option<String>,
    /// At most one row can be checked.
    pub single: bool,
    pub checked_count: u32,
    /// Shown instead of rows: "No matches" or "Nothing to choose from".
    pub empty_message: Option<String>,
}

/// A multi- or single-select picker's state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picker {
    single: bool,
    query: String,
    highlighted: Option<String>,
    checked: Vec<String>,
}

impl Picker {
    /// Any number of rows can be checked.
    #[must_use]
    pub fn multi() -> Self {
        Self::default()
    }

    /// At most one row can be checked.
    #[must_use]
    pub fn single() -> Self {
        Self {
            single: true,
            ..Self::default()
        }
    }

    /// Start with `ids` checked (only the first in a single-select picker).
    #[must_use]
    pub fn with_checked(mut self, ids: impl IntoIterator<Item = String>) -> Self {
        self.set_checked(ids);
        self
    }

    #[must_use]
    pub const fn is_single(&self) -> bool {
        self.single
    }

    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The checked ids, in the order they were checked.
    #[must_use]
    pub fn checked(&self) -> &[String] {
        &self.checked
    }

    #[must_use]
    pub fn is_checked(&self, id: &str) -> bool {
        self.checked.iter().any(|c| c == id)
    }

    /// Replace the checked set.
    pub fn set_checked(&mut self, ids: impl IntoIterator<Item = String>) {
        self.checked.clear();
        for id in ids {
            if !self.checked.contains(&id) {
                self.checked.push(id);
            }
        }
        if self.single {
            self.checked.truncate(1);
        }
    }

    /// Uncheck everything.
    pub fn clear(&mut self) {
        self.checked.clear();
    }

    /// The search box changed: the highlight goes back to the best match.
    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
        self.highlighted = None;
    }

    /// The rows the query leaves, in order: each item's index with its highlight spans.
    fn ranked(
        &self,
        items: &[PickerItem],
    ) -> Vec<(usize, Vec<HighlightRange>, Vec<HighlightRange>)> {
        let query = self.query.trim();
        if query.is_empty() {
            return (0..items.len())
                .map(|at| (at, Vec::new(), Vec::new()))
                .collect();
        }
        let mut hits: Vec<(u32, usize, Vec<HighlightRange>, Vec<HighlightRange>)> = items
            .iter()
            .enumerate()
            .filter_map(|(at, item)| {
                let title = score(query, &item.title);
                let subtitle = item.subtitle.as_deref().and_then(|s| score(query, s));
                // A title hit outranks a subtitle hit of the same quality.
                let rank = match (&title, &subtitle) {
                    (None, None) => return None,
                    (Some((t, _)), Some((s, _))) => (t * 2).max(*s),
                    (Some((t, _)), None) => t * 2,
                    (None, Some((s, _))) => *s,
                };
                let spans = |hit: Option<(u32, Vec<ot_commander::Span>)>| {
                    hit.map(|(_, spans)| spans.into_iter().map(HighlightRange::from).collect())
                        .unwrap_or_default()
                };
                Some((rank, at, spans(title), spans(subtitle)))
            })
            .collect();
        // Stable: equal scores keep the caller's order.
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.0));
        hits.into_iter()
            .map(|(_, at, title, subtitle)| (at, title, subtitle))
            .collect()
    }

    /// The highlighted row's id: the stored one while it is still a row, else the first row.
    #[must_use]
    pub fn highlighted(&self, items: &[PickerItem]) -> Option<String> {
        let rows = self.ranked(items);
        self.highlighted_in(items, &rows)
    }

    fn highlighted_in(
        &self,
        items: &[PickerItem],
        rows: &[(usize, Vec<HighlightRange>, Vec<HighlightRange>)],
    ) -> Option<String> {
        self.highlighted
            .as_ref()
            .filter(|id| rows.iter().any(|(at, ..)| items[*at].id == **id))
            .cloned()
            .or_else(|| rows.first().map(|(at, ..)| items[*at].id.clone()))
    }

    /// Arrow keys: move the highlight by `delta` rows, wrapping at both ends.
    pub fn move_highlight(&mut self, items: &[PickerItem], delta: i32) {
        let rows = self.ranked(items);
        if rows.is_empty() {
            self.highlighted = None;
            return;
        }
        let current = self.highlighted_in(items, &rows);
        let at = rows
            .iter()
            .position(|(at, ..)| Some(&items[*at].id) == current.as_ref())
            .unwrap_or(0);
        let len = i64::try_from(rows.len()).unwrap_or(i64::MAX);
        let next = (i64::try_from(at).unwrap_or(0) + i64::from(delta)).rem_euclid(len);
        let next = usize::try_from(next).unwrap_or(0);
        self.highlighted = Some(items[rows[next].0].id.clone());
    }

    /// Check or uncheck a row. `limit` caps how many a multi-select picker holds (checking one
    /// more is refused). Returns whether the checked set changed. A row not among `items` can
    /// only be unchecked, and a disabled row cannot be toggled.
    pub fn toggle(&mut self, items: &[PickerItem], id: &str, limit: Option<usize>) -> bool {
        if let Some(at) = self.checked.iter().position(|c| c == id) {
            if items
                .iter()
                .any(|i| i.id == id && i.disabled_reason.is_some())
            {
                return false;
            }
            self.checked.remove(at);
            return true;
        }
        let Some(item) = items.iter().find(|i| i.id == id) else {
            return false;
        };
        if item.disabled_reason.is_some() {
            return false;
        }
        if self.single {
            self.checked = vec![id.to_owned()];
            return true;
        }
        if limit.is_some_and(|max| self.checked.len() >= max) {
            return false;
        }
        self.checked.push(id.to_owned());
        true
    }

    /// Return: toggle the highlighted row. Returns its id when the checked set changed.
    pub fn toggle_highlighted(
        &mut self,
        items: &[PickerItem],
        limit: Option<usize>,
    ) -> Option<String> {
        let id = self.highlighted(items)?;
        self.toggle(items, &id, limit).then_some(id)
    }

    /// The picker as the UI draws it.
    #[must_use]
    pub fn view(&self, items: &[PickerItem]) -> PickerView {
        let ranked = self.ranked(items);
        let highlighted = self.highlighted_in(items, &ranked);
        let rows: Vec<PickerRowView> = ranked
            .into_iter()
            .map(|(at, title_highlights, subtitle_highlights)| {
                let item = &items[at];
                PickerRowView {
                    id: item.id.clone(),
                    title: item.title.clone(),
                    subtitle: item.subtitle.clone(),
                    avatar_url: item.avatar_url.clone(),
                    swatch: item.color.as_deref().and_then(chip_color),
                    checked: self.is_checked(&item.id),
                    highlighted: highlighted.as_deref() == Some(item.id.as_str()),
                    title_highlights,
                    subtitle_highlights,
                    disabled_reason: item.disabled_reason.clone(),
                }
            })
            .collect();
        PickerView {
            query: self.query.clone(),
            empty_message: rows.is_empty().then(|| {
                if self.query.trim().is_empty() {
                    "Nothing to choose from".to_owned()
                } else {
                    "No matches".to_owned()
                }
            }),
            rows,
            highlighted,
            single: self.single,
            checked_count: u32::try_from(self.checked.len()).unwrap_or(u32::MAX),
        }
    }
}

/// Toggle `item` in an ordered list capped at `max` (the composer's folders): remove it when
/// present, else add it unless the list is full. Returns whether the list changed.
pub fn toggle_ordered<T: PartialEq>(list: &mut Vec<T>, item: T, max: usize) -> bool {
    if let Some(at) = list.iter().position(|t| *t == item) {
        list.remove(at);
        true
    } else if list.len() < max {
        list.push(item);
        true
    } else {
        false
    }
}

/// Whether the trimmed, lower-cased `query` is contained in any of `texts` (lower-cased); a blank
/// query matches everything. The composer's target filter.
#[must_use]
pub fn contains_query<'a>(query: &str, texts: impl IntoIterator<Item = &'a str>) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty()
        || texts
            .into_iter()
            .any(|text| text.to_lowercase().contains(&query))
}

// ----- colours -----

/// The two text colours a label can carry, from the design tokens: the dark text (`text`, in the
/// light appearance) and the light one (`on-accent`).
fn text_colors() -> &'static ([u8; 3], [u8; 3]) {
    static COLORS: OnceLock<([u8; 3], [u8; 3])> = OnceLock::new();
    COLORS.get_or_init(|| {
        let tokens = ot_design_tokens::Tokens::load().ok();
        let token = |name: &str| {
            tokens
                .as_ref()
                .and_then(|t| t.color.get(name))
                .and_then(|c| parse_hex(&c.light))
        };
        (
            token("text").unwrap_or([0x0A, 0x0A, 0x0A]),
            token("on-accent").unwrap_or([0xFF, 0xFF, 0xFF]),
        )
    })
}

fn parse_hex(text: &str) -> Option<[u8; 3]> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// WCAG relative luminance of an sRGB colour.
fn luminance([r, g, b]: [u8; 3]) -> f64 {
    let channel = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `color` (`RRGGBB`, with or without `#`) as a chip's background, with whichever of the design
/// tokens' two text colours reads better over it; `None` for text that is not a colour.
#[must_use]
pub fn chip_color(color: &str) -> Option<ChipColorView> {
    let background = parse_hex(color)?;
    let (dark, light) = *text_colors();
    let foreground = if contrast(background, dark) >= contrast(background, light) {
        dark
    } else {
        light
    };
    Some(ChipColorView {
        background: hex(background),
        foreground: hex(foreground),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn users() -> Vec<PickerItem> {
        vec![
            PickerItem::new("octo", "octo").subtitle(Some("Octo Cat".to_owned())),
            PickerItem::new("mona", "mona").subtitle(Some("Mona Lisa".to_owned())),
            PickerItem::new("hubot", "hubot").subtitle(Some("Hu Bot".to_owned())),
        ]
    }

    fn ids(view: &PickerView) -> Vec<&str> {
        view.rows.iter().map(|r| r.id.as_str()).collect()
    }

    #[test]
    fn without_a_query_rows_keep_their_order_and_the_first_is_highlighted() {
        let view = Picker::multi().view(&users());
        assert_eq!(ids(&view), ["octo", "mona", "hubot"]);
        assert_eq!(view.highlighted.as_deref(), Some("octo"));
        assert!(view.rows[0].highlighted && !view.rows[1].highlighted);
        assert!(view.empty_message.is_none());
    }

    #[test]
    fn a_query_ranks_rows_with_highlight_spans_and_drops_the_rest() {
        let mut picker = Picker::multi();
        picker.set_query("mon");
        let view = picker.view(&users());
        assert_eq!(ids(&view), ["mona"]);
        assert_eq!(
            view.rows[0].title_highlights,
            [HighlightRange { start: 0, end: 3 }]
        );
        assert_eq!(
            view.rows[0].subtitle_highlights,
            [HighlightRange { start: 0, end: 3 }]
        );
        picker.set_query("zzz");
        let view = picker.view(&users());
        assert!(view.rows.is_empty());
        assert_eq!(view.empty_message.as_deref(), Some("No matches"));
        assert!(view.highlighted.is_none());
    }

    #[test]
    fn a_title_hit_outranks_a_subtitle_hit() {
        let items = vec![
            PickerItem::new("a", "alpha").subtitle(Some("bug triage".to_owned())),
            PickerItem::new("b", "bug"),
        ];
        let mut picker = Picker::multi();
        picker.set_query("bug");
        assert_eq!(ids(&picker.view(&items)), ["b", "a"]);
    }

    #[test]
    fn the_keyboard_moves_the_highlight_and_wraps() {
        let items = users();
        let mut picker = Picker::multi();
        picker.move_highlight(&items, 1);
        assert_eq!(picker.highlighted(&items).as_deref(), Some("mona"));
        picker.move_highlight(&items, 1);
        picker.move_highlight(&items, 1);
        assert_eq!(picker.highlighted(&items).as_deref(), Some("octo"), "wraps");
        picker.move_highlight(&items, -1);
        assert_eq!(picker.highlighted(&items).as_deref(), Some("hubot"));
        // A new query returns to the best match, and a highlight that is no longer a row too.
        picker.set_query("mon");
        assert_eq!(picker.highlighted(&items).as_deref(), Some("mona"));
    }

    #[test]
    fn return_toggles_the_highlighted_row() {
        let items = users();
        let mut picker = Picker::multi();
        picker.move_highlight(&items, 1);
        assert_eq!(
            picker.toggle_highlighted(&items, None).as_deref(),
            Some("mona")
        );
        assert_eq!(picker.checked(), ["mona"]);
        assert!(picker.view(&items).rows[1].checked);
        picker.toggle_highlighted(&items, None);
        assert!(picker.checked().is_empty());
    }

    #[test]
    fn multi_select_keeps_the_order_checked_and_honours_a_limit() {
        let items = users();
        let mut picker = Picker::multi();
        assert!(picker.toggle(&items, "mona", Some(2)));
        assert!(picker.toggle(&items, "octo", Some(2)));
        assert!(!picker.toggle(&items, "hubot", Some(2)), "full");
        assert_eq!(picker.checked(), ["mona", "octo"]);
        assert!(
            picker.toggle(&items, "mona", Some(2)),
            "unchecking works when full"
        );
        assert_eq!(picker.checked(), ["octo"]);
        assert!(!picker.toggle(&items, "nobody", None), "not a row");
        // A checked id that is not among the rows can still be unchecked.
        picker.set_checked(["ghost".to_owned()]);
        assert!(picker.toggle(&items, "ghost", None));
    }

    #[test]
    fn single_select_replaces_the_checked_row_and_checking_it_again_clears() {
        let items = users();
        let mut picker = Picker::single().with_checked(["octo".to_owned(), "mona".to_owned()]);
        assert_eq!(picker.checked(), ["octo"], "only one starts checked");
        assert!(picker.toggle(&items, "mona", None));
        assert_eq!(picker.checked(), ["mona"]);
        assert!(picker.toggle(&items, "mona", None));
        assert!(picker.checked().is_empty());
        assert!(picker.view(&items).single);
    }

    #[test]
    fn a_disabled_row_cannot_be_toggled() {
        let mut items = users();
        items[0].disabled_reason = Some("At most 2 folders".to_owned());
        let mut picker = Picker::multi();
        assert!(!picker.toggle(&items, "octo", None));
        assert!(picker.checked().is_empty());
    }

    #[test]
    fn toggle_ordered_adds_removes_and_caps() {
        let mut list = vec![1, 2];
        assert!(!toggle_ordered(&mut list, 3, 2));
        assert!(toggle_ordered(&mut list, 1, 2));
        assert_eq!(list, [2]);
        assert!(toggle_ordered(&mut list, 3, 2));
        assert_eq!(list, [2, 3]);
    }

    #[test]
    fn contains_query_is_a_trimmed_case_blind_substring_test() {
        assert!(contains_query("  ", ["x"]));
        assert!(contains_query(" MAIN ", ["apex", "origin/main"]));
        assert!(!contains_query("dev", ["apex", "main"]));
    }

    #[test]
    fn label_text_is_the_token_that_reads_better_over_the_colour() {
        // Light backgrounds take the dark text token, dark ones the light token.
        let yellow = chip_color("fbca04");
        assert_eq!(
            yellow,
            Some(ChipColorView {
                background: "#FBCA04".to_owned(),
                foreground: "#0A0A0A".to_owned(),
            })
        );
        let navy = chip_color("#0E1B5C");
        assert_eq!(
            navy,
            Some(ChipColorView {
                background: "#0E1B5C".to_owned(),
                foreground: "#FFFFFF".to_owned(),
            })
        );
        assert_eq!(
            chip_color("d73a4a").map(|c| c.foreground),
            Some("#FFFFFF".to_owned())
        );
        assert_eq!(chip_color("not a colour"), None);
        assert_eq!(chip_color("12345"), None);
    }
}
