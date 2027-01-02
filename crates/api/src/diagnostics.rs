//! What the Diagnostics page reads (`diagnostics.*`, OT plan 01a2d21b): log lines, recent
//! failures, trace summaries, resource history, and where `otd` sends its traces.
//!
//! Home paths and token-shaped values are masked before any of it leaves `otd`, and no header of
//! the trace export is ever part of these.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::MemoryPressure;

/// How bad a log line is, least first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

/// A place in the daily log files: the byte `offset` in the file of `day`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogCursor {
    /// The file's UTC date, `YYYY-MM-DD`.
    pub day: String,
    pub offset: u64,
}

/// Which log lines `diagnostics.logs` returns.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LogQuery {
    /// Lines of this level and worse.
    pub min_level: Option<LogLevel>,
    /// Lines holding this text, whatever its case, as they are after masking.
    pub text: Option<String>,
    /// Lines before this place, as a page's `older` names it; `None` for the newest.
    pub before: Option<LogCursor>,
    /// The most lines to return: 200 unless given, at most 1000.
    pub limit: Option<u32>,
}

/// Which new log lines `diagnostics.subscribeLogs` delivers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LogFollow {
    pub min_level: Option<LogLevel>,
    pub text: Option<String>,
    /// Lines after this place, as a page's `newest` names it, so none is missed between the page
    /// and the subscription; `None` for the lines written from now on.
    pub after: Option<LogCursor>,
}

/// One log event. A message of several lines is one of these.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    pub at_ms: u64,
    pub level: LogLevel,
    /// The spans it was written in, with their fields.
    pub context: Option<String>,
    /// The module that wrote it.
    pub target: String,
    /// The message and its fields.
    pub message: String,
}

/// A page of the log.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogPage {
    /// Oldest first.
    pub lines: Vec<LogLine>,
    /// Where the page before this one ends; `None` when there is nothing older. A page may hold
    /// fewer lines than asked, even none, and still name one: one call reads only so much.
    pub older: Option<LogCursor>,
    /// The end of the log as it was read, for `diagnostics.subscribeLogs`; `None` with no file.
    pub newest: Option<LogCursor>,
}

/// A stretch of time, in Unix milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TimeRange {
    /// Its start; `None` takes the method's own default.
    pub since_ms: Option<u64>,
    /// Its end; `None` is now.
    pub until_ms: Option<u64>,
}

/// Where a failure was seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FailureSource {
    Log,
    Span,
}

/// The errors or warnings with one message, or the failed spans with one name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub source: FailureSource,
    /// [`LogLevel::Error`] or [`LogLevel::Warn`].
    pub level: LogLevel,
    /// The message without its fields, or the span's name and what it was doing.
    pub name: String,
    pub count: u64,
    pub last_at_ms: u64,
}

/// `diagnostics.failures`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Failures {
    /// The last seen first.
    pub groups: Vec<Failure>,
    /// The log held more than one call reads, so its oldest part was not counted.
    pub truncated: bool,
}

/// The spans of one name in a range.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceSummaryRow {
    pub name: String,
    pub count: u64,
    pub failed: u64,
    pub cancelled: u64,
    /// `failed` over `count`, from 0 to 1.
    pub failure_rate: f64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub max_us: u64,
}

/// How a traced piece of work ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpanOutcome {
    Ok,
    Error,
    Cancelled,
}

/// One finished span.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlowSpan {
    pub trace_id: String,
    pub name: String,
    pub start_ms: u64,
    pub duration_us: u64,
    pub outcome: SpanOutcome,
    pub error_code: Option<String>,
    pub attributes: BTreeMap<String, String>,
}

/// `diagnostics.traces`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceReport {
    /// One row per span name, the most frequent first.
    pub summary: Vec<TraceSummaryRow>,
    /// The longest spans of the range, the longest first.
    pub slowest: Vec<SlowSpan>,
}

/// The machine's load at one time, or over one stretch of it when thinned.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSample {
    pub at_ms: u64,
    /// Busy share of all cores, 0 to 100.
    pub cpu_percent: f32,
    pub load1: f64,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    /// The worst of the stretch.
    pub pressure: MemoryPressure,
}

/// `diagnostics.history`: at most the last 24 hours since `otd` started.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceHistory {
    /// Oldest first, at most 720; a gap in time is a gap in the readings.
    pub samples: Vec<ResourceSample>,
}

/// What named the address in force.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TraceExportSource {
    /// The `diagnostics.otlpTracesUrl` setting.
    Setting,
    /// `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` in `otd`'s environment.
    TracesEndpointVariable,
    /// `OTEL_EXPORTER_OTLP_ENDPOINT` in `otd`'s environment.
    EndpointVariable,
}

/// The export of traces to the user's own receiver.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceExportState {
    /// Where spans are posted, without any user name or query; `None` sends them nowhere.
    pub url: Option<String>,
    pub source: Option<TraceExportSource>,
    /// When the receiver last accepted spans, in Unix milliseconds, since `otd` started.
    pub last_success_ms: Option<u64>,
    /// The last failure since `otd` started, cleared by nothing but a newer one.
    pub last_error: Option<TraceExportError>,
    /// Whether the last send failed.
    pub failing: bool,
}

/// Why spans did not arrive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceExportError {
    pub message: String,
    pub at_ms: u64,
}

/// What the receiver answered to one test span.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceExportTest {
    pub ok: bool,
    /// Why it failed.
    pub error: Option<String>,
}

/// What `otd` started a process for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProcessOwner {
    /// An agent's CLI.
    Agent,
    /// A shell the user opened.
    Terminal,
    /// A project action's command.
    Action,
    Browser,
    /// A tool of the Devices pane.
    DeviceTool,
    /// `caffeinate`, keeping the Mac awake.
    KeepAwake,
    Other,
}

/// A direct child of `otd`. It never carries arguments, which may hold secrets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildProcess {
    pub pid: u32,
    /// The executable's name.
    pub program: String,
    pub owner: ProcessOwner,
    /// The thread's, plan's, action's or terminal's title, where there is one.
    pub title: Option<String>,
    /// Of the process and its descendants together; 100 is one core.
    pub cpu_percent: f32,
    /// Of the process and its descendants together.
    pub memory_bytes: u64,
    /// To the second; `diagnostics.stopProcess` takes it with the pid.
    pub started_at_ms: u64,
    pub descendants: u32,
}

/// `diagnostics.processes`: the largest memory first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessList {
    pub processes: Vec<ChildProcess>,
}
