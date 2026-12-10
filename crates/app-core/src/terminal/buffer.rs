//! A terminal's bytes on the client: a bounded buffer that keeps its newest bytes, and the shared
//! registry a UI reads them from.
//!
//! The view carries only where the buffer stands (`epoch`, `start`, `end`), never the bytes: a
//! terminal can hold megabytes and a view is rebuilt every frame. A UI that draws a terminal
//! (xterm.js, SwiftTerm) remembers the `epoch` and `end` it last fed and asks
//! [`TerminalBuffers::read`] for what came after.
//!
//! A daemon that parses its terminals (plan 01a2445b) sends a snapshot rendered from the screen,
//! not the bytes the program printed, with `end`: how many bytes it had printed. The buffer keeps
//! that count as [`ByteBuffer::printed`], adding every chunk after it. So a snapshot sent again
//! (attaching a tab again, a client that fell behind) whose `end` is exactly what the buffer has
//! seen changes nothing: the `epoch` stays and a widget keeps what it drew. Any other replaces the
//! buffer, a new `epoch`, and a widget redraws from the snapshot, whose size follows the screen.
//!
//! An older daemon sends its raw scrollback with `start`, the offset of its first byte in everything
//! the terminal printed (plan a80e5bd0). Offsets in the buffer are then the daemon's, a snapshot
//! that lines up with the bytes held adds only what follows them, and one that does not replaces
//! the buffer.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The most bytes one terminal's buffer keeps; older bytes are dropped from the front. Room for a
/// rendered snapshot of a full history (plan 01a2445b) and the output after it; a widget that must
/// start over is given far less ([`WIDGET_BYTES`]), and the daemon can always send a fresh snapshot.
pub const BUFFER_CAP: usize = 4 * 1024 * 1024;

/// How many lines a widget that draws a terminal from nothing is given: what its scrollback holds
/// (xterm.js is set to 5,000; SwiftTerm keeps fewer and drops the rest as it goes).
pub const WIDGET_LINES: usize = 5_000;

/// And at most this many bytes of them: a widget wraps a long line onto many rows, and its 5,000
/// rows hold far less than 5,000 lines of it. Of the [`BUFFER_CAP`] a buffer can hold, a widget
/// that starts over takes the newest megabyte, from a line start.
pub const WIDGET_BYTES: usize = 1024 * 1024;

/// What a UI reads: bytes of one terminal from an offset.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalBytes {
    /// Which version of the terminal's contents these bytes belong to: it changes when a snapshot
    /// replaces the buffer.
    pub epoch: u64,
    /// The offset of `bytes[0]`.
    pub from: u64,
    /// The offset after the last byte: ask from here next time.
    pub end: u64,
    /// The UI's `epoch` was not this one, or the bytes it asked for were already dropped: clear the
    /// terminal, then draw `bytes`. They run from the buffer's start, or from the line that starts
    /// the newest [`WIDGET_LINES`] lines and [`WIDGET_BYTES`] bytes when that is later (see
    /// [`tail_start`]): `from` says where.
    pub reset: bool,
    pub bytes: Vec<u8>,
}

/// The bytes of one terminal, capped.
#[derive(Debug)]
pub struct ByteBuffer {
    cap: usize,
    epoch: u64,
    /// The offset of the first byte held.
    start: u64,
    data: VecDeque<u8>,
    /// How many bytes the terminal has printed, as far as the buffer has seen; `None` when the
    /// daemon never said.
    printed: Option<u64>,
}

impl ByteBuffer {
    #[must_use]
    pub const fn new(cap: usize) -> Self {
        Self {
            cap,
            epoch: 0,
            start: 0,
            data: VecDeque::new(),
            printed: None,
        }
    }

    /// Replace everything held with `bytes`, which begin at offset `start`, and start a new epoch.
    pub fn replace(&mut self, start: u64, bytes: &[u8]) {
        self.epoch += 1;
        self.start = start;
        self.data.clear();
        // A replacement says nothing about how much was printed: the caller sets that.
        self.printed = None;
        self.append(bytes);
    }

