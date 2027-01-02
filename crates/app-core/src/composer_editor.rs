//! The live Markdown composer's editing model, shared by both UIs (ADR-22): how the draft draws
//! while it is typed ([`highlight`]), and what Enter, Tab and Shift-Tab do to it
//! ([`handle_key`]).
//!
//! The draft stays Markdown text: the editor only styles it, never rewrites what was typed except
//! through the key rules below, so the message sent is the same text with the live editor on or off.
//!
//! Positions are UTF-16 code units, because that is what both text fields count in (an
//! `NSTextView`'s ranges and a browser textarea's `selectionStart`). Out-of-range or mid-character
//! positions are clamped, never trusted.
//!
//! Key rules:
//! - **Enter** inside a fenced code block inserts a newline (keeping the line's indent) instead of
//!   sending. On a line that opens a fence with no closing fence after it, it also adds the closing
//!   fence and leaves the caret on the empty line between.
//! - **Enter** in a list item continues the list with the next bullet or number (and an empty task
//!   box after a task item); in a quote it continues the quote. On an item or quote line with
//!   nothing after its marker, it removes the marker instead, which ends the list or quote.
//! - **Enter** anywhere else sends. Shift-Enter (a plain newline) and Cmd/Ctrl-Enter (always send)
//!   are the UIs' own and never reach here.
//! - **Tab** and **Shift-Tab** indent and outdent every list line the selection touches. Outside a
//!   list they are left to the platform.
//! - **Backspace** at a chip's end and **Delete** at its start remove the whole chip; elsewhere they
//!   are the platform's.
//!
//! Pasting a chat link inserts a titled chip instead ([`paste`]). In a chat that has started and
//! works in a repository, pasting an issue's URL links the issue to the chat instead of inserting
//! anything ([`paste_action`]).
//!
//! The `@` file menu ([`mention_token`], [`mention_insert`]): a token is an `@` at the start of the
//! draft, after whitespace or after an opening delimiter (`(`, `[`, `{`, `<`, a quote or a
//! backtick), up to the caret, outside a code fence and an inline code span.
//! Picking a path replaces the whole word with `@path `, quoting a path with whitespace as
//! `@"a b/c.md" ` (the form Claude Code's own picker inserts and reads back).

use ot_client::SecretText;
use ot_client::domain::secret_shape::{key_prefixes, known_key};
use ot_client::domain::{CONTEXT_TEXT_MAX_BYTES, is_secret_name, paste_is_long};

use std::ops::Range;

use ot_markdown::{
    SourceStyle, UrlRun, highlight as source_runs, is_fence, list_marker_len, split_url_runs,
};

use crate::chat_ref::{self, ChatRefView};
use crate::file_icon::{FileIconKind, file_icon, mention_label};

/// How a run of the draft draws. Mirrors `ot_markdown::SourceStyle` for the views.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditorStyle {
    /// 1 to 6 inside a heading, 0 elsewhere.
    pub heading: u8,
    pub strong: bool,
    pub emphasis: bool,
    pub strikethrough: bool,
    /// An inline code span.
    pub code: bool,
    /// A fenced or indented code block, fences included.
    pub code_block: bool,
    pub link: bool,
    pub quote: bool,
    /// A list bullet, number or task box.
    pub list_marker: bool,
    /// Markdown punctuation (`#`, `**`, `` ` ``, `>`, `](url)`): draw it dimmed.
    pub syntax: bool,
    /// Part of a chat chip (see [`crate::chat_ref`]): draw the chip's runs as one pill.
    pub chip: bool,
    /// Part of a finished `@path` file mention: draw its runs as one pill with this icon.
    pub mention: Option<FileIconKind>,
    /// The mention's `@`, alone in its run: draw the icon over it in place of the glyph.
    pub mention_at: bool,
}

impl From<SourceStyle> for EditorStyle {
    fn from(style: SourceStyle) -> Self {
        Self {
            heading: style.heading,
            strong: style.strong,
            emphasis: style.emphasis,
            strikethrough: style.strikethrough,
            code: style.code,
            code_block: style.code_block,
            link: style.link,
            quote: style.quote,
            list_marker: style.list_marker,
            syntax: style.syntax,
            chip: false,
            mention: None,
            mention_at: false,
        }
    }
}

/// One contiguous run of the draft. The runs of a draft cover it in order with no gaps, so a UI
/// can draw them one after another (the Dioxus mirror) or style each range in place (Swift).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorRun {
    pub text: String,
    /// Where the run starts and ends, in UTF-16 code units.
    pub start: u32,
    pub end: u32,
    pub style: EditorStyle,
}

/// The draft cut into styled runs, covering all of it. Empty for an empty draft.
#[must_use]
pub fn highlight(text: &str) -> Vec<EditorRun> {
    let chips = chat_ref::chips(text);
    // A finished mention's `@` gets its own run, so a view can draw the icon over that one glyph.
    let mentions: Vec<(MentionSpan, FileIconKind)> = mentions(text, true)
        .into_iter()
        .map(|m| {
            let icon = file_icon(&m.path);
            (m, icon)
        })
        .collect();
    // Cut the source runs at every chip and mention edge, so a run is wholly inside one or outside
    // all of them.
    let mut pieces: Vec<(Range<usize>, EditorStyle)> = Vec::new();
    for run in source_runs(text) {
        let mut cuts: Vec<usize> = chips
            .iter()
            .flat_map(|chip| [chip.start, chip.end])
            .chain(
                mentions
                    .iter()
                    .flat_map(|(m, _)| [m.range.start, m.range.start + 1, m.range.end]),
            )
            .filter(|&cut| run.range.start < cut && cut < run.range.end)
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        let mut at = run.range.start;
        for cut in cuts.into_iter().chain([run.range.end]) {
            let mut style = EditorStyle::from(run.style);
            style.chip = chips.iter().any(|chip| chip.start <= at && cut <= chip.end);
            if let Some((m, icon)) = mentions
                .iter()
                .find(|(m, _)| m.range.start <= at && cut <= m.range.end)
            {
                style.mention = Some(*icon);
                style.mention_at = at == m.range.start;
            }
            pieces.push((at..cut, style));
            at = cut;
        }
    }
    let mut utf16 = 0u32;
    pieces
        .into_iter()
        .map(|(range, style)| {
            let piece = &text[range];
            let start = utf16;
            utf16 = utf16.saturating_add(utf16_len(piece));
            EditorRun {
                text: piece.to_owned(),
                start,
                end: utf16,
                style,
            }
        })
        .collect()
}

/// What pasting `pasted` over the selection does: a chat link becomes a titled chip (see
/// [`crate::chat_ref`]), named after the matching entry of `chats`. `None` pastes as usual.
#[must_use]
pub fn paste(
    text: &str,
    selection_start: u32,
    selection_end: u32,
    pasted: &str,
    chats: &[ChatRefView],
) -> Option<EditorEdit> {
    let a = byte_offset(text, selection_start);
    let b = byte_offset(text, selection_end);
    let (out, caret) = chat_ref::paste_chip(text, a.min(b), a.max(b), pasted, chats)?;
    match edit(out, caret, caret) {
        KeyOutcome::Edit(edit) => Some(edit),
        KeyOutcome::Send | KeyOutcome::Ignore => None,
    }
}

