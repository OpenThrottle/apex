//! The terminal panel's find bar (⌘F, plan 01a2445b): the query, the case toggle, the matches the
//! daemon found (`terminals.search`), which one is current, and the "1 of 12" count. Both UIs draw
//! [`TerminalSearchView`] and send the same intents; app-core debounces the typing and drops a
//! stale answer.
//!
//! # Order
//!
//! A terminal reads from the bottom: the newest match, nearest the prompt, is "1 of N", and
//! [`StepDirection::Next`] (Enter) moves up the scrollback to older matches, wrapping from the
//! oldest back to the newest. [`StepDirection::Previous`] (⇧Enter) moves down.
//!
//! # Lines
//!
//! The daemon counts lines from the oldest line it keeps, but a widget may keep a different amount
//! of history (it was fed a rendered snapshot plus live output, and has its own scrollback cap).
//! Both share the bottom: the widget's last row is the daemon's last screen row, since the widget's
//! size is the size the daemon runs the terminal at. So a match travels as rows *above the last
//! row* ([`TerminalSearchHit::rows_from_bottom`]); a widget maps that to its own row and, when it
//! holds fewer rows than that, leaves the match counted but not shown.
//!
//! New output moves every match up, so a step after the terminal printed more first asks again and
//! steps from where the current match is in the fresh answer.

use std::time::Duration;

use ot_client::{TerminalId, TerminalSearchMatch, TerminalSearchResult};

use crate::client::ClientFailure;
use crate::effect::Effect;
use crate::stepper::StepDirection;

/// How long typing (or the case toggle) must pause before the search runs.
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);

/// The find field's placeholder.
pub const FIND_PLACEHOLDER: &str = "Find";

/// The count when the query matches nothing.
pub const NO_MATCHES: &str = "No matches";

/// The find shortcut (⌘F), as written on `mac` or elsewhere (Ctrl+Shift+F: Ctrl+F belongs to the
/// shell there).
#[must_use]
pub fn find_shortcut(mac: bool) -> String {
    if mac {
        "⌘F".to_owned()
    } else {
        "Ctrl+Shift+F".to_owned()
    }
}

