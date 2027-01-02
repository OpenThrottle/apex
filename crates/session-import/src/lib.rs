//! Past sessions of the user's agents, turned into apex chats so they turn up in search. A user
//! runs it on purpose; nothing reads an agent's folder on its own, and the agents' files are only
//! ever opened for reading.
//!
//! One [`SessionSource`] per agent finds its sessions and reads one into a neutral [`Session`];
//! the shared writer (`write.rs`) stores it and knows no agent by name. The Claude Code reader is
//! [`claude`].
//!
//! # Mapping
//!
//! * One session is one chat with an ordinary apex id, known by (driver, native session id). A
//!   re-run appends only the turns it has not got, never rewriting one, and skips a chat apex has
//!   run a turn in since. A chat of the old the earlier Claude history import (id = session id) is
//!   upgraded in place.
//! * A session whose first prompt opens with the loop's task prompt is a plan run's own: the run
//!   holds that work, so it is skipped, whatever its source, and one imported earlier is left as
//!   it is. A scan knows it from the file's first lines and leaves it out of the picker's counts.
//! * It arrives Settled with the session's own times. When the session's folder is a registered
//!   (or registrable) checkout root the chat targets it and has a `chat_sessions` row, so it
//!   resumes in its own agent, in the default permission mode the caller's
//!   [`Control::default_access`] gives for its repository; otherwise it is history only, with the
//!   reason kept. With no default, and when history only, it is Supervised, as its imported turns
//!   always are.
//! * The model is the id the agent's driver lists for the recorded one, when the caller's
//!   [`Control::listed_model`] knows it; otherwise the recorded id.
//! * The title is the one the session recorded, else derived from its first prompt.
//! * A turn is a human prompt and what the agent did until the next one; text becomes `text`
//!   events (what the search index embeds), tool calls and results are kept (output cut to
//!   [`OUTPUT_MAX`] characters), thinking is dropped.
//! * Writing the chat marks it for the search index (a trigger), so the daemon embeds it.

pub mod claude;
pub mod codex;
pub mod pi;
mod place;
mod scan;
mod source;
mod write;

pub use place::{HistoryReason, Placement, Placer};
pub use scan::{
    FolderProbe, GitProbe, KnownCheckout, PRESELECT_MIN_SESSIONS, PRESELECT_WINDOW_MS, PickerRow,
    Probe, RowKind, Scan, imported_pairs, known_checkouts, scan,
};
pub use source::{Item, OUTPUT_MAX, Session, SessionMeta, SessionSource, Turn};
pub use write::{Control, DefaultAccess, ListedModel, import_sessions, import_source};

/// What an import did, for the report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub files: usize,
    pub imported: usize,
    /// Chats that got new turns on a re-run.
    pub appended: usize,
    /// Chats made by the old the earlier Claude history import, now recognised and resumable.
    pub upgraded: usize,
    /// New chats that cannot resume in place (their folder is gone, a subfolder or not Git).
    pub history_only: usize,
    pub turns: usize,
    pub events: usize,
    /// Sessions left out, by reason.
    pub skipped: Vec<(String, usize)>,
    pub warnings: Vec<String>,
}

impl Report {
    pub(crate) fn skip(&mut self, reason: &str) {
        match self.skipped.iter_mut().find(|(r, _)| r == reason) {
            Some((_, n)) => *n += 1,
            None => self.skipped.push((reason.to_owned(), 1)),
        }
    }
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "session files: {}", self.files)?;
        writeln!(
            f,
            "chats imported: {} ({} turns, {} events)",
            self.imported, self.turns, self.events
        )?;
        if self.appended + self.upgraded + self.history_only > 0 {
            writeln!(
                f,
                "    {} got new turns, {} upgraded, {} history only",
                self.appended, self.upgraded, self.history_only
            )?;
        }
        for (reason, n) in &self.skipped {
            writeln!(f, "    skipped {n:>5}  {reason}")?;
        }
        for warning in &self.warnings {
            writeln!(f, "warning: {warning}")?;
        }
        Ok(())
    }
}
