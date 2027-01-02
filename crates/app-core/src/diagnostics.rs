//! Settings › Diagnostics (OT plan 01a2d21b): the machine's load, `otd`'s processes, recent
//! failures, its log as it is written, trace summaries and the trace export.
//!
//! Everything is read only while the page is open ([`Diagnostics::set_shown`]): closing it, or
//! losing the daemon, stops the log follow and the refresh tick.

mod view;

#[cfg(test)]
mod tests;

use std::time::Duration;

use ot_client::{
    ChildProcess, Failures, LogCursor, LogFollow, LogLevel, LogLine, LogPage, LogQuery,
    ProcessList, ResourceHistory, TraceExportState, TraceExportTest, TraceReport,
};

use crate::client::{ClientFailure, FailureKind};
use crate::effect::Effect;
use crate::toasts::Toast;

pub use view::{
    DiagnosticsExportView, DiagnosticsFailureRow, DiagnosticsLogRow, DiagnosticsProcessRow,
    DiagnosticsSpanRow, DiagnosticsStopConfirm, DiagnosticsTraceRow, DiagnosticsView,
};

/// How often the open page reads again, and every how many of those the failures and traces,
/// which read through the log files.
const TICK: Duration = Duration::from_secs(5);
const SLOW_EVERY: u64 = 6;
/// The most log lines held; older ones are dropped as new ones arrive.
const LOG_LINES: usize = 500;
/// Lines asked of one page.
const LOG_PAGE: u32 = 200;

/// Why the daemon does not answer the page's calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unavailable {
    /// It does not know them. A device that may not call one is told the same.
    Unknown,
    Forbidden,
}

/// How far back the charts, failures and traces reach.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiagnosticsRange {
    #[default]
    Hour,
    SixHours,
    Day,
}

impl DiagnosticsRange {
    pub const ALL: [Self; 3] = [Self::Hour, Self::SixHours, Self::Day];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Hour => "1 h",
            Self::SixHours => "6 h",
            Self::Day => "24 h",
        }
    }

    pub(crate) const fn ms(self) -> u64 {
        let hours = match self {
            Self::Hour => 1,
            Self::SixHours => 6,
            Self::Day => 24,
        };
        hours * 60 * 60 * 1000
    }
}

/// Which log lines are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiagnosticsLevel {
    #[default]
    All,
    Info,
    Warn,
    Error,
}

impl DiagnosticsLevel {
    pub const ALL_LEVELS: [Self; 4] = [Self::All, Self::Info, Self::Warn, Self::Error];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Info => "Info",
            Self::Warn => "Warnings",
            Self::Error => "Errors",
        }
    }

    const fn min(self) -> Option<LogLevel> {
        match self {
            Self::All => None,
            Self::Info => Some(LogLevel::Info),
            Self::Warn => Some(LogLevel::Warn),
            Self::Error => Some(LogLevel::Error),
        }
    }
}

/// What the user does on the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagnosticsInput {
    Refresh,
    SetRange {
        range: DiagnosticsRange,
    },
    /// "Stop" on a process row: asks first.
    AskStop {
        pid: u32,
        started_at_ms: u64,
    },
    ConfirmStop,
    CancelStop,
    /// A failure group, by its place in the list: show the log lines that match it.
    ShowFailure {
        index: u32,
    },
    SetLevel {
        level: DiagnosticsLevel,
    },
    SetText {
        text: String,
    },
    /// "Pause" or "Resume" the live log.
    TogglePause,
    Older,
    /// Copy the log lines shown.
    Copy,
    /// "Show in Finder": the folder the logs are in.
    Reveal,
    /// The address traces are exported to; empty sends them nowhere.
    SetExportUrl {
        url: String,
    },
    TestExport,
}

