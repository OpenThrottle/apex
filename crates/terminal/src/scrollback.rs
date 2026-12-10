use std::collections::VecDeque;

/// Bounds of a terminal's history: the lines of its parsed screen, and the raw bytes of its
/// [`Scrollback`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most lines kept: of history above the parsed screen (rows of the grid, so a long line
    /// wrapped onto several rows counts once per row), and newline-terminated lines of raw bytes
    /// (a trailing partial line is extra).
    pub max_lines: usize,
    /// The most raw bytes kept. Only for a client catching up on what it missed (plan 01a2445b);
    /// one further behind gets the rendered screen instead.
    pub max_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_lines: 5_000,
            max_bytes: 1024 * 1024,
        }
    }
}

/// A ring buffer of raw terminal bytes, trimmed from the front. Past `max_lines` it drops whole lines;
/// past `max_bytes` it drops bytes (so the front may start mid-line, or mid escape sequence).
#[derive(Debug)]
pub struct Scrollback {
    limits: Limits,
    bytes: VecDeque<u8>,
    newlines: usize,
    /// Bytes trimmed off the front so far: the offset in the terminal's whole output of `bytes[0]`.
    dropped: u64,
    /// The offset at the last [`Self::clear`]: a reader holding output up to it drew what was
    /// cleared, so it gets no raw bytes and redraws from the rendered screen.
    cleared_at: Option<u64>,
}