/// `text` with the selection (UTF-16 offsets) replaced by `insert`, and the caret after it.
pub(crate) fn splice(
    text: &str,
    selection_start: u32,
    selection_end: u32,
    insert: &str,
) -> (String, u32) {
    let a = byte_offset(text, selection_start);
    let b = byte_offset(text, selection_end);
    let head = format!("{}{insert}", &text[..a.min(b)]);
    let caret = utf16_len(&head);
    (head + &text[a.max(b)..], caret)
}

/// A key found in a paste ([`PasteAction::Keys`]). Printing it shows neither the value nor its line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastedKey {
    /// `STRIPE_SECRET_KEY`: as pasted, else the variable such a key is usually kept in.
    pub name: String,
    /// "Stripe secret key".
    pub label: String,
    pub value: SecretText,
    /// The line it was on, for "Paste as is".
    pub line: SecretText,
}

/// Prefixes of names whose value is built into a web page or an app, so is no secret.
const PUBLIC_NAMES: [&str; 4] = ["VITE_", "NEXT_PUBLIC_", "EXPO_PUBLIC_", "REACT_APP_"];

/// The key `line` is: alone or as `NAME=value`, maybe after `export` and in quotes. `None` for
/// anything else, a key inside a sentence among it.
fn key_on_line(line: &str) -> Option<PastedKey> {
    let text = line.trim();
    let text = text
        .strip_prefix("export")
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .map_or(text, str::trim_start);
    let (name, value) = match text.split_once('=') {
        Some((name, value)) => {
            let name = name.trim_end();
            if !is_secret_name(name) || PUBLIC_NAMES.iter().any(|public| name.starts_with(public)) {
                return None;
            }
            (Some(name), value.trim_start())
        }
        None => (None, text),
    };
    let value = ['"', '\'', '`']
        .into_iter()
        .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(value);
    let kind = known_key(value)?;
    Some(PastedKey {
        name: name.unwrap_or(kind.variable()).to_owned(),
        label: kind.label().to_owned(),
        value: SecretText::new(value.to_owned()),
        line: SecretText::new(line.to_owned()),
    })
}

/// The keys `pasted` has on lines of their own, and its other lines.
fn split_keys(pasted: &str) -> (Vec<PastedKey>, String) {
    let text = pasted.replace("\r\n", "\n").replace('\r', "\n");
    let mut keys: Vec<PastedKey> = Vec::new();
    let mut rest = Vec::new();
    for line in text.split('\n') {
        match key_on_line(line) {
            Some(key) => keys.push(key),
            None => rest.push(line),
        }
    }
    let rest = rest.join("\n");
    let blank = rest.trim().is_empty();
    (keys, if blank { String::new() } else { rest })
}

/// What a text pasted into the composer must contain for [`paste_action`] to find a key in it, for
/// a page that only hands over the pastes it has to: the marks, separated by spaces.
#[must_use]
pub fn key_marks() -> String {
    key_prefixes().collect::<Vec<_>>().join(" ")
}

/// What a paste into the composer does ([`paste_action`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasteAction {
    /// Insert none of these keys: send `ComposerKeys` with them, or give a lone one to an open
    /// secret card. `rest` is the other lines: the draft gets them, or with `attach_rest` they go
    /// with `AttachPastedText`.
    Keys {
        keys: Vec<PastedKey>,
        rest: String,
        attach_rest: bool,
    },
    /// Replace the draft and the selection with these (a chat link became a chip).
    Edit(EditorEdit),
    /// Insert nothing: link the issue at `url` to the chat (send `Intent::LinkPastedIssue`).
    LinkIssue { url: String },
    /// Insert nothing: the pull request at `url` becomes a chip (send
    /// `Intent::AttachPastedPullRequest`).
    PullRequest { url: String },
    /// Not the editor's: paste the text as the platform would.
    Insert,
    /// Too long for the draft: send `TextPasted` with this text, its line ends normalised.
    AttachText(String),
}

/// The issue URL `pasted` is, alone (trimmed): one a tracker names an issue by
/// (`ot_client::domain::issue_key_from_url`).
#[must_use]
pub fn pasted_issue_url(pasted: &str) -> Option<String> {
    let url = pasted.trim();
    (!url.contains(char::is_whitespace) && ot_client::domain::issue_key_from_url(url).is_some())
        .then(|| url.to_owned())
}

/// What a paste may become besides text, as the composer view allows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PasteAllows {
    /// An issue URL links its issue (`can_link_pasted_issues`).
    pub link_issues: bool,
    /// A pull request URL becomes a chip (`can_chip_pasted_pull_requests`).
    pub chip_pull_requests: bool,
    /// A long text becomes an attachment (`can_attach`).
    pub attach: bool,
    /// A key becomes a chip (`can_secure_keys`).
    pub secure_keys: bool,
}

/// The pull request URL `pasted` is, alone (trimmed).
#[must_use]
pub fn pasted_pull_request_url(pasted: &str) -> Option<String> {
    let url = pasted.trim();
    ot_client::domain::pull_request_url_number(url).map(|_| url.to_owned())
}

/// What pasting `pasted` over the selection does. A pull request URL becomes a chip when
/// `allows.chip_pull_requests`. An issue URL links the issue when `allows.link_issues` (the chat
/// has started and has a working repository); otherwise it pastes as text. A chat link becomes a titled chip, as
/// [`paste`]. With `allows.secure_keys`, lines that are an API key are kept out of the draft. A text
/// over the paste threshold ([`paste_is_long`]) becomes a text attachment when
/// `allows.attach` and it is small enough to be one. Anything else pastes
/// as usual.
#[must_use]
pub fn paste_action(
    text: &str,
    selection_start: u32,
    selection_end: u32,
    pasted: &str,
    chats: &[ChatRefView],
    allows: PasteAllows,
) -> PasteAction {
    if allows.link_issues
        && let Some(url) = pasted_issue_url(pasted)
    {
        return PasteAction::LinkIssue { url };
    }
    if allows.chip_pull_requests
        && let Some(url) = pasted_pull_request_url(pasted)
    {
        return PasteAction::PullRequest { url };
    }
    if let Some(edit) = paste(text, selection_start, selection_end, pasted, chats) {
        return PasteAction::Edit(edit);
    }
    if allows.secure_keys {
        let (keys, rest) = split_keys(pasted);
        if !keys.is_empty() {
            let attach_rest = allows.attach && attachable_text(&rest).is_some();
            return PasteAction::Keys {
                keys,
                rest,
                attach_rest,
            };
        }
    }
    if allows.attach
        && let Some(text) = attachable_text(pasted)
    {
        return PasteAction::AttachText(text);
    }
    PasteAction::Insert
}

/// What the text field would have held, when that is long enough to be a file and small enough.
fn attachable_text(pasted: &str) -> Option<String> {
    if !paste_is_long(pasted) || pasted.contains('\0') {
        return None;
    }
    let text = pasted.replace("\r\n", "\n").replace('\r', "\n");
    (text.len() <= CONTEXT_TEXT_MAX_BYTES).then_some(text)
}

/// A key the editor may take over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorKey {
    /// Return, with no modifier.
    Enter,
    Tab,
    ShiftTab,
    /// Delete backward: at a chip's end it removes the whole chip.
    Backspace,
    /// Delete forward: at a chip's start it removes the whole chip.
    Delete,
}

/// The draft after a key, with the selection to put back (UTF-16 code units).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorEdit {
    pub text: String,
    pub selection_start: u32,
    pub selection_end: u32,
}

/// What a key does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyOutcome {
    /// Send the draft (Enter outside a list, quote or code block).
    Send,
    /// Replace the draft and the selection with these.
    Edit(EditorEdit),
    /// Not the editor's: let the platform handle the key as it normally would.
    Ignore,
}

