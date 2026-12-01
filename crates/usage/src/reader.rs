//! The reader seam: one implementation per agent CLI (ADR-20: the driver interface is not
//! Claude-only). A reader turns one transcript line into zero or more usage entries and never keeps
//! any text but the usage fields.

use std::path::{Path, PathBuf};

use ot_store::domain::UnixMillis;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a reader knows partway through a file, saved with the file's cursor so a later scan can
/// resume mid-file. Only identifiers, never transcript text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FileContext {
    /// The session the file belongs to.
    pub session_id: Option<String>,
    /// The model in effect, for a CLI that names it on a line before the usage.
    pub model: Option<String>,
    /// Whether the file has per-call usage records, so its running totals can be ignored.
    pub records: bool,
}

impl FileContext {
    /// The saved form; `{}` when there is nothing to save.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_owned())
    }

    /// The saved form read back; anything unreadable starts afresh.
    #[must_use]
    pub fn from_json(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_default()
    }
}

/// Reads one agent CLI's transcripts.
pub trait TranscriptReader: Send + Sync + std::fmt::Debug {
    /// The provider id stored on each entry, such as `claude`.
    fn provider(&self) -> &'static str;

    /// The folders to walk for `*.jsonl` transcripts, recursively. A missing folder is skipped.
    fn roots(&self) -> &[PathBuf];

    /// The context to start reading `path` from its first byte.
    fn start(&self, path: &Path) -> FileContext;

    /// The usage entries on one line (without its newline). A line that is not JSON, or carries
    /// no usage, gives none.
    fn read_line(
        &self,
        context: &mut FileContext,
        line: &Value,
    ) -> Vec<ot_store::domain::UsageEntry>;
}

/// An RFC 3339 timestamp (`2026-12-01T12:00:12.142Z`) in Unix milliseconds.
#[must_use]
pub(crate) fn parse_timestamp(value: Option<&Value>) -> Option<UnixMillis> {
    let timestamp: jiff::Timestamp = value?.as_str()?.parse().ok()?;
    Some(UnixMillis(timestamp.as_millisecond()))
}

/// A non-negative integer field, or zero.
#[must_use]
pub(crate) fn count(value: Option<&Value>) -> u64 {
    value.and_then(Value::as_u64).unwrap_or(0)
}

/// The file name without its extension, the session id a CLI names its file after.
#[must_use]
pub(crate) fn file_stem(path: &Path) -> Option<String> {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_owned)
}
