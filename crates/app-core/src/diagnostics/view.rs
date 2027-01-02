//! The Diagnostics page, ready to draw.

use jiff::Timestamp;
use jiff::tz::{Offset, TimeZone};
use ot_charts::{Series, TimeSeriesChart, ValueFormat};
use ot_client::{
    ChildProcess, Failure, FailureSource, LogLevel, LogLine, ProcessOwner, SlowSpan, SpanOutcome,
    TraceExportSource,
};

use super::{Diagnostics, DiagnosticsLevel, DiagnosticsRange, Unavailable};
use crate::automation_worktrees::format_bytes;
use crate::common::{OFFLINE_REASON, Tone};

const OLDER_DAEMON: &str =
    "This OpenThrottle daemon is older than the app and has no diagnostics. Update it to see them.";
const OLDER_OR_NO_ADMIN: &str = "Diagnostics are not available here. This device needs admin access \
     on the computer it is paired with, or OpenThrottle there is older than this app.";
const NEEDS_ADMIN: &str = "Diagnostics need admin access. Give this device admin access on the \
     computer it is paired with.";
const STOP_REMOTE: &str = "Only on the computer OpenThrottle runs on.";
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticsProcessRow {
    pub pid: u32,
    pub started_at_ms: u64,
    pub program: String,
    /// What it is for: "Agent · Fix the login page".
    pub purpose: String,
    pub cpu: String,
    pub memory: String,
    /// "Stop claude for Fix the login page", for a screen reader.
    pub stop_label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticsStopConfirm {
    pub title: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticsFailureRow {
    pub name: String,
    /// Found in the log, not a failed span.
    pub from_log: bool,
    /// "Error in the log" or "Failed span".
    pub kind: String,
    pub tone: Tone,
    pub count: String,
    pub last_seen: String,
    /// What pressing it does, for a screen reader.
    pub action_label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticsLogRow {
    pub time: String,
    pub level: String,
    pub tone: Tone,
    pub target: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticsTraceRow {
    pub name: String,
    pub count: String,
    pub failed: String,
    pub p50: String,
    pub p95: String,
    pub max: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticsSpanRow {
    pub name: String,
    pub detail: String,
    pub duration: String,
    pub time: String,
    pub outcome: String,
    pub tone: Tone,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticsExportView {
    /// The address in the field.
    pub url: String,
    /// The environment variable that decides the address, which locks the field.
    pub locked_by: Option<String>,
    pub can_edit: bool,
    /// Where spans go now, and how the last send went.
    pub status: String,
    pub status_tone: Tone,
    pub can_test: bool,
    pub testing: bool,
    /// What the last Test said.
    pub result: Option<String>,
    pub result_tone: Tone,
    /// Why the address was not saved.
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiagnosticsView {
    /// Why the page has nothing: an older daemon, or a device without `admin`. Nothing else is
    /// drawn with it.
    pub unavailable: Option<String>,
    /// Offline, or a read that failed.
    pub notice: Option<String>,
    pub loading: bool,
    pub ranges: Vec<String>,
    pub range: DiagnosticsRange,
    pub cpu_chart: TimeSeriesChart,
    /// "Now 12%, peak 80%".
    pub cpu_summary: String,
    pub memory_chart: TimeSeriesChart,
    pub memory_summary: String,
    pub processes: Vec<DiagnosticsProcessRow>,
    pub processes_note: Option<String>,
    pub can_stop: bool,
    pub stop_disabled_reason: Option<String>,
    pub confirm_stop: Option<DiagnosticsStopConfirm>,
    pub failures: Vec<DiagnosticsFailureRow>,
    pub failures_note: Option<String>,
    pub level: DiagnosticsLevel,
    pub levels: Vec<String>,
    pub text: String,
    pub paused: bool,
    /// The newest first.
    pub logs: Vec<DiagnosticsLogRow>,
    pub logs_status: String,
    pub can_older: bool,
    pub can_reveal: bool,
    pub traces: Vec<DiagnosticsTraceRow>,
    pub slowest: Vec<DiagnosticsSpanRow>,
    pub traces_note: Option<String>,
    pub export: DiagnosticsExportView,
}

/// The level and text that find a failure's log lines. A failed span is named by what it was
/// doing, which the lines written inside it carry in their context, at any level.
pub(super) fn matching(failure: &Failure) -> (DiagnosticsLevel, String) {
    match failure.source {
        FailureSource::Log => {
            let level = if failure.level == LogLevel::Error {
                DiagnosticsLevel::Error
            } else {
                DiagnosticsLevel::Warn
            };
            (level, failure.name.clone())
        }
        FailureSource::Span => {
            let what = failure
                .name
                .split_once(' ')
                .map_or(failure.name.as_str(), |(_, what)| what);
            (DiagnosticsLevel::All, what.to_owned())
        }
    }
}

fn clock(at_ms: u64, offset_secs: i32, pattern: &str) -> String {
    let zone = TimeZone::fixed(Offset::from_seconds(offset_secs).unwrap_or(Offset::UTC));
    i64::try_from(at_ms)
        .ok()
        .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        .map_or_else(String::new, |at| {
            zone.to_datetime(at).strftime(pattern).to_string()
        })
}

const fn level_name(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Trace => "TRACE",
        LogLevel::Debug => "DEBUG",
        LogLevel::Info => "INFO",
        LogLevel::Warn => "WARN",
        LogLevel::Error => "ERROR",
    }
}

pub(super) fn copy_line(line: &LogLine, offset_secs: i32) -> String {
    let context = line
        .context
        .as_ref()
        .map_or_else(String::new, |context| format!("{context}: "));
    format!(
        "{} {} {context}{}: {}",
        clock(line.at_ms, offset_secs, "%Y-%m-%d %H:%M:%S"),
        level_name(line.level),
        line.target,
        line.message
    )
}

fn duration(us: u64) -> String {
    #[allow(clippy::cast_precision_loss)] // Shown to one decimal.
    let value = us as f64;
    match us {
        0..1_000 => format!("{us} µs"),
        1_000..1_000_000 => format!("{:.1} ms", value / 1_000.0),
        1_000_000..60_000_000 => format!("{:.1} s", value / 1_000_000.0),
        _ => format!("{:.1} min", value / 60_000_000.0),
    }
}

const fn owner_name(owner: ProcessOwner) -> &'static str {
    match owner {
        ProcessOwner::Agent => "Agent",
        ProcessOwner::Terminal => "Terminal",
        ProcessOwner::Action => "Project action",
        ProcessOwner::Browser => "Browser",
        ProcessOwner::DeviceTool => "Device tool",
        ProcessOwner::KeepAwake => "Keeping the Mac awake",
        ProcessOwner::Other => "Other",
    }
}

fn process_row(process: &ChildProcess) -> DiagnosticsProcessRow {
    let owner = owner_name(process.owner);
    let (purpose, stop_label) = match &process.title {
        Some(title) => (
            format!("{owner} · {title}"),
            format!("Stop {} for {title}", process.program),
        ),
        None => (
            owner.to_owned(),
            format!("Stop {} (process {})", process.program, process.pid),
        ),
    };
    DiagnosticsProcessRow {
        pid: process.pid,
        started_at_ms: process.started_at_ms,
        program: process.program.clone(),
        purpose,
        cpu: format!("{:.0}%", process.cpu_percent),
        memory: format_bytes(process.memory_bytes),
        stop_label,
    }
}

fn confirm(process: &ChildProcess) -> DiagnosticsStopConfirm {
    let what = match (&process.title, process.owner) {
        (Some(title), ProcessOwner::Agent) => format!("The agent working on “{title}”"),
        (Some(title), owner) => format!("{} “{title}”", owner_name(owner)),
        (None, owner) => format!("{} (not linked to a thread or plan)", owner_name(owner)),
    };
    let children = match process.descendants {
        0 => String::new(),
        1 => " It has 1 process under it.".to_owned(),
        n => format!(" It has {n} processes under it."),
    };
    DiagnosticsStopConfirm {
        title: format!("Stop {}?", process.program),
        message: format!(
            "{what} will be stopped (process {}). Work in progress may be lost.{children}",
            process.pid
        ),
    }
}

fn failure_row(failure: &Failure, offset_secs: i32) -> DiagnosticsFailureRow {
    let error = failure.level == LogLevel::Error;
    let kind = match (failure.source, error) {
        (FailureSource::Span, _) => "Failed span",
        (FailureSource::Log, true) => "Error in the log",
        (FailureSource::Log, false) => "Warning in the log",
    };
    DiagnosticsFailureRow {
        name: failure.name.clone(),
        from_log: failure.source == FailureSource::Log,
        kind: kind.to_owned(),
        tone: if error { Tone::Danger } else { Tone::Warning },
        count: format!("{}×", failure.count),
        last_seen: clock(failure.last_at_ms, offset_secs, "%b %-d %H:%M"),
        action_label: format!("Show log lines for {}", failure.name),
    }
}

fn span_row(span: &SlowSpan, offset_secs: i32) -> DiagnosticsSpanRow {
    let detail = span
        .attributes
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .chain(span.error_code.iter().map(|code| format!("error={code}")))
        .collect::<Vec<_>>()
        .join(" · ");
    let (outcome, tone) = match span.outcome {
        SpanOutcome::Ok => ("ok", Tone::Neutral),
        SpanOutcome::Error => ("failed", Tone::Danger),
        SpanOutcome::Cancelled => ("cancelled", Tone::Warning),
    };
    DiagnosticsSpanRow {
        name: span.name.clone(),
        detail,
        duration: duration(span.duration_us),
        time: clock(span.start_ms, offset_secs, "%H:%M:%S"),
        outcome: outcome.to_owned(),
        tone,
    }
}

impl Diagnostics {
    /// `local`: the app runs on the daemon's own machine, where a process may be stopped, the
    /// log folder opened and the export address changed.
    #[must_use]
    pub fn view(&self, local: bool) -> DiagnosticsView {
        let offset = self.utc_offset_secs;
        let samples = self
            .history
            .as_ref()
            .map_or(&[][..], |history| history.samples.as_slice());
        let times: Vec<String> = samples
            .iter()
            .map(|sample| clock(sample.at_ms, offset, "%H:%M"))
            .collect();
        let chart = |key: &str, format: ValueFormat, values: Vec<f64>| {
            TimeSeriesChart::build(
                &[Series {
                    key: key.to_owned(),
                    values,
                }],
                &times,
                format,
            )
        };
        let cpu: Vec<f64> = samples.iter().map(|s| f64::from(s.cpu_percent)).collect();
        #[allow(clippy::cast_precision_loss)] // Drawn to a pixel.
        let memory: Vec<f64> = samples
            .iter()
            .map(|s| s.memory_used_bytes as f64 / GIB)
            .collect();
        let peak = |values: &[f64]| values.iter().copied().fold(0.0, f64::max);
        let cpu_summary = cpu.last().map_or_else(
            || "No readings yet.".to_owned(),
            |now| format!("CPU now {now:.0}%, peak {:.0}%.", peak(&cpu)),
        );
        let memory_summary = samples.last().map_or_else(
            || "No readings yet.".to_owned(),
            |last| {
                format!(
                    "Memory now {} of {}, peak {:.1} GB.",
                    format_bytes(last.memory_used_bytes),
                    format_bytes(last.memory_total_bytes),
                    peak(&memory)
                )
            },
        );

        // Heaviest first: by memory, then CPU.
        let mut processes: Vec<&ChildProcess> = self.processes.iter().flatten().collect();
        processes.sort_by(|a, b| {
            b.memory_bytes
                .cmp(&a.memory_bytes)
                .then_with(|| b.cpu_percent.total_cmp(&a.cpu_percent))
        });
        let processes_note = match &self.processes {
            None => Some("Reading the processes…".to_owned()),
            Some(list) if list.is_empty() => {
                Some("OpenThrottle is running no processes.".to_owned())
            }
            Some(_) => None,
        };

        let failures: Vec<DiagnosticsFailureRow> = self
            .failures
            .iter()
            .flat_map(|failures| &failures.groups)
            .map(|failure| failure_row(failure, offset))
            .collect();
        let failures_note = match &self.failures {
            None => Some("Reading the log…".to_owned()),
            Some(found) if found.truncated => {
                Some("The log is long: its oldest part in this range was not counted.".to_owned())
            }
            Some(found) if found.groups.is_empty() => {
                Some("No errors or warnings in this range.".to_owned())
            }
            Some(_) => None,
        };

        let traces: Vec<DiagnosticsTraceRow> = self
            .traces
            .iter()
            .flat_map(|report| &report.summary)
            .map(|row| DiagnosticsTraceRow {
                name: row.name.clone(),
                count: row.count.to_string(),
                failed: format!("{:.0}%", row.failure_rate * 100.0),
                p50: duration(row.p50_us),
                p95: duration(row.p95_us),
                max: duration(row.max_us),
            })
            .collect();
        let traces_note = match &self.traces {
            None => Some("Reading the traces…".to_owned()),
            Some(report) if report.summary.is_empty() => {
                Some("No traces in this range.".to_owned())
            }
            Some(_) => None,
        };

        let logs_status = if self.follow_ended {
            "The live log stopped. Press Resume to follow it."
        } else if self.paused {
            "Paused"
        } else if self.logs_loading {
            "Loading…"
        } else if self.lines.is_empty() {
            "Live. No lines match."
        } else {
            "Live, newest first."
        };

        DiagnosticsView {
            unavailable: self.unavailable.map(|why| {
                match why {
                    Unavailable::Unknown if local => OLDER_DAEMON,
                    Unavailable::Unknown => OLDER_OR_NO_ADMIN,
                    Unavailable::Forbidden => NEEDS_ADMIN,
                }
                .to_owned()
            }),
            notice: if self.online {
                self.error.clone()
            } else {
                Some(OFFLINE_REASON.to_owned())
            },
            loading: self.active && self.history.is_none() && self.unavailable.is_none(),
            ranges: DiagnosticsRange::ALL
                .iter()
                .map(|range| range.label().to_owned())
                .collect(),
            range: self.range,
            cpu_chart: chart("cpu", ValueFormat::Percent, cpu),
            cpu_summary,
            memory_chart: chart("memory", ValueFormat::Gigabytes, memory),
            memory_summary,
            processes: processes.into_iter().map(process_row).collect(),
            processes_note,
            can_stop: local && self.active,
            stop_disabled_reason: (!local).then(|| STOP_REMOTE.to_owned()),
            confirm_stop: self
                .confirm
                .and_then(|(pid, started)| self.process(pid, started))
                .map(confirm),
            failures,
            failures_note,
            level: self.level,
            levels: DiagnosticsLevel::ALL_LEVELS
                .iter()
                .map(|level| level.label().to_owned())
                .collect(),
            text: self.text.clone(),
            paused: self.paused,
            logs: self
                .lines
                .iter()
                .rev()
                .map(|line| DiagnosticsLogRow {
                    time: clock(line.at_ms, offset, "%H:%M:%S"),
                    level: level_name(line.level).to_owned(),
                    tone: match line.level {
                        LogLevel::Error => Tone::Danger,
                        LogLevel::Warn => Tone::Warning,
                        _ => Tone::Neutral,
                    },
                    target: line.target.clone(),
                    message: line.context.as_ref().map_or_else(
                        || line.message.clone(),
                        |context| format!("{context}: {}", line.message),
                    ),
                })
                .collect(),
            logs_status: logs_status.to_owned(),
            can_older: self.active && self.older.is_some() && !self.older_loading,
            can_reveal: local && cfg!(target_os = "macos") && self.log_dir.is_some(),
            traces,
            slowest: self
                .traces
                .iter()
                .flat_map(|report| &report.slowest)
                .take(10)
                .map(|span| span_row(span, offset))
                .collect(),
            traces_note,
            export: self.export_view(local),
        }
    }

    fn export_view(&self, local: bool) -> DiagnosticsExportView {
        let state = self.export.clone().unwrap_or_default();
        let locked_by = match state.source {
            Some(TraceExportSource::TracesEndpointVariable) => {
                Some("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT")
            }
            Some(TraceExportSource::EndpointVariable) => Some("OTEL_EXPORTER_OTLP_ENDPOINT"),
            Some(TraceExportSource::Setting) | None => None,
        };
        let (status, status_tone) = match (&state.url, &state.last_error) {
            _ if self.export.is_none() => ("Reading…".to_owned(), Tone::Neutral),
            (None, _) if state.failing => (
                state.last_error.as_ref().map_or_else(
                    || "Nothing is exported.".to_owned(),
                    |error| format!("Nothing is exported: {}", error.message),
                ),
                Tone::Danger,
            ),
            (None, _) => ("Nothing is exported.".to_owned(), Tone::Neutral),
            (Some(url), Some(error)) if state.failing => (
                format!("Sending to {url} fails: {}", error.message),
                Tone::Danger,
            ),
            (Some(url), _) => match state.last_success_ms {
                Some(at) => (
                    format!(
                        "Sending to {url}. Last accepted at {}.",
                        clock(at, self.utc_offset_secs, "%H:%M:%S")
                    ),
                    Tone::Success,
                ),
                None => (
                    format!("Sending to {url}. Nothing accepted yet."),
                    Tone::Neutral,
                ),
            },
        };
        let (result, result_tone) = match &self.tested {
            Some(test) if test.ok => (
                Some("The receiver accepted the test span.".to_owned()),
                Tone::Success,
            ),
            Some(test) => (
                Some(
                    test.error
                        .clone()
                        .unwrap_or_else(|| "The test failed.".to_owned()),
                ),
                Tone::Danger,
            ),
            None => (None, Tone::Neutral),
        };
        DiagnosticsExportView {
            url: if locked_by.is_some() {
                state.url.clone().unwrap_or_default()
            } else {
                self.saved_url()
            },
            locked_by: locked_by.map(str::to_owned),
            can_edit: local && self.active && locked_by.is_none() && self.export.is_some(),
            status,
            status_tone,
            can_test: self.active && state.url.is_some() && !self.testing,
            testing: self.testing,
            result,
            result_tone,
            error: self.export_error.clone(),
        }
    }
}
