//! The Files view of a thread (plan 01a29eaa, decisions 4, 10 to 15): a tree of each checkout's
//! files read lazily by folder, a highlighted viewer with line numbers, and a plain text editor.
//!
//! The model belongs to the thread's [`crate::chat_changes::ChatChangesModel`], which owns the
//! pane the Files view shows in and tells it the thread's checkouts and whether a turn runs. Every
//! byte goes through otd (`chat.files.list`, `.read`, `.write`), never the client's disk.
//!
//! **Opening.** A text file opens highlighted. An image opens in the attachment previewer
//! ([`Effect::PreviewChatFile`]). Any other binary file, and one over 1 MiB, shows its size.
//!
//! **Saving.** Edit turns the viewer into a text area; Save sends the text with the fingerprint
//! the file was read at. It is disabled while a turn of the thread runs (decision 10). A save the
//! daemon refuses because the file changed on disk keeps the edit and offers Reload (the
//! default), Overwrite and Copy my edit (decision 11). Leaving a file, or the pane, with unsaved
//! edits asks first.

use std::collections::{BTreeMap, BTreeSet};

use ot_client::domain::{ChatId, CheckoutId};
use ot_client::{
    ChatFileContent, ChatFileEntry, ChatFileList, ChatFileWritten, Conflict, FileKind,
};

use crate::attachments::size_label;
use crate::chat_changes::ThreadPane;
use crate::client::ClientFailure;
use crate::effect::Effect;
use crate::markdown::{CodeClass, highlight_code};
use crate::toasts::Toast;

/// Why Save is off while the thread's turn runs.
pub const WAIT_FOR_TURN: &str = "Wait for the turn to finish";

/// The most lines the viewer draws; a longer file is cut with a note (Edit shows all of it).
pub const VIEW_LINES_MAX: usize = 2000;

/// One checkout of the thread whose files the tree lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilesRoot {
    pub checkout_id: CheckoutId,
    /// The repository's name.
    pub name: String,
    /// The checkout's absolute path.
    pub path: String,
}

/// What the user can do in the Files view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilesInput {
    /// Open or close a folder (`checkout` is the root's `FileRowView::checkout`; an empty `path`
    /// is the checkout's root).
    ToggleDir { checkout: String, path: String },
    /// Open the file `path` of a checkout.
    OpenFile { checkout: String, path: String },
    /// Open a file by the path a reply wrote: absolute, or relative to the checkout, with an
    /// optional `:line`.
    OpenPath { path: String },
    /// The tree's filter field.
    SetFilter { text: String },
    /// Show gitignored entries too, dimmed (kept per device by the app).
    SetShowIgnored { show: bool },
    /// Read the tree and the open file again.
    Refresh,
    /// Go back from the open file to the tree.
    CloseFile,
    /// Show the file in a text area.
    StartEdit,
    /// Leave the text area (asks first with unsaved edits).
    StopEdit,
    /// The text area changed.
    SetText { text: String },
    /// ⌘S / Ctrl+S, or the Save button.
    Save,
    /// After a `changedOnDisk` refusal: read the file again and drop the edit (the default).
    Reload,
    /// After a `changedOnDisk` refusal: save over what is on disk.
    Overwrite,
    /// After a `changedOnDisk` refusal: copy the edit to the clipboard, then reload.
    CopyMine,
    /// The unsaved-edits prompt: throw the edits away and go on.
    ConfirmDiscard,
    /// The unsaved-edits prompt: stay in the file.
    KeepEditing,
    /// Open the image or the file in the previewer again.
    Preview,
    /// Save a copy of the open file, whatever it is (a save panel asks where).
    SaveCopy,
    /// Save a copy of the file a reply's link or code span names (as `OpenPath` reads it).
    DownloadPath { path: String },
    /// A click on a line's number in the viewer; `extend` (Shift) makes the range from the line
    /// last picked. Picking the only picked line again lets it go.
    SelectLine { line: u32, extend: bool },
    /// Drop the picked lines.
    ClearSelection,
    /// The comment typed on the picked lines.
    SetNote { text: String },
}

/// Lines of the open file picked in the viewer, to quote or comment on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSelection {
    pub checkout: CheckoutId,
    pub path: String,
    /// The repository's name, when the thread has several checkouts.
    pub repository: Option<String>,
    /// First and last line, 1-based, `start <= end`.
    pub start: u32,
    pub end: u32,
    /// The lines themselves, joined with newlines.
    pub text: String,
    /// What the user wrote about them (taken with [`ChatFilesModel::take_selection`]).
    pub comment: String,
}

/// What can happen to the Files view besides the user's input.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Listed {
        generation: u64,
        checkout_id: CheckoutId,
        dir: String,
        outcome: Result<ChatFileList, ClientFailure>,
    },
    Read {
        generation: u64,
        outcome: Result<ChatFileContent, ClientFailure>,
    },
    Written {
        generation: u64,
        outcome: Result<ChatFileWritten, ClientFailure>,
    },
}

/// What a guarded move waits on while the unsaved-edits prompt shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Pending {
    Close,
    StopEdit,
    Open { checkout: CheckoutId, path: String },
    Path(String),
    Pane(ThreadPane),
}

#[derive(Debug, Default)]
struct Listing {
    entries: Vec<ChatFileEntry>,
    loading: bool,
    error: Option<String>,
}

#[derive(Debug)]
struct TextFile {
    text: String,
    fingerprint: String,
    lines: Vec<FileLineView>,
    total_lines: u32,
    /// The text area's content while editing.
    edit: Option<String>,
    /// What a save in flight sent.
    saving: Option<String>,
    /// The daemon refused a save: the file changed on disk.
    conflict: bool,
    error: Option<String>,
}

#[derive(Debug)]
enum State {
    Loading,
    Failed(String),
    Text(TextFile),
    Image { size: u64 },
    Binary { size: u64 },
    TooLarge { size: u64 },
}

#[derive(Debug)]
struct Open {
    checkout: CheckoutId,
    path: String,
    focus_line: Option<u32>,
    /// Picked lines: the one clicked first, and the other end.
    picked: Option<(u32, u32)>,
    note: String,
    state: State,
}

/// The Files view's model.
#[derive(Debug, Default)]
pub struct ChatFilesModel {
    chat_id: Option<ChatId>,
    online: bool,
    turn_running: bool,
    roots: Vec<FilesRoot>,
    listings: BTreeMap<(CheckoutId, String), Listing>,
    expanded: BTreeSet<(CheckoutId, String)>,
    /// The folder a sent `@folder/` chip showed; drawn selected until a file opens.
    shown_dir: Option<(CheckoutId, String)>,
    filter: String,
    show_ignored: bool,
    /// Tells a late listing from an earlier tree's.
    list_generation: u64,
    open: Option<Open>,
    read_generation: u64,
    write_generation: u64,
    pending: Option<Pending>,
    /// A save went through since the last [`Self::take_saved`].
    saved: bool,
}

/// One word of a highlighted line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSpanView {
    pub text: String,
    pub class: CodeClass,
}

/// One line of the viewer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLineView {
    pub number: u32,
    pub spans: Vec<FileSpanView>,
}

/// One row of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRowView {
    /// The checkout (`FilesInput::OpenFile::checkout`).
    pub checkout: String,
    /// The path relative to the checkout; empty for a repository's heading.
    pub path: String,
    pub name: String,
    pub depth: u32,
    pub is_dir: bool,
    /// A repository's heading, drawn when the thread has several.
    pub heading: bool,
    pub expanded: bool,
    pub loading: bool,
    pub ignored: bool,
    pub selected: bool,
}

