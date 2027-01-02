//! otd's traces on this machine (OT plan 01a2d21b): every finished span of an apex crate is one JSON
//! line in `trace.<date>.jsonl`, beside the logs. Nothing here sends anything anywhere.
//!
//! **A span never holds content.** Only the attributes in [`ATTRIBUTES`] are written, with the
//! outcome and an error code; every other field is dropped. That is never a prompt, a reply, a
//! command's arguments, a path, a repository name, a URL or an error message.
//!
//! A span says how it ended by declaring the fields when it is made and recording them later:
//! `info_span!("rpc", outcome = Empty, error_code = Empty)`, then
//! `span.record(OUTCOME, Outcome::Error.as_str())`. One that records neither ended [`Outcome::Ok`].

mod ending;
mod file;
mod layer;
mod read;
mod summary;

pub use ending::Ending;
pub use file::{DAY_CAP_BYTES, TraceFile, file_day, non_blocking};
pub use layer::layer;
pub use read::{read_spans, spans_in, spans_since, trace_files};
pub use summary::{SpanSummary, summarize};

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The field a span records its [`Outcome`] in.
pub const OUTCOME: &str = "outcome";

/// The field a span records an error's code in: a short token, never its message.
pub const ERROR_CODE: &str = "error_code";

/// The attributes a span may carry. Adding one means it can never hold content.
pub const ATTRIBUTES: &[&str] = &[
    "rpc.method",
    "rpc.caller",
    "job.kind",
    "job.attempt",
    "driver",
    "model",
    "git.subcommand",
    "thread_id",
    "plan_id",
    "run_id",
    "first_event_ms",
    "textgen.kind",
    "embed.kind",
];

/// How a span's work ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    #[default]
    Ok,
    Error,
    Cancelled,
}

impl Outcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }
}

/// One finished span: a line of a trace file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpanRecord {
    /// 32 hex digits, shared by a span and everything under it.
    pub trace_id: String,
    /// 16 hex digits.
    pub span_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub name: String,
    /// When it started, in Unix milliseconds.
    pub start_ms: u64,
    /// How long it lasted, in microseconds: most requests take less than a millisecond.
    pub duration_us: u64,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, String>,
}
