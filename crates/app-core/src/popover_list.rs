//! The searchable popover list (plan on the plans UX round): a search field over rows in labelled
//! groups, one row marked selected, one highlighted by the keyboard. It is the logic behind a
//! single-choice picker such as the project picker (a "Recent" group, then projects grouped by
//! owner, the repository beside each name).
//!
//! The caller passes the candidates as [`PopoverItem`]s every time and gets a [`PopoverListView`]
//! back; [`PopoverList`] keeps only the query and the keyboard's place. Rows are ranked by the
//! query with `ot_commander::score` (the title first, then the detail) and carry its highlight
//! spans. Groups keep the order of their first item, and an empty group is dropped. The same id
//! may appear in two groups (a recent project is also under its owner), so the keyboard moves by
//! position in the drawn order, not by id. The list applies nothing: [`PopoverList::choose`]
//! returns the id and the owner decides.

use crate::commander::HighlightRange;
use crate::picker::{Picker, PickerItem};

/// One candidate row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopoverItem {
    /// What `choose` returns.
    pub id: String,
    pub title: String,
    /// Drawn beside the title and searched too (a project's repository).
    pub detail: Option<String>,
    /// The group heading; items with none share one unlabelled group.
    pub group: Option<String>,
    /// Why the row cannot be chosen.
    pub disabled_reason: Option<String>,
}

impl PopoverItem {
    #[must_use]
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            detail: None,
            group: None,
            disabled_reason: None,
        }
    }

    #[must_use]
    pub fn detail(mut self, detail: Option<String>) -> Self {
        self.detail = detail.filter(|d| !d.trim().is_empty());
        self
    }

    #[must_use]
    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    #[must_use]
    pub fn disabled(mut self, reason: impl Into<String>) -> Self {
        self.disabled_reason = Some(reason.into());
        self
    }
}

/// One row, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopoverRowView {
    pub id: String,
    pub title: String,
    pub title_highlights: Vec<HighlightRange>,
    pub detail: Option<String>,
    pub detail_highlights: Vec<HighlightRange>,
    /// The row is the current choice: draw a check.
    pub selected: bool,
    /// The keyboard is on this row.
    pub highlighted: bool,
    pub disabled_reason: Option<String>,
}

/// A labelled run of rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopoverGroupView {
    pub label: Option<String>,
    pub rows: Vec<PopoverRowView>,
}

/// The popover's body, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopoverListView {
    pub query: String,
    pub groups: Vec<PopoverGroupView>,
    /// Shown instead of groups: "No matches" or "Nothing to choose from".
    pub empty_message: Option<String>,
}

/// The query and the keyboard's place (a position in the drawn order).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PopoverList {
    query: String,
    highlighted: usize,
}

/// Item indices in drawn order, with their highlight spans: grouped, ranked within a group.
type Order = Vec<(usize, Vec<HighlightRange>, Vec<HighlightRange>)>;