/// What the viewer shows of the open file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileBodyView {
    Loading,
    Failed(String),
    /// Highlighted lines; `more` lines were cut.
    Text {
        lines: Vec<FileLineView>,
        more: u32,
    },
    /// The text area.
    Editor {
        text: String,
        lines: u32,
    },
    /// An image, opened in the previewer.
    Image {
        size_label: String,
    },
    /// A file that is not text, or text over 1 MiB: only its size.
    NoPreview {
        size_label: String,
        note: String,
    },
}

/// The open file, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenFileView {
    pub checkout: String,
    pub path: String,
    pub name: String,
    pub repository_name: String,
    pub body: FileBodyView,
    pub editing: bool,
    pub dirty: bool,
    pub saving: bool,
    /// Text can be edited.
    pub can_edit: bool,
    /// Why Save is off: a turn runs, the daemon is away, or there is nothing to save.
    pub save_disabled_reason: Option<String>,
    /// A save was refused because the file changed on disk: Reload, Overwrite, Copy my edit.
    pub conflict: bool,
    /// A save failed for another reason.
    pub error: Option<String>,
    /// The file has a change in the Changes view (the app fills it in).
    pub changed: bool,
    /// A line a link named, to mark.
    pub focus_line: Option<u32>,
    /// The picked lines, first and last (1-based).
    pub selection_start: Option<u32>,
    pub selection_end: Option<u32>,
    /// The comment typed on them.
    pub note: String,
}

/// The Files view, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilesView {
    pub rows: Vec<FileRowView>,
    pub filter: String,
    pub show_ignored: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub empty_message: Option<String>,
    pub file: Option<OpenFileView>,
    /// The unsaved-edits prompt shows.
    pub discard_prompt: bool,
    pub stale: bool,
}

impl FilesView {
    /// Save is off while a turn of the thread runs (the model learns it with each input; the view
    /// is built more often).
    pub fn turn_running(&mut self, running: bool) {
        if running
            && let Some(file) = &mut self.file
            && file.editing
        {
            file.save_disabled_reason = Some(WAIT_FOR_TURN.to_owned());
        }
    }
}

/// Lines of `text` with `extension`'s highlighting (at most [`VIEW_LINES_MAX`]), and how many
/// lines the text has.
#[must_use]
pub fn highlighted(extension: &str, text: &str) -> (Vec<FileLineView>, u32) {
    if text.is_empty() {
        return (Vec::new(), 0);
    }
    let runs = highlight_code(extension, text);
    let mut lines: Vec<FileLineView> = Vec::new();
    let mut total = 0_u32;
    let mut first_run = 0;
    let mut offset = 0;
    for raw in text.split('\n') {
        let (start, end) = (offset, offset + raw.len());
        offset = end + 1;
        total += 1;
        if lines.len() >= VIEW_LINES_MAX {
            continue;
        }
        while first_run < runs.len() && runs[first_run].range.end <= start {
            first_run += 1;
        }
        let mut spans: Vec<FileSpanView> = Vec::new();
        for run in runs[first_run..]
            .iter()
            .take_while(|run| run.range.start < end)
        {
            let (from, to) = (run.range.start.max(start), run.range.end.min(end));
            let Some(piece) = text.get(from..to).filter(|p| !p.is_empty()) else {
                continue;
            };
            match spans.last_mut() {
                Some(span) if span.class == run.class => span.text.push_str(piece),
                _ => spans.push(FileSpanView {
                    text: piece.to_owned(),
                    class: run.class,
                }),
            }
        }
        if let Some(last) = spans.last_mut() {
            while last.text.ends_with('\r') {
                last.text.pop();
            }
            if last.text.is_empty() {
                spans.pop();
            }
        }
        lines.push(FileLineView {
            number: total,
            spans,
        });
    }
    // A text ending in a newline has no last, empty line.
    if text.ends_with('\n') {
        total -= 1;
        if lines.len() > total as usize {
            lines.pop();
        }
    }
    (lines, total)
}

fn extension_of(path: &str) -> String {
    path.rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, ext)| ext.to_lowercase())
        .unwrap_or_default()
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// `path` without a trailing `:line`, `:line:column` or `#L12`, and the line.
#[must_use]
pub fn split_line(path: &str) -> (&str, Option<u32>) {
    if let Some((rest, line)) = path.rsplit_once("#L")
        && let Ok(line) = line.parse::<u32>()
    {
        return (rest, Some(line));
    }
    let mut rest = path;
    let mut line = None;
    for _ in 0..2 {
        match rest.rsplit_once(':') {
            Some((head, tail)) if !head.is_empty() && tail.parse::<u32>().is_ok() => {
                line = tail.parse::<u32>().ok();
                rest = head;
            }
            _ => break,
        }
    }
    (rest, line)
}

/// A span of text a reply wrote looks like a file path worth a link: no spaces, no scheme, a
/// folder or an extension, and nothing that reads as a command, a version or a URL.
#[must_use]
pub fn looks_like_path(text: &str) -> bool {
    let (path, _) = split_line(text.trim());
    if path.is_empty()
        || path.len() > 300
        || path.chars().any(|c| c.is_whitespace() || c.is_control())
        || path.contains("://")
        || path.starts_with('-')
        || path.ends_with('/')
        || path.contains("..")
        || path.contains([
            '*', '?', '<', '>', '|', '"', '\'', '`', '(', ')', '{', '}', '$',
        ])
    {
        return false;
    }
    let name = name_of(path);
    let extension = name.rsplit_once('.');
    let has_extension = extension.is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && (1..=8).contains(&ext.len())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
            && ext.chars().any(|c| c.is_ascii_alphabetic())
    });
    has_extension && (path.contains('/') || name.len() > 2)
}

