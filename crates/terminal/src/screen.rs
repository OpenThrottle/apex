//! The parsed screen beside each PTY (plan 01a2445b): an `alacritty_terminal` state machine fed
//! every byte the PTY prints, so the daemon holds a terminal's screen and scrollback, not just its
//! raw bytes.
//!
//! It only watches. A program's queries (device attributes, cursor position, colours) are answered
//! by the widget a client draws with, as before; were this screen to answer too, the program would
//! read every reply twice. So the event listener drops `PtyWrite` and every other request.
//!
//! Two things a snapshot needs are private to `alacritty_terminal`: the scrolling region, and the
//! primary screen while the alternate one is shown. A second, tiny parser ([`Observer`]) reads the
//! same bytes for them: it tracks the region, and finds where a program switches to the alternate
//! screen so the primary can be rendered just before it disappears.

use std::sync::{Arc, Mutex, PoisonError};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{
    Handler, NamedPrivateMode, PrivateMode, Processor, StdSyncHandler,
};

use crate::snapshot;

/// A size in rows and columns, as `alacritty_terminal` takes it.
#[derive(Debug, Clone, Copy)]
struct Size {
    rows: usize,
    cols: usize,
}

impl Size {
    fn new(rows: u16, cols: u16) -> Self {
        // A zero size would make `alacritty_terminal` index out of bounds; a PTY never has one.
        Self {
            rows: usize::from(rows.max(1)),
            cols: usize::from(cols.max(1)),
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// Keeps the title a program sets (OSC 0 and 2) and drops every other event: the screen only
/// watches (see the module docs).
#[derive(Debug, Clone, Default)]
pub(crate) struct Watcher {
    title: Arc<Mutex<Option<String>>>,
}

impl EventListener for Watcher {
    fn send_event(&self, event: Event) {
        let title = match event {
            // An empty title is a program clearing it.
            Event::Title(title) => Some(title).filter(|t| !t.is_empty()),
            Event::ResetTitle => None,
            _ => return,
        };
        *self.title.lock().unwrap_or_else(PoisonError::into_inner) = title;
    }
}

/// A scrolling region narrower than the screen, as DECSTBM numbers it (1-based, inclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Region {
    pub(crate) top: usize,
    pub(crate) bottom: usize,
}

/// Reads the same bytes as the [`Term`] for what it keeps private (see the module docs).
#[derive(Debug, Default)]
struct Observer {
    rows: usize,
    region: Option<Region>,
    /// Set when a sequence switching to the alternate screen completes.
    alt_requested: bool,
}

impl Handler for Observer {
    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        // As `alacritty_terminal` takes it: an empty region is ignored, a bottom past the screen
        // clamps, and the whole screen is no region.
        let bottom = bottom.unwrap_or(self.rows).min(self.rows);
        let top = top.max(1);
        if top >= bottom {
            return;
        }
        self.region = (top > 1 || bottom < self.rows).then_some(Region { top, bottom });
    }

    fn reset_state(&mut self) {
        self.region = None;
    }

    fn set_private_mode(&mut self, mode: PrivateMode) {
        if mode == PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor) {
            self.alt_requested = true;
        }
    }
}

/// One terminal's parsed screen and scrollback.
pub(crate) struct Screen {
    term: Term<Watcher>,
    parser: Processor<StdSyncHandler>,
    observer: Observer,
    observer_parser: Processor<StdSyncHandler>,
    /// The title the program last set; shared with the event listener.
    title: Arc<Mutex<Option<String>>>,
    /// The primary screen rendered as the program switched to the alternate one; `None` otherwise.
    primary: Option<String>,
}

impl Screen {
    /// An empty screen of `rows` by `cols` keeping up to `history` lines of scrollback.
    pub(crate) fn new(rows: u16, cols: u16, history: usize) -> Self {
        let config = Config {
            scrolling_history: history,
            ..Config::default()
        };
        let size = Size::new(rows, cols);
        let watcher = Watcher::default();
        Self {
            title: Arc::clone(&watcher.title),
            term: Term::new(config, &size, watcher),
            parser: Processor::new(),
            observer: Observer {
                rows: size.rows,
                ..Observer::default()
            },
            observer_parser: Processor::new(),
            primary: None,
        }
    }

    /// Parses output, in order. Escape sequences split across chunks are carried over.
    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        // The observer reads up to each `h`, the byte that ends a set-mode sequence, so a switch
        // to the alternate screen is found at the byte that makes it. The terminal is fed up to
        // just before that byte, the primary rendered, then the rest.
        let mut fed = 0;
        let mut read = 0;
        for end in bytes
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'h')
            .map(|(i, _)| i)
        {
            self.observer_parser
                .advance(&mut self.observer, &bytes[read..=end]);
            read = end + 1;
            if std::mem::take(&mut self.observer.alt_requested) {
                self.parser.advance(&mut self.term, &bytes[fed..end]);
                fed = end;
                if !self.term.mode().contains(TermMode::ALT_SCREEN) {
                    self.primary = Some(snapshot::render_primary(self.term.grid()));
                }
            }
        }
        self.observer_parser
            .advance(&mut self.observer, &bytes[read..]);
        self.parser.advance(&mut self.term, &bytes[fed..]);
        if !self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.primary = None;
        }
    }

    /// Resizes the grid; wrapped lines reflow as they do in Alacritty. Like it, this drops the
    /// scrolling region.
    pub(crate) fn resize(&mut self, rows: u16, cols: u16) {
        let size = Size::new(rows, cols);
        self.term.resize(size);
        self.observer.rows = size.rows;
        self.observer.region = None;
    }

    /// The title the program set with OSC 0 or 2; `None` before one, after a reset or an empty title.
    pub(crate) fn title(&self) -> Option<String> {
        self.title
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The scrolling region, when narrower than the screen.
    pub(crate) const fn region(&self) -> Option<Region> {
        self.observer.region
    }

    /// The primary screen under the alternate one, rendered when the program switched.
    pub(crate) fn primary_under_alt(&self) -> Option<&str> {
        self.primary.as_deref()
    }

    /// The snapshot a client attaches to: see [`snapshot`].
    pub(crate) fn snapshot(&self) -> Vec<u8> {
        snapshot::render(self)
    }

    /// The state machine, to read the grid from.
    pub(crate) const fn term(&self) -> &Term<Watcher> {
        &self.term
    }
}

