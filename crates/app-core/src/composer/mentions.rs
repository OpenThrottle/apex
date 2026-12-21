//! The `@` menu (plan 01a29437): files of the chat's checkouts, threads by title (this machine's
//! and linked machines'), every agent's models, and a folder from anywhere on this computer.
//!
//! Files are searched by the daemon on each debounced keystroke, as before. Threads and models are
//! matched here, against lists already loaded, so they never hold a file result back: they join the
//! menu when the files answer, or later, when a linked machine does. A thread or a model is written
//! as a chip ([`crate::chat_ref`]); a folder only as its path, which does not widen what the agent
//! may read.

use ot_client::domain::{ChatId, CheckoutId};
use ot_client::{FileKind, FileMatch, FileSearchResult};

use crate::agents;
use crate::chat_ref::{self, linked_chip_markdown, model_chip_markdown};
use crate::client::{ClientFailure, Fallible};
use crate::composer_editor::{self, MentionToken};
use crate::composer_popover::{Popover, PopoverAction, PopoverKey};
use crate::effect::Effect;
use crate::file_icon::file_icon;

use super::{
    ComposerScreen, FileMentionKind, FileMentionView, HighlightRange, MENTION_DEBOUNCE,
    MENTION_LIMIT, highlight_ranges,
};

/// The most threads and the most models the menu lists for a query, and for a bare `@`.
const MATCHES: usize = 5;
const UNASKED: usize = 3;

/// Heads the note a send adds for the models its draft mentions.
const MODEL_NOTE: &str = "Models mentioned above: to hand work to one, call the `delegate_chat` \
     tool with exactly that `driver` and `model`. This does not change this thread's model.";

/// The sections of the `@` menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MentionSection {
    Files,
    Threads,
    Models,
    Folder,
    /// The `#` menu's only section ([`super::pull_requests`]).
    PullRequests,
}

impl MentionSection {
    const fn heading(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Threads => "Threads",
            Self::Models => "Models",
            Self::Folder => "Folder",
            Self::PullRequests => "Pull requests",
        }
    }
}

/// A thread the menu can name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionThread {
    pub id: ChatId,
    pub title: String,
}

/// What one linked machine answered when asked for its threads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedThreads {
    pub machine: String,
    pub result: Result<Vec<MentionThread>, String>,
}

/// What the menu matches threads against, loaded when it opens and kept until it opens again.
#[derive(Clone, Debug, Default)]
pub(super) struct MentionSources {
    threads: Vec<MentionThread>,
    linked: Vec<LinkedThreads>,
    /// Counts the folder panels asked for.
    pub(super) folder_request: u64,
}

/// The open menu's own state.
#[derive(Clone, Debug)]
pub(super) struct Mention {
    query: String,
    checkouts: Vec<CheckoutId>,
    pub(super) indexing: bool,
    files: Vec<FileMatch>,
    /// The files answered at least once: the menu has something to stand on.
    answered: bool,
}

/// One row of the menu.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum MentionEntry {
    File(FileMatch),
    Thread {
        thread: MentionThread,
        machine: Option<String>,
        highlights: Vec<HighlightRange>,
    },
    Model {
        driver: String,
        model: String,
        label: String,
        highlights: Vec<HighlightRange>,
    },
    Folder,
}

/// Whether this build has a system folder picker (the app's `folder_panel`).
const fn has_folder_panel() -> bool {
    cfg!(any(test, target_os = "macos", target_os = "windows"))
}

/// How well `text` matches `query`: its score and matched characters. Every word of the query must
/// be in `text`, so a row is never offered for letters scattered through it.
fn matched(query: &str, text: &str) -> Option<(u32, Vec<HighlightRange>)> {
    let lower = text.to_lowercase();
    if !query
        .to_lowercase()
        .split_whitespace()
        .all(|word| lower.contains(word))
    {
        return None;
    }
    let (score, spans) = ot_commander::score(query, text)?;
    Some((score, spans.into_iter().map(HighlightRange::from).collect()))
}

