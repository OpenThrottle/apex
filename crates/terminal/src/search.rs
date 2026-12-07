//! Search over a terminal's scrollback and screen (plan 01a2445b): `alacritty_terminal`'s
//! `RegexSearch` run from the oldest kept line to the last screen row.
//!
//! # Coordinates
//!
//! A [`SearchHit`]'s `line` counts from the top of the kept history: `0` is the oldest line still
//! held and the last screen row is `total_lines - 1`. A line number stays valid for a client for as
//! long as nothing scrolls out of the history (new output appends below, so it moves a line only
//! once the history is full). `col` is a cell column, `0` at the left; a wide character covers two
//! cells and a hit's range always ends on the last cell it covers. `end_col` is inclusive.
//!
//! A match that crosses a soft-wrapped line break starts on one row and ends on a later one.
//! Alternate-screen programs have no history, so a search then covers the screen alone.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Direction, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::{RegexIter, RegexSearch};

use crate::TerminalError;
use crate::screen::Screen;

/// The most matches one search returns, whatever the caller asks for.
pub const MAX_SEARCH_MATCHES: usize = 1_000;

/// One match, in the coordinates the module docs describe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// The row the match starts on.
    pub start_line: u32,
    /// The cell column it starts at.
    pub start_col: u16,
    /// The row it ends on (after `start_line` for a match across a wrapped break).
    pub end_line: u32,
    /// The cell column of its last cell, inclusive.
    pub end_col: u16,
    /// The matched text (the rows of a wrapped match joined, with no newline).
    pub text: String,
    /// The whole row the match starts on, trailing blanks trimmed.
    pub line_text: String,
}

/// What a search found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResult {
    /// Matches in reading order, at most the cap asked for.
    pub hits: Vec<SearchHit>,
    /// More matches exist beyond the cap.
    pub truncated: bool,
    /// How many lines the search covered: the history plus the screen.
    pub total_lines: u32,
}

/// Searches `screen` for the regex `query`, case-sensitively or not, up to `max_matches` hits.
///
/// `alacritty_terminal` is case-insensitive unless the pattern holds an uppercase letter; this
/// replaces that smart case with the caller's choice, by a leading `(?i)` or `(?-i)`.
pub(crate) fn run(
    screen: &Screen,
    query: &str,
    case_sensitive: bool,
    max_matches: usize,
) -> Result<SearchResult, TerminalError> {
    let term = screen.term();
    let grid = term.grid();
    let history = grid.history_size();
    let total_lines = u32::try_from(grid.total_lines()).unwrap_or(u32::MAX);
    let mut result = SearchResult {
        total_lines,
        ..SearchResult::default()
    };
    if query.is_empty() {
        return Ok(result);
    }
    let flag = if case_sensitive { "(?-i)" } else { "(?i)" };
    let mut regex = RegexSearch::new(&format!("{flag}{query}"))
        .map_err(|e| TerminalError::InvalidQuery(e.to_string()))?;
    let cap = max_matches.clamp(1, MAX_SEARCH_MATCHES);
    let top = grid.topmost_line();
    let bottom = grid.bottommost_line();
    let last_col = grid.last_column();
    // From the bottom up, so a capped search keeps the newest matches (those nearest the prompt),
    // which are the ones a terminal is searched for; reversed to reading order at the end.
    let iter = RegexIter::new(
        Point::new(bottom, last_col),
        Point::new(top, Column(0)),
        Direction::Left,
        term,
        &mut regex,
    );
    for found in iter {
        if result.hits.len() == cap {
            result.truncated = true;
            break;
        }
        // A leftward match runs from its right end to its left end.
        let (a, b) = (*found.start(), *found.end());
        let (start, end) = (a.min(b), a.max(b));
        result.hits.push(SearchHit {
            start_line: wire_line(start.line, history),
            start_col: wire_col(start.column),
            end_line: wire_line(end.line, history),
            end_col: wire_col(end.column),
            text: cells_text(screen, start, end),
            line_text: row_text(screen, start.line),
        });
    }
    result.hits.reverse();
    Ok(result)
}

fn wire_line(line: Line, history: usize) -> u32 {
    let from_top = i64::from(line.0) + i64::try_from(history).unwrap_or(i64::MAX);
    u32::try_from(from_top.max(0)).unwrap_or(u32::MAX)
}

fn wire_col(column: Column) -> u16 {
    u16::try_from(column.0).unwrap_or(u16::MAX)
}

