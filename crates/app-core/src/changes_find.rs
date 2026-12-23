//! Find in diff (OT plan 01a29eaa): ⌘F in a thread's Changes view or a task's review searches
//! every loaded file, the lines of its hunks and its path, case-insensitively. It has the shape of
//! the Browser pane's find bar ([`BrowserFindView`]): a query, "3 of 12", next and previous that
//! wrap, and Close.
//!
//! Moving to a match shows its file, and a file folded by "Collapse files by default" is opened
//! for it. Closing the find folds back what it opened. Both review models hold one
//! [`ChangesFind`] and give it the matches in the order the review lists its files.

use std::collections::BTreeSet;

use ot_client::FileDiff;

use crate::browser_pane::BrowserFindView;
use crate::chat_changes::{ChangesInput, DiffHunkView};

/// A highlighted run of characters in a line or a path (character offsets, end excluded).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindSpan {
    pub start: u32,
    pub end: u32,
    /// The match the find is on.
    pub current: bool,
}

/// Where a match is in its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FindPlace {
    Path,
    Line { hunk: usize, line: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FindMatch {
    pub key: String,
    pub path: String,
    pub place: FindPlace,
    pub start: u32,
    pub end: u32,
}

/// Lower case, one character to one, so offsets stay offsets into the original text.
fn fold(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

fn folded(text: &str) -> Vec<char> {
    text.chars().map(fold).collect()
}

/// The non-overlapping occurrences of `needle` (already folded) in `text`.
fn occurrences(text: &str, needle: &[char]) -> Vec<(u32, u32)> {
    let hay = folded(text);
    let mut found = Vec::new();
    if needle.is_empty() || hay.len() < needle.len() {
        return found;
    }
    let mut at = 0;
    while at + needle.len() <= hay.len() {
        if hay[at..at + needle.len()] == *needle {
            let start = u32::try_from(at).unwrap_or(u32::MAX);
            let end = u32::try_from(at + needle.len()).unwrap_or(u32::MAX);
            found.push((start, end));
            at += needle.len();
        } else {
            at += 1;
        }
    }
    found
}

/// Every match of `query` in `files` (each with the key of its group), in the order given: a
/// file's path first, then its lines in hunk order.
pub(crate) fn find_matches<'a>(
    query: &str,
    files: impl IntoIterator<Item = (&'a str, &'a FileDiff)>,
) -> Vec<FindMatch> {
    let needle = folded(query);
    let mut matches = Vec::new();
    if needle.is_empty() {
        return matches;
    }
    for (key, file) in files {
        let mut push = |place, (start, end)| {
            matches.push(FindMatch {
                key: key.to_owned(),
                path: file.path.clone(),
                place,
                start,
                end,
            });
        };
        for span in occurrences(&file.path, &needle) {
            push(FindPlace::Path, span);
        }
        for (hunk, h) in file.hunks.iter().enumerate() {
            for (line, l) in h.lines.iter().enumerate() {
                for span in occurrences(&l.text, &needle) {
                    push(FindPlace::Line { hunk, line }, span);
                }
            }
        }
    }
    matches
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Open {
    query: String,
    current: usize,
    /// Bumped by each ⌘F: the field takes the keyboard.
    focus: u64,
    /// The files (group key, path) the find unfolded.
    opened: BTreeSet<(String, String)>,
}

/// The find of one review: closed, or open with its query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ChangesFind {
    open: Option<Open>,
    focus: u64,
}

impl ChangesFind {
    /// Take a find input. `None` is an input that is not the find's. `Some(file)` is handled, and
    /// the file (group key and path) the review should now show, when the match moved.
    pub(crate) fn handle(
        &mut self,
        input: &ChangesInput,
        matches: &dyn Fn(&str) -> Vec<FindMatch>,
    ) -> Option<Option<(String, String)>> {
        match input {
            ChangesInput::OpenFind => {
                self.focus += 1;
                let focus = self.focus;
                self.open.get_or_insert_with(Open::default).focus = focus;
                Some(None)
            }
            ChangesInput::CloseFind => {
                self.open = None;
                Some(None)
            }
            ChangesInput::SetFindQuery { text } => {
                let open = self.open.as_mut()?;
                open.query.clone_from(text);
                open.current = 0;
                let found = matches(&open.query);
                Some(self.reveal(&found))
            }
            ChangesInput::FindNext | ChangesInput::FindPrevious => {
                let open = self.open.as_mut()?;
                let found = matches(&open.query);
                if found.is_empty() {
                    return Some(None);
                }
                let at = open.current.min(found.len() - 1);
                open.current = if matches!(input, ChangesInput::FindNext) {
                    (at + 1) % found.len()
                } else {
                    (at + found.len() - 1) % found.len()
                };
                Some(self.reveal(&found))
            }
            _ => None,
        }
    }

    /// Remember the file of the current match as opened by the find, and return it.
    fn reveal(&mut self, found: &[FindMatch]) -> Option<(String, String)> {
        let open = self.open.as_mut()?;
        let current = found.get(open.current.min(found.len().saturating_sub(1)))?;
        let entry = (current.key.clone(), current.path.clone());
        open.opened.insert(entry.clone());
        Some(entry)
    }

    pub(crate) const fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub(crate) fn query(&self) -> &str {
        self.open.as_ref().map_or("", |o| o.query.as_str())
    }

    /// The file is folded open by the find (shown even with "Collapse files by default").
    pub(crate) fn opened(&self, key: &str, path: &str) -> bool {
        self.open
            .as_ref()
            .is_some_and(|o| o.opened.contains(&(key.to_owned(), path.to_owned())))
    }

    fn current(&self, found: &[FindMatch]) -> usize {
        self.open
            .as_ref()
            .map_or(0, |o| o.current.min(found.len().saturating_sub(1)))
    }

    /// The bar as drawn, while open.
    pub(crate) fn view(&self, found: &[FindMatch]) -> Option<BrowserFindView> {
        let open = self.open.as_ref()?;
        let count_label = if open.query.is_empty() {
            String::new()
        } else if found.is_empty() {
            "No matches".to_owned()
        } else {
            format!("{} of {}", self.current(found) + 1, found.len())
        };
        Some(BrowserFindView {
            query: open.query.clone(),
            count_label,
            can_step: !found.is_empty(),
            focus: open.focus,
            placeholder: "Find in the changes".to_owned(),
            next_label: "Next match".to_owned(),
            previous_label: "Previous match".to_owned(),
            close_label: "Close find".to_owned(),
        })
    }

    /// Mark the matches in the lines of `hunks`, a file's, and return the file's path spans.
    pub(crate) fn mark(
        &self,
        found: &[FindMatch],
        key: &str,
        path: &str,
        hunks: &mut [DiffHunkView],
    ) -> Vec<FindSpan> {
        let current = self.current(found);
        let mut path_spans = Vec::new();
        if !self.is_open() {
            return path_spans;
        }
        for (index, m) in found.iter().enumerate() {
            if m.key != key || m.path != path {
                continue;
            }
            let span = FindSpan {
                start: m.start,
                end: m.end,
                current: index == current,
            };
            match m.place {
                FindPlace::Path => path_spans.push(span),
                FindPlace::Line { hunk, line } => {
                    if let Some(l) = hunks.get_mut(hunk).and_then(|h| h.lines.get_mut(line)) {
                        l.find.push(span);
                    }
                }
            }
        }
        path_spans
    }
}