impl ComposerScreen {
    /// The `@` word at the caret and the checkouts to search for it, when a menu is wanted.
    fn wanted_mention(&self) -> Option<(MentionToken, Vec<CheckoutId>)> {
        if !self.online || !self.setup_loaded || self.read_only() {
            return None;
        }
        if self.slash.get().is_some() || self.cycling() {
            return None;
        }
        let token = composer_editor::mention_token(&self.draft, self.caret.unwrap_or(u32::MAX))?;
        Some((token, self.mention_checkouts()))
    }

    /// Bring the `@` menu in line with the draft and caret: drop it when there is no word, ask for
    /// a search (after the debounce) when the word or the places to search changed, and load the
    /// threads when it opens.
    pub(super) fn sync_mention(&mut self) -> Vec<Effect> {
        let Some((token, checkouts)) = self.wanted_mention() else {
            if self.mention.clear().is_some() {
                self.stale_mention_search();
            }
            return Vec::new();
        };
        let anchor = token.anchor(&self.draft);
        if !self.mention.allows(anchor) {
            self.close_mention();
            return Vec::new();
        }
        if let Some(open) = self.mention.get()
            && open.anchor() == anchor
            && open.extra.query == token.query
            && open.extra.checkouts == checkouts
        {
            return Vec::new();
        }
        // Entries belong to one `@` word in one set of checkouts. Another word or another set
        // (a new chat's targets, a chat switch) must not offer them; typing on in the same word
        // keeps them, to avoid flicker, until the next search answers.
        let mut opened = false;
        let popover = match self.mention.take() {
            Some(mut m) if m.anchor() == anchor && m.extra.checkouts == checkouts => {
                m.extra.query = token.query;
                m.restart();
                m
            }
            old => {
                if old.is_some() {
                    // A search for the old word may still be in flight: make it stale.
                    self.mention_seq += 1;
                }
                opened = true;
                Popover::new(
                    anchor,
                    Mention {
                        query: token.query,
                        checkouts,
                        indexing: false,
                        files: Vec::new(),
                        answered: false,
                    },
                )
            }
        };
        self.mention.open(popover);
        self.mention_token += 1;
        let mut effects = vec![Effect::FileMentionDebounce {
            token: self.mention_token,
            delay: MENTION_DEBOUNCE,
        }];
        if opened {
            effects.push(Effect::LoadMentionThreads);
            effects.push(Effect::LoadLinkedThreads);
        }
        effects
    }

    /// Close the menu and make any search in flight stale.
    pub(super) fn close_mention(&mut self) {
        if self.mention.take().is_some() {
            self.stale_mention_search();
        }
    }

    fn stale_mention_search(&mut self) {
        self.mention_token += 1;
        self.mention_seq += 1;
    }

    pub(super) fn mention_debounce_elapsed(&mut self, token: u64) -> Vec<Effect> {
        let Some(open) = self.mention.get().filter(|_| token == self.mention_token) else {
            return Vec::new();
        };
        if open.extra.checkouts.is_empty() {
            self.files_answered(Vec::new(), false);
            return Vec::new();
        }
        let checkout_ids = open.extra.checkouts.clone();
        let query = open.extra.query.clone();
        self.mention_seq += 1;
        vec![Effect::SearchFiles {
            checkout_ids,
            query,
            limit: MENTION_LIMIT,
            seq: self.mention_seq,
        }]
    }

    pub(super) fn files_found(&mut self, seq: u64, result: Fallible<FileSearchResult>) {
        if seq != self.mention_seq {
            return;
        }
        // A failed search (an unknown checkout, a daemon that went away) lists no files; the next
        // keystroke tries again.
        let (mut files, indexing) = result.map_or((Vec::new(), false), |r| (r.entries, r.indexing));
        files.retain(|e| self.checkouts.iter().any(|c| c.id == e.checkout_id));
        self.files_answered(files, indexing);
    }

    fn files_answered(&mut self, files: Vec<FileMatch>, indexing: bool) {
        let Some(open) = self.mention.get_mut() else {
            return;
        };
        open.extra.files = files;
        open.extra.indexing = indexing;
        open.extra.answered = true;
        let entries = self.mention_entries();
        if let Some(open) = self.mention.get_mut() {
            open.set_entries(entries);
        }
    }

    pub(super) fn mention_threads_loaded(
        &mut self,
        result: Result<Vec<MentionThread>, ClientFailure>,
    ) {
        if let Ok(threads) = result {
            self.mention_sources.threads = threads;
            self.refresh_mention();
        }
    }