/// One answer from the daemon.
#[derive(Clone, Debug, PartialEq)]
pub enum Loaded {
    History(Result<ResourceHistory, ClientFailure>),
    Processes(Result<ProcessList, ClientFailure>),
    Failures(Result<Failures, ClientFailure>),
    Traces(Result<TraceReport, ClientFailure>),
    Export(Result<TraceExportState, ClientFailure>),
    LogDir(Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Input(DiagnosticsInput),
    Loaded(Loaded),
    /// The refresh tick of `generation` came due.
    Tick {
        generation: u64,
    },
    /// A page of the log asked for by `generation`'s query; `older` ones go before those held.
    Page {
        generation: u64,
        older: bool,
        result: Result<LogPage, ClientFailure>,
    },
    /// New lines from the follow of `generation`.
    Lines {
        generation: u64,
        lines: Vec<LogLine>,
    },
    /// The follow of `generation` ended by itself.
    FollowEnded {
        generation: u64,
    },
    Stopped(Result<(), ClientFailure>),
    ExportSaved(Result<(), ClientFailure>),
    Tested(Result<TraceExportTest, ClientFailure>),
}

/// The readings are measured numbers, never NaN: the settings events around these are `Eq`.
impl Eq for Event {}

/// The page's work, for the driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagnosticsEffect {
    /// `diagnostics.processes`, `.history` over the last `range_ms` and `.exportState`.
    Load {
        range_ms: u64,
    },
    /// `diagnostics.failures` and `.traces` over the last `range_ms`.
    LoadReports {
        range_ms: u64,
    },
    /// Where the logs are (`system.info`).
    LoadLogDir,
    /// `diagnostics.logs`.
    LoadLogs {
        query: LogQuery,
        generation: u64,
    },
    /// Follow new lines (`diagnostics.subscribeLogs`). Replaces any follow before it.
    Follow {
        follow: LogFollow,
        generation: u64,
    },
    Unfollow,
    Tick {
        delay: Duration,
        generation: u64,
    },
    Stop {
        pid: u32,
        started_at_ms: u64,
    },
    /// Save the export address, or clear it.
    SaveExportUrl {
        url: Option<String>,
    },
    TestExport,
}

fn effect(effect: DiagnosticsEffect) -> Effect {
    Effect::Diagnostics(effect)
}

#[derive(Debug, Default)]
pub struct Diagnostics {
    /// The page is open and the daemon reachable: it is being read.
    active: bool,
    online: bool,
    range: DiagnosticsRange,
    utc_offset_secs: i32,
    /// Why there is nothing to show: the daemon does not know the methods, or refused them.
    unavailable: Option<Unavailable>,
    error: Option<String>,
    history: Option<ResourceHistory>,
    processes: Option<Vec<ChildProcess>>,
    confirm: Option<(u32, u64)>,
    failures: Option<Failures>,
    traces: Option<TraceReport>,
    export: Option<TraceExportState>,
    export_error: Option<String>,
    testing: bool,
    tested: Option<TraceExportTest>,
    log_dir: Option<String>,
    level: DiagnosticsLevel,
    text: String,
    paused: bool,
    /// The follow ended by itself, which paused the log.
    follow_ended: bool,
    /// Oldest first.
    lines: Vec<LogLine>,
    older: Option<LogCursor>,
    logs_loading: bool,
    older_loading: bool,
    ticks: u64,
    /// Stale answers are dropped by these: one for the tick, one for the log's query.
    tick_generation: u64,
    log_generation: u64,
}

impl Diagnostics {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    pub fn set_utc_offset(&mut self, seconds: i32) {
        self.utc_offset_secs = seconds;
    }

    /// Whether the page is on screen. Starts reading when it opens and stops when it closes or
    /// the daemon goes away; calling it again with nothing changed does nothing.
    pub fn set_shown(&mut self, shown: bool) -> Vec<Effect> {
        let active = shown && self.online;
        if active == self.active {
            if !shown {
                self.forget();
            }
            return Vec::new();
        }
        self.active = active;
        self.tick_generation += 1;
        self.log_generation += 1;
        if !active {
            // Offline, what was read stays on screen.
            if !shown {
                self.forget();
            }
            self.testing = false;
            self.older_loading = false;
            self.logs_loading = false;
            return vec![effect(DiagnosticsEffect::Unfollow)];
        }
        self.unavailable = None;
        self.error = None;
        let mut effects = self.load_all();
        effects.push(effect(DiagnosticsEffect::LoadLogDir));
        effects.extend(self.reload_logs());
        effects.push(self.tick());
        effects
    }

    /// Drop what was read, keeping the user's choices of range and filter.
    fn forget(&mut self) {
        *self = Self {
            online: self.online,
            range: self.range,
            utc_offset_secs: self.utc_offset_secs,
            level: self.level,
            tick_generation: self.tick_generation,
            log_generation: self.log_generation,
            ..Self::default()
        };
    }

    fn load_all(&self) -> Vec<Effect> {
        let range_ms = self.range.ms();
        vec![
            effect(DiagnosticsEffect::Load { range_ms }),
            effect(DiagnosticsEffect::LoadReports { range_ms }),
        ]
    }

    fn tick(&self) -> Effect {
        effect(DiagnosticsEffect::Tick {
            delay: TICK,
            generation: self.tick_generation,
        })
    }

    fn query(&self, before: Option<LogCursor>) -> LogQuery {
        LogQuery {
            min_level: self.level.min(),
            text: Some(self.text.clone()).filter(|text| !text.is_empty()),
            before,
            limit: Some(LOG_PAGE),
        }
    }