/// What `key` does to `text` with the selection at `selection_start..selection_end`.
#[must_use]
pub fn handle_key(
    text: &str,
    selection_start: u32,
    selection_end: u32,
    key: EditorKey,
) -> KeyOutcome {
    let a = byte_offset(text, selection_start);
    let b = byte_offset(text, selection_end);
    let (start, end) = (a.min(b), a.max(b));
    match key {
        EditorKey::Enter => enter(text, start, end),
        EditorKey::Tab => indent(text, start, end, true),
        EditorKey::ShiftTab => indent(text, start, end, false),
        EditorKey::Backspace | EditorKey::Delete => {
            let forward = key == EditorKey::Delete;
            let chip = (start == end)
                .then(|| {
                    chat_ref::chips(text).into_iter().find(|chip| {
                        if forward {
                            chip.start == start
                        } else {
                            chip.end == start
                        }
                    })
                })
                .flatten();
            match chip {
                Some(chip) => {
                    let mut out = String::with_capacity(text.len());
                    out.push_str(&text[..chip.start]);
                    out.push_str(&text[chip.end..]);
                    edit(out, chip.start, chip.start)
                }
                None => KeyOutcome::Ignore,
            }
        }
    }
}

fn enter(text: &str, start: usize, end: usize) -> KeyOutcome {
    let line_start = line_start(text, start);
    let line_end = line_end(text, start);
    let line = &text[line_start..line_end];
    let before = &text[line_start..start];

    match fence_state(text, line_start) {
        Fence::Inside => {
            if !is_fence(line) {
                let indent = &line[..leading_spaces(line)];
                let indent = &indent[..indent.len().min(before.len())];
                return insert(text, start, end, &format!("\n{indent}"), None);
            }
        }
        Fence::Outside => {
            if is_fence_open(line) && start == line_end {
                let closed = text[line_end..]
                    .split('\n')
                    .skip(1)
                    .any(|later| is_fence(later) && fence_char(later) == fence_char(line));
                let indent = &line[..leading_spaces(line)];
                return if closed {
                    insert(text, start, end, &format!("\n{indent}"), None)
                } else {
                    let fence = fence_run(line);
                    let caret = format!("\n{indent}");
                    insert(
                        text,
                        start,
                        end,
                        &format!("{caret}\n{indent}{fence}"),
                        Some(caret.len()),
                    )
                };
            }
        }
    }

    let Some(prefix) = Prefix::parse(line) else {
        return KeyOutcome::Send;
    };
    if before.len() < prefix.len {
        // The caret is in or before the marker: nothing to continue from.
        return KeyOutcome::Send;
    }
    if line[prefix.len..].trim().is_empty() && start == end {
        // An empty item or quote line: Enter ends the list or quote by dropping its marker.
        let kept = prefix.without_last_marker(line);
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..line_start]);
        out.push_str(&kept);
        let caret = out.len();
        out.push_str(&text[line_end..]);
        return edit(out, caret, caret);
    }
    insert(text, start, end, &format!("\n{}", prefix.next(line)), None)
}

/// Replaces `start..end` with `insertion`; the caret lands after `caret` bytes of it (the end when
/// `None`).
fn insert(
    text: &str,
    start: usize,
    end: usize,
    insertion: &str,
    caret: Option<usize>,
) -> KeyOutcome {
    let mut out = String::with_capacity(text.len() + insertion.len());
    out.push_str(&text[..start]);
    out.push_str(insertion);
    out.push_str(&text[end..]);
    let caret = start + caret.unwrap_or(insertion.len());
    edit(out, caret, caret)
}

fn edit(text: String, start: usize, end: usize) -> KeyOutcome {
    KeyOutcome::Edit(EditorEdit {
        selection_start: utf16_len(&text[..start]),
        selection_end: utf16_len(&text[..end]),
        text,
    })
}

/// The `@` word at the caret that the file menu searches for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionToken {
    /// The byte offset of the `@`.
    pub start: usize,
    /// The byte offset just past the word the caret is in (what a pick replaces).
    pub end: usize,
    /// What follows the `@` up to the caret.
    pub query: String,
}

/// The characters that may come right before a mention's `@` besides whitespace: an opening
/// bracket, a quote or a backtick (v1's token boundary).
const MENTION_OPENERS: &[char] = &['(', '[', '{', '<', '"', '\'', '`'];

/// Whether an `@` preceded by `before` (`None`: the start of the text) opens a mention.
fn opens_mention(before: Option<char>) -> bool {
    before.is_none_or(|c| c.is_whitespace() || MENTION_OPENERS.contains(&c))
}

/// The `@` token the caret (UTF-16 offset) is in, if any: the nearest `@` before the caret in the
/// same word opens the draft or follows whitespace or an opening delimiter (so `a@b.com` and a
/// mid-word `@` never match), and the caret is neither in a fenced code block nor in an inline
/// code span.
#[must_use]
pub fn mention_token(text: &str, caret: u32) -> Option<MentionToken> {
    let caret = byte_offset(text, caret);
    let before = &text[..caret];
    let word = before
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(at, c)| at + c.len_utf8());
    let start = word + before[word..].rfind('@')?;
    if !opens_mention(before[..start].chars().next_back()) {
        return None;
    }
    let query = &before[start + 1..];
    let line_from = line_start(text, start);
    let line = &text[line_from..line_end(text, start)];
    // A fence line (its info string included) and the lines between fences are code.
    if matches!(fence_state(text, line_from), Fence::Inside)
        || is_fence(line)
        || is_fence_open(line)
        || in_code_span(line, start - line_from)
    {
        return None;
    }
    let end = text[caret..]
        .find(char::is_whitespace)
        .map_or(text.len(), |at| caret + at);
    Some(MentionToken {
        start,
        end,
        query: query.to_owned(),
    })
}

impl MentionToken {
    /// Where the token's `@` is in `text` (the text it was found in), in UTF-16 code units: what
    /// the composer's popover is anchored to.
    #[must_use]
    pub fn anchor(&self, text: &str) -> u32 {
        utf16_len(&text[..self.start.min(text.len())])
    }
}

/// The longest `#` query the menu searches for, in characters and words: past either, the text is
/// prose, not a title.
const PULL_QUERY_CHARS: usize = 80;
const PULL_QUERY_WORDS: usize = 8;