    pub(super) fn linked_threads_loaded(&mut self, linked: Vec<LinkedThreads>) {
        self.mention_sources.linked = linked;
        self.refresh_mention();
    }

    /// Rows arrived after the files did: rebuild, keeping the highlighted row highlighted.
    fn refresh_mention(&mut self) {
        let Some(open) = self.mention.get().filter(|open| open.extra.answered) else {
            return;
        };
        let held = (open.highlighted() > 0)
            .then(|| open.entries().get(open.highlighted()).cloned())
            .flatten();
        let entries = self.mention_entries();
        let steps = held
            .and_then(|held| entries.iter().position(|entry| *entry == held))
            .unwrap_or(0);
        if let Some(open) = self.mention.get_mut() {
            open.set_entries(entries);
            for _ in 0..steps {
                open.key(PopoverKey::Down);
            }
        }
    }

    /// The rows for the open menu: each section ranked within itself, the sections in the order of
    /// their best match, files first among equals and the folder entry last.
    fn mention_entries(&self) -> Vec<MentionEntry> {
        let Some(open) = self.mention.get() else {
            return Vec::new();
        };
        let query = open.extra.query.trim();
        let best_file = open
            .extra
            .files
            .iter()
            .filter_map(|f| matched(query, &f.path).map(|(score, _)| score))
            .max()
            .unwrap_or(0);
        let files = open
            .extra
            .files
            .iter()
            .cloned()
            .map(MentionEntry::File)
            .collect();
        let mut sections = [
            (best_file, files),
            self.thread_entries(query),
            self.model_entries(query),
        ];
        // Stable: equal scores keep files, threads, models.
        sections.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        let mut entries: Vec<MentionEntry> = sections.into_iter().flat_map(|(_, e)| e).collect();
        // Offered for a bare `@` and once "fol" is typed, so a short word's Enter still sends.
        if has_folder_panel()
            && (query.is_empty()
                || (query.len() >= 3 && "folder".starts_with(&query.to_lowercase())))
        {
            entries.push(MentionEntry::Folder);
        }
        entries
    }

    fn thread_entries(&self, query: &str) -> (u32, Vec<MentionEntry>) {
        let local = self.mention_sources.threads.iter().map(|t| (None, t));
        let linked = self.mention_sources.linked.iter().flat_map(|l| {
            l.result
                .iter()
                .flatten()
                .map(move |t| (Some(l.machine.clone()), t))
        });
        let others = local
            .chain(linked)
            .filter(|(machine, t)| machine.is_some() || Some(t.id) != self.chat_id);
        let entry = |machine, thread: &MentionThread, highlights| MentionEntry::Thread {
            thread: thread.clone(),
            machine,
            highlights,
        };
        if query.is_empty() {
            let recent = others
                .take(UNASKED)
                .map(|(machine, t)| entry(machine, t, Vec::new()))
                .collect();
            return (0, recent);
        }
        let mut found: Vec<(u32, MentionEntry)> = others
            .filter_map(|(machine, t)| {
                let (score, highlights) = matched(query, &t.title)?;
                Some((score, entry(machine, t, highlights)))
            })
            .collect();
        best(&mut found)
    }

    /// Every model of every agent that can run; for a bare `@`, the ones picked lately.
    fn model_entries(&self, query: &str) -> (u32, Vec<MentionEntry>) {
        let all = self
            .capabilities
            .iter()
            .filter(|c| agents::unusable_reason(&self.agents, &c.id).is_none())
            .flat_map(|c| c.models.iter().filter(|m| !m.removed).map(move |m| (c, m)));
        if query.is_empty() {
            let recent = self
                .prefs
                .recent_models
                .iter()
                .filter_map(|r| {
                    all.clone()
                        .find(|(c, m)| c.id == r.driver && m.id == r.model)
                })
                .take(UNASKED)
                .map(|(c, m)| MentionEntry::Model {
                    driver: c.id.clone(),
                    model: m.id.clone(),
                    label: format!("{} · {}", c.name, m.name),
                    highlights: Vec::new(),
                })
                .collect();
            return (0, recent);
        }
        let mut found: Vec<(u32, MentionEntry)> = all
            .filter_map(|(c, m)| {
                let label = format!("{} · {}", c.name, m.name);
                let (score, highlights) = matched(query, &label)
                    .or_else(|| Some((matched(query, &m.id)?.0, Vec::new())))?;
                let entry = MentionEntry::Model {
                    driver: c.id.clone(),
                    model: m.id.clone(),
                    label,
                    highlights,
                };
                Some((score, entry))
            })
            .collect();
        best(&mut found)
    }