    /// The daemon's snapshot.
    ///
    /// With `end` (a rendered snapshot, plan 01a2445b): when the buffer holds something and has
    /// seen exactly `end` bytes, nothing changes; otherwise `bytes` replace it, from offset 0.
    ///
    /// With `start` (raw bytes beginning at offset `start`: a catch-up after `from`, or an older
    /// daemon's scrollback): when they reach what the buffer has seen ([`Self::printed`] is
    /// between `start` and their end) only the bytes after it are added and the epoch stays;
    /// anything else replaces the buffer, from offset `start`. With neither, they replace it.
    ///
    /// An empty buffer is always replaced, so the first snapshot is a new epoch and a widget that
    /// mounted before it starts over.
    pub fn snapshot(&mut self, start: Option<u64>, end: Option<u64>, bytes: &[u8]) {
        if let Some(start) = start {
            // Raw bytes: they line up when they reach what the buffer has seen. Seen is counted
            // in the daemon's offsets either way: an older daemon's raw snapshots set the
            // buffer's own offsets to them, and a rendered one sets `printed`.
            if let Some(seen) = self.printed
                && !self.data.is_empty()
                && start <= seen
                && start + bytes.len() as u64 >= seen
            {
                let known = usize::try_from(seen - start).unwrap_or(usize::MAX);
                self.append(&bytes[known..]);
            } else {
                self.replace(start, bytes);
                self.printed = Some(start + bytes.len() as u64);
            }
        } else if let Some(printed) = end {
            if self.data.is_empty() || self.printed != Some(printed) {
                self.replace(0, bytes);
                self.printed = Some(printed);
            }
        } else {
            self.replace(0, bytes);
        }
    }

    /// The daemon cleared the terminal (`terminals.clear`) and sent the cleared screen: `bytes`
    /// replace the buffer whatever it holds, a new epoch, so every widget redraws from them. The
    /// daemon's `end` does not move on a clear, so [`Self::snapshot`] would keep the old bytes.
    /// `printed` follows `end` (or the raw bytes' end), and a later snapshot at it keeps the epoch.
    pub fn cleared(&mut self, start: Option<u64>, end: Option<u64>, bytes: &[u8]) {
        let from = start.unwrap_or(0);
        self.replace(from, bytes);
        self.printed = end.or_else(|| start.map(|start| start + bytes.len() as u64));
    }

    /// How many bytes the terminal has printed, as far as the buffer has seen: what a rendered
    /// snapshot's `end` is compared with. `None` when the daemon never said.
    #[must_use]
    pub const fn printed(&self) -> Option<u64> {
        self.printed
    }

    /// Add bytes after the ones held, dropping the oldest past the cap.
    pub fn append(&mut self, bytes: &[u8]) {
        if let Some(printed) = &mut self.printed {
            *printed += bytes.len() as u64;
        }
        // Only the newest `cap` bytes of a longer chunk can stay.
        let skipped = bytes.len().saturating_sub(self.cap);
        let bytes = &bytes[skipped..];
        let over = (self.data.len() + bytes.len()).saturating_sub(self.cap);
        self.data.drain(..over);
        self.start += (over + skipped) as u64;
        self.data.extend(bytes);
    }

    /// Forget the contents (a terminal nobody follows any more).
    pub fn clear(&mut self) {
        self.replace(0, &[]);
        self.printed = None;
    }

    #[must_use]
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    #[must_use]
    pub const fn start(&self) -> u64 {
        self.start
    }

