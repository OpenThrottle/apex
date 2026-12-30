//! The parsed screen written back out as terminal output (plan 01a2445b): bytes that, fed to a
//! fresh terminal of the same size, rebuild the same scrollback, screen, cursor and modes.
//!
//! What a client attaches to instead of the raw scrollback. Its size follows the grid (at most
//! [`crate::Limits::max_lines`] lines of history plus the screen, with an SGR sequence only where
//! the attributes change), not how many bytes the program printed to draw it.
//!
//! Kept: characters (wide and zero-width too), colours and SGR attributes, hyperlinks (OSC 8),
//! wrapped lines, the alternate screen and the primary screen under it, the cursor (position,
//! pending wrap, current attributes, saved cursor, shape), the scrolling region, and the modes a
//! program sets (cursor keys, keypad, mouse reporting, focus, bracketed paste, autowrap, insert,
//! newline, origin, the kitty keyboard flags).
//!
//! Not kept: custom tab stops, a G0–G3 charset left selected (characters already drawn with it are
//! kept), and the title (plan 01a2445b's titles task carries it separately).

use std::fmt::Write as _;

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::vte::ansi::{Color, CursorShape, CursorStyle, NamedColor};

use crate::screen::{Region, Screen};

/// The SGR attributes a cell carries; [`Flags`] also holds layout bits that are not attributes.
const ATTRIBUTES: Flags = Flags::BOLD
    .union(Flags::DIM)
    .union(Flags::ITALIC)
    .union(Flags::ALL_UNDERLINES)
    .union(Flags::INVERSE)
    .union(Flags::HIDDEN)
    .union(Flags::STRIKEOUT);

/// The whole snapshot of `screen`.
pub(crate) fn render(screen: &Screen) -> Vec<u8> {
    let term = screen.term();
    let mode = *term.mode();
    let mut w = Writer::default();
    if mode.contains(TermMode::ALT_SCREEN) {
        // The primary screen as it was when the program switched away; then switch, as it did.
        if let Some(primary) = screen.primary_under_alt() {
            w.out.push_str(primary);
        }
        w.out.push_str("\x1b[?1049h\x1b[H");
        w.rows(term.grid(), false);
    } else {
        w.rows(term.grid(), true);
        // Without a region the cursor is placed from the last row written, so a client whose grid
        // has another height (a phone beside a Mac) has it on the same line of text. By its number,
        // the shell's next prompt would land on that many rows of output and erase them.
        w.at = screen.region().is_none().then(|| last_line(term.grid()));
    }
    w.saved_cursor(term.grid());
    let origin = screen.region().filter(|_| mode.contains(TermMode::ORIGIN));
    if let Some(Region { top, bottom }) = screen.region() {
        let _ = write!(w.out, "\x1b[{top};{bottom}r");
    }
    if origin.is_some() {
        w.out.push_str("\x1b[?6h");
    }
    w.cursor(term.grid(), origin.map_or(0, |r| r.top - 1));
    w.modes(mode);
    w.cursor_style(term.cursor_style());
    w.out.into_bytes()
}

/// The primary screen alone, cursor included: kept when a program switches to the alternate screen,
/// which hides it from the grid [`render`] reads.
pub(crate) fn render_primary(grid: &Grid<Cell>) -> String {
    let mut w = Writer::default();
    w.rows(grid, true);
    w.at = Some(last_line(grid));
    w.cursor(grid, 0);
    w.out
}

/// The screen's last line, which [`Writer::rows`] ends on.
fn last_line(grid: &Grid<Cell>) -> i32 {
    line(grid.screen_lines()).0 - 1
}

#[derive(Default)]
struct Writer {
    out: String,
    /// The attributes last written; `None` is the default (after `CSI 0 m`).
    pen: Option<Pen>,
    link: Option<Hyperlink>,
    /// The screen line the cursor is on, while it is moved by lines rather than to one's number.
    at: Option<i32>,
}

/// A cell's SGR attributes.
#[derive(Clone, PartialEq)]
struct Pen {
    fg: Color,
    bg: Color,
    flags: Flags,
    underline: Option<Color>,
}

impl Pen {
    fn of(cell: &Cell) -> Option<Self> {
        let pen = Self {
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags & ATTRIBUTES,
            underline: cell.underline_color(),
        };
        let default = pen.fg == Color::Named(NamedColor::Foreground)
            && pen.bg == Color::Named(NamedColor::Background)
            && pen.flags.is_empty()
            && pen.underline.is_none();
        (!default).then_some(pen)
    }
}