impl ChatFilesModel {
    pub(crate) const fn set_chat(&mut self, chat_id: Option<ChatId>) {
        self.chat_id = chat_id;
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    pub(crate) const fn set_turn_running(&mut self, running: bool) {
        self.turn_running = running;
    }

    /// The thread's checkouts, from the changes read. A tree already read stays.
    pub(crate) fn set_roots(&mut self, roots: Vec<FilesRoot>) {
        if self.roots == roots {
            return;
        }
        self.roots = roots;
        let known: BTreeSet<CheckoutId> = self.roots.iter().map(|r| r.checkout_id).collect();
        self.listings.retain(|(id, _), _| known.contains(id));
        self.expanded.retain(|(id, _)| known.contains(id));
        if self
            .open
            .as_ref()
            .is_some_and(|open| !known.contains(&open.checkout))
        {
            self.open = None;
        }
    }

    pub(crate) fn root_of(&self, checkout: CheckoutId) -> Option<&FilesRoot> {
        self.roots.iter().find(|r| r.checkout_id == checkout)
    }

    /// The file on show, as (checkout, path).
    pub(crate) fn open_file(&self) -> Option<(CheckoutId, &str)> {
        self.open.as_ref().map(|o| (o.checkout, o.path.as_str()))
    }

    /// There are edits not saved.
    #[must_use]
    pub fn dirty(&self) -> bool {
        match self.open.as_ref().map(|o| &o.state) {
            Some(State::Text(file)) => file.edit.as_ref().is_some_and(|e| *e != file.text),
            _ => false,
        }
    }

    /// The picked lines of the open file with their text, and the typed comment; the pick and the
    /// comment are let go. `None` with nothing picked, or with `need_comment` and no comment.
    pub(crate) fn take_selection(&mut self, need_comment: bool) -> Option<FileSelection> {
        let multiple = self.roots.len() > 1;
        let open = self.open.as_mut()?;
        let (a, b) = open.picked?;
        let State::Text(file) = &open.state else {
            return None;
        };
        if need_comment && open.note.trim().is_empty() {
            return None;
        }
        let (start, end) = (a.min(b), a.max(b));
        let text = file
            .text
            .split('\n')
            .skip(start as usize - 1)
            .take((end - start) as usize + 1)
            .collect::<Vec<_>>()
            .join("\n");
        let checkout = open.checkout;
        let path = open.path.clone();
        let comment = std::mem::take(&mut open.note);
        open.picked = None;
        let repository = if multiple {
            self.root_of(checkout).map(|r| r.name.clone())
        } else {
            None
        };
        Some(FileSelection {
            checkout,
            path,
            repository,
            start,
            end,
            text,
            comment: comment.trim().to_owned(),
        })
    }

    /// A save went through since this was last asked: the changes need reading again.
    pub(crate) fn take_saved(&mut self) -> bool {
        std::mem::take(&mut self.saved)
    }

    /// The tree is on show: read the folders it needs.
    pub(crate) fn opened(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        let single = self.roots.len() == 1;
        let wanted: Vec<(CheckoutId, String)> = self
            .roots
            .iter()
            .filter(|r| single || self.expanded.contains(&(r.checkout_id, String::new())))
            .map(|r| (r.checkout_id, String::new()))
            .collect();
        for (checkout, dir) in wanted {
            effects.extend(self.ensure_listed(checkout, &dir));
        }
        effects
    }

    fn ensure_listed(&mut self, checkout: CheckoutId, dir: &str) -> Option<Effect> {
        let chat_id = self.chat_id.filter(|_| self.online)?;
        let key = (checkout, dir.to_owned());
        // Listed or on its way; a failed one is tried again.
        if self
            .listings
            .get(&key)
            .is_some_and(|l| l.loading || l.error.is_none())
        {
            return None;
        }
        self.listings.entry(key).or_default().loading = true;
        Some(Effect::LoadChatFileList {
            chat_id,
            checkout_id: checkout,
            dir: dir.to_owned(),
            show_ignored: self.show_ignored,
            generation: self.list_generation,
        })
    }

    /// Read every folder shown again (the toggle, Refresh, a turn that ended).
    fn relist(&mut self) -> Vec<Effect> {
        self.list_generation += 1;
        self.listings.clear();
        let mut effects = Vec::new();
        let single = self.roots.len() == 1;
        let mut wanted: Vec<(CheckoutId, String)> = self.expanded.iter().cloned().collect();
        if single && let Some(root) = self.roots.first() {
            wanted.push((root.checkout_id, String::new()));
        }
        for (checkout, dir) in wanted {
            effects.extend(self.ensure_listed(checkout, &dir));
        }
        effects
    }

    /// The device's "Show ignored files" changed: the tree is read again.
    pub(crate) fn set_show_ignored(&mut self, show: bool) -> Vec<Effect> {
        if self.show_ignored == show {
            return Vec::new();
        }
        self.show_ignored = show;
        self.relist()
    }

    /// The thread's files may have changed (a turn ended): read the tree again, and the open file
    /// unless it is being edited.
    pub(crate) fn turn_settled(&mut self) -> Vec<Effect> {
        let mut effects = self.relist();
        if self.open.is_some() && !self.dirty() && !self.editing() {
            effects.extend(self.read_open());
        }
        effects
    }

    fn editing(&self) -> bool {
        matches!(self.open.as_ref().map(|o| &o.state), Some(State::Text(f)) if f.edit.is_some())
    }

    /// The pane is about to change to `pane`: false (and the prompt up) with unsaved edits.
    pub(crate) fn allow_leaving(&mut self, pane: ThreadPane) -> bool {
        if self.dirty() {
            self.pending = Some(Pending::Pane(pane));
            false
        } else {
            true
        }
    }

    /// The pane the user confirmed leaving for, once the edits are thrown away.
    pub(crate) fn take_confirmed_pane(&mut self) -> Option<ThreadPane> {
        match self.pending.take() {
            Some(Pending::Pane(pane)) => {
                self.discard_edit();
                Some(pane)
            }
            other => {
                self.pending = other;
                None
            }
        }
    }

    fn discard_edit(&mut self) {
        if let Some(Open {
            state: State::Text(file),
            ..
        }) = &mut self.open
        {
            file.edit = None;
            file.conflict = false;
            file.error = None;
        }
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Listed {
                generation,
                checkout_id,
                dir,
                outcome,
            } => {
                if generation != self.list_generation {
                    return Vec::new();
                }
                let listing = self.listings.entry((checkout_id, dir)).or_default();
                listing.loading = false;
                match outcome {
                    Ok(list) => {
                        listing.error = None;
                        listing.entries = list.entries;
                    }
                    Err(failure) => {
                        listing.entries.clear();
                        listing.error = failure.display();
                    }
                }
                Vec::new()
            }
            Event::Read {
                generation,
                outcome,
            } => {
                if generation != self.read_generation {
                    return Vec::new();
                }
                self.read_done(outcome)
            }
            Event::Written {
                generation,
                outcome,
            } => {
                if generation != self.write_generation {
                    return Vec::new();
                }
                self.write_done(outcome)
            }
        }
    }

    fn read_done(&mut self, outcome: Result<ChatFileContent, ClientFailure>) -> Vec<Effect> {
        let (Some(open), Some(chat_id)) = (&mut self.open, self.chat_id) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        open.state = match outcome {
            Err(failure) => State::Failed(
                failure
                    .display()
                    .unwrap_or_else(|| "The file could not be read.".to_owned()),
            ),
            Ok(ChatFileContent::Text {
                text, fingerprint, ..
            }) => {
                let (lines, total_lines) = highlighted(&extension_of(&open.path), &text);
                State::Text(TextFile {
                    text,
                    fingerprint,
                    lines,
                    total_lines,
                    edit: None,
                    saving: None,
                    conflict: false,
                    error: None,
                })
            }
            Ok(ChatFileContent::Image { size, .. }) => {
                effects.push(Effect::PreviewChatFile {
                    chat_id,
                    checkout_id: open.checkout,
                    path: open.path.clone(),
                });
                State::Image { size }
            }
            Ok(ChatFileContent::Binary { size, .. }) => State::Binary { size },
            Ok(ChatFileContent::TooLarge { size, .. }) => State::TooLarge { size },
        };
        effects
    }

    fn write_done(&mut self, outcome: Result<ChatFileWritten, ClientFailure>) -> Vec<Effect> {
        let Some(Open {
            state: State::Text(file),
            ..
        }) = &mut self.open
        else {
            return Vec::new();
        };
        let sent = file.saving.take();
        match outcome {
            Ok(written) => {
                let Some(text) = sent else {
                    return Vec::new();
                };
                let extension = extension_of(self.open.as_ref().map_or("", |o| o.path.as_str()));
                let (lines, total) = highlighted(&extension, &text);
                if let Some(Open {
                    state: State::Text(file),
                    ..
                }) = &mut self.open
                {
                    file.text = text;
                    file.fingerprint = written.fingerprint;
                    file.lines = lines;
                    file.total_lines = total;
                    file.conflict = false;
                    file.error = None;
                }
                self.saved = true;
                vec![Effect::Toast(Toast::success("Saved"))]
            }
            Err(failure) => {
                match failure.conflict.as_deref() {
                    Some(Conflict::ChangedOnDisk { .. }) => {
                        file.conflict = true;
                        file.error = None;
                    }
                    Some(Conflict::TurnRunning { .. }) => {
                        file.error = Some(format!("{WAIT_FOR_TURN}."));
                    }
                    _ => {
                        file.error = Some(
                            failure
                                .display()
                                .unwrap_or_else(|| "The file could not be saved.".to_owned()),
                        );
                    }
                }
                Vec::new()
            }
        }
    }