    pub(super) fn mention_key(&mut self, key: PopoverKey) {
        match self.mention.key(key) {
            PopoverAction::Accept(index) => self.pick_mention(index),
            PopoverAction::Dismissed => self.stale_mention_search(),
            PopoverAction::None => {}
        }
    }

    /// What picking `entry` writes: the path relative to the working directory (the first checkout
    /// searched), absolute for the others; a folder ends with `/`.
    fn mention_path(&self, open: &Mention, entry: &FileMatch) -> String {
        let mut path = if open.checkouts.first() == Some(&entry.checkout_id) {
            entry.path.clone()
        } else {
            self.checkouts
                .iter()
                .find(|c| c.id == entry.checkout_id)
                .map_or_else(
                    || entry.path.clone(),
                    |c| format!("{}/{}", c.path.trim_end_matches('/'), entry.path),
                )
        };
        if entry.kind == FileKind::Dir && !path.ends_with('/') {
            path.push('/');
        }
        path
    }

    /// Insert the entry at `index` in place of the `@` word, and close the menu.
    pub(super) fn pick_mention(&mut self, index: usize) {
        let Some((token, _)) = self.wanted_mention() else {
            return;
        };
        let Some(open) = self.mention.get() else {
            return;
        };
        let Some(entry) = open.entries().get(index).cloned() else {
            return;
        };
        let (draft, caret) = match &entry {
            MentionEntry::File(file) => {
                let path = self.mention_path(&open.extra, file);
                composer_editor::mention_insert(&self.draft, &token, &path)
            }
            MentionEntry::Thread {
                thread, machine, ..
            } => {
                let chip = linked_chip_markdown(&thread.id, &thread.title, machine.as_deref());
                replaced(&self.draft, &token, &format!("{chip} "))
            }
            MentionEntry::Model {
                driver,
                model,
                label,
                ..
            } => {
                let chip = model_chip_markdown(driver, model, label);
                replaced(&self.draft, &token, &format!("{chip} "))
            }
            MentionEntry::Folder => {
                self.mention_sources.folder_request += 1;
                replaced(&self.draft, &token, "")
            }
        };
        self.draft = draft;
        self.caret = Some(caret);
        // The draft changed here, not in the field: the page takes it from the view.
        self.draft_revision += 1;
        self.error = None;
        self.close_mention();
    }

    /// A folder picked in the system panel or dropped on the composer: `@/its/path/ ` at the
    /// caret. Only the path goes: nothing is uploaded, and the thread's access still decides what
    /// the agent may read.
    pub(super) fn mention_folder(&mut self, path: &str) {
        if self.sending.is_some() || self.read_only() || path.is_empty() {
            return;
        }
        let path = format!("{}/", path.trim_end_matches(['/', '\\']));
        let caret = composer_editor::byte_offset(&self.draft, self.caret.unwrap_or(u32::MAX));
        let mut out = self.draft[..caret].to_owned();
        if !out.is_empty() && !out.ends_with(char::is_whitespace) {
            out.push(' ');
        }
        out.push_str(&composer_editor::mention_text(&path));
        let after = composer_editor::utf16_len(&out);
        out.push_str(self.draft[caret..].trim_start_matches(' '));
        self.draft = out;
        self.caret = Some(after);
        self.draft_revision += 1;
        self.error = None;
    }