impl std::fmt::Debug for Screen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let grid = self.term.grid();
        f.debug_struct("Screen")
            .field("rows", &grid.screen_lines())
            .field("cols", &grid.columns())
            .field("history", &grid.history_size())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::index::{Column, Line, Point};

    use super::*;

    /// The visible rows, trailing blanks trimmed.
    fn visible(screen: &Screen) -> Vec<String> {
        let grid = screen.term().grid();
        (0..grid.screen_lines())
            .map(|row| {
                let line = Line(i32::try_from(row).unwrap_or(i32::MAX));
                let text: String = (0..grid.columns())
                    .map(|c| grid[line][Column(c)].c)
                    .collect();
                text.trim_end().to_owned()
            })
            .collect()
    }

    fn cursor(screen: &Screen) -> Point {
        screen.term().grid().cursor.point
    }

    #[test]
    fn plain_text_lands_on_the_grid() {
        let mut s = Screen::new(3, 10, 100);
        s.feed(b"hello\r\nworld");
        assert_eq!(visible(&s), ["hello", "world", ""]);
        assert_eq!(cursor(&s), Point::new(Line(1), Column(5)));
    }

    #[test]
    fn escape_sequences_split_across_chunks_still_parse() {
        let mut s = Screen::new(2, 10, 100);
        s.feed(b"abc\x1b[");
        s.feed(b"2D");
        s.feed(b"X");
        assert_eq!(visible(&s), ["aXc", ""]);
    }

    #[test]
    fn output_past_the_screen_scrolls_into_history_up_to_the_cap() {
        let mut s = Screen::new(2, 10, 3);
        for i in 1..=10 {
            s.feed(format!("l{i}\r\n").as_bytes());
        }
        let grid = s.term().grid();
        assert_eq!(grid.history_size(), 3, "history is capped");
        assert_eq!(visible(&s), ["l10", ""]);
        assert_eq!(grid[Line(-1)][Column(0)].c, 'l');
        assert_eq!(grid[Line(-1)][Column(1)].c, '9');
    }

    #[test]
    fn resize_reflows_wrapped_lines() {
        let mut s = Screen::new(3, 4, 100);
        s.feed(b"abcdef");
        assert_eq!(visible(&s), ["abcd", "ef", ""]);
        s.resize(3, 8);
        assert_eq!(visible(&s)[0], "abcdef", "the wrapped line joins back up");
        s.resize(3, 3);
        // Narrower, it wraps again; the cursor's row stays put, so the first half moves up into
        // history.
        let grid = s.term().grid();
        let row = |line: i32| -> String {
            (0..grid.columns())
                .map(|c| grid[Line(line)][Column(c)].c)
                .collect()
        };
        assert_eq!((row(-1), row(0)), ("abc".to_owned(), "def".to_owned()));
    }

    #[test]
    fn queries_are_not_answered() {
        // Device attributes: the widget answers; a reply from here would reach the program twice.
        // Nothing to assert beyond not panicking and not changing the grid.
        let mut s = Screen::new(2, 10, 10);
        s.feed(b"\x1b[c\x1b[6n");
        assert_eq!(visible(&s), ["", ""]);
    }

    #[test]
    fn osc_0_and_osc_2_set_the_title() {
        let mut s = Screen::new(2, 10, 10);
        assert_eq!(s.title(), None);
        s.feed(b"\x1b]0;first\x07");
        assert_eq!(s.title().as_deref(), Some("first"));
        s.feed(b"\x1b]2;second\x1b\\");
        assert_eq!(s.title().as_deref(), Some("second"));
        // Split across chunks, and nothing reaches the grid.
        s.feed(b"\x1b]0;thi");
        s.feed(b"rd\x07");
        assert_eq!(s.title().as_deref(), Some("third"));
        assert_eq!(visible(&s), ["", ""]);
    }

    #[test]
    fn an_empty_title_clears_it() {
        let mut s = Screen::new(2, 10, 10);
        s.feed(b"\x1b]2;vim\x07");
        s.feed(b"\x1b]2;\x07");
        assert_eq!(s.title(), None);
    }

    #[test]
    fn a_reset_title_clears_it() {
        let mut s = Screen::new(2, 10, 10);
        // Push "no title", set one, pop: the program restores a title of none.
        s.feed(b"\x1b[22;0t\x1b]0;vim\x07");
        assert_eq!(s.title().as_deref(), Some("vim"));
        s.feed(b"\x1b[23;0t");
        assert_eq!(s.title(), None);
    }

    #[test]
    fn a_zero_size_is_clamped() {
        let mut s = Screen::new(0, 0, 10);
        s.feed(b"x");
        s.resize(0, 0);
    }
}
