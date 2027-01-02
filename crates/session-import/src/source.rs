//! What a session reader gives the shared writer: the trait one reader per agent implements, and
//! the neutral shape a session is read into. Nothing here names an agent.

use std::path::PathBuf;

use ot_store::domain::{ChatAgentEvent, LOOP_PROMPT_OPENING};

/// A tool result is kept up to this many characters.
pub const OUTPUT_MAX: usize = 8_000;

/// `text` cut to [`OUTPUT_MAX`] characters.
#[must_use]
pub(crate) fn cut(text: &str) -> String {
    match text.char_indices().nth(OUTPUT_MAX) {
        Some((end, _)) => format!("{}\n… (cut)", &text[..end]),
        None => text.to_owned(),
    }
}

/// Lines of a session file read when finding it, looking for its folder and first prompt.
pub(crate) const META_SCAN_LINES: usize = 50;

/// Whether a session whose first prompt is `prompt` is one a plan run made: the run already holds
/// that work, so it is not imported.
#[must_use]
pub(crate) fn is_plan_run(prompt: &str) -> bool {
    prompt.trim_start().starts_with(LOOP_PROMPT_OPENING)
}

/// What finding a session costs: no transcript is parsed for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionMeta {
    /// The agent's own id for the session.
    pub native_id: String,
    /// The folder the session ran in, when the file says so.
    pub folder: Option<PathBuf>,
    /// Last activity, milliseconds since the epoch.
    pub last_active: Option<i64>,
    /// The title the agent recorded, if cheap to know.
    pub title: Option<String>,
    /// A plan run's own session, as far as the file's first lines say.
    pub plan_run: bool,
    /// The session's file. Only ever opened for reading.
    pub path: PathBuf,
}

/// One tool call or reply inside a turn.
#[derive(Debug, PartialEq)]
pub struct Item {
    pub at: i64,
    pub event: ChatAgentEvent,
}

/// A prompt and everything the agent did until the next one.
#[derive(Debug, PartialEq)]
pub struct Turn {
    pub prompt: String,
    pub at: i64,
    pub items: Vec<Item>,
}

/// A session read into turns.
#[derive(Debug, Default, PartialEq)]
pub struct Session {
    /// The agent's session id as the file states it.
    pub id: Option<String>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub turns: Vec<Turn>,
    pub created_at: i64,
    pub updated_at: i64,
    /// Lines that were not JSON.
    pub bad_lines: usize,
    /// Lines of a type the reader does not know; skipped, not fatal.
    pub unknown_lines: usize,
    /// Things the reader wants reported (for example a file format version it only guessed at).
    pub notes: Vec<String>,
}

/// One agent's sessions. `id` is the agent's driver id (`claude`, `codex`, `pi`).
pub trait SessionSource: Send + Sync {
    fn id(&self) -> &'static str;

    /// The sessions on this machine, cheaply.
    fn find(&self) -> anyhow::Result<Vec<SessionMeta>>;

    /// One session's turns, model and times. Reads the file; never writes it.
    fn read(&self, meta: &SessionMeta) -> anyhow::Result<Session>;
}