/// The `#` token the caret (UTF-16 offset) is in, if any: a `#` that starts a word, with what
/// follows it up to the caret, which may be several words of a pull request's title. A `#`
/// followed by a space or another `#` is a Markdown heading, a number is over at its first space,
/// and a `#` in code is code.
#[must_use]
pub fn pull_request_token(text: &str, caret: u32) -> Option<MentionToken> {
    let caret = byte_offset(text, caret);
    let line_from = line_start(text, caret);
    let start = text[line_from..caret]
        .rmatch_indices('#')
        .map(|(at, _)| line_from + at)
        .find(|at| opens_mention(text[..*at].chars().next_back()))?;
    let query = &text[start + 1..caret];
    if query.starts_with(|c: char| c.is_whitespace() || c == '#')
        || query.chars().count() > PULL_QUERY_CHARS
        || query.split_whitespace().count() > PULL_QUERY_WORDS
    {
        return None;
    }
    if query
        .split_once(char::is_whitespace)
        .is_some_and(|(first, _)| first.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let line = &text[line_from..line_end(text, start)];
    if matches!(fence_state(text, line_from), Fence::Inside)
        || is_fence(line)
        || is_fence_open(line)
        || in_code_span(line, start - line_from)
        // An odd backtick before it is a code span still being typed.
        || text[line_from..start].matches('`').count() % 2 == 1
    {
        return None;
    }
    // The word the caret is in goes with the token; the next one does not.
    let end = if query.ends_with(char::is_whitespace) {
        caret
    } else {
        text[caret..]
            .find(char::is_whitespace)
            .map_or(text.len(), |at| caret + at)
    };
    Some(MentionToken {
        start,
        end,
        query: query.to_owned(),
    })
}

/// Whether byte `at` of `line` is inside an inline code span: between a backtick run and the next
/// run of the same length. A run with no match is literal text.
pub(crate) fn in_code_span(line: &str, at: usize) -> bool {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut open: Option<usize> = None;
    for (i, c) in line.char_indices() {
        if c == '`' {
            open.get_or_insert(i);
        } else if let Some(first) = open.take() {
            runs.push((first, i));
        }
    }
    if let Some(first) = open {
        runs.push((first, line.len()));
    }
    let mut i = 0;
    while i < runs.len() {
        let width = runs[i].1 - runs[i].0;
        match runs[i + 1..].iter().position(|r| r.1 - r.0 == width) {
            Some(offset) => {
                let close = i + 1 + offset;
                if at >= runs[i].1 && at < runs[close].0 {
                    return true;
                }
                i = close + 1;
            }
            None => i += 1,
        }
    }
    false
}

/// What picking `path` writes: `@path `, or `@"path" ` when the path has whitespace.
#[must_use]
pub fn mention_text(path: &str) -> String {
    if path.contains(char::is_whitespace) && !path.contains('"') {
        format!("@\"{path}\" ")
    } else {
        format!("@{path} ")
    }
}

/// `text` with the token replaced by `@path `, and the caret (UTF-16) just after it.
#[must_use]
pub fn mention_insert(text: &str, token: &MentionToken, path: &str) -> (String, u32) {
    let inserted = mention_text(path);
    let mut out = String::with_capacity(text.len() + inserted.len());
    out.push_str(&text[..token.start]);
    out.push_str(&inserted);
    let caret = utf16_len(&out);
    out.push_str(&text[token.end..]);
    (out, caret)
}

/// Sentence and closing punctuation a bare mention's path never ends with (v1's
/// `TRAILING_PUNCTUATION`), so `(see @src/lib.rs).` mentions `src/lib.rs`.
const MENTION_CLOSERS: &[char] = &[
    '.', ',', ';', ':', '!', '?', ')', ']', '}', '>', '\'', '"', '`',
];

/// A complete `@path` / `@"path"` mention in a text ([`mentions`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MentionSpan {
    /// The bytes from the `@` to the end of the path (its closing quote included).
    pub range: Range<usize>,
    /// The path as written, without the `@` or the quotes.
    pub path: String,
}

/// Every mention in `text`, in order, with the grammar [`mention_token`] and [`mention_text`]
/// share: an `@` at the start or after whitespace or an opening delimiter, then a bare run up to
/// whitespace (no second `@`, closing punctuation at its end left out, as in `(@src/lib.rs).`) or
/// a quoted `"path"` on one line. A lone `@`, `a@b.com` and an `@` in a fenced code block
/// or an inline code span are not mentions.
///
/// With `closed`, a mention counts only once it is finished: a bare one is followed by whitespace,
/// a quoted one has its closing quote (the composer, so a pill does not flicker while it is typed).
/// Without it, a bare mention may also end the text (a sent prompt).
pub(crate) fn mentions(text: &str, closed: bool) -> Vec<MentionSpan> {
    let mut found = Vec::new();
    let mut line_from = 0;
    let mut open_fence: Option<char> = None;
    for line in text.split_inclusive('\n') {
        let at_line = line_from;
        line_from += line.len();
        let body = line.strip_suffix('\n').unwrap_or(line);
        match open_fence {
            None if is_fence_open(body) => {
                open_fence = fence_char(body);
                continue;
            }
            Some(c) => {
                if is_fence(body) && fence_char(body) == Some(c) {
                    open_fence = None;
                }
                continue;
            }
            None => {}
        }
        let mut prev: Option<char> = None;
        let mut skip_to = 0;
        for (i, c) in body.char_indices() {
            let starts = c == '@' && opens_mention(prev) && i >= skip_to;
            prev = Some(c);
            if !starts || in_code_span(body, i) {
                continue;
            }
            let rest = &body[i + 1..];
            let parsed = if let Some(quoted) = rest.strip_prefix('"') {
                quoted
                    .find('"')
                    .map(|close| (quoted[..close].to_owned(), 1 + close + 2))
            } else {
                let len = rest.find(char::is_whitespace).unwrap_or(rest.len());
                // Past the line's end is a newline, or the end of the text.
                let ended = len < rest.len() || line.ends_with('\n') || !closed;
                let path = rest[..len].trim_end_matches(MENTION_CLOSERS);
                (ended && !path.contains('@')).then(|| (path.to_owned(), 1 + path.len()))
            };
            let Some((path, len)) = parsed else { continue };
            if path.trim().is_empty() {
                continue;
            }
            found.push(MentionSpan {
                range: at_line + i..at_line + i + len,
                path,
            });
            skip_to = i + len;
        }
    }
    found
}

/// A piece of a sent prompt ([`prompt_segments`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptSegment {
    Text {
        text: String,
    },
    /// A bare `http(s)://` URL in the prompt, as written.
    Link {
        url: String,
    },
    /// An `@path` mention: draw `label` with `icon`, and `path` as the tooltip.
    FileMention {
        path: String,
        label: String,
        icon: FileIconKind,
    },
}

/// `text` (a sent prompt) cut into plain text, URLs and file mentions, in order. A mention's
/// trailing space stays in the text after it, so the text and link segments and the mentions'
/// `@path` forms concatenate back to the prompt. URLs end where `ot-markdown`'s do.
#[must_use]
pub fn prompt_segments(text: &str) -> Vec<PromptSegment> {
    let mut segments = Vec::new();
    let mut at = 0;
    for mention in mentions(text, false) {
        if mention.range.start > at {
            push_text_and_links(&mut segments, &text[at..mention.range.start]);
        }
        segments.push(PromptSegment::FileMention {
            label: mention_label(&mention.path).to_owned(),
            icon: file_icon(&mention.path),
            path: mention.path,
        });
        at = mention.range.end;
    }
    push_text_and_links(&mut segments, &text[at..]);
    segments
}

fn push_text_and_links(segments: &mut Vec<PromptSegment>, text: &str) {
    segments.extend(split_url_runs(text).into_iter().map(|run| match run {
        UrlRun::Text(text) => PromptSegment::Text {
            text: text.to_owned(),
        },
        UrlRun::Url(url) => PromptSegment::Link {
            url: url.to_owned(),
        },
    }));
}