    /// Stop the follow and read the newest page of the current filter; the follow starts again
    /// from where that page ends.
    fn reload_logs(&mut self) -> Vec<Effect> {
        self.log_generation += 1;
        self.lines.clear();
        self.older = None;
        self.older_loading = false;
        self.logs_loading = true;
        vec![
            effect(DiagnosticsEffect::Unfollow),
            effect(DiagnosticsEffect::LoadLogs {
                query: self.query(None),
                generation: self.log_generation,
            }),
        ]
    }

    /// `local`: the app runs on the daemon's own machine.
    pub fn update(&mut self, event: Event, local: bool) -> Vec<Effect> {
        match event {
            Event::Input(input) => self.input(input, local),
            Event::Loaded(loaded) => {
                if self.active {
                    self.loaded(loaded);
                }
                Vec::new()
            }
            Event::Tick { generation } => {
                if !self.active || generation != self.tick_generation || self.unavailable.is_some()
                {
                    return Vec::new();
                }
                self.ticks += 1;
                let range_ms = self.range.ms();
                let mut effects = vec![effect(DiagnosticsEffect::Load { range_ms })];
                if self.ticks.is_multiple_of(SLOW_EVERY) {
                    effects.push(effect(DiagnosticsEffect::LoadReports { range_ms }));
                }
                effects.push(self.tick());
                effects
            }
            Event::Page {
                generation,
                older,
                result,
            } => {
                if !self.active || generation != self.log_generation {
                    return Vec::new();
                }
                if older {
                    self.older_loading = false;
                } else {
                    self.logs_loading = false;
                }
                match result {
                    Ok(page) => {
                        self.older = page.older;
                        if older {
                            let mut lines = page.lines;
                            lines.append(&mut self.lines);
                            self.lines = lines;
                            Vec::new()
                        } else {
                            self.lines = page.lines;
                            self.follow(page.newest)
                        }
                    }
                    Err(failure) => {
                        self.refused(&failure);
                        Vec::new()
                    }
                }
            }
            Event::Lines { generation, lines } => {
                if self.active && !self.paused && generation == self.log_generation {
                    self.lines.extend(lines);
                    let over = self.lines.len().saturating_sub(LOG_LINES);
                    if over > 0 {
                        self.lines.drain(..over);
                        // The page before the lines held is no longer the one to ask for.
                        self.older = None;
                    }
                }
                Vec::new()
            }
            Event::FollowEnded { generation } => {
                if self.active && !self.paused && generation == self.log_generation {
                    self.paused = true;
                    self.follow_ended = true;
                }
                Vec::new()
            }
            Event::Stopped(result) => {
                let mut effects = Vec::new();
                if let Err(failure) = result {
                    effects.push(Effect::Toast(Toast::error_from(
                        "Could not stop the process",
                        &failure,
                    )));
                }
                if self.active {
                    effects.push(effect(DiagnosticsEffect::Load {
                        range_ms: self.range.ms(),
                    }));
                }
                effects
            }
            Event::ExportSaved(result) => {
                self.export_error = result.err().and_then(|failure| failure.display());
                if self.active {
                    vec![effect(DiagnosticsEffect::Load {
                        range_ms: self.range.ms(),
                    })]
                } else {
                    Vec::new()
                }
            }
            Event::Tested(result) => {
                self.testing = false;
                if self.active {
                    self.tested = Some(result.unwrap_or_else(|failure| TraceExportTest {
                        ok: false,
                        error: failure.display(),
                    }));
                }
                Vec::new()
            }
        }
    }

    fn follow(&self, after: Option<LogCursor>) -> Vec<Effect> {
        if self.paused {
            return Vec::new();
        }
        vec![effect(DiagnosticsEffect::Follow {
            follow: LogFollow {
                min_level: self.level.min(),
                text: Some(self.text.clone()).filter(|text| !text.is_empty()),
                after,
            },
            generation: self.log_generation,
        })]
    }

