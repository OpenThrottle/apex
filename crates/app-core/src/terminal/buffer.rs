//! A terminal's bytes on the client: a bounded buffer that keeps its newest bytes, and the shared
//! registry a UI reads them from.
//!
//! The view carries only where the buffer stands (`epoch`, `start`, `end`), never the bytes: a
//! terminal can hold megabytes and a view is rebuilt every frame. A UI that draws a terminal
//! (xterm.js, SwiftTerm) remembers the `epoch` and `end` it last fed and asks
//! [`TerminalBuffers::read`] for what came after.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The most bytes one terminal's buffer keeps; older bytes are dropped from the front.
pub const BUFFER_CAP: usize = 8 * 1024 * 1024;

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
    /// terminal, then draw `bytes` (which then run from the buffer's start).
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
}

impl ByteBuffer {
    #[must_use]
    pub const fn new(cap: usize) -> Self {
        Self {
            cap,
            epoch: 0,
            start: 0,
            data: VecDeque::new(),
        }
    }

    /// A snapshot replaces everything held, and starts a new epoch.
    pub fn replace(&mut self, bytes: &[u8]) {
        self.epoch += 1;
        self.start = 0;
        self.data.clear();
        self.append(bytes);
    }

    /// Add bytes after the ones held, dropping the oldest past the cap.
    pub fn append(&mut self, bytes: &[u8]) {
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
        self.replace(&[]);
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

    /// The bytes after offset `from`, for a reader that last saw `epoch`.
    #[must_use]
    pub fn read(&self, epoch: u64, from: u64) -> TerminalBytes {
        let reset = epoch != self.epoch || from < self.start;
        let from = if reset {
            self.start
        } else {
            from.min(self.end())
        };
        let skip = usize::try_from(from - self.start).unwrap_or(usize::MAX);
        TerminalBytes {
            epoch: self.epoch,
            from,
            end: self.end(),
            reset,
            bytes: self.data.iter().skip(skip).copied().collect(),
        }
    }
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
        let buffer = buffer.lock().unwrap_or_else(PoisonError::into_inner);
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
        buffer.replace(b"xy");
        let read = buffer.read(0, 6);
        assert!(read.reset, "a snapshot is a new epoch");
        assert_eq!(
            (read.epoch, read.from, read.bytes.as_slice()),
            (1, 0, &b"xy"[..])
        );
        assert!(buffer.read(1, 2).bytes.is_empty());
    }
}
