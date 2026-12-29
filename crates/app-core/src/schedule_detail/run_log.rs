//! The part of a command run's log the app holds (plan 735b50a9): the bytes from the daemon, by
//! their offsets, and the text drawn from them.

use ot_client::CommandLogPage;

/// How much of the end of a log is kept while it is followed. Loading earlier output raises it.
const TAIL_MAX: usize = 128 * 1024;

/// A window onto a log: `bytes` runs from `start` to `end`.
#[derive(Debug)]
pub(super) struct RunLog {
    bytes: Vec<u8>,
    start: u64,
    /// The oldest byte the daemon still has, once a page said so.
    first: u64,
    /// How many bytes to keep at most.
    keep: usize,
    /// Something between two messages was dropped before it could be sent.
    pub(super) gap: bool,
    /// The first message arrived, so an empty log is known to be empty.
    pub(super) loaded: bool,
    text: String,
}

impl Default for RunLog {
    fn default() -> Self {
        Self {
            bytes: Vec::new(),
            start: 0,
            first: 0,
            keep: TAIL_MAX,
            gap: false,
            loaded: false,
            text: String::new(),
        }
    }
}

impl RunLog {
    /// The offset to follow from: after the last byte held, or `None` for the last page.
    pub(super) fn follow_from(&self) -> Option<u64> {
        self.loaded.then(|| self.end())
    }

    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }

    /// The offset the page before this one ends at; `None` when there is none.
    pub(super) fn earlier(&self) -> Option<u64> {
        (self.loaded && self.start > self.first).then_some(self.start)
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn append(&mut self, start: u64, data: &[u8]) {
        let end = self.end();
        if !self.loaded || self.bytes.is_empty() {
            self.start = start;
            self.bytes = data.to_vec();
        } else if start > end {
            // What was between is gone: keep only what joins on to the new part.
            self.gap = true;
            self.start = start;
            self.bytes = data.to_vec();
        } else {
            // A follow that starts again may repeat bytes already held.
            let seen = usize::try_from(end - start).unwrap_or(usize::MAX);
            self.bytes.extend(data.get(seen..).unwrap_or_default());
        }
        self.loaded = true;
        self.trim();
        self.redraw();
    }

    /// The page before what is held.
    pub(super) fn prepend(&mut self, page: &CommandLogPage) {
        self.first = page.first;
        if page.end != self.start {
            return;
        }
        if page.data.0.is_empty() {
            self.first = self.start;
            return;
        }
        let mut bytes = page.data.0.clone();
        bytes.append(&mut self.bytes);
        self.bytes = bytes;
        self.start = page.start;
        // The user asked for it: new output must not push it out again.
        self.keep = self.keep.max(self.bytes.len() + TAIL_MAX);
        self.redraw();
    }

    /// Drop the oldest output past the cap, up to the start of a line.
    fn trim(&mut self) {
        let Some(mut cut) = self.bytes.len().checked_sub(self.keep).filter(|n| *n > 0) else {
            return;
        };
        if let Some(line) = self.bytes[cut..].iter().position(|b| *b == b'\n') {
            cut += line + 1;
        }
        self.bytes.drain(..cut);
        self.start += cut as u64;
    }

    fn redraw(&mut self) {
        self.text = plain_text(&self.bytes);
    }
}

/// What a terminal would leave of `bytes`: no colour or cursor codes, and of a line rewritten with
/// carriage returns (a progress bar) only its last version.
pub(super) fn plain_text(bytes: &[u8]) -> String {
    let source = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(source.len());
    let mut line = 0;
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // CSI: up to its final byte.
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC (a title, a link): up to BEL or ESC \.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                // A character set choice names one more character.
                Some('(' | ')') => {
                    chars.next();
                }
                _ => {}
            },
            '\n' => {
                out.push('\n');
                line = out.len();
            }
            '\r' => {
                // `\r\n` ends a line; a lone one starts it again. At the very end, what comes next
                // is not known, so the line stays.
                if chars
                    .peek()
                    .is_some_and(|next| !matches!(next, '\n' | '\r'))
                {
                    out.truncate(line);
                }
            }
            '\t' => out.push('\t'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use ot_client::Base64Bytes;

    use super::*;

    #[test]
    fn colours_go_and_a_rewritten_line_keeps_its_last_version() {
        let text = plain_text(b"\x1b[31mred\x1b[0m\r\n10%\r50%\r100%\ndone\x1b]0;title\x07\r");
        assert_eq!(text, "red\n100%\ndone");
    }

    #[test]
    fn output_is_joined_by_offset_and_a_gap_is_noticed() {
        let mut log = RunLog::default();
        assert_eq!(log.follow_from(), None);
        log.append(10, b"one\n");
        log.append(14, b"two\n");
        assert_eq!((log.text(), log.follow_from()), ("one\ntwo\n", Some(18)));
        // Followed again from a little earlier.
        log.append(14, b"two\nthree\n");
        assert_eq!(log.text(), "one\ntwo\nthree\n");
        assert!(!log.gap);
        log.append(100, b"late\n");
        assert!(log.gap);
        assert_eq!(log.text(), "late\n");
    }

    #[test]
    fn a_long_log_keeps_its_end_and_earlier_pages_can_be_put_back() {
        let mut log = RunLog::default();
        let line = [b'x'; 99].iter().copied().chain(*b"\n");
        let page: Vec<u8> = line.cycle().take(100 * 2000).collect();
        log.append(0, &page);
        assert!(log.text().len() <= TAIL_MAX);
        assert!(log.text().starts_with("xxx"));
        let before = log.earlier().expect("older output was dropped");
        log.prepend(&CommandLogPage {
            start: before - 100,
            end: before,
            data: Base64Bytes(page[..100].to_vec()),
            first: before - 100,
        });
        assert_eq!(
            log.earlier(),
            None,
            "it starts where the daemon's copy does"
        );
        let held = log.text().len();
        log.append(page.len() as u64, b"more\n");
        assert_eq!(log.text().len(), held + 5, "what was asked for stays");
    }
}