/// Whether a cell is what an erased cell is: nothing to write.
fn is_blank(cell: &Cell) -> bool {
    cell.c == ' ' && Pen::of(cell).is_none() && cell.extra.is_none()
}

fn line(row: usize) -> Line {
    Line(i32::try_from(row).unwrap_or(i32::MAX))
}

impl Writer {
    /// Every row (history first, when asked), oldest first, one line each; a wrapped row runs into
    /// the next as it did. From the top-left of an empty screen this leaves the same lines on the
    /// screen and in history.
    fn rows(&mut self, grid: &Grid<Cell>, history: bool) {
        let top = if history {
            -i32::try_from(grid.history_size()).unwrap_or(0)
        } else {
            0
        };
        let bottom = line(grid.screen_lines());
        let mut continued = false;
        let mut first = true;
        let mut l = Line(top);
        while l < bottom {
            if !first && !continued {
                // Reset first: a newline that scrolls fills the new line with the current colour.
                self.set_pen(None);
                self.set_link(None);
                self.out.push_str("\r\n");
            }
            first = false;
            continued = self.row(grid, l, continued);
            l += 1;
        }
        self.set_link(None);
    }

    /// One row; returns whether it wraps into the next. `continued`: the previous row wrapped into
    /// this one, which must then print at least one cell for the wrap to happen at all.
    fn row(&mut self, grid: &Grid<Cell>, l: Line, continued: bool) -> bool {
        let cols = grid.columns();
        let row = &grid[l];
        let wraps = row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        let end = if wraps {
            cols
        } else {
            let used = (0..cols)
                .rev()
                .find(|c| !is_blank(&row[Column(*c)]))
                .map_or(0, |c| c + 1);
            used.max(usize::from(continued))
        };
        for c in 0..end {
            let cell = &row[Column(c)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                // Written by the wide character before it, or by the wrap of the one after it.
                continue;
            }
            self.cell(cell, c);
        }
        wraps
    }

    fn cell(&mut self, cell: &Cell, col: usize) {
        self.set_pen(Pen::of(cell));
        self.set_link(cell.hyperlink());
        if cell.c == '\t' {
            // A tab marks the cell it started on and skips the rest; come back to the next column
            // so the cells after it are written where they are.
            let _ = write!(self.out, "\t\x1b[{}G", col + 2);
        } else {
            self.out.push(cell.c);
        }
        if let Some(zerowidth) = cell.zerowidth() {
            self.out.extend(zerowidth);
        }
    }

    fn saved_cursor(&mut self, grid: &Grid<Cell>) {
        let saved = &grid.saved_cursor;
        if saved.point == Default::default() && saved.template == Cell::default() {
            return;
        }
        self.goto(saved.point.line.0, saved.point.column.0);
        self.set_pen(Pen::of(&saved.template));
        self.out.push_str("\x1b7");
    }

    /// The cursor where it is, pending wrap included, then the attributes the next output gets.
    /// `top`: the line positions count from (the scrolling region's, in origin mode).
    fn cursor(&mut self, grid: &Grid<Cell>, top: usize) {
        let cursor = &grid.cursor;
        let at = cursor.point;
        let rel = at.line.0 - i32::try_from(top).unwrap_or(0);
        if cursor.input_needs_wrap {
            // Rewriting the last cell leaves the cursor past it, as the program left it.
            let mut col = at.column.0;
            if col > 0
                && grid[at.line][Column(col)]
                    .flags
                    .contains(Flags::WIDE_CHAR_SPACER)
            {
                col -= 1;
            }
            self.goto(rel, col);
            let cell = &grid[at.line][Column(col)];
            self.cell(cell, col);
            self.set_link(None);
        } else {
            self.goto(rel, at.column.0);
        }
        self.set_pen(Pen::of(&cursor.template));
        self.set_link(cursor.template.hyperlink());
    }

    fn goto(&mut self, line: i32, col: usize) {
        let _ = match self.at.replace(line) {
            Some(at) if at > line => write!(self.out, "\x1b[{}A\x1b[{}G", at - line, col + 1),
            Some(at) if at < line => write!(self.out, "\x1b[{}B\x1b[{}G", line - at, col + 1),
            Some(_) => write!(self.out, "\x1b[{}G", col + 1),
            None => {
                self.at = None;
                write!(self.out, "\x1b[{};{}H", line + 1, col + 1)
            }
        };
    }