/// Tab and Shift-Tab: shift every list line the selection touches by one level. A level is the
/// line's own marker width (`- ` is 2, `10. ` is 4), which is where CommonMark wants a nested
/// item's marker to start.
fn indent(text: &str, start: usize, end: usize, deeper: bool) -> KeyOutcome {
    // A selection ending at the start of a line does not touch that line.
    let last = if end > start && text[..end].ends_with('\n') {
        end - 1
    } else {
        end
    };
    // (line start, spaces added, spaces removed) for each list line touched.
    let mut shifts: Vec<(usize, usize, usize)> = Vec::new();
    let mut at = line_start(text, start);
    loop {
        let stop = line_end(text, at);
        let line = &text[at..stop];
        if let Some(item) = Prefix::parse(line).and_then(|p| p.item) {
            if deeper {
                shifts.push((at, item.marker_len, 0));
            } else {
                shifts.push((at, 0, leading_spaces(line).min(item.marker_len)));
            }
        }
        if stop >= last || stop >= text.len() {
            break;
        }
        at = stop + 1;
    }
    if shifts.is_empty() {
        return KeyOutcome::Ignore;
    }
    let mut out = String::with_capacity(text.len() + shifts.len() * 4);
    let mut cursor = 0;
    for &(line, added, removed) in &shifts {
        out.push_str(&text[cursor..line]);
        out.extend(std::iter::repeat_n(' ', added));
        cursor = line + removed;
    }
    out.push_str(&text[cursor..]);
    // A position moves with the text it sits in: past an indented line's start it gains the
    // spaces; inside removed spaces it lands where they were.
    let map = |pos: usize| -> usize {
        shifts.iter().fold(pos, |moved, &(line, added, removed)| {
            if pos < line {
                moved
            } else if pos < line + removed {
                moved - (pos - line)
            } else {
                moved + added - removed
            }
        })
    };
    edit(out, map(start), map(end))
}

/// A line's quote and list prefix: `> > - [ ] ` and friends.
#[derive(Debug)]
struct Prefix {
    /// Bytes from the line start to the end of the prefix (content starts here).
    len: usize,
    /// The list item, when the line is one.
    item: Option<Item>,
}

#[derive(Debug)]
struct Item {
    /// Where the marker starts (after quotes and indent).
    start: usize,
    /// The marker's width with the spaces after it (`- ` is 2, `10. ` is 4).
    marker_len: usize,
    /// The item's number and delimiter, for an ordered list.
    number: Option<(u64, char)>,
    task: bool,
}

impl Prefix {
    fn parse(line: &str) -> Option<Self> {
        let mut at = 0;
        loop {
            let spaces = leading_spaces(&line[at..]);
            if spaces <= 3 && line[at + spaces..].starts_with('>') {
                at += spaces + 1;
                at += usize::from(line[at..].starts_with(' '));
            } else {
                break;
            }
        }
        let start = at + leading_spaces(&line[at..]);
        let rest = &line[start..];
        let marker_len = list_marker_len(rest);
        if marker_len == 0 {
            return (at > 0).then_some(Self {
                len: at,
                item: None,
            });
        }
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let number = rest[..digits]
            .parse::<u64>()
            .ok()
            .zip(rest[digits..].chars().next());
        let mut len = start + marker_len;
        let after = &line[len..];
        let task = ["[ ] ", "[x] ", "[X] "]
            .iter()
            .any(|b| after.starts_with(b))
            || ["[ ]", "[x]", "[X]"].contains(&after);
        if task {
            len += after.len().min(4);
        }
        Some(Self {
            len,
            item: Some(Item {
                start,
                marker_len,
                number,
                task,
            }),
        })
    }

    /// The prefix the next line starts with: the same quotes and indent, the next number, a fresh
    /// task box.
    fn next(&self, line: &str) -> String {
        let Some(item) = &self.item else {
            return line[..self.len].to_owned();
        };
        let marker = &line[item.start..item.start + item.marker_len];
        let bullet = marker.trim_end();
        let spacing = match &marker[bullet.len()..] {
            "" => " ",
            spacing => spacing,
        };
        let bullet = match item.number {
            Some((n, delim)) => format!("{}{delim}", n.saturating_add(1)),
            None => bullet.to_owned(),
        };
        let task = if item.task { "[ ] " } else { "" };
        format!("{}{bullet}{spacing}{task}", &line[..item.start])
    }