    pub(super) fn mention_views(&self) -> Vec<FileMentionView> {
        let Some(open) = self.mention.get() else {
            return Vec::new();
        };
        let mut views: Vec<FileMentionView> = Vec::new();
        let mut last = None;
        for (at, entry) in open.entries().iter().enumerate() {
            let selected = at == open.highlighted();
            let mut view = match entry {
                MentionEntry::File(file) => {
                    let dir = file.kind == FileKind::Dir;
                    let mut label = file.path.clone();
                    if dir {
                        label.push('/');
                    }
                    let checkout = self.checkouts.iter().find(|c| c.id == file.checkout_id);
                    FileMentionView {
                        section: MentionSection::Files,
                        heading: None,
                        icon: file_icon(&label),
                        label,
                        detail: checkout.map_or_else(String::new, |c| c.display_name.clone()),
                        kind: if dir {
                            FileMentionKind::Dir
                        } else {
                            FileMentionKind::File
                        },
                        highlights: highlight_ranges(&file.match_indices),
                        selected,
                    }
                }
                MentionEntry::Thread {
                    thread,
                    machine,
                    highlights,
                } => row(
                    MentionSection::Threads,
                    thread.title.clone(),
                    machine.clone().unwrap_or_default(),
                    highlights.clone(),
                    selected,
                ),
                MentionEntry::Model {
                    label, highlights, ..
                } => row(
                    MentionSection::Models,
                    label.clone(),
                    String::new(),
                    highlights.clone(),
                    selected,
                ),
                MentionEntry::Folder => row(
                    MentionSection::Folder,
                    "Choose a folder…".to_owned(),
                    "Adds its path".to_owned(),
                    Vec::new(),
                    selected,
                ),
            };
            if last != Some(view.section) {
                view.heading = Some(view.section.heading().to_owned());
                last = Some(view.section);
            }
            views.push(view);
        }
        views
    }

    /// The linked machines that could not be listed, said under the open menu.
    pub(super) fn mention_hint(&self) -> Option<String> {
        self.mention.get()?;
        let failed: Vec<&str> = self
            .mention_sources
            .linked
            .iter()
            .filter(|l| l.result.is_err())
            .map(|l| l.machine.as_str())
            .collect();
        (!failed.is_empty()).then(|| format!("Could not reach {}", failed.join(", ")))
    }

    /// Said under the composer when the draft mentions a model or a thread and the agent has no
    /// MCP support to act on it.
    pub(super) fn mention_note(&self) -> Option<String> {
        let caps = self.caps().filter(|c| !c.mcp)?;
        let cannot = if !chat_ref::mentioned_models(&self.draft).is_empty() {
            "hand work to a mentioned model"
        } else if chat_ref::mentions_thread(&self.draft) {
            "read a mentioned thread"
        } else {
            return None;
        };
        Some(format!(
            "{} has no MCP support, so it cannot {cannot}.",
            caps.name
        ))
    }

    /// What a send adds after `prompt` for the models it mentions; `None` when there are none, the
    /// agent could not act on it, or the prompt (a recalled one) says it already.
    pub(super) fn model_note(&self, prompt: &str) -> Option<String> {
        if !self.caps().is_some_and(|c| c.mcp) || prompt.contains(MODEL_NOTE) {
            return None;
        }
        let mentions = chat_ref::mentioned_models(prompt);
        if mentions.is_empty() {
            return None;
        }
        let mut note = MODEL_NOTE.to_owned();
        for m in mentions {
            note.push_str(&format!("\n- driver `{}`, model `{}`", m.driver, m.model));
        }
        Some(note)
    }
}

/// The best [`MATCHES`] of `found`, and the best score (ties keep the list's order).
fn best(found: &mut Vec<(u32, MentionEntry)>) -> (u32, Vec<MentionEntry>) {
    found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    found.truncate(MATCHES);
    let top = found.first().map_or(0, |(score, _)| *score);
    (top, found.drain(..).map(|(_, entry)| entry).collect())
}

/// `text` with the `@` word replaced by `insert`, and the caret (UTF-16) just after it.
fn replaced(text: &str, token: &MentionToken, insert: &str) -> (String, u32) {
    let mut out = text[..token.start].to_owned();
    out.push_str(insert);
    let caret = composer_editor::utf16_len(&out);
    out.push_str(&text[token.end..]);
    (out, caret)
}

fn row(
    section: MentionSection,
    label: String,
    detail: String,
    highlights: Vec<HighlightRange>,
    selected: bool,
) -> FileMentionView {
    FileMentionView {
        section,
        heading: None,
        icon: file_icon(&label),
        label,
        detail,
        kind: FileMentionKind::File,
        highlights,
        selected,
    }
}