    fn modes(&mut self, mode: TermMode) {
        let private = [
            (TermMode::APP_CURSOR, 1, true),
            (TermMode::LINE_WRAP, 7, false),
            (TermMode::SHOW_CURSOR, 25, false),
            (TermMode::MOUSE_REPORT_CLICK, 1000, true),
            (TermMode::MOUSE_DRAG, 1002, true),
            (TermMode::MOUSE_MOTION, 1003, true),
            (TermMode::FOCUS_IN_OUT, 1004, true),
            (TermMode::UTF8_MOUSE, 1005, true),
            (TermMode::SGR_MOUSE, 1006, true),
            (TermMode::ALTERNATE_SCROLL, 1007, false),
            (TermMode::BRACKETED_PASTE, 2004, true),
        ];
        // Each mode is written only when it differs from a fresh terminal's: `on` modes when set,
        // the others (on by default) when cleared.
        for (flag, code, on) in private {
            match (mode.contains(flag), on) {
                (true, true) => {
                    let _ = write!(self.out, "\x1b[?{code}h");
                }
                (false, false) => {
                    let _ = write!(self.out, "\x1b[?{code}l");
                }
                _ => {}
            }
        }
        if mode.contains(TermMode::INSERT) {
            self.out.push_str("\x1b[4h");
        }
        if mode.contains(TermMode::LINE_FEED_NEW_LINE) {
            self.out.push_str("\x1b[20h");
        }
        if mode.contains(TermMode::APP_KEYPAD) {
            self.out.push_str("\x1b=");
        }
        let kitty = [
            TermMode::DISAMBIGUATE_ESC_CODES,
            TermMode::REPORT_EVENT_TYPES,
            TermMode::REPORT_ALTERNATE_KEYS,
            TermMode::REPORT_ALL_KEYS_AS_ESC,
            TermMode::REPORT_ASSOCIATED_TEXT,
        ]
        .iter()
        .enumerate()
        .filter(|(_, flag)| mode.contains(**flag))
        .fold(0u8, |bits, (i, _)| bits | (1 << i));
        if kitty != 0 {
            let _ = write!(self.out, "\x1b[={kitty};1u");
        }
    }

    fn cursor_style(&mut self, style: CursorStyle) {
        if style == CursorStyle::default() {
            return;
        }
        let code = match style.shape {
            CursorShape::Block | CursorShape::HollowBlock | CursorShape::Hidden => 2,
            CursorShape::Underline => 4,
            CursorShape::Beam => 6,
        } - u8::from(style.blinking);
        let _ = write!(self.out, "\x1b[{code} q");
    }

    fn set_pen(&mut self, pen: Option<Pen>) {
        if self.pen == pen {
            return;
        }
        self.out.push_str("\x1b[0");
        if let Some(p) = &pen {
            let f = p.flags;
            for (flag, code) in [
                (Flags::BOLD, "1"),
                (Flags::DIM, "2"),
                (Flags::ITALIC, "3"),
                (Flags::INVERSE, "7"),
                (Flags::HIDDEN, "8"),
                (Flags::STRIKEOUT, "9"),
            ] {
                if f.contains(flag) {
                    self.out.push(';');
                    self.out.push_str(code);
                }
            }
            let underline = [
                (Flags::UNDERLINE, "4"),
                (Flags::DOUBLE_UNDERLINE, "4:2"),
                (Flags::UNDERCURL, "4:3"),
                (Flags::DOTTED_UNDERLINE, "4:4"),
                (Flags::DASHED_UNDERLINE, "4:5"),
            ];
            if let Some((_, code)) = underline.iter().find(|(flag, _)| f.contains(*flag)) {
                self.out.push(';');
                self.out.push_str(code);
            }
            color(&mut self.out, p.fg, Layer::Fg);
            color(&mut self.out, p.bg, Layer::Bg);
            if let Some(u) = p.underline {
                color(&mut self.out, u, Layer::Underline);
            }
        }
        self.out.push('m');
        self.pen = pen;
    }

    fn set_link(&mut self, link: Option<Hyperlink>) {
        if self.link == link {
            return;
        }
        match &link {
            Some(l) => {
                let _ = write!(self.out, "\x1b]8;id={};{}\x1b\\", l.id(), l.uri());
            }
            None => self.out.push_str("\x1b]8;;\x1b\\"),
        }
        self.link = link;
    }
}

#[derive(Clone, Copy)]
enum Layer {
    Fg,
    Bg,
    Underline,
}