    #[must_use]
    pub fn end(&self) -> u64 {
        self.start + self.data.len() as u64
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.data.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// The bytes after offset `from`, for a reader that last saw `epoch`. A reader that must start
    /// over is given the newest [`WIDGET_LINES`] lines, not all of the buffer.
    #[must_use]
    pub fn read(&mut self, epoch: u64, from: u64) -> TerminalBytes {
        let reset = epoch != self.epoch || from < self.start;
        let data = self.data.make_contiguous();
        let skip = if reset {
            tail_start(data, WIDGET_LINES, WIDGET_BYTES)
        } else {
            usize::try_from(from - self.start)
                .unwrap_or(usize::MAX)
                .min(data.len())
        };
        TerminalBytes {
            epoch: self.epoch,
            from: self.start + skip as u64,
            end: self.start + data.len() as u64,
            reset,
            bytes: data[skip..].to_vec(),
        }
    }
}

/// Where in `data` a widget that starts from nothing should begin: just after the newline that
/// leaves it `lines` whole lines (and any partial last line) of at most `bytes` bytes, so that it
/// never starts inside a UTF-8 character or an escape sequence. `0` when `data` is no longer than
/// that. A last line longer than `bytes` is given whole: there is no safe place to cut it.
///
/// A terminal in the alternate screen (vim, less, htop: `ESC [ ? 1049 h`, also 1047 and 47) draws
/// onto a screen of its own, and a widget that never saw it start would draw it over the normal
/// one. So when the cut falls after the last switch to the alternate screen, the cut moves back to
/// that switch and the widget is given the whole session. Colours and modes set by lines before the
/// cut are not carried over: a prompt resets them, and a full-screen app sets its own on redraw.
fn tail_start(data: &[u8], lines: usize, bytes: usize) -> usize {
    let mut seen = 0;
    let by_lines = data
        .iter()
        .rposition(|&b| {
            seen += usize::from(b == b'\n');
            seen > lines
        })
        .map_or(0, |newline| newline + 1);
    // Past the byte budget: the first line start at or after its start, else the last line's start.
    let by_bytes = if data.len() <= bytes {
        0
    } else {
        let budget = data.len() - bytes;
        data[budget..]
            .iter()
            .position(|&b| b == b'\n')
            .map(|newline| budget + newline + 1)
            .or_else(|| {
                data.iter()
                    .rposition(|&b| b == b'\n')
                    .map(|newline| newline + 1)
            })
            .unwrap_or(0)
    };
    let cut = by_lines.max(by_bytes);
    if cut == 0 {
        return 0;
    }
    match last_alt_switch(&data[..cut]) {
        Some((at, true)) => at,
        _ => cut,
    }
}

/// The last switch to (`true`) or from (`false`) the alternate screen in `data`, and where it is.
fn last_alt_switch(data: &[u8]) -> Option<(usize, bool)> {
    let mut end = data.len();
    while let Some(at) = data[..end].iter().rposition(|&b| b == 0x1b) {
        if let Some(rest) = data[at..].strip_prefix(b"\x1b[?") {
            let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
            if matches!(&rest[..digits], b"1049" | b"1047" | b"47") {
                match rest.get(digits) {
                    Some(b'h') => return Some((at, true)),
                    Some(b'l') => return Some((at, false)),
                    _ => {}
                }
            }
        }
        end = at;
    }
    None
}

/// A buffer shared between a terminal's view model and the UI's reads.
pub type SharedBuffer = Arc<Mutex<ByteBuffer>>;

/// Every terminal's buffer by terminal id. The driver and the app share one; a UI reads through
/// `Controller::terminal_bytes`.
#[derive(Debug, Default)]
pub struct TerminalBuffers {
    buffers: Mutex<HashMap<String, SharedBuffer>>,
}

impl TerminalBuffers {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn map(&self) -> MutexGuard<'_, HashMap<String, SharedBuffer>> {
        self.buffers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The buffer of terminal `id`, made when there is none.
    pub(crate) fn open(&self, id: &str) -> SharedBuffer {
        Arc::clone(
            self.map()
                .entry(id.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(ByteBuffer::new(BUFFER_CAP)))),
        )
    }

    /// Forget terminal `id`'s buffer.
    pub(crate) fn close(&self, id: &str) {
        self.map().remove(id);
    }