    /// The line with its innermost marker removed: an item loses its bullet, a quote its last `>`.
    fn without_last_marker(&self, line: &str) -> String {
        if let Some(item) = &self.item {
            return line[..item.start].trim_end_matches(' ').to_owned();
        }
        let head = line[..self.len].trim_end();
        head.strip_suffix('>').unwrap_or(head).trim_end().to_owned()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fence {
    Inside,
    Outside,
}

/// Whether the line starting at `line_start` sits inside a fenced code block opened above it.
/// Whether the line starting at byte `line_start` is inside a fenced code block, or opens one.
pub(crate) fn fence_holds(text: &str, line_start: usize) -> bool {
    let line = text[line_start..].split('\n').next().unwrap_or_default();
    matches!(fence_state(text, line_start), Fence::Inside) || is_fence(line)
}

fn fence_state(text: &str, line_start: usize) -> Fence {
    let mut open: Option<char> = None;
    for line in text[..line_start].split('\n') {
        match open {
            None if is_fence_open(line) => open = fence_char(line),
            Some(c) if is_fence(line) && fence_char(line) == Some(c) => open = None,
            _ => {}
        }
    }
    if open.is_some() {
        Fence::Inside
    } else {
        Fence::Outside
    }
}

/// A line that opens a fence: a fence, optionally followed by an info string (` ```rust `).
fn is_fence_open(line: &str) -> bool {
    let run = fence_run(line);
    if run.len() < 3 {
        return false;
    }
    let indent = leading_spaces(line);
    // A backtick fence's info string may not contain a backtick.
    indent <= 3 && !(run.starts_with('`') && line[indent + run.len()..].contains('`'))
}

/// The fence characters at the start of `line` (after up to three spaces): "```", "~~~~".
fn fence_run(line: &str) -> &str {
    let indent = leading_spaces(line);
    let rest = &line[indent..];
    match rest.chars().next() {
        Some(c @ ('`' | '~')) => &rest[..rest.chars().take_while(|&x| x == c).count()],
        _ => "",
    }
}

fn fence_char(line: &str) -> Option<char> {
    fence_run(line).chars().next()
}

fn leading_spaces(text: &str) -> usize {
    text.bytes().take_while(|&b| b == b' ').count()
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

pub(crate) fn utf16_len(text: &str) -> u32 {
    u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX)
}

/// The byte offset of the `utf16`th code unit, clamped to the text and to a char boundary (a
/// position inside a surrogate pair lands before the character).
pub(crate) fn byte_offset(text: &str, utf16: u32) -> usize {
    let mut units = 0u32;
    for (byte, c) in text.char_indices() {
        let next = units + c.len_utf16() as u32;
        if next > utf16 {
            return byte;
        }
        units = next;
    }
    text.len()
}

#[cfg(test)]
mod tests {
    /// A made-up key, put together here so that no scanner takes the source for a leak.
    fn made_up(prefix: &str) -> String {
        format!("{prefix}madeUp1x5y6Z7w8V9u0T1s2R3q4")
    }

    /// The names of the keys a paste has, and what goes in the draft.
    fn keys_of(pasted: &str) -> Option<(Vec<String>, String)> {
        let secure = PasteAllows {
            secure_keys: true,
            ..allows(false, false, false)
        };
        match paste_action("ab", 1, 1, pasted, &[], secure) {
            PasteAction::Keys { keys, rest, .. } => {
                assert!(keys.iter().all(|key| !rest.contains(key.value.expose())));
                Some((keys.into_iter().map(|key| key.name).collect(), rest))
            }
            PasteAction::Insert => None,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_pasted_key_is_kept_out_of_the_draft() {
        let key = made_up("sk-ant-");
        let one = |name: &str| Some((vec![name.to_owned()], String::new()));
        assert_eq!(keys_of(&key), one("ANTHROPIC_API_KEY"));
        assert_eq!(keys_of(&format!("  {key}\n")), one("ANTHROPIC_API_KEY"));
        assert_eq!(keys_of(&format!("MINE={key}")), one("MINE"));
        assert_eq!(keys_of(&format!("export MINE=\"{key}\"")), one("MINE"));
        assert_eq!(keys_of(&format!("MINE = '{key}'\r\n")), one("MINE"));

        let mix = format!("# local\r\nA={key}\r\nRUST_LOG=debug\r\n{key}\r\nUse both");
        assert_eq!(
            keys_of(&mix),
            Some((
                vec!["A".to_owned(), "ANTHROPIC_API_KEY".to_owned()],
                "# local\nRUST_LOG=debug\nUse both".to_owned()
            ))
        );
    }

    #[test]
    fn what_is_no_key_on_its_own_line_pastes_as_before() {
        let key = made_up("sk-ant-");
        for text in [
            format!("Use {key} for it"),
            format!("VITE_KEY={key}"),
            format!("export NEXT_PUBLIC_KEY={key}"),
            format!("EXPO_PUBLIC_KEY='{key}'"),
            format!("REACT_APP_KEY={key}"),
            format!("let key = \"{key}\";"),
            format!("https://example.com/?key={key}"),
            "221ead20c0ffee221ead20c0ffee221ead20c0ff".to_owned(),
            "01a2c5bb-37f5-72e6-bb08-7070757a7910".to_owned(),
            "https://example.com/a?b=c".to_owned(),
            "fn main() {\n    let a = 1;\n}\n".to_owned(),
            "RUST_LOG=debug\nPORT=3000".to_owned(),
        ] {
            assert_eq!(keys_of(&text), None, "{text}");
        }
        assert_eq!(
            paste_action("", 0, 0, &key, &[], allows(false, false, true)),
            PasteAction::Insert,
            "not offered there"
        );
    }

    #[test]
    fn a_long_rest_beside_a_key_is_attached_without_it() {
        let key = made_up("sk-ant-");
        let pasted = format!("{}A={key}\n", "a line of a log\n".repeat(2000));
        let secure = PasteAllows {
            secure_keys: true,
            ..allows(false, false, true)
        };
        let PasteAction::Keys {
            keys,
            rest,
            attach_rest,
        } = paste_action("", 0, 0, &pasted, &[], secure)
        else {
            panic!("no key");
        };
        assert!(attach_rest && keys.len() == 1 && !rest.contains(&key));
        assert!(!format!("{keys:?}").contains(&key));
    }

    #[test]
    fn every_key_has_a_mark_the_page_looks_for() {
        let marks = key_marks();
        for prefix in ["sk-ant-", "sk-or-", "AKIA"] {
            let key = made_up(prefix);
            assert!(marks.split(' ').any(|mark| key.contains(mark)), "{prefix}");
        }
    }

    fn allows(link_issues: bool, chip_pull_requests: bool, attach: bool) -> PasteAllows {
        PasteAllows {
            link_issues,
            chip_pull_requests,
            attach,
            secure_keys: false,
        }
    }

    #[test]
    fn a_pasted_issue_url_links_only_where_the_chat_can_link() {
        let url = " https://github.com/o/r/issues/42\n";
        assert_eq!(
            paste_action("ab", 1, 1, url, &[], allows(true, false, false)),
            PasteAction::LinkIssue {
                url: "https://github.com/o/r/issues/42".to_owned()
            }
        );
        assert_eq!(
            paste_action("ab", 1, 1, url, &[], allows(false, false, false)),
            PasteAction::Insert
        );
        assert_eq!(
            paste_action(
                "ab",
                1,
                1,
                "https://github.com/o/r/pull/42",
                &[],
                allows(true, false, false)
            ),
            PasteAction::Insert
        );
        assert_eq!(
            paste_action(
                "ab",
                1,
                1,
                "see https://github.com/o/r/issues/42",
                &[],
                allows(true, false, false)
            ),
            PasteAction::Insert
        );
    }
    use super::*;

    /// Runs `key` on `text`, whose caret (or selection, two of them) is marked with `|`, and
    /// returns the outcome with the result's selection marked the same way.
    fn press(marked: &str, key: EditorKey) -> Result<String, KeyOutcome> {
        let first = marked.find('|').map(|i| utf16_len(&marked[..i]));
        let text: String = marked.replace('|', "");
        let second = marked
            .rfind('|')
            .map(|i| utf16_len(&marked[..i]) - u32::from(marked.matches('|').count() == 2));
        let (a, b) = (first.unwrap_or(0), second.unwrap_or(0));
        match handle_key(&text, a, b, key) {
            KeyOutcome::Edit(edit) => {
                let s = byte_offset(&edit.text, edit.selection_start);
                let e = byte_offset(&edit.text, edit.selection_end);
                let mut out = edit.text.clone();
                if s == e {
                    out.insert(s, '|');
                } else {
                    out.insert(e, '|');
                    out.insert(s, '|');
                }
                Ok(out)
            }
            other => Err(other),
        }
    }

    fn enter(marked: &str) -> Result<String, KeyOutcome> {
        press(marked, EditorKey::Enter)
    }

    #[test]
    fn enter_sends_plain_text() {
        assert_eq!(enter("hello|"), Err(KeyOutcome::Send));
        assert_eq!(enter("# Title|"), Err(KeyOutcome::Send));
        assert_eq!(enter(""), Err(KeyOutcome::Send));
    }

    #[test]
    fn enter_continues_bullets_numbers_and_tasks() {
        assert_eq!(enter("- one|").as_deref(), Ok("- one\n- |"));
        assert_eq!(enter("* one|").as_deref(), Ok("* one\n* |"));
        assert_eq!(enter("  - nested|").as_deref(), Ok("  - nested\n  - |"));
        assert_eq!(enter("1. one|").as_deref(), Ok("1. one\n2. |"));
        assert_eq!(enter("9) nine|").as_deref(), Ok("9) nine\n10) |"));
        assert_eq!(enter("- [x] done|").as_deref(), Ok("- [x] done\n- [ ] |"));
        assert_eq!(enter("> - quoted|").as_deref(), Ok("> - quoted\n> - |"));
    }

    #[test]
    fn enter_splits_an_item_at_the_caret() {
        assert_eq!(enter("- one|two").as_deref(), Ok("- one\n- |two"));
    }

    #[test]
    fn enter_replaces_a_selection() {
        assert_eq!(enter("- one |big| two").as_deref(), Ok("- one \n- | two"));
    }

    #[test]
    fn enter_on_an_empty_item_ends_the_list() {
        assert_eq!(enter("- one\n- |").as_deref(), Ok("- one\n|"));
        assert_eq!(enter("- one\n- [ ] |").as_deref(), Ok("- one\n|"));
        assert_eq!(enter("- one\n  - |").as_deref(), Ok("- one\n|"));
        assert_eq!(enter("> - a\n> - |").as_deref(), Ok("> - a\n>|"));
    }

    #[test]
    fn enter_before_the_marker_sends() {
        assert_eq!(enter("|- one"), Err(KeyOutcome::Send));
    }

    #[test]
    fn enter_continues_and_ends_quotes() {
        assert_eq!(enter("> said|").as_deref(), Ok("> said\n> |"));
        assert_eq!(enter("> > deep|").as_deref(), Ok("> > deep\n> > |"));
        assert_eq!(enter("> said\n> |").as_deref(), Ok("> said\n|"));
        assert_eq!(enter("> > a\n> > |").as_deref(), Ok("> > a\n>|"));
    }

    #[test]
    fn enter_inside_a_code_block_is_a_newline() {
        assert_eq!(
            enter("```\nlet a|\n```").as_deref(),
            Ok("```\nlet a\n|\n```")
        );
        assert_eq!(
            enter("```\n    indented|\n```").as_deref(),
            Ok("```\n    indented\n    |\n```")
        );
        // A list marker inside code is just code.
        assert_eq!(enter("```\n- x|\n```").as_deref(), Ok("```\n- x\n|\n```"));
        // After the closing fence, Enter sends again.
        assert_eq!(enter("```\nx\n```|"), Err(KeyOutcome::Send));
        assert_eq!(enter("~~~\nx\n~~~\nafter|"), Err(KeyOutcome::Send));
        // A ``` line inside a ~~~ block does not close it.
        assert_eq!(enter("~~~\n```\nx|").as_deref(), Ok("~~~\n```\nx\n|"));
    }

    #[test]
    fn enter_on_an_opening_fence_closes_it() {
        assert_eq!(enter("```|").as_deref(), Ok("```\n|\n```"));
        assert_eq!(enter("```rust|").as_deref(), Ok("```rust\n|\n```"));
        assert_eq!(enter("~~~~|").as_deref(), Ok("~~~~\n|\n~~~~"));
        // Already closed below: only a newline.
        assert_eq!(enter("```|\nx\n```").as_deref(), Ok("```\n|\nx\n```"));
    }

    #[test]
    fn tab_indents_and_outdents_list_lines() {
        assert_eq!(
            press("- a\n- b|", EditorKey::Tab).as_deref(),
            Ok("- a\n  - b|")
        );
        assert_eq!(
            press("- a\n  - b|", EditorKey::ShiftTab).as_deref(),
            Ok("- a\n- b|")
        );
        assert_eq!(
            press("1. a\n2. b|", EditorKey::Tab).as_deref(),
            Ok("1. a\n   2. b|")
        );
        assert_eq!(press("- b|", EditorKey::ShiftTab).as_deref(), Ok("- b|"));
    }

    #[test]
    fn tab_moves_every_selected_item() {
        assert_eq!(
            press("|- a\n- b|\ntext", EditorKey::Tab).as_deref(),
            Ok("  |- a\n  - b|\ntext")
        );
        assert_eq!(
            press("  - |a\n  - b|", EditorKey::ShiftTab).as_deref(),
            Ok("- |a\n- b|")
        );
    }

    #[test]
    fn tab_outside_a_list_is_the_platforms() {
        assert_eq!(press("plain|", EditorKey::Tab), Err(KeyOutcome::Ignore));
        assert_eq!(
            press("> quote|", EditorKey::ShiftTab),
            Err(KeyOutcome::Ignore)
        );
    }

    #[test]
    fn positions_are_utf16_and_clamped() {
        // "é" is one unit, "👍" two: the caret after "👍" is unit 4.
        let text = "- é👍";
        assert_eq!(
            handle_key(text, 5, 5, EditorKey::Enter),
            KeyOutcome::Edit(EditorEdit {
                text: "- é👍\n- ".to_owned(),
                selection_start: 8,
                selection_end: 8,
            })
        );
        // Past the end clamps to the end; inside the surrogate pair lands before it.
        assert!(matches!(
            handle_key(text, 99, 99, EditorKey::Enter),
            KeyOutcome::Edit(_)
        ));
        assert_eq!(byte_offset(text, 4), "- é".len());
    }

    #[test]
    fn chips_are_styled_and_deleted_whole() {
        let chip = "[Fix it](openthrottle://chat/01a2344c-9c46-7d8e-8b63-3a266532109f)";
        let text = format!("see {chip} ok");
        let runs = highlight(&text);
        let chip_text: String = runs
            .iter()
            .filter(|r| r.style.chip)
            .map(|r| r.text.as_str())
            .collect();
        assert_eq!(chip_text, chip);
        assert!(
            runs.iter()
                .filter(|r| !r.style.chip)
                .all(|r| !r.text.contains("openthrottle"))
        );

        let after = format!("see {chip}| ok");
        assert_eq!(
            press(&after, EditorKey::Backspace).as_deref(),
            Ok("see | ok")
        );
        let before = format!("see |{chip} ok");
        assert_eq!(press(&before, EditorKey::Delete).as_deref(), Ok("see | ok"));
        assert_eq!(
            press("plain|", EditorKey::Backspace),
            Err(KeyOutcome::Ignore)
        );
        assert_eq!(
            press(&before, EditorKey::Backspace),
            Err(KeyOutcome::Ignore)
        );
    }

    #[test]
    fn pasting_a_chat_link_makes_a_chip() {
        let chats = [ChatRefView {
            id: "01a2344c-9c46-7d8e-8b63-3a266532109f".to_owned(),
            title: "Fix it".to_owned(),
        }];
        let link = "openthrottle://chat/01a2344c-9c46-7d8e-8b63-3a266532109f";
        let edit = paste("👍 ", 3, 3, link, &chats).expect("a chip");
        assert_eq!(edit.text, format!("👍 [Fix it]({link})"));
        assert_eq!(edit.selection_start, utf16_len(&edit.text));
        assert_eq!(paste("x", 1, 1, "just text", &chats), None);
    }

    #[test]
    fn highlight_reports_utf16_ranges_covering_the_draft() {
        let text = "👍 **b**";
        let runs = highlight(text);
        assert_eq!(runs.first().map(|r| r.start), Some(0));
        assert_eq!(runs.last().map(|r| r.end), Some(utf16_len(text)));
        assert_eq!(
            runs.iter().map(|r| r.text.as_str()).collect::<String>(),
            text
        );
        let bold = runs.iter().find(|r| r.text == "b");
        assert_eq!(bold.map(|r| (r.start, r.style.strong)), Some((5, true)));
        assert!(highlight("").is_empty());
    }

    fn mention(path: &str) -> PromptSegment {
        PromptSegment::FileMention {
            path: path.to_owned(),
            label: mention_label(path).to_owned(),
            icon: file_icon(path),
        }
    }

    fn text(t: &str) -> PromptSegment {
        PromptSegment::Text { text: t.to_owned() }
    }

    fn link(u: &str) -> PromptSegment {
        PromptSegment::Link { url: u.to_owned() }
    }

    #[test]
    fn prompt_segments_split_out_urls() {
        assert_eq!(
            prompt_segments("rebase https://github.com/o/r/pull/231 with main"),
            vec![
                text("rebase "),
                link("https://github.com/o/r/pull/231"),
                text(" with main")
            ]
        );
        assert_eq!(
            prompt_segments("see https://example.com/a."),
            vec![text("see "), link("https://example.com/a"), text(".")]
        );
        assert_eq!(
            prompt_segments("(http://a.io/x), https://b.io"),
            vec![
                text("("),
                link("http://a.io/x"),
                text("), "),
                link("https://b.io")
            ]
        );
        assert_eq!(
            prompt_segments("@a.rs https://b.io"),
            vec![mention("a.rs"), text(" "), link("https://b.io")]
        );
        assert_eq!(
            prompt_segments("no url here, example.com"),
            vec![text("no url here, example.com")]
        );
    }

    #[test]
    fn prompt_segments_split_out_mentions() {
        assert_eq!(prompt_segments("just words"), vec![text("just words")]);
        assert!(prompt_segments("").is_empty());
        assert_eq!(
            prompt_segments("look at @src/lib.rs please"),
            vec![text("look at "), mention("src/lib.rs"), text(" please")]
        );
        assert_eq!(
            prompt_segments("@a.rs and @b/c.md"),
            vec![mention("a.rs"), text(" and "), mention("b/c.md")]
        );
        assert_eq!(
            prompt_segments("read @\"my docs/read me.md\" now"),
            vec![text("read "), mention("my docs/read me.md"), text(" now")]
        );
        assert_eq!(
            prompt_segments("in @databases/migrations/ ok"),
            vec![text("in "), mention("databases/migrations/"), text(" ok")]
        );
        let segments = prompt_segments("in @databases/migrations/ ok");
        assert!(matches!(
            &segments[1],
            PromptSegment::FileMention { label, icon: FileIconKind::Folder, .. } if label == "migrations/"
        ));
    }

    #[test]
    fn prompt_segments_span_lines() {
        assert_eq!(
            prompt_segments("first @a.rs\nthen @b.ts\n"),
            vec![
                text("first "),
                mention("a.rs"),
                text("\nthen "),
                mention("b.ts"),
                text("\n"),
            ]
        );
    }

    #[test]
    fn prompt_segments_take_mentions_after_delimiters_without_closing_punctuation() {
        assert_eq!(
            prompt_segments("see (@src/lib.rs). and [@b.md]"),
            vec![
                text("see ("),
                mention("src/lib.rs"),
                text("). and ["),
                mention("b.md"),
                text("]"),
            ]
        );
        assert_eq!(
            prompt_segments("open '@databases/migrations/'"),
            vec![text("open '"), mention("databases/migrations/"), text("'")]
        );
    }

    #[test]
    fn prompt_segments_leave_non_mentions_as_text() {
        for plain in [
            "mail a@b.com today",
            "a lone @ sign",
            "code `@a.rs` here",
            "```\n@a.rs\n```",
            "an @\"unclosed quote",
            "@a@b",
        ] {
            assert_eq!(prompt_segments(plain), vec![text(plain)], "{plain}");
        }
    }

    #[test]
    fn closed_mentions_wait_for_their_end() {
        assert!(mentions("see @src/li", true).is_empty());
        assert_eq!(mentions("see @src/lib.rs ", true).len(), 1);
        assert_eq!(mentions("see @src/lib.rs\nmore", true).len(), 1);
        assert!(mentions("see @\"a b", true).is_empty());
        assert_eq!(mentions("see @\"a b\"", true).len(), 1);
        assert_eq!(mentions("see @src/li", false).len(), 1);
    }

    #[test]
    fn finished_mentions_are_marked_with_their_at_alone() {
        let text = "see @src/lib.rs and @\"my docs/a.md\" ok";
        let runs = highlight(text);
        assert_eq!(
            runs.iter().map(|r| r.text.as_str()).collect::<String>(),
            text
        );
        let ats: Vec<&EditorRun> = runs.iter().filter(|r| r.style.mention_at).collect();
        assert_eq!(ats.len(), 2);
        assert!(ats.iter().all(|r| r.text == "@"));
        let marked: String = runs
            .iter()
            .filter(|r| r.style.mention.is_some())
            .map(|r| r.text.as_str())
            .collect();
        assert_eq!(marked, "@src/lib.rs@\"my docs/a.md\"");
        assert_eq!(
            runs.iter()
                .find(|r| r.style.mention_at)
                .and_then(|r| r.style.mention),
            Some(FileIconKind::Rust)
        );
    }

    #[test]
    fn unfinished_and_code_mentions_are_not_marked() {
        for text in [
            "typing @src/li",
            "open @\"a b",
            "`@a.rs` ",
            "```\n@a.rs \n```",
            "a@b.com ",
        ] {
            let runs = highlight(text);
            assert_eq!(
                runs.iter().map(|r| r.text.as_str()).collect::<String>(),
                text
            );
            assert!(runs.iter().all(|r| r.style.mention.is_none()), "{text}");
        }
    }

    #[test]
    fn mention_runs_still_cover_the_draft_in_utf16() {
        let text = "👍 @a.rs\n**bold** @b.md @c/ **@no.md**";
        let runs = highlight(text);
        assert_eq!(
            runs.iter().map(|r| r.text.as_str()).collect::<String>(),
            text
        );
        assert_eq!(runs.last().map(|r| r.end), Some(utf16_len(text)));
        for pair in runs.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
        }
        assert_eq!(runs.iter().filter(|r| r.style.mention_at).count(), 3);
    }

    #[test]
    fn a_pasted_pull_request_url_is_a_chip_and_an_issue_url_still_links() {
        let paste =
            |url: &str, pulls| paste_action("ab", 1, 1, url, &[], allows(true, pulls, false));
        let pull = "https://github.com/o/r/pull/42";
        assert_eq!(
            paste(pull, true),
            PasteAction::PullRequest {
                url: pull.to_owned()
            }
        );
        assert_eq!(paste(pull, false), PasteAction::Insert);
        let issue = "https://github.com/o/r/issues/42";
        assert_eq!(
            paste(issue, true),
            PasteAction::LinkIssue {
                url: issue.to_owned()
            }
        );
    }

    #[test]
    fn a_hash_starts_a_pull_request_search_but_not_a_heading_or_code() {
        let token =
            |text: &str| pull_request_token(text, utf16_len(text)).map(|t| (t.query, t.start));
        assert_eq!(token("#"), Some((String::new(), 0)));
        assert_eq!(token("see #12"), Some(("12".to_owned(), 4)));
        assert_eq!(
            token("#part of a title"),
            Some(("part of a title".to_owned(), 0))
        );
        assert_eq!(token("(#fix"), Some(("fix".to_owned(), 1)));
        // A heading, at any level.
        assert_eq!(token("# Heading"), None);
        assert_eq!(token("## Heading"), None);
        assert_eq!(token("# "), None);
        // Mid-word, and a number that is done.
        assert_eq!(token("C#"), None);
        assert_eq!(token("#12 is broken"), None);
        assert_eq!(token("#12 "), None);
        // Code.
        assert_eq!(token("`#12"), None);
        assert_eq!(token("`let a = #"), None);
        assert_eq!(token("`a` #12"), Some(("12".to_owned(), 4)));
        assert_eq!(token("```\n#12"), None);
        assert_eq!(token("```sh #1"), None);
        assert_eq!(token("`x #y` z"), None);
        // Only its own line.
        assert_eq!(token("#fix\nmore"), None);
        // The word the caret is in goes with it.
        let inside = pull_request_token("#12x y", 2).unwrap_or_else(|| panic!("a token"));
        assert_eq!((inside.query.as_str(), inside.end), ("1", 4));
    }

    #[test]
    fn a_long_paste_becomes_a_file_only_where_one_can_be_attached() {
        let long = "a\r\n".repeat(201);
        assert_eq!(
            paste_action("", 0, 0, &long, &[], allows(false, false, true)),
            PasteAction::AttachText("a\n".repeat(201))
        );
        assert_eq!(
            paste_action("", 0, 0, &long, &[], allows(false, false, false)),
            PasteAction::Insert
        );
        assert_eq!(
            paste_action("", 0, 0, "short", &[], allows(false, false, true)),
            PasteAction::Insert
        );
        // Too big to be a text attachment: it stays in the draft, where the count shows.
        let huge = "x".repeat(CONTEXT_TEXT_MAX_BYTES + 1);
        assert_eq!(
            paste_action("", 0, 0, &huge, &[], allows(false, false, true)),
            PasteAction::Insert
        );
    }
}