/// The characters of the cells from `start` to `end` inclusive, rows joined without a newline.
pub(crate) fn cells_text(screen: &Screen, start: Point, end: Point) -> String {
    let grid = screen.term().grid();
    let last_col = grid.last_column().0;
    let mut text = String::new();
    for line in start.line.0..=end.line.0 {
        let from = if line == start.line.0 {
            start.column.0
        } else {
            0
        };
        let to = if line == end.line.0 {
            end.column.0
        } else {
            last_col
        };
        for col in from..=to {
            let cell = &grid[Line(line)][Column(col)];
            if !cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                text.push(cell.c);
            }
        }
    }
    text
}

/// One row's text, trailing blanks trimmed.
pub(crate) fn row_text(screen: &Screen, line: Line) -> String {
    let grid = screen.term().grid();
    let mut text = cells_text(
        screen,
        Point::new(line, Column(0)),
        Point::new(line, grid.last_column()),
    );
    text.truncate(text.trim_end().len());
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(rows: u16, cols: u16, history: usize, output: &str) -> Screen {
        let mut screen = Screen::new(rows, cols, history);
        screen.feed(output.as_bytes());
        screen
    }

    fn texts(result: &SearchResult) -> Vec<&str> {
        result.hits.iter().map(|h| h.text.as_str()).collect()
    }

    #[test]
    fn finds_matches_in_history_and_on_the_screen() {
        // Five lines on a 3-row screen: "one" and "two" scroll into history.
        let s = screen(3, 20, 100, "one\r\ntwo\r\nthree\r\nfour\r\nfive");
        let r = run(&s, "o", false, 10).expect("search");
        assert_eq!(texts(&r), ["o", "o", "o"]);
        assert_eq!(r.total_lines, 5);
        let first = &r.hits[0];
        assert_eq!((first.start_line, first.start_col), (0, 0));
        assert_eq!(first.line_text, "one");
        // "two" is history line 1; "four" is on screen at line 3.
        assert_eq!(r.hits[1].start_line, 1);
        assert_eq!(r.hits[2].start_line, 3);
        assert_eq!(r.hits[2].line_text, "four");
        assert!(!r.truncated);
    }

    #[test]
    fn columns_are_cells_and_the_end_is_inclusive() {
        let s = screen(3, 20, 10, "say hello there");
        let r = run(&s, "hello", true, 10).expect("search");
        let hit = &r.hits[0];
        assert_eq!((hit.start_col, hit.end_col), (4, 8));
        assert_eq!((hit.start_line, hit.end_line), (0, 0));
        assert_eq!(hit.text, "hello");
    }

    #[test]
    fn a_match_across_a_wrapped_row_has_both_ends() {
        // 10 columns: "0123456789ab" wraps after the 10th character.
        let s = screen(3, 10, 10, "0123456789abcd");
        let r = run(&s, "89ab", true, 10).expect("search");
        let hit = &r.hits[0];
        assert_eq!((hit.start_line, hit.start_col), (0, 8));
        assert_eq!((hit.end_line, hit.end_col), (1, 1));
        assert_eq!(hit.text, "89ab");
        assert_eq!(hit.line_text, "0123456789");
    }

    #[test]
    fn case_sensitivity_is_the_callers_choice() {
        let s = screen(3, 20, 10, "Error error ERROR");
        // Smart case alone would make "error" insensitive and "Error" sensitive.
        let sensitive = run(&s, "error", true, 10).expect("search");
        assert_eq!(texts(&sensitive), ["error"]);
        let insensitive = run(&s, "Error", false, 10).expect("search");
        assert_eq!(texts(&insensitive), ["Error", "error", "ERROR"]);
        let sensitive_upper = run(&s, "Error", true, 10).expect("search");
        assert_eq!(texts(&sensitive_upper), ["Error"]);
    }

    #[test]
    fn the_cap_truncates() {
        let s = screen(3, 20, 10, "a a a a a");
        let r = run(&s, "a", true, 3).expect("search");
        assert_eq!(r.hits.len(), 3);
        assert!(r.truncated);
        // The newest three, in reading order.
        let cols: Vec<u16> = r.hits.iter().map(|h| h.start_col).collect();
        assert_eq!(cols, [4, 6, 8]);
        let exact = run(&s, "a", true, 5).expect("search");
        assert_eq!(exact.hits.len(), 5);
        assert!(!exact.truncated);
    }

    #[test]
    fn a_bad_regex_is_an_error_and_an_empty_query_finds_nothing() {
        let s = screen(3, 20, 10, "x");
        assert!(matches!(
            run(&s, "(", true, 10),
            Err(TerminalError::InvalidQuery(_))
        ));
        let r = run(&s, "", true, 10).expect("search");
        assert!(r.hits.is_empty() && !r.truncated);
    }

    #[test]
    fn no_match_is_an_empty_result() {
        let s = screen(3, 20, 10, "hello");
        let r = run(&s, "zzz", true, 10).expect("search");
        assert!(r.hits.is_empty());
        assert_eq!(r.total_lines, 3);
    }
}