impl PopoverList {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The search box changed: the highlight goes back to the first row.
    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
        self.highlighted = 0;
    }

    /// The matching rows in the order they are drawn.
    fn order(&self, items: &[PopoverItem]) -> Order {
        // Rank with the shared picker: its ids are item positions, so a repeated id is no problem.
        let mut picker = Picker::single();
        picker.set_query(self.query.clone());
        let picker_items: Vec<PickerItem> = items
            .iter()
            .enumerate()
            .map(|(at, item)| {
                PickerItem::new(at.to_string(), item.title.clone()).subtitle(item.detail.clone())
            })
            .collect();
        let ranked = picker.view(&picker_items).rows;
        let mut groups: Vec<(Option<&str>, Order)> = Vec::new();
        for row in ranked {
            let Ok(at) = row.id.parse::<usize>() else {
                continue;
            };
            let label = items[at].group.as_deref();
            let entry = (at, row.title_highlights, row.subtitle_highlights);
            match groups.iter_mut().find(|(l, _)| *l == label) {
                Some((_, rows)) => rows.push(entry),
                None => groups.push((label, vec![entry])),
            }
        }
        // Groups keep the order their first item has in the caller's list, not in the ranking.
        groups.sort_by_key(|(label, _)| items.iter().position(|i| i.group.as_deref() == *label));
        groups.into_iter().flat_map(|(_, rows)| rows).collect()
    }

    fn clamped(&self, len: usize) -> usize {
        self.highlighted.min(len.saturating_sub(1))
    }

    /// Arrow keys: move the highlight by `delta` rows, wrapping at both ends.
    pub fn move_highlight(&mut self, items: &[PopoverItem], delta: i32) {
        let len = self.order(items).len();
        if len == 0 {
            self.highlighted = 0;
            return;
        }
        let at = i64::try_from(self.clamped(len)).unwrap_or(0);
        let len = i64::try_from(len).unwrap_or(i64::MAX);
        self.highlighted = usize::try_from((at + i64::from(delta)).rem_euclid(len)).unwrap_or(0);
    }

    /// The items changed under the open popover from `before` to `after` (a project was pinned): the
    /// highlight stays on its row, in the same group when the row is still there, else wherever
    /// its id is first drawn.
    pub fn follow(&mut self, before: &[PopoverItem], after: &[PopoverItem]) {
        let order = self.order(before);
        let Some(held) = order
            .get(self.clamped(order.len()))
            .map(|(at, ..)| &before[*at])
        else {
            return;
        };
        let order = self.order(after);
        let same = |in_group: bool| {
            order.iter().position(|(at, ..)| {
                after[*at].id == held.id && (!in_group || after[*at].group == held.group)
            })
        };
        if let Some(at) = same(true).or_else(|| same(false)) {
            self.highlighted = at;
        }
    }

    /// The highlighted row's id.
    #[must_use]
    pub fn highlighted(&self, items: &[PopoverItem]) -> Option<String> {
        let order = self.order(items);
        order
            .get(self.clamped(order.len()))
            .map(|(at, ..)| items[*at].id.clone())
    }

    /// Return: the highlighted row's id, unless it is disabled or there is none.
    #[must_use]
    pub fn choose(&self, items: &[PopoverItem]) -> Option<String> {
        let order = self.order(items);
        let (at, ..) = order.get(self.clamped(order.len()))?;
        items[*at]
            .disabled_reason
            .is_none()
            .then(|| items[*at].id.clone())
    }

    /// The list as the UI draws it; the row whose id is `selected` carries a check.
    #[must_use]
    pub fn view(&self, items: &[PopoverItem], selected: Option<&str>) -> PopoverListView {
        let order = self.order(items);
        let highlighted = self.clamped(order.len());
        let mut groups: Vec<PopoverGroupView> = Vec::new();
        for (position, (at, title_highlights, detail_highlights)) in order.into_iter().enumerate() {
            let item = &items[at];
            let row = PopoverRowView {
                id: item.id.clone(),
                title: item.title.clone(),
                title_highlights,
                detail: item.detail.clone(),
                detail_highlights,
                selected: selected == Some(item.id.as_str()),
                highlighted: position == highlighted,
                disabled_reason: item.disabled_reason.clone(),
            };
            match groups.last_mut().filter(|g| g.label == item.group) {
                Some(group) => group.rows.push(row),
                None => groups.push(PopoverGroupView {
                    label: item.group.clone(),
                    rows: vec![row],
                }),
            }
        }
        PopoverListView {
            query: self.query.clone(),
            empty_message: groups.is_empty().then(|| {
                if self.query.trim().is_empty() {
                    "Nothing to choose from".to_owned()
                } else {
                    "No matches".to_owned()
                }
            }),
            groups,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<PopoverItem> {
        vec![
            PopoverItem::new("a", "apex")
                .group("Recent")
                .detail(Some("openthrottle/apex".into())),
            PopoverItem::new("w", "website").group("Recent"),
            PopoverItem::new("a", "apex")
                .group("openthrottle")
                .detail(Some("openthrottle/apex".into())),
            PopoverItem::new("m", "monorepo").group("openthrottle"),
            PopoverItem::new("d", "dotfiles").group("matt"),
        ]
    }

    fn ids(view: &PopoverListView) -> Vec<(Option<&str>, Vec<&str>)> {
        view.groups
            .iter()
            .map(|g| {
                (
                    g.label.as_deref(),
                    g.rows.iter().map(|r| r.id.as_str()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn groups_keep_the_callers_order() {
        let view = PopoverList::new().view(&items(), None);
        assert_eq!(
            ids(&view),
            vec![
                (Some("Recent"), vec!["a", "w"]),
                (Some("openthrottle"), vec!["a", "m"]),
                (Some("matt"), vec!["d"]),
            ]
        );
        assert_eq!(view.empty_message, None);
    }

    #[test]
    fn query_filters_rows_and_drops_empty_groups() {
        let mut list = PopoverList::new();
        list.set_query("apex");
        let view = list.view(&items(), None);
        assert_eq!(
            ids(&view),
            vec![
                (Some("Recent"), vec!["a"]),
                (Some("openthrottle"), vec!["a"])
            ]
        );
        assert!(!view.groups[0].rows[0].title_highlights.is_empty());
    }

    #[test]
    fn query_matches_the_detail_too() {
        let mut list = PopoverList::new();
        list.set_query("openthrottle/ap");
        let view = list.view(&items(), None);
        assert_eq!(view.groups.iter().map(|g| g.rows.len()).sum::<usize>(), 2);
        assert!(!view.groups[0].rows[0].detail_highlights.is_empty());
    }

    #[test]
    fn no_match_says_so() {
        let mut list = PopoverList::new();
        list.set_query("zzz");
        let view = list.view(&items(), None);
        assert!(view.groups.is_empty());
        assert_eq!(view.empty_message.as_deref(), Some("No matches"));
        assert_eq!(
            PopoverList::new().view(&[], None).empty_message.as_deref(),
            Some("Nothing to choose from")
        );
        assert_eq!(list.choose(&items()), None);
    }

    #[test]
    fn selected_id_is_checked_in_every_group_it_appears() {
        let view = PopoverList::new().view(&items(), Some("a"));
        let checked: Vec<bool> = view
            .groups
            .iter()
            .flat_map(|g| g.rows.iter().map(|r| r.selected))
            .collect();
        assert_eq!(checked, vec![true, false, true, false, false]);
    }

    #[test]
    fn the_highlight_follows_its_row_when_the_items_change() {
        let before = items();
        let mut after = items();
        after.insert(0, PopoverItem::new("m", "monorepo").group("Pinned"));
        let mut list = PopoverList::new();
        // On monorepo under its owner: a Pinned copy above it moves the row, not the highlight.
        list.move_highlight(&before, 3);
        list.follow(&before, &after);
        let view = list.view(&after, None);
        assert!(view.groups[2].rows[1].highlighted);
        // On the Pinned copy when it goes: the row under the owner takes it.
        let mut list = PopoverList::new();
        list.follow(&after, &before);
        assert_eq!(list.highlighted(&before).as_deref(), Some("m"));
        // A row that is gone leaves the position alone.
        let mut list = PopoverList::new();
        list.follow(&before, &before[3..]);
        assert_eq!(list.highlighted(&before[3..]).as_deref(), Some("m"));
    }

    #[test]
    fn arrows_move_through_drawn_order_and_wrap() {
        let items = items();
        let mut list = PopoverList::new();
        assert_eq!(list.highlighted(&items).as_deref(), Some("a"));
        list.move_highlight(&items, 1);
        assert_eq!(list.highlighted(&items).as_deref(), Some("w"));
        list.move_highlight(&items, 1);
        // The third row is the second "a": the id repeats, the position does not.
        let view = list.view(&items, None);
        assert!(view.groups[1].rows[0].highlighted);
        assert!(!view.groups[0].rows[0].highlighted);
        list.move_highlight(&items, -3);
        assert_eq!(list.highlighted(&items).as_deref(), Some("d"));
        list.move_highlight(&items, 1);
        assert_eq!(list.highlighted(&items).as_deref(), Some("a"));
    }

    #[test]
    fn typing_resets_the_highlight() {
        let items = items();
        let mut list = PopoverList::new();
        list.move_highlight(&items, 3);
        list.set_query("m");
        assert!(list.view(&items, None).groups[0].rows[0].highlighted);
    }

    #[test]
    fn choose_returns_the_highlighted_id_unless_disabled() {
        let mut items = items();
        let mut list = PopoverList::new();
        list.move_highlight(&items, 1);
        assert_eq!(list.choose(&items).as_deref(), Some("w"));
        items[1] = PopoverItem::new("w", "website")
            .group("Recent")
            .disabled("Archived");
        assert_eq!(list.choose(&items), None);
    }

    #[test]
    fn highlight_survives_a_shrinking_list() {
        let mut list = PopoverList::new();
        list.move_highlight(&items(), 4);
        let short = &items()[..2];
        assert_eq!(list.highlighted(short).as_deref(), Some("w"));
        list.move_highlight(&[], 1);
        assert_eq!(list.highlighted(&[]), None);
    }
}
