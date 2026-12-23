//! Importing past agent sessions as chats (plan 01a29eb2): the picker's rows, the import job and
//! its progress. A source is named only by its id string (`claude`, `codex`, `pi`); nothing here
//! knows an agent.

use serde::{Deserialize, Serialize};

use crate::domain::UnixMillis;

/// What a picker row is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionImportRowKind {
    /// A Git repository (or a linked worktree folded into its main repository).
    Repository,
    /// A folder that exists but is not a Git repository.
    NotGit,
    /// The folder is gone ("Folders no longer on this Mac").
    Missing,
}

/// Sessions of one source in a row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionImportSourceCount {
    pub source: String,
    pub sessions: u32,
}

/// One picker row: a repository, or a folder, across all sources.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionImportRow {
    pub kind: SessionImportRowKind,
    /// Identifies the row in `sessionImport.start`.
    pub path: String,
    /// The repository's name when it is registered.
    #[serde(default)]
    pub repository_name: Option<String>,
    pub registered: bool,
    pub sources: Vec<SessionImportSourceCount>,
    pub sessions: u32,
    /// Sessions an import would add: not imported yet.
    pub new_sessions: u32,
    /// Sessions that resume in place once imported.
    pub resumable: u32,
    /// Sessions kept as history only (a subfolder, not Git, folder gone).
    pub history_only: u32,
    /// Of those, how many ran in a subfolder of the checkout.
    pub subfolder: u32,
    /// Sessions active in the last 30 days.
    pub recent: u32,
    #[serde(default)]
    pub last_active: Option<UnixMillis>,
    /// 3 or more sessions in the last 30 days, all sources together.
    pub preselected: bool,
}

/// What `sessionImport.scan` finds. It only reads; nothing is written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionImportScan {
    /// Existing folders, newest activity first.
    pub rows: Vec<SessionImportRow>,
    /// Folders no longer on this Mac, newest first; never preselected.
    pub missing: Vec<SessionImportRow>,
    /// Sessions that name no folder (left out of every row).
    pub no_folder: u32,
    /// Whether any session is not imported yet: the one-time card shows when this is true and
    /// `cardDismissed` is false.
    pub has_unimported: bool,
    /// Sessions not imported yet, in all rows.
    pub unimported: u32,
    /// Whether the user dismissed the one-time card (kept by `otd`).
    pub card_dismissed: bool,
}

/// What `sessionImport.start` imports.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionImportRequest {
    /// Rows to import, by [`SessionImportRow::path`]. Empty with `all` false imports what the
    /// picker pre-selects.
    #[serde(default)]
    pub folders: Vec<String>,
    /// Every row, the missing folders included.
    #[serde(default)]
    pub all: bool,
    /// Only these sources (by id); empty means every source.
    #[serde(default)]
    pub sources: Vec<String>,
}

/// Where the import job stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionImportState {
    /// Nothing has run since `otd` started.
    #[default]
    Idle,
    Running,
    /// Cancel was asked; the session being written finishes, then it stops.
    Cancelling,
    Done,
    /// Cancelled: what was written is kept.
    Cancelled,
    Failed,
}

/// Sessions left out, by reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionImportSkip {
    pub reason: String,
    pub sessions: u32,
}

/// The import job's progress (`sessionImport.progress`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionImportProgress {
    pub state: SessionImportState,
    /// Sessions the job reads in all.
    pub total: u32,
    /// Sessions read so far.
    pub read: u32,
    /// New chats written.
    pub imported: u32,
    /// Chats that got new turns on a re-run.
    pub appended: u32,
    /// Chats of the old earlier Claude history import made resumable.
    pub upgraded: u32,
    /// New chats kept as history only.
    pub history_only: u32,
    pub skipped: Vec<SessionImportSkip>,
    pub warnings: Vec<String>,
    /// Chats still waiting for the search index ("Indexing N chats for search"); always current.
    pub indexing: u64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub started_at: Option<UnixMillis>,
    #[serde(default)]
    pub finished_at: Option<UnixMillis>,
}