    fn input(&mut self, input: DiagnosticsInput, local: bool) -> Vec<Effect> {
        if !self.active {
            return Vec::new();
        }
        match input {
            DiagnosticsInput::Refresh => {
                self.error = None;
                self.unavailable = None;
                // A new tick, as the old one stops at a refusal.
                self.tick_generation += 1;
                let mut effects = self.load_all();
                effects.extend(self.reload_logs());
                effects.push(self.tick());
                effects
            }
            DiagnosticsInput::SetRange { range } => {
                if range == self.range {
                    return Vec::new();
                }
                self.range = range;
                self.history = None;
                self.failures = None;
                self.traces = None;
                self.load_all()
            }
            DiagnosticsInput::AskStop { pid, started_at_ms } => {
                if local && self.process(pid, started_at_ms).is_some() {
                    self.confirm = Some((pid, started_at_ms));
                }
                Vec::new()
            }
            DiagnosticsInput::CancelStop => {
                self.confirm = None;
                Vec::new()
            }
            DiagnosticsInput::ConfirmStop => match self.confirm.take() {
                Some((pid, started_at_ms)) => {
                    vec![effect(DiagnosticsEffect::Stop { pid, started_at_ms })]
                }
                None => Vec::new(),
            },
            DiagnosticsInput::ShowFailure { index } => {
                let Some(failure) = self
                    .failures
                    .as_ref()
                    .and_then(|failures| failures.groups.get(index as usize))
                else {
                    return Vec::new();
                };
                (self.level, self.text) = view::matching(failure);
                self.reload_logs()
            }
            DiagnosticsInput::SetLevel { level } => {
                if level == self.level {
                    return Vec::new();
                }
                self.level = level;
                self.reload_logs()
            }
            DiagnosticsInput::SetText { text } => {
                if text == self.text {
                    return Vec::new();
                }
                self.text = text;
                self.reload_logs()
            }
            DiagnosticsInput::TogglePause => {
                self.paused = !self.paused;
                self.follow_ended = false;
                if self.paused {
                    self.log_generation += 1;
                    self.logs_loading = false;
                    self.older_loading = false;
                    vec![effect(DiagnosticsEffect::Unfollow)]
                } else {
                    self.reload_logs()
                }
            }
            DiagnosticsInput::Older => match self.older.clone() {
                Some(before) if !self.older_loading => {
                    self.older_loading = true;
                    vec![effect(DiagnosticsEffect::LoadLogs {
                        query: self.query(Some(before)),
                        generation: self.log_generation,
                    })]
                }
                _ => Vec::new(),
            },
            DiagnosticsInput::Copy => {
                if self.lines.is_empty() {
                    return Vec::new();
                }
                let text = self
                    .lines
                    .iter()
                    .map(|line| view::copy_line(line, self.utc_offset_secs))
                    .collect::<Vec<_>>()
                    .join("\n");
                crate::app::toasts::copy_text_effects(text, "log lines")
            }
            DiagnosticsInput::Reveal => self
                .log_dir
                .clone()
                .filter(|_| local)
                .map_or_else(Vec::new, |path| vec![Effect::RevealPath { path }]),
            DiagnosticsInput::SetExportUrl { url } => {
                let url = url.trim().to_owned();
                if !local || url == self.saved_url() {
                    return Vec::new();
                }
                self.tested = None;
                self.export_error = None;
                vec![effect(DiagnosticsEffect::SaveExportUrl {
                    url: Some(url).filter(|url| !url.is_empty()),
                })]
            }
            DiagnosticsInput::TestExport => {
                if self.testing {
                    return Vec::new();
                }
                self.testing = true;
                self.tested = None;
                vec![effect(DiagnosticsEffect::TestExport)]
            }
        }
    }

    fn loaded(&mut self, loaded: Loaded) {
        match loaded {
            // Read every tick, so an answer means an earlier failure has passed.
            Loaded::History(Ok(history)) => {
                self.history = Some(history);
                self.error = None;
            }
            Loaded::Processes(Ok(list)) => {
                self.processes = Some(list.processes);
                // A process that has gone is not asked about.
                if let Some((pid, started_at_ms)) = self.confirm
                    && self.process(pid, started_at_ms).is_none()
                {
                    self.confirm = None;
                }
            }
            Loaded::Failures(Ok(failures)) => self.failures = Some(failures),
            Loaded::Traces(Ok(traces)) => self.traces = Some(traces),
            Loaded::Export(Ok(state)) => self.export = Some(state),
            Loaded::LogDir(dir) => self.log_dir = dir,
            Loaded::History(Err(failure))
            | Loaded::Processes(Err(failure))
            | Loaded::Failures(Err(failure))
            | Loaded::Traces(Err(failure))
            | Loaded::Export(Err(failure)) => self.refused(&failure),
        }
    }

    fn refused(&mut self, failure: &ClientFailure) {
        match failure.kind {
            FailureKind::MethodNotFound => self.unavailable = Some(Unavailable::Unknown),
            FailureKind::Forbidden => self.unavailable = Some(Unavailable::Forbidden),
            _ => self.error = failure.display(),
        }
    }

    fn process(&self, pid: u32, started_at_ms: u64) -> Option<&ChildProcess> {
        self.processes
            .iter()
            .flatten()
            .find(|process| process.pid == pid && process.started_at_ms == started_at_ms)
    }

    /// The address the setting holds, as far as the daemon says.
    fn saved_url(&self) -> String {
        self.export
            .as_ref()
            .filter(|state| state.source == Some(ot_client::TraceExportSource::Setting))
            .and_then(|state| state.url.clone())
            .unwrap_or_default()
    }
}