    /// The bytes of terminal `id` after offset `from`, for a reader that last saw `epoch`; `None`
    /// for a terminal the app does not know.
    #[must_use]
    pub fn read(&self, id: &str, epoch: u64, from: u64) -> Option<TerminalBytes> {
        let buffer = Arc::clone(self.map().get(id)?);
        let mut buffer = buffer.lock().unwrap_or_else(PoisonError::into_inner);
        Some(buffer.read(epoch, from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buffer_keeps_its_newest_bytes_and_counts_offsets_from_the_start() {
        let mut buffer = ByteBuffer::new(8);
        buffer.append(b"abcdef");
        assert_eq!((buffer.start(), buffer.end()), (0, 6));
        buffer.append(b"ghij");
        assert_eq!((buffer.start(), buffer.end(), buffer.len()), (2, 10, 8));
        assert_eq!(buffer.read(0, 2).bytes, b"cdefghij");
        // A chunk longer than the whole cap keeps its tail.
        buffer.append(b"0123456789AB");
        assert_eq!((buffer.start(), buffer.end()), (14, 22));
        assert_eq!(buffer.read(0, 14).bytes, b"456789AB");
    }

    #[test]
    fn reading_says_when_the_reader_must_start_over() {
        let mut buffer = ByteBuffer::new(4);
        buffer.append(b"abcdef");
        let read = buffer.read(0, 0);
        assert!(read.reset, "bytes 0 and 1 were dropped");
        assert_eq!(
            (read.from, read.end, read.bytes.as_slice()),
            (2, 6, &b"cdef"[..])
        );
        let read = buffer.read(0, 4);
        assert!(!read.reset);
        assert_eq!(read.bytes, b"ef");
        buffer.replace(0, b"xy");
        let read = buffer.read(0, 6);
        assert!(read.reset, "a snapshot is a new epoch");
        assert_eq!(
            (read.epoch, read.from, read.bytes.as_slice()),
            (1, 0, &b"xy"[..])
        );
        assert!(buffer.read(1, 2).bytes.is_empty());
    }

    fn lines(from: usize, to: usize) -> Vec<u8> {
        (from..to)
            .flat_map(|n| format!("line {n}\n").into_bytes())
            .collect()
    }

    #[test]
    fn a_snapshot_that_reaches_the_held_bytes_adds_only_what_follows() {
        let mut buffer = ByteBuffer::new(1024);
        buffer.snapshot(Some(0), None, b"abc");
        buffer.append(b"def");
        let epoch = buffer.epoch();
        // The daemon's scrollback again, with a byte typed while nobody followed.
        buffer.snapshot(Some(0), None, b"abcdefg");
        assert_eq!(buffer.epoch(), epoch, "nothing to start over for");
        assert_eq!(buffer.read(epoch, 6).bytes, b"g");
        // The same bytes again add nothing.
        buffer.snapshot(Some(0), None, b"abcdefg");
        assert_eq!((buffer.epoch(), buffer.end()), (epoch, 7));
        // The daemon trimmed its front but still reaches what is held.
        buffer.snapshot(Some(4), None, b"efgh");
        assert_eq!(
            (buffer.epoch(), buffer.start(), buffer.end()),
            (epoch, 0, 8)
        );
        assert_eq!(buffer.read(epoch, 0).bytes, b"abcdefgh");
    }

    #[test]
    fn a_snapshot_that_does_not_line_up_replaces_the_buffer() {
        let mut buffer = ByteBuffer::new(1024);
        buffer.snapshot(Some(0), None, b"abc");
        let epoch = buffer.epoch();
        // A gap: the bytes between 3 and 5 were never held.
        buffer.snapshot(Some(5), None, b"fgh");
        assert_eq!(
            (buffer.epoch(), buffer.start(), buffer.end()),
            (epoch + 1, 5, 8)
        );
        // It ends before what is held: not the same stream.
        buffer.snapshot(Some(5), None, b"fg");
        assert_eq!(
            (buffer.epoch(), buffer.start(), buffer.end()),
            (epoch + 2, 5, 7)
        );
        // A daemon that does not say where it starts.
        buffer.snapshot(None, None, b"xy");
        assert_eq!(
            (buffer.epoch(), buffer.start(), buffer.end()),
            (epoch + 3, 0, 2)
        );
        let read = buffer.read(epoch, 8);
        assert!(read.reset, "a widget of an older epoch starts over");
        assert_eq!(read.bytes, b"xy");
    }

    #[test]
    fn a_rendered_snapshot_at_what_the_buffer_has_seen_changes_nothing() {
        let mut buffer = ByteBuffer::new(1024);
        buffer.snapshot(None, Some(500), b"screen");
        let epoch = buffer.epoch();
        assert_eq!(buffer.printed(), Some(500));
        buffer.append(b" more");
        assert_eq!(buffer.printed(), Some(505));
        // Attached again with nothing printed meanwhile: the widget keeps what it drew.
        buffer.snapshot(None, Some(505), b"screen more, rendered again");
        assert_eq!(buffer.epoch(), epoch);
        assert_eq!(buffer.read(epoch, 0).bytes, b"screen more");
    }

    #[test]
    fn a_rendered_snapshot_after_missed_output_replaces_the_buffer() {
        let mut buffer = ByteBuffer::new(1024);
        buffer.snapshot(None, Some(500), b"screen");
        let epoch = buffer.epoch();
        // Printed meanwhile (a tab not followed, a client that fell behind).
        buffer.snapshot(None, Some(900), b"newer screen");
        assert_eq!(
            (
                buffer.epoch(),
                buffer.printed(),
                buffer.start(),
                buffer.end()
            ),
            (epoch + 1, Some(900), 0, 12)
        );
        let read = buffer.read(epoch, 6);
        assert!(read.reset, "the widget redraws from the snapshot");
        assert_eq!(read.bytes, b"newer screen");
        // And a raw snapshot from an older daemon does not count as seen.
        buffer.snapshot(None, None, b"raw");
        assert_eq!(buffer.printed(), None);
        buffer.snapshot(None, Some(900), b"newer screen");
        assert_eq!(buffer.epoch(), epoch + 3, "never matched: replaced");
    }

    #[test]
    fn an_empty_buffer_takes_a_rendered_snapshot_even_at_zero() {
        let mut buffer = ByteBuffer::new(1024);
        buffer.snapshot(None, Some(0), b"\r\n\r\n");
        assert_eq!((buffer.epoch(), buffer.len()), (1, 4));
        buffer.clear();
        assert_eq!(buffer.printed(), None);
    }

    #[test]
    fn a_cleared_screen_is_a_new_epoch_even_at_the_same_end() {
        let mut buffer = ByteBuffer::new(1024);
        buffer.snapshot(None, Some(500), b"old lines\r\n$ ");
        let epoch = buffer.epoch();
        // Another widget has drawn everything.
        let drawn = buffer.read(epoch, 0);
        // Cleared with nothing printed since: the same `end`, but the cleared screen replaces it.
        buffer.cleared(None, Some(500), b"$ ");
        assert_eq!(buffer.epoch(), epoch + 1);
        assert_eq!(buffer.printed(), Some(500), "printed follows `end`");
        let read = buffer.read(drawn.epoch, drawn.end);
        assert!(read.reset, "a widget on the old epoch redraws");
        assert_eq!((read.from, read.bytes.as_slice()), (0, &b"$ "[..]));
        // The snapshot sent again (a tab attached again) changes nothing.
        buffer.snapshot(None, Some(500), b"$ ");
        assert_eq!(buffer.epoch(), epoch + 1, "the cleared epoch stays");
        buffer.append(b"ls");
        assert_eq!(buffer.printed(), Some(502));
        let next = buffer.read(read.epoch, read.end);
        assert_eq!((next.reset, next.bytes.as_slice()), (false, &b"ls"[..]));
    }

    #[test]
    fn the_first_snapshot_is_a_new_epoch() {
        let mut buffer = ByteBuffer::new(1024);
        buffer.snapshot(Some(0), None, b"hello");
        assert_eq!(buffer.epoch(), 1, "a widget that mounted first starts over");
        buffer.snapshot(Some(0), None, b"hello world");
        assert_eq!(buffer.epoch(), 1, "and a held buffer is only added to");
    }

    #[test]
    fn a_widget_that_starts_over_gets_the_newest_lines_from_a_line_start() {
        let mut buffer = ByteBuffer::new(1 << 20);
        buffer.snapshot(Some(0), None, &lines(0, WIDGET_LINES + 100));
        buffer.append(b"$ ");
        let read = buffer.read(0, 0);
        assert!(read.reset);
        assert!(
            read.bytes.starts_with(b"line 100\n"),
            "{:?}",
            &read.bytes[..12]
        );
        assert_eq!(
            read.bytes.iter().filter(|b| **b == b'\n').count(),
            WIDGET_LINES
        );
        assert!(read.bytes.ends_with(b"$ "), "the partial last line is kept");
        assert_eq!(read.end, buffer.end());
        assert_eq!(read.from, buffer.end() - read.bytes.len() as u64);
        // From there the same cursor works as ever.
        buffer.append(b"ls\n");
        let next = buffer.read(read.epoch, read.end);
        assert_eq!(
            (next.reset, next.from, next.bytes.as_slice()),
            (false, read.end, &b"ls\n"[..])
        );
    }

    #[test]
    fn a_short_buffer_is_given_whole() {
        let mut buffer = ByteBuffer::new(1 << 20);
        buffer.snapshot(Some(0), None, &lines(0, 10));
        let read = buffer.read(0, 0);
        assert_eq!((read.from, read.bytes.len() as u64), (0, buffer.end()));
    }

    #[test]
    fn a_cut_inside_the_alternate_screen_starts_at_its_beginning() {
        let mut data = lines(0, 10);
        data.extend_from_slice(b"\x1b[?1049h");
        data.extend(lines(100, 100 + 20));
        // 12 lines kept: the cut falls inside the alternate screen, so it moves back to its start.
        let at = tail_start(&data, 12, usize::MAX);
        assert_eq!(&data[at..at + 8], b"\x1b[?1049h");
        // Had the app left the alternate screen before the cut, the cut stays where it is.
        let mut data = lines(0, 10);
        data.extend_from_slice(b"\x1b[?1049hvim\x1b[?1049l");
        data.extend(lines(100, 120));
        let at = tail_start(&data, 12, usize::MAX);
        assert!(data[at..].starts_with(b"line 108\n"));
        assert_eq!(data[at - 1], b'\n');
    }

    #[test]
    fn a_cut_after_the_alternate_screen_began_and_before_it_ended_is_not_split() {
        // Entered, a long session, left, then a few lines: the cut lands in the session.
        let mut data = b"$ vim\n\x1b[?1049h".to_vec();
        data.extend(lines(0, 50));
        data.extend_from_slice(b"\x1b[?1049l");
        data.extend(lines(200, 205));
        let at = tail_start(&data, 10, usize::MAX);
        assert_eq!(at, 6, "back to the ESC of the switch");
    }

    #[test]
    fn long_lines_are_cut_by_bytes_at_a_line_start() {
        let line = format!("{}\n", "x".repeat(99));
        let data = line.repeat(100);
        // 1,000 bytes asked for: the first line start at or after byte 9,000 is byte 9,100.
        assert_eq!(tail_start(&data.into_bytes(), 1_000, 1_000), 9_100);
        // One line longer than the budget is given whole.
        let mut data = b"a\nb\n".to_vec();
        data.extend(vec![b'y'; 50]);
        assert_eq!(tail_start(&data, 1_000, 10), 4);
        // Under both limits: all of it.
        assert_eq!(tail_start(b"a\nb\n", 10, 10), 0);
    }
}
