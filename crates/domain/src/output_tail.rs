//! The latest lines of a running command's output, as a terminal would show them: bounded, with
//! colour codes dropped and a carriage return overwriting its line, so a progress bar stays one
//! line. The drivers build it from what a CLI streams, and the apps bound what they keep with it.

use std::collections::VecDeque;

/// The most lines kept.
pub const MAX_TAIL_LINES: usize = 40;
/// The most bytes kept, newlines included.
pub const MAX_TAIL_BYTES: usize = 4096;
/// How much of a whole output [`OutputTail::of`] reads, from its end.
const MAX_WHOLE_READ: usize = 64 * 1024;

/// Where the reader is inside an escape sequence, which may be split across two chunks.
#[derive(Clone, Debug, Default)]
enum Escape {
    #[default]
    None,
    /// After `ESC`.
    Start,
    /// Inside `ESC [`, with its first parameter digits.
    Csi(String),
    /// Inside `ESC ]`, until `BEL` or `ESC \`.
    Osc,
    /// After `ESC` inside an OSC.
    OscEnd,
}

/// The tail of one call's output.
#[derive(Clone, Debug, Default)]
pub struct OutputTail {
    lines: VecDeque<String>,
    /// Bytes of `lines`, one per newline included.
    held: usize,
    current: String,
    /// A carriage return came: the next text replaces the line, a newline keeps it.
    returned: bool,
    escape: Escape,
}

impl OutputTail {
    /// The tail of an output given whole.
    #[must_use]
    pub fn of(whole: &str) -> Self {
        let mut start = whole.len().saturating_sub(MAX_WHOLE_READ);
        while !whole.is_char_boundary(start) {
            start += 1;
        }
        if start > 0 {
            // Start at a line, so no escape sequence is read from its middle.
            start += whole[start..].find(['\n', '\r']).map_or(0, |at| at + 1);
        }
        let mut tail = Self::default();
        tail.push(&whole[start..]);
        tail
    }

    /// Append the next piece of the output.
    pub fn push(&mut self, chunk: &str) {
        for c in chunk.chars() {
            match std::mem::take(&mut self.escape) {
                Escape::None => self.plain(c),
                Escape::Start => {
                    self.escape = match c {
                        '[' => Escape::Csi(String::new()),
                        ']' => Escape::Osc,
                        _ => Escape::None,
                    };
                }
                Escape::Csi(mut params) => {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        self.csi(&params, c);
                    } else {
                        if params.len() < 8 {
                            params.push(c);
                        }
                        self.escape = Escape::Csi(params);
                    }
                }
                Escape::Osc => {
                    self.escape = match c {
                        '\u{7}' => Escape::None,
                        '\u{1b}' => Escape::OscEnd,
                        _ => Escape::Osc,
                    };
                }
                Escape::OscEnd => {}
            }
        }
    }

    /// Cursor moves a progress bar redraws a line with; colours and the rest are dropped.
    fn csi(&mut self, params: &str, command: char) {
        match (command, params) {
            // To the first column: as a carriage return.
            ('G', "" | "0" | "1") => self.returned = true,
            // Erase the whole line.
            ('K', "2") => self.current.clear(),
            _ => {}
        }
    }

    fn plain(&mut self, c: char) {
        match c {
            '\u{1b}' => self.escape = Escape::Start,
            '\r' => self.returned = true,
            '\n' => self.end_line(),
            '\u{8}' => {
                self.current.pop();
            }
            c if c.is_control() && c != '\t' => {}
            c => {
                if std::mem::take(&mut self.returned) {
                    self.current.clear();
                }
                self.current.push(c);
                // A line with no end is cut from the front, in halves so it stays cheap.
                if self.current.len() > MAX_TAIL_BYTES * 2 {
                    cut_front(&mut self.current, MAX_TAIL_BYTES);
                }
            }
        }
    }

    fn end_line(&mut self) {
        self.returned = false;
        let mut line = std::mem::take(&mut self.current);
        cut_front(&mut line, MAX_TAIL_BYTES);
        self.held += line.len() + 1;
        self.lines.push_back(line);
        while self.lines.len() > MAX_TAIL_LINES || self.held > MAX_TAIL_BYTES {
            let Some(dropped) = self.lines.pop_front() else {
                break;
            };
            self.held -= dropped.len() + 1;
        }
    }

    /// The latest lines, at most [`MAX_TAIL_LINES`] and [`MAX_TAIL_BYTES`], with no newline at
    /// the end.
    #[must_use]
    pub fn text(&self) -> String {
        let mut current = self.current.clone();
        cut_front(&mut current, MAX_TAIL_BYTES);
        let mut lines: Vec<&str> = self.lines.iter().map(String::as_str).collect();
        if !current.is_empty() {
            lines.push(&current);
        }
        let mut from = lines.len().saturating_sub(MAX_TAIL_LINES);
        let mut size: usize = lines[from..].iter().map(|l| l.len() + 1).sum();
        while size > MAX_TAIL_BYTES + 1 && from + 1 < lines.len() {
            size -= lines[from].len() + 1;
            from += 1;
        }
        lines[from..].join("\n")
    }
}

/// Keep the last `max` bytes of `line`, on a character boundary.
fn cut_front(line: &mut String, max: usize) {
    if line.len() <= max {
        return;
    }
    let mut at = line.len() - max;
    while !line.is_char_boundary(at) {
        at += 1;
    }
    line.drain(..at);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tail(chunks: &[&str]) -> String {
        let mut tail = OutputTail::default();
        for chunk in chunks {
            tail.push(chunk);
        }
        tail.text()
    }

    #[test]
    fn carriage_returns_keep_one_line_per_progress_bar() {
        assert_eq!(tail(&["10%\r", "50%\r100%\ndone\r\n"]), "100%\ndone");
        // A return with nothing after it leaves the line showing.
        assert_eq!(tail(&["10%\r"]), "10%");
        assert_eq!(tail(&["a\x1b[2K\x1b[1Gb"]), "b");
    }

    #[test]
    fn colour_codes_are_dropped_even_split_across_chunks() {
        assert_eq!(
            tail(&["\x1b[1;3", "2mok\x1b[0m \x1b", "[31mno\x1b[m"]),
            "ok no"
        );
        assert_eq!(tail(&["\x1b]0;title\x07x\x1b]8;;u\x1b\\y"]), "xy");
    }

    #[test]
    fn a_noisy_output_is_bounded() {
        let mut tail = OutputTail::default();
        for n in 0..100_000 {
            tail.push(&format!("line {n}\n"));
        }
        let text = tail.text();
        assert_eq!(text.lines().count(), MAX_TAIL_LINES);
        assert!(text.ends_with("line 99999"));
        assert!(tail.lines.len() <= MAX_TAIL_LINES && tail.held <= MAX_TAIL_BYTES);

        for _ in 0..10_000 {
            tail.push("é no newline ");
        }
        assert!(tail.current.len() <= MAX_TAIL_BYTES * 2);
        assert!(tail.text().len() <= MAX_TAIL_BYTES);
        assert!(OutputTail::of(&"x".repeat(1 << 20)).text().len() <= MAX_TAIL_BYTES);
    }
}