    pub(crate) fn input(&mut self, input: FilesInput) -> Vec<Effect> {
        match input {
            FilesInput::ToggleDir { checkout, path } => {
                let Ok(checkout) = checkout.parse::<CheckoutId>() else {
                    return Vec::new();
                };
                let key = (checkout, path.clone());
                if self.expanded.remove(&key) {
                    return Vec::new();
                }
                self.expanded.insert(key);
                self.ensure_listed(checkout, &path).into_iter().collect()
            }
            FilesInput::OpenFile { checkout, path } => {
                let Ok(checkout) = checkout.parse::<CheckoutId>() else {
                    return Vec::new();
                };
                self.guarded(Pending::Open { checkout, path })
            }
            FilesInput::OpenPath { path } => self.guarded(Pending::Path(path)),
            FilesInput::SetFilter { text } => {
                self.filter = text;
                Vec::new()
            }
            FilesInput::SetShowIgnored { show } => self.set_show_ignored(show),
            FilesInput::Refresh => {
                let mut effects = self.relist();
                if self.open.is_some() && !self.dirty() {
                    effects.extend(self.read_open());
                }
                effects
            }
            FilesInput::CloseFile => self.guarded(Pending::Close),
            FilesInput::StartEdit => {
                if let Some(Open {
                    state: State::Text(file),
                    ..
                }) = &mut self.open
                    && file.edit.is_none()
                {
                    file.edit = Some(file.text.clone());
                    file.conflict = false;
                    file.error = None;
                    if let Some(open) = &mut self.open {
                        open.picked = None;
                        open.note.clear();
                    }
                }
                Vec::new()
            }
            FilesInput::StopEdit => {
                if self.dirty() {
                    self.pending = Some(Pending::StopEdit);
                    return Vec::new();
                }
                self.discard_edit();
                Vec::new()
            }
            FilesInput::SetText { text } => {
                if let Some(Open {
                    state: State::Text(file),
                    ..
                }) = &mut self.open
                    && file.edit.is_some()
                {
                    file.edit = Some(text);
                }
                Vec::new()
            }
            FilesInput::SelectLine { line, extend } => {
                if let Some(open) = &mut self.open
                    && let State::Text(file) = &open.state
                    && file.edit.is_none()
                    && line >= 1
                    && line <= file.total_lines.max(1)
                {
                    open.picked = match open.picked {
                        Some((anchor, _)) if extend => Some((anchor, line)),
                        Some((a, b)) if a == line && b == line => None,
                        _ => Some((line, line)),
                    };
                    if open.picked.is_none() {
                        open.note.clear();
                    }
                }
                Vec::new()
            }
            FilesInput::ClearSelection => {
                if let Some(open) = &mut self.open {
                    open.picked = None;
                    open.note.clear();
                }
                Vec::new()
            }
            FilesInput::SetNote { text } => {
                if let Some(open) = &mut self.open
                    && open.picked.is_some()
                {
                    open.note = text;
                }
                Vec::new()
            }
            FilesInput::Save => self.save(false),
            FilesInput::Overwrite => self.save(true),
            FilesInput::Reload => {
                self.discard_edit();
                self.read_open()
            }
            FilesInput::CopyMine => {
                let mut effects = Vec::new();
                if let Some(Open {
                    state: State::Text(file),
                    ..
                }) = &self.open
                    && let Some(edit) = &file.edit
                {
                    effects.push(Effect::CopyText { text: edit.clone() });
                    effects.push(Effect::Toast(Toast::info("Copied your edit")));
                }
                self.discard_edit();
                effects.extend(self.read_open());
                effects
            }
            FilesInput::ConfirmDiscard => {
                let Some(pending) = self.pending.take() else {
                    return Vec::new();
                };
                self.discard_edit();
                match pending {
                    Pending::Close
                    | Pending::StopEdit
                    | Pending::Open { .. }
                    | Pending::Path(_) => self.go(pending),
                    // The pane belongs to the changes model: it asks `take_confirmed_pane`.
                    Pending::Pane(pane) => {
                        self.pending = Some(Pending::Pane(pane));
                        Vec::new()
                    }
                }
            }
            FilesInput::KeepEditing => {
                self.pending = None;
                Vec::new()
            }
            FilesInput::SaveCopy => match &self.open {
                Some(open) => self.download(open.checkout, &open.path.clone()),
                None => Vec::new(),
            },
            FilesInput::DownloadPath { path } => match self.resolve_path(&path) {
                Some((checkout, relative, _)) => self.download(checkout, &relative),
                None => vec![Effect::Toast(Toast::info(format!(
                    "{path} is not in this thread's checkouts"
                )))],
            },
            FilesInput::Preview => match (&self.open, self.chat_id) {
                (Some(open), Some(chat_id)) if matches!(open.state, State::Image { .. }) => {
                    vec![Effect::PreviewChatFile {
                        chat_id,
                        checkout_id: open.checkout,
                        path: open.path.clone(),
                    }]
                }
                _ => Vec::new(),
            },
        }
    }

    /// Do `move_to` now, or ask first when edits would be lost.
    fn guarded(&mut self, move_to: Pending) -> Vec<Effect> {
        if self.dirty() {
            self.pending = Some(move_to);
            return Vec::new();
        }
        self.go(move_to)
    }

    fn go(&mut self, move_to: Pending) -> Vec<Effect> {
        match move_to {
            Pending::Close => {
                self.open = None;
                Vec::new()
            }
            Pending::Open { checkout, path } => self.open_at(checkout, &path, None),
            Pending::Path(path) => self.open_path(&path),
            Pending::StopEdit | Pending::Pane(_) => Vec::new(),
        }
    }

    /// The checkout and the path inside it that a path as a reply wrote it names, with its line.
    fn resolve_path(&self, written: &str) -> Option<(CheckoutId, String, Option<u32>)> {
        let (path, line) = split_line(written.trim());
        let path = path.strip_prefix("file://").unwrap_or(path);
        let path = ot_api::domain::slashed(path);
        let path = path.as_ref();
        // An absolute path belongs to the checkout whose folder holds it.
        let found = if ot_api::domain::is_absolute_path(path) {
            self.roots
                .iter()
                .filter_map(|root| {
                    let rest = path.strip_prefix(root.path.trim_end_matches('/'))?;
                    let rest = rest.strip_prefix('/')?;
                    Some((root.checkout_id, rest.to_owned()))
                })
                .max_by_key(|(_, rest)| usize::MAX - rest.len())
        } else {
            let relative = path.trim_start_matches("./");
            self.roots
                .first()
                .map(|root| (root.checkout_id, relative.to_owned()))
        };
        found
            .filter(|(_, relative)| !relative.is_empty())
            .map(|(checkout, relative)| (checkout, relative, line))
    }

    fn open_path(&mut self, written: &str) -> Vec<Effect> {
        // A trailing slash names a folder (a sent `@folder/` chip): show it in the tree.
        let is_dir = written.trim().ends_with('/');
        match self.resolve_path(written) {
            Some((checkout, relative, _)) if is_dir => {
                self.show_dir(checkout, relative.trim_end_matches('/'))
            }
            Some((checkout, relative, line)) => self.open_at(checkout, &relative, line),
            None => vec![Effect::Toast(Toast::info(format!(
                "{written} is not in this thread's checkouts"
            )))],
        }
    }