impl Scrollback {
    /// An empty buffer with these limits.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            bytes: VecDeque::new(),
            newlines: 0,
            dropped: 0,
            cleared_at: None,
        }
    }

    /// Drops every byte kept, keeping [`Self::end`]: [`Self::since`] then gives nothing for an
    /// offset up to here, so a reader that drew the cleared output redraws from the screen.
    pub fn clear(&mut self) {
        self.dropped = self.end();
        self.bytes.clear();
        self.newlines = 0;
        self.cleared_at = Some(self.dropped);
    }

    /// Appends output, then trims to the limits.
    pub fn push(&mut self, chunk: &[u8]) {
        self.newlines += chunk.iter().filter(|b| **b == b'\n').count();
        self.bytes.extend(chunk);
        self.trim();
    }

    fn trim(&mut self) {
        if self.bytes.len() > self.limits.max_bytes {
            let excess = self.bytes.len() - self.limits.max_bytes;
            let dropped = self.bytes.drain(..excess).filter(|b| *b == b'\n').count();
            self.newlines -= dropped;
            self.dropped += excess as u64;
        }
        while self.newlines > self.limits.max_lines {
            let Some(end) = self.bytes.iter().position(|b| *b == b'\n') else {
                break;
            };
            self.bytes.drain(..=end);
            self.newlines -= 1;
            self.dropped += end as u64 + 1;
        }
    }

    /// Everything kept, oldest first.
    #[must_use]
    pub fn snapshot(&self) -> Vec<u8> {
        self.bytes.iter().copied().collect()
    }

    /// The bytes after offset `from` (in everything the terminal printed), while they are all
    /// kept; `None` once the front of them was dropped, for an offset not printed yet, or for one
    /// at or before the last [`Self::clear`].
    #[must_use]
    pub fn since(&self, from: u64) -> Option<Vec<u8>> {
        if self.cleared_at.is_some_and(|at| from <= at) {
            return None;
        }
        let skip = usize::try_from(from.checked_sub(self.dropped)?).ok()?;
        (skip <= self.bytes.len()).then(|| self.bytes.iter().skip(skip).copied().collect())
    }

    /// The offset after the last byte: how many bytes the terminal has printed.
    #[must_use]
    pub fn end(&self) -> u64 {
        self.dropped + self.bytes.len() as u64
    }

    /// The offset, in everything the terminal has printed, of the first byte [`Self::snapshot`]
    /// returns; the offset after its last byte is this plus its length (plan a80e5bd0).
    #[must_use]
    pub const fn start(&self) -> u64 {
        self.dropped
    }

    /// Bytes kept.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether nothing is kept.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_everything_under_the_limits() {
        let mut s = Scrollback::new(Limits::default());
        s.push(b"a\nb\n");
        s.push(b"partial");
        assert_eq!(s.snapshot(), b"a\nb\npartial");
    }

    #[test]
    fn trims_whole_lines_at_the_line_limit() {
        let mut s = Scrollback::new(Limits {
            max_lines: 3,
            max_bytes: 1024,
        });
        for i in 1..=10 {
            s.push(format!("l{i}\n").as_bytes());
        }
        assert_eq!(s.snapshot(), b"l8\nl9\nl10\n");
    }

    #[test]
    fn line_limit_counts_across_chunk_boundaries() {
        let mut s = Scrollback::new(Limits {
            max_lines: 2,
            max_bytes: 1024,
        });
        s.push(b"a\nb");
        s.push(b"b\nc\nd");
        assert_eq!(s.snapshot(), b"bb\nc\nd");
    }

    #[test]
    fn trims_bytes_at_the_byte_limit() {
        let mut s = Scrollback::new(Limits {
            max_lines: 1000,
            max_bytes: 10,
        });
        s.push(b"0123456789");
        s.push(b"abc\n");
        assert_eq!(s.len(), 10);
        assert_eq!(s.snapshot(), b"456789abc\n");
        s.push(b"x\ny\nz\n");
        assert_eq!(s.len(), 10);
        assert_eq!(s.snapshot(), b"abc\nx\ny\nz\n");
    }

    #[test]
    fn byte_trim_keeps_the_newline_count_honest() {
        let mut s = Scrollback::new(Limits {
            max_lines: 2,
            max_bytes: 6,
        });
        s.push(b"a\nb\nc\nd\ne\n");
        // 6 bytes kept = "c\nd\ne\n"... but 3 newlines exceed 2 lines, so "d\ne\n" remains.
        assert_eq!(s.snapshot(), b"d\ne\n");
    }

    #[test]
    fn since_gives_what_follows_an_offset_while_it_is_kept() {
        let mut s = Scrollback::new(Limits {
            max_lines: 100,
            max_bytes: 6,
        });
        s.push(b"abcd");
        assert_eq!(s.since(1).as_deref(), Some(&b"bcd"[..]));
        assert_eq!(s.since(4).as_deref(), Some(&b""[..]), "nothing missed");
        assert_eq!(s.since(5), None, "not printed yet");
        s.push(b"efgh");
        assert_eq!(s.end(), 8);
        assert_eq!(s.since(1), None, "dropped");
        assert_eq!(s.since(2).as_deref(), Some(&b"cdefgh"[..]));
    }

    #[test]
    fn clear_keeps_the_end_and_gives_nothing_up_to_it() {
        let mut s = Scrollback::new(Limits::default());
        s.push(b"a\nb\n");
        s.clear();
        assert!(s.is_empty());
        assert_eq!((s.start(), s.end()), (4, 4));
        assert_eq!(s.since(0), None, "before the clear");
        assert_eq!(
            s.since(4),
            None,
            "at the clear: the reader drew what was cleared"
        );
        s.push(b"c\n");
        assert_eq!(s.snapshot(), b"c\n");
        assert_eq!(s.since(4), None);
        assert_eq!(s.since(5).as_deref(), Some(&b"\n"[..]), "after the clear");
    }

    #[test]
    fn counts_the_bytes_trimmed_off_the_front() {
        let mut s = Scrollback::new(Limits {
            max_lines: 2,
            max_bytes: 8,
        });
        s.push(b"a\nb\n");
        assert_eq!(s.start(), 0);
        // The line cap drops "a\nb\n".
        s.push(b"c\nd\n");
        assert_eq!((s.start(), s.snapshot()), (4, b"c\nd\n".to_vec()));
        // The byte cap drops the first 6 of 14.
        s.push(b"0123456789");
        assert_eq!(s.start() + s.len() as u64, 18, "start + length is the end");
    }
}