/// `query` as a regex that matches it literally: the daemon's search takes a regex, the field
/// takes text.
#[must_use]
pub fn literal_pattern(query: &str) -> String {
    let mut out = String::with_capacity(query.len());
    for c in query.chars() {
        if matches!(
            c,
            '\\' | '.'
                | '+'
                | '*'
                | '?'
                | '('
                | ')'
                | '|'
                | '['
                | ']'
                | '{'
                | '}'
                | '^'
                | '$'
                | '#'
                | '&'
                | '-'
                | '~'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The current match, placed for a widget (see the module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalSearchHit {
    /// Rows above the last row where the match starts: `0` is the last row.
    pub rows_from_bottom: u32,
    /// The cell column it starts at.
    pub start_col: u16,
    /// Rows above the last row where it ends (fewer than `rows_from_bottom` across a wrap).
    pub end_rows_from_bottom: u32,
    /// The cell column of its last cell, inclusive.
    pub end_col: u16,
    /// Changes every time a match is made current, so a widget scrolls to it and highlights it
    /// again even when it is the same match.
    pub seq: u64,
}

/// The find bar, ready to draw (`TerminalPanelView::search`, present while it is open).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalSearchView {
    /// The terminal searched: the focused one.
    pub terminal_id: Option<String>,
    pub query: String,
    /// "Find".
    pub placeholder: String,
    pub case_sensitive: bool,
    /// "Match case", the toggle's label and tooltip.
    pub case_label: String,
    /// "1 of 12", "1 of 1000+", "No matches", or empty (no query, or the first answer is pending).
    pub count_label: String,
    /// A search is in flight.
    pub searching: bool,
    /// Why the search failed.
    pub error: Option<String>,
    /// There is a match to move to (the step buttons and Enter work).
    pub can_step: bool,
    /// The up button's tooltip, "Older match (Enter)": `StepDirection::Next`.
    pub next_label: String,
    /// The down button's tooltip, "Newer match (Shift+Enter)": `StepDirection::Previous`.
    pub previous_label: String,
    /// "Close (Esc)".
    pub close_label: String,
    /// Bumps on every ⌘F: put the keyboard in the field and select its text.
    pub focus_request: u64,
    /// The match to scroll to and highlight.
    pub current: Option<TerminalSearchHit>,
}

/// What to do with the next answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    /// A new query: the newest match is current.
    Fresh,
    /// A step after new output: find the match at `anchor` (line, column) in the fresh answer and
    /// step from it.
    Step {
        anchor: (u32, u16),
        direction: StepDirection,
    },
}

/// Where a terminal's buffer stood: `(epoch, end offset)`. A step compares it with the one the
/// shown answer was asked at.
pub(crate) type Mark = (u64, u64);

/// The find bar's state.
#[derive(Debug)]
pub struct TerminalSearch {
    open: bool,
    query: String,
    case_sensitive: bool,
    /// The terminal the answer is for.
    terminal: Option<TerminalId>,
    /// Counts edits: a debounce that fires for an older edit is dropped.
    token: u64,
    /// Counts searches asked: an answer to an older one is dropped.
    generation: u64,
    in_flight: bool,
    pending: Pending,
    /// The buffer when the search in flight was asked.
    asked_at: Option<Mark>,
    result: Option<TerminalSearchResult>,
    /// The buffer when the shown answer was asked.
    result_at: Option<Mark>,
    /// The current match's index in `result.matches` (reading order).
    current: Option<usize>,
    error: Option<String>,
    focus_request: u64,
    seq: u64,
}

impl Default for TerminalSearch {
    fn default() -> Self {
        Self {
            open: false,
            query: String::new(),
            case_sensitive: false,
            terminal: None,
            token: 0,
            generation: 0,
            in_flight: false,
            pending: Pending::Fresh,
            asked_at: None,
            result: None,
            result_at: None,
            current: None,
            error: None,
            focus_request: 0,
            seq: 0,
        }
    }
}

impl TerminalSearch {
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// ⌘F: open the bar on `terminal` (or bring the keyboard back to it), and search again for
    /// what the field holds, since the terminal may have printed more.
    pub(crate) fn open(
        &mut self,
        terminal: Option<&TerminalId>,
        mark: Option<Mark>,
    ) -> Vec<Effect> {
        self.open = true;
        self.focus_request += 1;
        self.terminal = terminal.cloned();
        self.ask(Pending::Fresh, mark)
    }

    /// Esc: hide the bar. The query stays for the next ⌘F; the matches and the highlight go.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.forget();
    }

    /// The field changed.
    pub(crate) fn set_query(&mut self, query: String) -> Vec<Effect> {
        if query == self.query {
            return Vec::new();
        }
        self.query = query;
        self.edited()
    }

    pub(crate) fn set_case_sensitive(&mut self, on: bool) -> Vec<Effect> {
        if on == self.case_sensitive {
            return Vec::new();
        }
        self.case_sensitive = on;
        self.edited()
    }

    fn edited(&mut self) -> Vec<Effect> {
        self.error = None;
        if !self.open {
            return Vec::new();
        }
        if self.query.is_empty() {
            self.forget();
            return Vec::new();
        }
        self.token += 1;
        vec![Effect::TerminalSearchDebounce {
            token: self.token,
            delay: SEARCH_DEBOUNCE,
        }]
    }

    /// The typing paused: search, unless more was typed since.
    pub(crate) fn debounced(&mut self, token: u64, mark: Option<Mark>) -> Vec<Effect> {
        if token != self.token || !self.open {
            return Vec::new();
        }
        self.ask(Pending::Fresh, mark)
    }

    /// The focused terminal is now `terminal` (a tab switch, or the focused one closed): search
    /// that one instead.
    pub(crate) fn retarget(
        &mut self,
        terminal: Option<&TerminalId>,
        mark: Option<Mark>,
    ) -> Vec<Effect> {
        if !self.open || self.terminal.as_ref() == terminal {
            return Vec::new();
        }
        self.terminal = terminal.cloned();
        self.ask(Pending::Fresh, mark)
    }

    /// Drop the answer and any search in flight.
    fn forget(&mut self) {
        self.generation += 1;
        self.in_flight = false;
        self.result = None;
        self.result_at = None;
        self.current = None;
    }

    /// Ask the daemon for the field's query over the terminal, now.
    fn ask(&mut self, pending: Pending, mark: Option<Mark>) -> Vec<Effect> {
        let terminal = match (&self.terminal, self.query.is_empty()) {
            (Some(terminal), false) => terminal.clone(),
            _ => {
                self.forget();
                return Vec::new();
            }
        };
        if pending == Pending::Fresh {
            // The old matches belong to another query or terminal.
            self.result = None;
            self.current = None;
        }
        self.generation += 1;
        self.in_flight = true;
        self.pending = pending;
        self.asked_at = mark;
        vec![Effect::SearchTerminal {
            terminal_id: terminal,
            query: literal_pattern(&self.query),
            case_sensitive: self.case_sensitive,
            generation: self.generation,
        }]
    }

    /// `terminals.search` answered search number `generation`.
    pub(crate) fn answered(
        &mut self,
        generation: u64,
        outcome: Result<TerminalSearchResult, ClientFailure>,
    ) {
        if generation != self.generation || !self.in_flight || !self.open {
            return;
        }
        self.in_flight = false;
        match outcome {
            Ok(result) => {
                let count = result.matches.len();
                self.current = match self.pending {
                    _ if count == 0 => None,
                    Pending::Fresh => Some(count - 1),
                    Pending::Step { anchor, direction } => {
                        Some(step_from_anchor(&result.matches, anchor, direction))
                    }
                };
                self.result = Some(result);
                self.result_at = self.asked_at;
                self.error = None;
                self.seq += 1;
            }
            Err(failure) => {
                self.result = None;
                self.result_at = None;
                self.current = None;
                self.error = Some(
                    failure
                        .display()
                        .unwrap_or_else(|| "OpenThrottle is not connected".to_owned()),
                );
            }
        }
    }

    /// Enter or ⇧Enter: the next (older) or previous (newer) match, wrapping. When the terminal
    /// printed more since the answer (`mark` moved), ask again first and step in the fresh answer.
    pub(crate) fn step(&mut self, direction: StepDirection, mark: Option<Mark>) -> Vec<Effect> {
        let (Some(result), Some(at)) = (&self.result, self.current) else {
            return Vec::new();
        };
        if self.in_flight {
            return Vec::new();
        }
        if mark.is_some() && mark != self.result_at {
            let found = &result.matches[at];
            let anchor = (found.start_line, found.start_col);
            return self.ask(Pending::Step { anchor, direction }, mark);
        }
        self.current = Some(step_index(at, result.matches.len(), direction));
        self.seq += 1;
        Vec::new()
    }

    fn count_label(&self) -> String {
        let Some(result) = &self.result else {
            return String::new();
        };
        let count = result.matches.len();
        match self.current {
            None => NO_MATCHES.to_owned(),
            Some(at) => {
                let more = if result.truncated { "+" } else { "" };
                format!("{} of {count}{more}", count - at)
            }
        }
    }

    fn hit(&self) -> Option<TerminalSearchHit> {
        let result = self.result.as_ref()?;
        let found = result.matches.get(self.current?)?;
        let last = result.total_lines.saturating_sub(1);
        Some(TerminalSearchHit {
            rows_from_bottom: last.saturating_sub(found.start_line),
            start_col: found.start_col,
            end_rows_from_bottom: last.saturating_sub(found.end_line),
            end_col: found.end_col,
            seq: self.seq,
        })
    }

    /// The bar as drawn; `None` while it is closed.
    #[must_use]
    pub fn view(&self) -> Option<TerminalSearchView> {
        if !self.open {
            return None;
        }
        Some(TerminalSearchView {
            terminal_id: self.terminal.as_ref().map(ToString::to_string),
            query: self.query.clone(),
            placeholder: FIND_PLACEHOLDER.to_owned(),
            case_sensitive: self.case_sensitive,
            case_label: "Match case".to_owned(),
            count_label: self.count_label(),
            searching: self.in_flight,
            error: self.error.clone(),
            can_step: self.current.is_some(),
            next_label: "Older match (Enter)".to_owned(),
            previous_label: "Newer match (Shift+Enter)".to_owned(),
            close_label: "Close (Esc)".to_owned(),
            focus_request: self.focus_request,
            current: self.hit(),
        })
    }
}

/// One step from index `at` of `count` matches in reading order: Next goes up (older), Previous
/// down (newer), wrapping at both ends.
fn step_index(at: usize, count: usize, direction: StepDirection) -> usize {
    match direction {
        StepDirection::Next => (at + count - 1) % count,
        StepDirection::Previous => (at + 1) % count,
    }
}

/// The step from the match at `anchor` in a fresh answer. When that match is gone (it scrolled out
/// of the history), the step lands on the nearest match in the step's direction.
fn step_from_anchor(
    matches: &[TerminalSearchMatch],
    anchor: (u32, u16),
    direction: StepDirection,
) -> usize {
    let count = matches.len();
    let at = matches.partition_point(|m| (m.start_line, m.start_col) < anchor);
    if matches
        .get(at)
        .is_some_and(|m| (m.start_line, m.start_col) == anchor)
    {
        return step_index(at, count, direction);
    }
    match direction {
        // The nearest older one: just before where the anchor would be.
        StepDirection::Next => (at + count - 1) % count,
        // The nearest newer one: where the anchor would be.
        StepDirection::Previous => at % count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::FailureKind;

    fn hit(line: u32, col: u16) -> TerminalSearchMatch {
        TerminalSearchMatch {
            start_line: line,
            start_col: col,
            end_line: line,
            end_col: col + 2,
            text: "err".to_owned(),
            line_text: "an err here".to_owned(),
        }
    }

    fn result(lines: &[u32], total_lines: u32, truncated: bool) -> TerminalSearchResult {
        TerminalSearchResult {
            matches: lines.iter().map(|l| hit(*l, 3)).collect(),
            truncated,
            total_lines,
        }
    }

    fn tid() -> TerminalId {
        TerminalId("t1".to_owned())
    }

    /// The generation of the one search effect in `effects`.
    fn asked(effects: &[Effect]) -> u64 {
        match effects {
            [Effect::SearchTerminal { generation, .. }] => *generation,
            other => panic!("expected one search, got {other:?}"),
        }
    }

    fn token(effects: &[Effect]) -> u64 {
        match effects {
            [Effect::TerminalSearchDebounce { token, .. }] => *token,
            other => panic!("expected one debounce, got {other:?}"),
        }
    }

    /// Open on `t1`, type `query` and let the debounce fire: the search's generation.
    fn searching(search: &mut TerminalSearch, query: &str) -> u64 {
        assert!(search.open(Some(&tid()), Some((0, 10))).is_empty());
        let t = token(&search.set_query(query.to_owned()));
        asked(&search.debounced(t, Some((0, 10))))
    }

    fn count(search: &TerminalSearch) -> String {
        search.view().map(|v| v.count_label).unwrap_or_default()
    }

    #[test]
    fn opening_shows_an_empty_bar_and_asks_for_the_keyboard() {
        let mut search = TerminalSearch::default();
        assert!(search.view().is_none());
        assert!(
            search.open(Some(&tid()), None).is_empty(),
            "nothing to search"
        );
        let view = search.view().expect("open");
        assert_eq!(view.query, "");
        assert_eq!(view.placeholder, "Find");
        assert_eq!(view.count_label, "");
        assert!(!view.can_step && view.current.is_none());
        assert_eq!(view.focus_request, 1);
        search.open(Some(&tid()), None);
        assert_eq!(search.view().map(|v| v.focus_request), Some(2));
    }

    #[test]
    fn typing_is_debounced_and_only_the_last_edit_searches() {
        let mut search = TerminalSearch::default();
        search.open(Some(&tid()), None);
        let first = token(&search.set_query("e".to_owned()));
        let second = token(&search.set_query("er".to_owned()));
        assert!(search.debounced(first, None).is_empty(), "an older edit");
        match search.debounced(second, None).as_slice() {
            [
                Effect::SearchTerminal {
                    terminal_id,
                    query,
                    case_sensitive,
                    ..
                },
            ] => {
                assert_eq!(terminal_id, &tid());
                assert_eq!(query, "er");
                assert!(!case_sensitive);
            }
            other => panic!("{other:?}"),
        }
        assert!(search.view().is_some_and(|v| v.searching));
    }

    #[test]
    fn the_query_is_searched_literally() {
        assert_eq!(literal_pattern("a.b*(c)"), r"a\.b\*\(c\)");
        assert_eq!(literal_pattern("[x]|^$"), r"\[x\]\|\^\$");
        assert_eq!(literal_pattern(r"C:\dir"), r"C:\\dir");
        assert_eq!(literal_pattern("plain words"), "plain words");
    }

    #[test]
    fn the_newest_match_is_first_and_enter_walks_up_wrapping() {
        let mut search = TerminalSearch::default();
        let generation = searching(&mut search, "err");
        search.answered(generation, Ok(result(&[2, 5, 9], 20, false)));
        let view = search.view().expect("open");
        assert_eq!(view.count_label, "1 of 3");
        assert!(view.can_step && !view.searching);
        // Line 9 of 20: ten rows above the last row (19).
        let current = view.current.expect("current");
        assert_eq!((current.rows_from_bottom, current.start_col), (10, 3));
        assert_eq!((current.end_rows_from_bottom, current.end_col), (10, 5));

        let mark = Some((0, 10));
        search.step(StepDirection::Next, mark);
        assert_eq!(count(&search), "2 of 3");
        search.step(StepDirection::Next, mark);
        assert_eq!(count(&search), "3 of 3");
        assert_eq!(
            search
                .view()
                .and_then(|v| v.current)
                .map(|c| c.rows_from_bottom),
            Some(17)
        );
        search.step(StepDirection::Next, mark);
        assert_eq!(
            count(&search),
            "1 of 3",
            "wraps from the oldest to the newest"
        );
        search.step(StepDirection::Previous, mark);
        assert_eq!(
            count(&search),
            "3 of 3",
            "and back from the newest to the oldest"
        );
    }

    #[test]
    fn every_step_changes_the_hits_seq_so_a_widget_shows_it_again() {
        let mut search = TerminalSearch::default();
        let generation = searching(&mut search, "err");
        search.answered(generation, Ok(result(&[4], 10, false)));
        let before = search.view().and_then(|v| v.current).expect("hit");
        search.step(StepDirection::Next, Some((0, 10)));
        let after = search.view().and_then(|v| v.current).expect("hit");
        assert_eq!(
            after.rows_from_bottom, before.rows_from_bottom,
            "the only match"
        );
        assert_ne!(after.seq, before.seq);
    }

    #[test]
    fn no_matches_and_a_truncated_answer_have_their_own_words() {
        let mut search = TerminalSearch::default();
        let generation = searching(&mut search, "zzz");
        search.answered(generation, Ok(result(&[], 10, false)));
        assert_eq!(count(&search), "No matches");
        assert!(
            search
                .view()
                .is_some_and(|v| !v.can_step && v.current.is_none())
        );
        assert!(search.step(StepDirection::Next, Some((0, 10))).is_empty());

        let t = token(&search.set_query("err".to_owned()));
        let generation = asked(&search.debounced(t, Some((0, 10))));
        let lines: Vec<u32> = (0..1000).collect();
        search.answered(generation, Ok(result(&lines, 2000, true)));
        assert_eq!(count(&search), "1 of 1000+");
    }

    #[test]
    fn a_stale_answer_is_dropped() {
        let mut search = TerminalSearch::default();
        let old = searching(&mut search, "er");
        let t = token(&search.set_query("err".to_owned()));
        let new = asked(&search.debounced(t, Some((0, 10))));
        search.answered(old, Ok(result(&[1, 2, 3, 4], 10, false)));
        assert_eq!(count(&search), "", "the old query's answer is not shown");
        assert!(search.view().is_some_and(|v| v.searching));
        search.answered(new, Ok(result(&[7], 10, false)));
        assert_eq!(count(&search), "1 of 1");
    }

    #[test]
    fn clearing_the_field_drops_the_matches_and_the_search_in_flight() {
        let mut search = TerminalSearch::default();
        let generation = searching(&mut search, "err");
        assert!(search.set_query(String::new()).is_empty());
        search.answered(generation, Ok(result(&[1], 10, false)));
        let view = search.view().expect("open");
        assert_eq!(view.count_label, "");
        assert!(!view.searching && view.current.is_none());
    }

    #[test]
    fn closing_hides_the_bar_and_reopening_searches_again() {
        let mut search = TerminalSearch::default();
        let generation = searching(&mut search, "err");
        search.close();
        assert!(search.view().is_none());
        // The answer to a search made before closing lands on nothing.
        search.answered(generation, Ok(result(&[1], 10, false)));
        let effects = search.open(Some(&tid()), Some((0, 12)));
        let generation = asked(&effects);
        let view = search.view().expect("open");
        assert_eq!(view.query, "err", "the query stays");
        assert_eq!(view.count_label, "");
        search.answered(generation, Ok(result(&[1, 6], 10, false)));
        assert_eq!(count(&search), "1 of 2");
    }

    #[test]
    fn the_case_toggle_searches_again() {
        let mut search = TerminalSearch::default();
        let generation = searching(&mut search, "Err");
        search.answered(generation, Ok(result(&[1, 2], 10, false)));
        let t = token(&search.set_case_sensitive(true));
        match search.debounced(t, None).as_slice() {
            [Effect::SearchTerminal { case_sensitive, .. }] => assert!(case_sensitive),
            other => panic!("{other:?}"),
        }
        assert!(search.view().is_some_and(|v| v.case_sensitive));
        assert!(search.set_case_sensitive(true).is_empty(), "no change");
    }

    #[test]
    fn a_step_after_new_output_asks_again_and_steps_from_the_same_match() {
        let mut search = TerminalSearch::default();
        let generation = searching(&mut search, "err");
        search.answered(generation, Ok(result(&[2, 5, 9], 20, false)));
        // Current: line 9, the newest. The terminal printed more.
        let effects = search.step(StepDirection::Next, Some((0, 99)));
        let generation = asked(&effects);
        assert_eq!(count(&search), "1 of 3", "the old answer shows meanwhile");
        assert!(
            search.step(StepDirection::Next, Some((0, 99))).is_empty(),
            "one at a time"
        );
        // The fresh answer has a newer match below line 9.
        search.answered(generation, Ok(result(&[2, 5, 9, 15], 30, false)));
        let view = search.view().expect("open");
        assert_eq!(view.count_label, "3 of 4", "one up from line 9: line 5");
        assert_eq!(view.current.map(|c| c.rows_from_bottom), Some(24));
        // Nothing printed since: a plain step.
        assert!(search.step(StepDirection::Next, Some((0, 99))).is_empty());
        assert_eq!(count(&search), "4 of 4");
    }

    #[test]
    fn a_step_from_a_match_that_scrolled_away_lands_on_the_nearest_one() {
        let matches: Vec<TerminalSearchMatch> = [3, 8, 12].iter().map(|l| hit(*l, 0)).collect();
        assert_eq!(step_from_anchor(&matches, (10, 0), StepDirection::Next), 1);
        assert_eq!(
            step_from_anchor(&matches, (10, 0), StepDirection::Previous),
            2
        );
        assert_eq!(
            step_from_anchor(&matches, (0, 0), StepDirection::Next),
            2,
            "wraps"
        );
        assert_eq!(
            step_from_anchor(&matches, (99, 0), StepDirection::Previous),
            0,
            "wraps"
        );
        assert_eq!(step_from_anchor(&matches, (8, 0), StepDirection::Next), 0);
    }

    #[test]
    fn another_focused_terminal_is_searched_instead() {
        let mut search = TerminalSearch::default();
        let generation = searching(&mut search, "err");
        search.answered(generation, Ok(result(&[1], 10, false)));
        let other = TerminalId("t2".to_owned());
        match search.retarget(Some(&other), None).as_slice() {
            [Effect::SearchTerminal { terminal_id, .. }] => assert_eq!(terminal_id, &other),
            effects => panic!("{effects:?}"),
        }
        assert_eq!(count(&search), "", "the first terminal's matches are gone");
        assert!(
            search.retarget(Some(&other), None).is_empty(),
            "already on it"
        );
        assert!(search.retarget(None, None).is_empty());
        assert!(
            search
                .view()
                .is_some_and(|v| v.terminal_id.is_none() && !v.searching)
        );
    }

    #[test]
    fn a_failed_search_says_why() {
        let mut search = TerminalSearch::default();
        let generation = searching(&mut search, "err");
        search.answered(
            generation,
            Err(ClientFailure::new(
                FailureKind::NotFound,
                "terminal not found",
            )),
        );
        let view = search.view().expect("open");
        assert_eq!(view.error.as_deref(), Some("terminal not found"));
        assert_eq!(view.count_label, "");
        assert!(!view.searching);
    }
}