    /// Ask the driver for a copy of `path` of `checkout`, named after the file.
    fn download(&self, checkout: CheckoutId, path: &str) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id else {
            return Vec::new();
        };
        vec![Effect::DownloadChatFile {
            chat_id,
            checkout_id: checkout,
            path: path.to_owned(),
            name: path.rsplit('/').next().unwrap_or(path).to_owned(),
        }]
    }

    /// Unfold `dir` of `checkout` in the tree, select it and go back from any open file.
    fn show_dir(&mut self, checkout: CheckoutId, dir: &str) -> Vec<Effect> {
        if self.root_of(checkout).is_none() {
            return Vec::new();
        }
        let mut effects = Vec::new();
        let mut chain = vec![dir.to_owned()];
        let mut up = parent_of(dir);
        while !up.is_empty() {
            chain.push(up.to_owned());
            up = parent_of(up);
        }
        chain.push(String::new());
        for ancestor in chain.into_iter().rev() {
            self.expanded.insert((checkout, ancestor.clone()));
            effects.extend(self.ensure_listed(checkout, &ancestor));
        }
        self.open = None;
        self.shown_dir = Some((checkout, dir.to_owned()));
        effects
    }

    /// Open `path` of `checkout`, with its folders unfolded in the tree.
    pub(crate) fn open_at(
        &mut self,
        checkout: CheckoutId,
        path: &str,
        line: Option<u32>,
    ) -> Vec<Effect> {
        if self.root_of(checkout).is_none() {
            return Vec::new();
        }
        let mut effects = Vec::new();
        let mut dir = parent_of(path);
        let mut ancestors = Vec::new();
        while !dir.is_empty() {
            ancestors.push(dir.to_owned());
            dir = parent_of(dir);
        }
        ancestors.push(String::new());
        for ancestor in ancestors.into_iter().rev() {
            self.expanded.insert((checkout, ancestor.clone()));
            effects.extend(self.ensure_listed(checkout, &ancestor));
        }
        self.shown_dir = None;
        self.open = Some(Open {
            checkout,
            path: path.to_owned(),
            focus_line: line,
            picked: None,
            note: String::new(),
            state: State::Loading,
        });
        effects.extend(self.read_open());
        effects
    }

    fn read_open(&mut self) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
            return Vec::new();
        };
        let Some(open) = &mut self.open else {
            return Vec::new();
        };
        self.read_generation += 1;
        if !matches!(open.state, State::Text(_)) {
            open.state = State::Loading;
        }
        vec![Effect::ReadChatFile {
            chat_id,
            checkout_id: open.checkout,
            path: open.path.clone(),
            generation: self.read_generation,
        }]
    }

    fn save_blocked(&self) -> Option<String> {
        if self.turn_running {
            return Some(WAIT_FOR_TURN.to_owned());
        }
        if !self.online {
            return Some(crate::common::OFFLINE_REASON.to_owned());
        }
        match self.open.as_ref().map(|o| &o.state) {
            Some(State::Text(file)) => {
                if file.saving.is_some() {
                    Some("Saving…".to_owned())
                } else if !file.edit.as_ref().is_some_and(|e| *e != file.text) {
                    Some("Nothing to save".to_owned())
                } else {
                    None
                }
            }
            _ => Some("Nothing to save".to_owned()),
        }
    }

    fn save(&mut self, overwrite: bool) -> Vec<Effect> {
        if self.save_blocked().is_some() {
            return Vec::new();
        }
        let Some(chat_id) = self.chat_id else {
            return Vec::new();
        };
        let Some(Open {
            checkout,
            path,
            state: State::Text(file),
            ..
        }) = &mut self.open
        else {
            return Vec::new();
        };
        let Some(text) = file.edit.clone() else {
            return Vec::new();
        };
        file.saving = Some(text.clone());
        file.conflict = false;
        file.error = None;
        self.write_generation += 1;
        vec![Effect::WriteChatFile {
            chat_id,
            checkout_id: *checkout,
            path: path.clone(),
            text,
            fingerprint: file.fingerprint.clone(),
            overwrite,
            generation: self.write_generation,
        }]
    }

    /// The view; `changed` says whether `(checkout, path)` has a change to link to.
    #[must_use]
    pub fn view(&self, changed: &dyn Fn(CheckoutId, &str) -> bool) -> FilesView {
        let open = self.open.as_ref();
        let file = open.map(|open| self.open_view(open, changed));
        let filter = self.filter.trim().to_lowercase();
        let mut rows = Vec::new();
        let multiple = self.roots.len() > 1;
        for root in &self.roots {
            let key = (root.checkout_id, String::new());
            if multiple {
                rows.push(FileRowView {
                    checkout: root.checkout_id.to_string(),
                    path: String::new(),
                    name: root.name.clone(),
                    depth: 0,
                    is_dir: true,
                    heading: true,
                    expanded: self.expanded.contains(&key),
                    loading: self.listings.get(&key).is_some_and(|l| l.loading),
                    ignored: false,
                    selected: false,
                });
                if !self.expanded.contains(&key) {
                    continue;
                }
            }
            self.rows_of(root, "", u32::from(multiple), &filter, open, &mut rows);
        }
        let loading = self.listings.values().any(|l| l.loading);
        let error = self
            .listings
            .values()
            .find_map(|l| l.error.clone())
            .filter(|_| rows.is_empty());
        let empty_message = (!loading && error.is_none() && rows.is_empty()).then(|| {
            if self.roots.is_empty() {
                "This thread has no checkout yet.".to_owned()
            } else if filter.is_empty() {
                "No files.".to_owned()
            } else {
                "No open folder has a file by that name.".to_owned()
            }
        });
        FilesView {
            rows,
            filter: self.filter.clone(),
            show_ignored: self.show_ignored,
            loading,
            error,
            empty_message,
            file,
            discard_prompt: self.pending.is_some() && self.dirty(),
            stale: !self.online,
        }
    }

    fn rows_of(
        &self,
        root: &FilesRoot,
        dir: &str,
        depth: u32,
        filter: &str,
        open: Option<&Open>,
        rows: &mut Vec<FileRowView>,
    ) {
        let Some(listing) = self.listings.get(&(root.checkout_id, dir.to_owned())) else {
            return;
        };
        for entry in &listing.entries {
            let is_dir = entry.kind == FileKind::Dir;
            let expanded = is_dir
                && self
                    .expanded
                    .contains(&(root.checkout_id, entry.path.clone()));
            let matches = filter.is_empty() || entry.path.to_lowercase().contains(filter);
            if is_dir {
                let mut inner = Vec::new();
                if expanded {
                    self.rows_of(root, &entry.path, depth + 1, filter, open, &mut inner);
                }
                // A filter keeps a folder only for what matches inside it (or its own name).
                if !filter.is_empty() && !matches && inner.is_empty() {
                    continue;
                }
                rows.push(FileRowView {
                    checkout: root.checkout_id.to_string(),
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    depth,
                    is_dir: true,
                    heading: false,
                    expanded,
                    loading: self
                        .listings
                        .get(&(root.checkout_id, entry.path.clone()))
                        .is_some_and(|l| l.loading),
                    ignored: entry.ignored,
                    selected: self
                        .shown_dir
                        .as_ref()
                        .is_some_and(|(c, p)| *c == root.checkout_id && *p == entry.path),
                });
                rows.extend(inner);
            } else if matches {
                rows.push(FileRowView {
                    checkout: root.checkout_id.to_string(),
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    depth,
                    is_dir: false,
                    heading: false,
                    expanded: false,
                    loading: false,
                    ignored: entry.ignored,
                    selected: open
                        .is_some_and(|o| o.checkout == root.checkout_id && o.path == entry.path),
                });
            }
        }
    }

    fn open_view(&self, open: &Open, changed: &dyn Fn(CheckoutId, &str) -> bool) -> OpenFileView {
        let (body, editing, dirty, saving, conflict, error) = match &open.state {
            State::Loading => (FileBodyView::Loading, false, false, false, false, None),
            State::Failed(message) => (
                FileBodyView::Failed(message.clone()),
                false,
                false,
                false,
                false,
                None,
            ),
            State::Text(file) => match &file.edit {
                Some(edit) => (
                    FileBodyView::Editor {
                        text: edit.clone(),
                        lines: 1 + u32::try_from(edit.matches('\n').count()).unwrap_or(u32::MAX),
                    },
                    true,
                    *edit != file.text,
                    file.saving.is_some(),
                    file.conflict,
                    file.error.clone(),
                ),
                None => (
                    FileBodyView::Text {
                        lines: file.lines.clone(),
                        more: file
                            .total_lines
                            .saturating_sub(u32::try_from(file.lines.len()).unwrap_or(u32::MAX)),
                    },
                    false,
                    false,
                    false,
                    false,
                    file.error.clone(),
                ),
            },
            State::Image { size } => (
                FileBodyView::Image {
                    size_label: size_label(*size),
                },
                false,
                false,
                false,
                false,
                None,
            ),
            State::Binary { size } => (
                FileBodyView::NoPreview {
                    size_label: size_label(*size),
                    note: "This file is not text.".to_owned(),
                },
                false,
                false,
                false,
                false,
                None,
            ),
            State::TooLarge { size } => (
                FileBodyView::NoPreview {
                    size_label: size_label(*size),
                    note: "This file is larger than 1 MB, so it is not opened here.".to_owned(),
                },
                false,
                false,
                false,
                false,
                None,
            ),
        };
        let can_edit = matches!(open.state, State::Text(_));
        OpenFileView {
            checkout: open.checkout.to_string(),
            path: open.path.clone(),
            name: name_of(&open.path).to_owned(),
            repository_name: self
                .root_of(open.checkout)
                .map(|r| r.name.clone())
                .unwrap_or_default(),
            body,
            editing,
            dirty,
            saving,
            can_edit,
            save_disabled_reason: if editing { self.save_blocked() } else { None },
            conflict,
            error,
            changed: changed(open.checkout, &open.path),
            focus_line: open.focus_line,
            selection_start: open.picked.map(|(a, b)| a.min(b)),
            selection_end: open.picked.map(|(a, b)| a.max(b)),
            note: open.note.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::FailureKind;

    fn root(name: &str) -> FilesRoot {
        FilesRoot {
            checkout_id: CheckoutId::new_v7(),
            name: name.to_owned(),
            path: format!("/work/{name}"),
        }
    }

    fn entry(dir: &str, name: &str, kind: FileKind) -> ChatFileEntry {
        ChatFileEntry {
            name: name.to_owned(),
            path: if dir.is_empty() {
                name.to_owned()
            } else {
                format!("{dir}/{name}")
            },
            kind,
            size: (kind == FileKind::File).then_some(10),
            ignored: false,
        }
    }

    fn model_with(root: &FilesRoot) -> (ChatFilesModel, ChatId) {
        let chat = ChatId::new_v7();
        let mut model = ChatFilesModel::default();
        model.set_chat(Some(chat));
        model.set_online(true);
        model.set_roots(vec![root.clone()]);
        (model, chat)
    }

    fn list_root(model: &mut ChatFilesModel, root: &FilesRoot, entries: Vec<ChatFileEntry>) {
        let effects = model.opened();
        let generation = match effects.as_slice() {
            [Effect::LoadChatFileList { generation, .. }] => *generation,
            other => panic!("a listing was expected, got {other:?}"),
        };
        model.update(Event::Listed {
            generation,
            checkout_id: root.checkout_id,
            dir: String::new(),
            outcome: Ok(ChatFileList {
                dir: String::new(),
                entries,
            }),
        });
    }

    fn open_text(model: &mut ChatFilesModel, root: &FilesRoot, path: &str, text: &str) {
        let effects = model.input(FilesInput::OpenFile {
            checkout: root.checkout_id.to_string(),
            path: path.to_owned(),
        });
        let generation = effects
            .iter()
            .find_map(|e| match e {
                Effect::ReadChatFile { generation, .. } => Some(*generation),
                _ => None,
            })
            .expect("a read");
        model.update(Event::Read {
            generation,
            outcome: Ok(ChatFileContent::Text {
                text: text.to_owned(),
                fingerprint: "fp1".to_owned(),
                size: text.len() as u64,
            }),
        });
    }

    fn view(model: &ChatFilesModel) -> FilesView {
        model.view(&|_, _| false)
    }

    fn write_generation(effects: &[Effect]) -> u64 {
        effects
            .iter()
            .find_map(|e| match e {
                Effect::WriteChatFile { generation, .. } => Some(*generation),
                _ => None,
            })
            .expect("a write")
    }

    fn refusal(conflict: Conflict) -> ClientFailure {
        ClientFailure::conflict(conflict)
    }

    #[test]
    fn a_file_opens_highlighted_is_edited_and_saved() {
        let root = root("apex");
        let (mut model, chat) = model_with(&root);
        list_root(
            &mut model,
            &root,
            vec![entry("", "main.rs", FileKind::File)],
        );
        assert_eq!(view(&model).rows[0].name, "main.rs");

        open_text(&mut model, &root, "main.rs", "fn main() {}\n// done\n");
        let shown = view(&model);
        assert!(shown.rows[0].selected);
        let file = shown.file.expect("open file");
        let FileBodyView::Text { lines, more } = &file.body else {
            panic!("text expected");
        };
        assert_eq!((lines.len(), *more), (2, 0));
        assert!(lines[0].spans.iter().any(|s| s.class == CodeClass::Keyword));
        assert!(lines[1].spans.iter().any(|s| s.class == CodeClass::Comment));
        assert!(file.can_edit && !file.editing);

        model.input(FilesInput::StartEdit);
        model.input(FilesInput::SetText {
            text: "fn main() { run(); }\n".to_owned(),
        });
        let editing = view(&model).file.expect("file");
        assert!(editing.editing && editing.dirty);
        assert_eq!(editing.save_disabled_reason, None);

        let effects = model.input(FilesInput::Save);
        assert_eq!(
            effects,
            [Effect::WriteChatFile {
                chat_id: chat,
                checkout_id: root.checkout_id,
                path: "main.rs".to_owned(),
                text: "fn main() { run(); }\n".to_owned(),
                fingerprint: "fp1".to_owned(),
                overwrite: false,
                generation: 1,
            }]
        );
        model.update(Event::Written {
            generation: 1,
            outcome: Ok(ChatFileWritten {
                fingerprint: "fp2".to_owned(),
                size: 21,
            }),
        });
        let saved = view(&model).file.expect("file");
        assert!(!saved.dirty && saved.editing && !saved.conflict);
        assert!(model.take_saved());
        // The next save goes with the new fingerprint.
        model.input(FilesInput::SetText {
            text: "x\n".to_owned(),
        });
        let effects = model.input(FilesInput::Save);
        assert!(matches!(
            effects.as_slice(),
            [Effect::WriteChatFile { fingerprint, .. }] if fingerprint == "fp2"
        ));
    }

    #[test]
    fn save_is_disabled_while_the_turn_runs() {
        let root = root("apex");
        let (mut model, _) = model_with(&root);
        open_text(&mut model, &root, "a.txt", "one");
        model.input(FilesInput::StartEdit);
        model.input(FilesInput::SetText {
            text: "two".to_owned(),
        });
        model.set_turn_running(true);
        let file = view(&model).file.expect("file");
        assert_eq!(file.save_disabled_reason.as_deref(), Some(WAIT_FOR_TURN));
        assert!(model.input(FilesInput::Save).is_empty());
        // The edit is kept, and saves once the turn is over.
        model.set_turn_running(false);
        assert!(!model.input(FilesInput::Save).is_empty());
    }

    fn conflicted(root: &FilesRoot) -> ChatFilesModel {
        let (mut model, _) = model_with(root);
        open_text(&mut model, root, "a.txt", "one");
        model.input(FilesInput::StartEdit);
        model.input(FilesInput::SetText {
            text: "mine".to_owned(),
        });
        let generation = write_generation(&model.input(FilesInput::Save));
        model.update(Event::Written {
            generation,
            outcome: Err(refusal(Conflict::ChangedOnDisk {
                path: "a.txt".to_owned(),
            })),
        });
        model
    }

    #[test]
    fn a_changed_on_disk_refusal_keeps_the_edit_and_offers_three_ways_out() {
        let root = root("apex");
        let model = conflicted(&root);
        let file = view(&model).file.expect("file");
        assert!(file.conflict && file.dirty && file.error.is_none());
        assert!(matches!(&file.body, FileBodyView::Editor { text, .. } if text == "mine"));
    }

    #[test]
    fn reload_drops_the_edit_and_reads_the_file_again() {
        let root = root("apex");
        let mut model = conflicted(&root);
        let effects = model.input(FilesInput::Reload);
        assert!(matches!(effects.as_slice(), [Effect::ReadChatFile { .. }]));
        let file = view(&model).file.expect("file");
        assert!(!file.editing && !file.conflict && !file.dirty);
    }

    #[test]
    fn overwrite_sends_the_edit_again_asking_to_overwrite() {
        let root = root("apex");
        let mut model = conflicted(&root);
        let effects = model.input(FilesInput::Overwrite);
        assert!(matches!(
            effects.as_slice(),
            [Effect::WriteChatFile { overwrite: true, text, .. }] if text == "mine"
        ));
    }

    #[test]
    fn copy_my_edit_copies_the_text_then_reloads() {
        let root = root("apex");
        let mut model = conflicted(&root);
        let effects = model.input(FilesInput::CopyMine);
        assert_eq!(
            effects[0],
            Effect::CopyText {
                text: "mine".to_owned()
            }
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::ReadChatFile { .. }))
        );
        assert!(!view(&model).file.expect("file").editing);
    }

    #[test]
    fn a_refusal_for_a_running_turn_says_to_wait() {
        let root = root("apex");
        let (mut model, _) = model_with(&root);
        open_text(&mut model, &root, "a.txt", "one");
        model.input(FilesInput::StartEdit);
        model.input(FilesInput::SetText {
            text: "two".to_owned(),
        });
        let generation = write_generation(&model.input(FilesInput::Save));
        model.update(Event::Written {
            generation,
            outcome: Err(refusal(Conflict::TurnRunning {
                chat_id: ChatId::new_v7(),
            })),
        });
        let file = view(&model).file.expect("file");
        assert!(!file.conflict && file.dirty);
        assert_eq!(file.error.as_deref(), Some("Wait for the turn to finish."));
    }

    #[test]
    fn unsaved_edits_ask_before_closing_opening_another_file_or_leaving_the_pane() {
        let root = root("apex");
        let (mut model, _) = model_with(&root);
        list_root(
            &mut model,
            &root,
            vec![
                entry("", "a.txt", FileKind::File),
                entry("", "b.txt", FileKind::File),
            ],
        );
        open_text(&mut model, &root, "a.txt", "one");
        // Nothing changed yet: closing is not asked about.
        model.input(FilesInput::StartEdit);
        assert!(model.allow_leaving(ThreadPane::Chat));
        model.input(FilesInput::SetText {
            text: "two".to_owned(),
        });

        assert!(model.input(FilesInput::CloseFile).is_empty());
        assert!(view(&model).discard_prompt && view(&model).file.is_some());
        model.input(FilesInput::KeepEditing);
        assert!(!view(&model).discard_prompt);
        assert!(view(&model).file.expect("file").dirty);

        // Another file asks too, and goes ahead once the edits are thrown away.
        model.input(FilesInput::OpenFile {
            checkout: root.checkout_id.to_string(),
            path: "b.txt".to_owned(),
        });
        assert!(view(&model).discard_prompt);
        let effects = model.input(FilesInput::ConfirmDiscard);
        assert!(matches!(
            effects.last(),
            Some(Effect::ReadChatFile { path, .. }) if path == "b.txt"
        ));

        // Leaving the pane: refused with edits, allowed once confirmed.
        model.update(Event::Read {
            generation: 2,
            outcome: Ok(ChatFileContent::Text {
                text: "b".to_owned(),
                fingerprint: "f".to_owned(),
                size: 1,
            }),
        });
        model.input(FilesInput::StartEdit);
        model.input(FilesInput::SetText {
            text: "bb".to_owned(),
        });
        assert!(!model.allow_leaving(ThreadPane::Chat));
        assert!(view(&model).discard_prompt);
        model.input(FilesInput::ConfirmDiscard);
        assert_eq!(model.take_confirmed_pane(), Some(ThreadPane::Chat));
        assert!(!model.dirty());
    }

    #[test]
    fn show_ignored_refetches_the_tree_with_the_flag() {
        let root = root("apex");
        let (mut model, chat) = model_with(&root);
        list_root(&mut model, &root, vec![entry("", "a.txt", FileKind::File)]);
        assert!(!view(&model).show_ignored);
        let effects = model.set_show_ignored(true);
        assert_eq!(
            effects,
            [Effect::LoadChatFileList {
                chat_id: chat,
                checkout_id: root.checkout_id,
                dir: String::new(),
                show_ignored: true,
                generation: 1,
            }]
        );
        assert!(view(&model).show_ignored);
        // The answer to the first listing, late, is dropped.
        model.update(Event::Listed {
            generation: 0,
            checkout_id: root.checkout_id,
            dir: String::new(),
            outcome: Ok(ChatFileList::default()),
        });
        assert!(view(&model).loading);
        // Setting it to what it is reads nothing.
        assert!(model.set_show_ignored(true).is_empty());
    }

    #[test]
    fn folders_list_when_opened_and_ignored_entries_are_flagged() {
        let root = root("apex");
        let (mut model, chat) = model_with(&root);
        list_root(&mut model, &root, vec![entry("", "src", FileKind::Dir)]);
        let effects = model.input(FilesInput::ToggleDir {
            checkout: root.checkout_id.to_string(),
            path: "src".to_owned(),
        });
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadChatFileList { dir, chat_id, .. }] if dir == "src" && *chat_id == chat
        ));
        let mut ignored = entry("src", "gen.rs", FileKind::File);
        ignored.ignored = true;
        model.update(Event::Listed {
            generation: 0,
            checkout_id: root.checkout_id,
            dir: "src".to_owned(),
            outcome: Ok(ChatFileList {
                dir: "src".to_owned(),
                entries: vec![ignored],
            }),
        });
        let rows = view(&model).rows;
        assert_eq!(
            rows.iter()
                .map(|r| (r.name.as_str(), r.depth, r.ignored))
                .collect::<Vec<_>>(),
            [("src", 0, false), ("gen.rs", 1, true)]
        );
        // The filter keeps what matches.
        model.input(FilesInput::SetFilter {
            text: "gen".to_owned(),
        });
        assert_eq!(view(&model).rows.len(), 2);
        model.input(FilesInput::SetFilter {
            text: "zzz".to_owned(),
        });
        assert!(view(&model).rows.is_empty());
    }

    #[test]
    fn an_image_opens_in_the_previewer_and_other_files_show_their_size() {
        let root = root("apex");
        let (mut model, chat) = model_with(&root);
        let read = |model: &mut ChatFilesModel, path: &str, content| {
            let effects = model.input(FilesInput::OpenFile {
                checkout: root.checkout_id.to_string(),
                path: path.to_owned(),
            });
            let generation = effects
                .iter()
                .find_map(|e| match e {
                    Effect::ReadChatFile { generation, .. } => Some(*generation),
                    _ => None,
                })
                .expect("a read");
            model.update(Event::Read {
                generation,
                outcome: Ok(content),
            })
        };
        let mime = ot_client::domain::AttachmentMime::Png;
        let effects = read(
            &mut model,
            "logo.png",
            ChatFileContent::Image { size: 2048, mime },
        );
        assert_eq!(
            effects,
            [Effect::PreviewChatFile {
                chat_id: chat,
                checkout_id: root.checkout_id,
                path: "logo.png".to_owned()
            }]
        );
        let effects = read(
            &mut model,
            "big.bin",
            ChatFileContent::TooLarge {
                size: 3 << 20,
                mime,
            },
        );
        assert!(effects.is_empty());
        let file = view(&model).file.expect("file");
        assert!(!file.can_edit);
        assert!(matches!(
            file.body,
            FileBodyView::NoPreview { ref size_label, .. } if size_label == "3.0 MB"
        ));
    }

    #[test]
    fn a_path_a_reply_wrote_opens_in_its_checkout_with_the_folders_unfolded() {
        let root = root("apex");
        let (mut model, _) = model_with(&root);
        let effects = model.input(FilesInput::OpenPath {
            path: "/work/apex/src/lib.rs:42".to_owned(),
        });
        let listed: Vec<&str> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::LoadChatFileList { dir, .. } => Some(dir.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(listed, ["", "src"]);
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::ReadChatFile { path, .. } if path == "src/lib.rs"))
        );
        assert_eq!(view(&model).file.expect("file").focus_line, Some(42));
        // A path outside the checkouts says so.
        let effects = model.input(FilesInput::OpenPath {
            path: "/etc/hosts".to_owned(),
        });
        assert!(matches!(effects.as_slice(), [Effect::Toast(_)]));
    }

    #[test]
    fn a_folder_chip_unfolds_and_selects_the_folder_and_closes_the_open_file() {
        let root = root("apex");
        let (mut model, _) = model_with(&root);
        model.input(FilesInput::OpenPath {
            path: "/work/apex/src/lib.rs".to_owned(),
        });
        let effects = model.input(FilesInput::OpenPath {
            path: "src/".to_owned(),
        });
        assert!(
            effects
                .iter()
                .all(|e| !matches!(e, Effect::ReadChatFile { .. }))
        );
        let shown = view(&model);
        assert!(shown.file.is_none());
        assert!(shown.rows.iter().all(|r| !r.selected || r.path == "src"));
        // Outside the checkouts it says so.
        let effects = model.input(FilesInput::OpenPath {
            path: "/etc/".to_owned(),
        });
        assert!(matches!(effects.as_slice(), [Effect::Toast(_)]));
    }

    #[test]
    fn save_a_copy_asks_for_the_open_file_of_this_thread() {
        let root = root("apex");
        let (mut model, chat) = model_with(&root);
        // Nothing open: nothing to save.
        assert!(model.input(FilesInput::SaveCopy).is_empty());
        model.input(FilesInput::OpenFile {
            checkout: root.checkout_id.to_string(),
            path: "assets/logo.bin".to_owned(),
        });
        let effects = model.input(FilesInput::SaveCopy);
        assert_eq!(
            effects,
            vec![Effect::DownloadChatFile {
                chat_id: chat,
                checkout_id: root.checkout_id,
                path: "assets/logo.bin".to_owned(),
                name: "logo.bin".to_owned(),
            }]
        );
    }

    #[test]
    fn a_path_a_reply_wrote_downloads_from_its_checkout() {
        let root = root("apex");
        let (mut model, chat) = model_with(&root);
        let effects = model.input(FilesInput::DownloadPath {
            path: "/work/apex/src/lib.rs:42".to_owned(),
        });
        assert_eq!(
            effects,
            vec![Effect::DownloadChatFile {
                chat_id: chat,
                checkout_id: root.checkout_id,
                path: "src/lib.rs".to_owned(),
                name: "lib.rs".to_owned(),
            }]
        );
        let outside = model.input(FilesInput::DownloadPath {
            path: "/etc/hosts".to_owned(),
        });
        assert!(matches!(outside.as_slice(), [Effect::Toast(_)]));
    }

    #[test]
    fn what_looks_like_a_path_and_what_does_not() {
        for yes in [
            "crates/ui/src/changes.rs",
            "src/lib.rs:42",
            "README.md",
            "a/b.toml",
        ] {
            assert!(looks_like_path(yes), "{yes}");
        }
        for no in [
            "cargo test",
            "1.2",
            "https://x.dev/a.rs",
            "foo",
            "-x.rs",
            "a/b/",
        ] {
            assert!(!looks_like_path(no), "{no}");
        }
        assert_eq!(split_line("a.rs:3:9"), ("a.rs", Some(3)));
        assert_eq!(split_line("a.rs#L7"), ("a.rs", Some(7)));
    }

    #[test]
    fn a_failed_listing_or_read_is_said_not_hidden() {
        let root = root("apex");
        let (mut model, _) = model_with(&root);
        let generation = match model.opened().as_slice() {
            [Effect::LoadChatFileList { generation, .. }] => *generation,
            _ => panic!("a listing"),
        };
        model.update(Event::Listed {
            generation,
            checkout_id: root.checkout_id,
            dir: String::new(),
            outcome: Err(ClientFailure::new(FailureKind::NotFound, "gone")),
        });
        assert_eq!(view(&model).error.as_deref(), Some("gone"));
    }

    #[test]
    fn picked_lines_come_out_with_their_exact_text_and_path() {
        let root = root("apex");
        let (mut model, _) = model_with(&root);
        open_text(&mut model, &root, "src/a.rs", "one\ntwo\nthree\nfour\n");
        model.input(FilesInput::SelectLine {
            line: 2,
            extend: false,
        });
        model.input(FilesInput::SelectLine {
            line: 4,
            extend: true,
        });
        let shown = view(&model).file.expect("file");
        assert_eq!(
            (shown.selection_start, shown.selection_end),
            (Some(2), Some(4))
        );
        // A comment needs words.
        assert_eq!(model.take_selection(true), None);
        model.input(FilesInput::SetNote {
            text: " why? ".to_owned(),
        });
        let picked = model.take_selection(true).expect("a selection");
        assert_eq!(
            (
                picked.path.as_str(),
                picked.start,
                picked.end,
                picked.text.as_str()
            ),
            ("src/a.rs", 2, 4, "two\nthree\nfour")
        );
        assert_eq!((picked.comment.as_str(), picked.repository), ("why?", None));
        // Taking lets the pick go.
        assert_eq!(view(&model).file.expect("file").selection_start, None);
        assert_eq!(model.take_selection(false), None);
        // The same single line again lets it go; a pick in the editor is not made.
        model.input(FilesInput::SelectLine {
            line: 1,
            extend: false,
        });
        model.input(FilesInput::SelectLine {
            line: 1,
            extend: false,
        });
        assert_eq!(view(&model).file.expect("file").selection_start, None);
        model.input(FilesInput::StartEdit);
        model.input(FilesInput::SelectLine {
            line: 1,
            extend: false,
        });
        assert_eq!(view(&model).file.expect("file").selection_start, None);
    }
}
