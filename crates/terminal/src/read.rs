//! A terminal's text as an agent or a script reads it (plan 01a2445b): the visible rows, and
//! optionally the last lines of history above them, as plain text.
//!
//! No escape codes survive: only the characters of the cells, a wide character once, trailing blanks
//! trimmed from every row. Rows stay rows: a line the program wrapped at the right edge is *not*
//! joined to the next one, but [`ScreenText::wrapped`] marks it, so a reader can rejoin it (join
//! row `i` and `i + 1` with no separator when `wrapped[i]`). An alternate-screen program (vim, htop)
//! owns the whole terminal while it runs: only its screen exists, with no history, and
//! [`ScreenText::alt_screen`] says so.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Line;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;

use crate::screen::Screen;
use crate::search::row_text;

/// What [`read`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScreenText {
    /// The history lines asked for (oldest first), then every visible row top to bottom.
    pub lines: Vec<String>,
    /// Parallel to `lines`: the line was soft-wrapped, so the next line continues it.
    pub wrapped: Vec<bool>,
    /// The screen's height in rows; the last `rows` entries of `lines` are the visible ones.
    pub rows: u16,
    /// The screen's width in columns.
    pub cols: u16,
    /// The cursor's row on the screen, `0` at the top (it is `lines[scrollback_lines + cursor_row]`).
    pub cursor_row: u16,
    /// The cursor's cell column, `0` at the left.
    pub cursor_col: u16,
    /// How many history lines `lines` starts with: the number asked for, capped at what is kept.
    pub scrollback_lines: u32,
    /// An alternate-screen program is showing: `lines` is its screen alone.
    pub alt_screen: bool,
}

/// Reads the visible rows and the last `scrollback` lines of history above them.
pub(crate) fn read(screen: &Screen, scrollback: usize) -> ScreenText {
    let term = screen.term();
    let grid = term.grid();
    let history = scrollback.min(grid.history_size());
    let screen_lines = grid.screen_lines();
    let first = -i32::try_from(history).unwrap_or(i32::MAX);
    let last = i32::try_from(screen_lines).unwrap_or(i32::MAX);
    let mut lines = Vec::new();
    let mut wrapped = Vec::new();
    for line in first..last {
        let line = Line(line);
        lines.push(row_text(screen, line));
        wrapped.push(
            grid[line][grid.last_column()]
                .flags
                .contains(Flags::WRAPLINE),
        );
    }
    let cursor = grid.cursor.point;
    ScreenText {
        lines,
        wrapped,
        rows: u16::try_from(screen_lines).unwrap_or(u16::MAX),
        cols: u16::try_from(grid.columns()).unwrap_or(u16::MAX),
        cursor_row: u16::try_from(cursor.line.0.max(0)).unwrap_or(u16::MAX),
        cursor_col: u16::try_from(cursor.column.0).unwrap_or(u16::MAX),
        scrollback_lines: u32::try_from(history).unwrap_or(u32::MAX),
        alt_screen: term.mode().contains(TermMode::ALT_SCREEN),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(rows: u16, cols: u16, output: &str) -> Screen {
        let mut screen = Screen::new(rows, cols, 100);
        screen.feed(output.as_bytes());
        screen
    }

    #[test]
    fn reads_the_visible_rows_without_trailing_blanks() {
        let s = screen(3, 12, "hello   \r\n\x1b[1;31mred\x1b[0m");
        let t = read(&s, 0);
        assert_eq!(t.lines, ["hello", "red", ""]);
        assert_eq!((t.rows, t.cols), (3, 12));
        assert_eq!((t.cursor_row, t.cursor_col), (1, 3));
        assert_eq!(t.scrollback_lines, 0);
        assert!(!t.alt_screen);
        assert_eq!(t.wrapped, [false, false, false]);
    }

    #[test]
    fn scrollback_is_the_last_n_lines_capped_at_what_is_kept() {
        // Six lines on a 3-row screen: l1, l2, l3 are history.
        let s = screen(3, 12, "l1\r\nl2\r\nl3\r\nl4\r\nl5\r\nl6");
        assert_eq!(read(&s, 0).lines, ["l4", "l5", "l6"]);
        let two = read(&s, 2);
        assert_eq!(two.lines, ["l2", "l3", "l4", "l5", "l6"]);
        assert_eq!(two.scrollback_lines, 2);
        // The cursor is on the last screen row, whatever was asked for.
        assert_eq!(two.cursor_row, 2);
        let all = read(&s, 1_000);
        assert_eq!(all.lines.len(), 6);
        assert_eq!(all.scrollback_lines, 3);
        assert_eq!(all.lines[0], "l1");
    }

    #[test]
    fn a_wrapped_line_stays_two_rows_marked_wrapped() {
        let s = screen(3, 10, "0123456789abcd\r\nnext");
        let t = read(&s, 0);
        assert_eq!(t.lines, ["0123456789", "abcd", "next"]);
        assert_eq!(t.wrapped, [true, false, false]);
    }

    #[test]
    fn wide_characters_count_once() {
        let s = screen(2, 10, "a\u{4f60}\u{597d}b");
        let t = read(&s, 0);
        assert_eq!(t.lines[0], "a\u{4f60}\u{597d}b");
        assert_eq!(t.cursor_col, 6);
    }

    #[test]
    fn an_alternate_screen_program_has_only_its_screen() {
        let mut s = screen(
            3,
            12,
            "one\r\ntwo\r\nthree\r\nfour\r\n\x1b[?1049h\x1b[2;3Hvim",
        );
        let t = read(&s, 50);
        assert!(t.alt_screen);
        assert_eq!(t.scrollback_lines, 0);
        assert_eq!(t.lines, ["", "  vim", ""]);
        // Back on the primary screen, its history is readable again.
        s.feed(b"\x1b[?1049l");
        let t = read(&s, 50);
        assert!(!t.alt_screen);
        assert_eq!(t.scrollback_lines, 2);
        assert_eq!(t.lines[0], "one");
    }
}