/// Appends `;<sgr>` for a colour; the layer's default appends nothing.
fn color(out: &mut String, color: Color, layer: Layer) {
    let (base, bright, extended) = match layer {
        Layer::Fg => (30, 90, 38),
        Layer::Bg => (40, 100, 48),
        Layer::Underline => (0, 0, 58),
    };
    match color {
        Color::Named(named) => {
            let index = named as usize;
            match layer {
                _ if index >= 256 => {}
                // An underline colour has no short form.
                Layer::Underline => {
                    let _ = write!(out, ";{extended};5;{index}");
                }
                _ if index < 8 => {
                    let _ = write!(out, ";{}", base + index);
                }
                _ => {
                    let _ = write!(out, ";{}", bright + index - 8);
                }
            }
        }
        Color::Indexed(i) => {
            let _ = write!(out, ";{extended};5;{i}");
        }
        Color::Spec(rgb) => {
            let _ = write!(out, ";{extended};2;{};{};{}", rgb.r, rgb.g, rgb.b);
        }
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line};

    use super::*;

    const ROWS: u16 = 6;
    const COLS: u16 = 12;

    fn screen(bytes: &[u8]) -> Screen {
        let mut s = Screen::new(ROWS, COLS, 50);
        s.feed(bytes);
        s
    }

    /// Everything a replay must reproduce, as comparable values.
    fn state(s: &Screen) -> String {
        let term = s.term();
        let grid = term.grid();
        let mut out = String::new();
        let top = -i32::try_from(grid.history_size()).unwrap_or(0);
        for l in top..i32::from(ROWS) {
            for c in 0..grid.columns() {
                let cell = &grid[Line(l)][Column(c)];
                let _ = write!(out, "{cell:?}");
            }
            out.push('\n');
        }
        let cursor = &grid.cursor;
        let _ = write!(
            out,
            "cursor {:?} wrap {} template {:?}\nsaved {:?} {:?}\nmode {:?}\nstyle {:?}",
            cursor.point,
            cursor.input_needs_wrap,
            cursor.template,
            grid.saved_cursor.point,
            grid.saved_cursor.template,
            term.mode(),
            term.cursor_style(),
        );
        out
    }

    /// Replays the snapshot of `bytes`, then feeds `after` to both: they must match all along.
    fn round_trip(bytes: &[u8], after: &[u8]) {
        let mut original = screen(bytes);
        let snapshot = render(&original);
        let mut replay = screen(&snapshot);
        assert_eq!(
            state(&replay),
            state(&original),
            "replay differs; snapshot {:?}",
            String::from_utf8_lossy(&snapshot)
        );
        original.feed(after);
        replay.feed(after);
        assert_eq!(
            state(&replay),
            state(&original),
            "continuation differs; snapshot {:?}",
            String::from_utf8_lossy(&snapshot)
        );
    }

    #[test]
    fn plain_lines_and_history() {
        let mut bytes = Vec::new();
        for i in 0..20 {
            bytes.extend(format!("line {i}\r\n").as_bytes());
        }
        bytes.extend(b"$ ");
        round_trip(&bytes, b"ls\r\nmore\r\n");
    }

    #[test]
    fn colours_and_attributes() {
        round_trip(
            b"\x1b[1;31mbold red\x1b[0m \x1b[4:3;58;2;1;2;3mcurl\x1b[0m\r\n\
              \x1b[38;5;200;48;2;10;20;30mrgb\x1b[2;3;7;9mall\x1b[0m\r\n\
              \x1b[44m   \x1b[K\x1b[0mbg\r\n\x1b[92;101mbright\x1b[4:2mdbl",
            b"tail\x1b[0mreset",
        );
    }

    #[test]
    fn wrapped_lines_wide_and_zero_width_characters() {
        round_trip(
            "abcdefghijklmnopq\r\n界界界界界界x\r\ne\u{301}\u{301}x\r\n0123456789ab\r\n".as_bytes(),
            b"zz",
        );
    }

    #[test]
    fn a_wide_character_that_did_not_fit_wraps_with_its_spacer() {
        round_trip("0123456789a界b".as_bytes(), b"c");
    }

    #[test]
    fn pending_wrap_at_the_end_of_a_line() {
        round_trip(b"\x1b[33m012345678901", b"next");
    }

    #[test]
    fn tabs() {
        round_trip(b"a\tb\tc\r\n\tx", b"\ty");
    }

    #[test]
    fn hyperlinks() {
        round_trip(
            b"see \x1b]8;id=a;https://example.com\x1b\\here\x1b]8;;\x1b\\ ok\r\n\x1b]8;;https://x.y\x1b\\open",
            b" more\x1b]8;;\x1b\\",
        );
    }

    #[test]
    fn modes_and_cursor_style() {
        round_trip(
            b"\x1b[?1h\x1b=\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[?1004h\x1b[?25l\x1b[?7l\x1b[4h\x1b[5 q\x1b[=5;1uhi",
            b"\x1b[?25h0123456789abcdef",
        );
    }

    #[test]
    fn saved_cursor() {
        round_trip(b"ab\x1b[32m\x1b7\x1b[0m\x1b[4;5Hxy", b"\x1b8restored");
    }

    #[test]
    fn scrolling_region_and_origin_mode() {
        // A region of rows 2–4: output past its bottom scrolls only those rows.
        round_trip(
            b"top\x1b[6;1Hbottom\x1b[2;4r\x1b[4;1Hr1\r\nr2\r\nr3",
            b"\r\nr4\r\nr5\x1b[?6h\x1b[1;1Horigin",
        );
    }

    #[test]
    fn alternate_screen_keeps_the_primary_under_it() {
        let mut bytes = Vec::new();
        for i in 0..10 {
            bytes.extend(format!("shell {i}\r\n").as_bytes());
        }
        bytes.extend(b"$ vim");
        // A full-screen program: alternate screen, a region, drawn by position, a status line.
        bytes.extend(b"\x1b[?1049h\x1b[?1h\x1b=\x1b[H\x1b[2J\x1b[1;5r~\r\n~\r\n~\x1b[6;1H\x1b[7m-- INSERT --\x1b[0m\x1b[2;3Hx");
        // Leaving it brings the primary back where it was.
        round_trip(&bytes, b"yz\x1b[r\x1b[?1049l\x1b[?1l\x1b>\r\n$ ");
    }

    #[test]
    fn a_client_of_another_height_has_the_cursor_on_the_same_line_of_text() {
        let mut shell = Screen::new(6, 20, 100);
        for n in 1..=20 {
            shell.feed(format!("line {n}\r\n").as_bytes());
        }
        shell.feed(b"$ ");
        for rows in [4, 6, 12] {
            let mut client = Screen::new(rows, 20, 100);
            client.feed(&render(&shell));
            // A shell redraws its prompt by erasing from the cursor's line down.
            client.feed(b"\r\x1b[J$ ls");
            let grid = client.term().grid();
            let text = |up: i32| -> String {
                let l = Line(grid.cursor.point.line.0 - up);
                (0..20).map(|c| grid[l][Column(c)].c).collect()
            };
            assert_eq!(text(0).trim_end(), "$ ls", "{rows} rows");
            assert_eq!(text(1).trim_end(), "line 20", "{rows} rows");
        }
    }

    #[test]
    fn a_snapshot_is_bounded_by_the_grid_not_the_output() {
        // 8 MiB of redraws of the same few lines leaves a snapshot the size of the screen.
        let frame = b"\x1b[H\x1b[31mframe\x1b[0m 0123456789\r\nmore\r\n";
        let mut s = Screen::new(ROWS, COLS, 50);
        for _ in 0..(8 * 1024 * 1024 / frame.len()) {
            s.feed(frame);
        }
        let snapshot = render(&s);
        assert!(snapshot.len() < 1024, "{} bytes", snapshot.len());
    }

    /// Plan 01a2445b's re-measure of plan 74423800 decision 14(c): what a tab switch hands the
    /// widget after 8 MiB of output, and what rendering it costs the daemon. Run with
    /// `cargo nextest run -p ot-terminal --release --run-ignored only measure_`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn measure_a_snapshot_after_8_mib_of_output() {
        let line = "\x1b[1;34mdrwxr-xr-x\x1b[0m  12 staff  384 Dec  6 15:47 \x1b[32mcrates/terminal/src\x1b[0m some more text to make it wide enough\r\n";
        let mut s = Screen::new(50, 200, 5_000);
        let mut fed = 0;
        let feed_start = std::time::Instant::now();
        while fed < 8 * 1024 * 1024 {
            s.feed(line.as_bytes());
            fed += line.len();
        }
        let feeding = feed_start.elapsed();
        let start = std::time::Instant::now();
        let snapshot = render(&s);
        let rendering = start.elapsed();
        let mut replay = Screen::new(50, 200, 5_000);
        let start = std::time::Instant::now();
        replay.feed(&snapshot);
        let replaying = start.elapsed();
        println!(
            "fed {fed} bytes in {feeding:?}; snapshot {} bytes rendered in {rendering:?}, parsed again in {replaying:?}",
            snapshot.len()
        );
    }

    #[test]
    fn an_empty_screen_renders_almost_nothing() {
        let s = Screen::new(ROWS, COLS, 50);
        assert_eq!(
            String::from_utf8_lossy(&render(&s)),
            "\r\n\r\n\r\n\r\n\r\n\x1b[5A\x1b[1G"
        );
    }
}
