//! What the Diagnostics page reads (`diagnostics.*`, OT plan 01a2d21b): pages of the log and new
//! lines of it, recent failures, the trace summary with its slowest spans, and a day of the
//! machine's readings.
//!
//! The log is read back from the end of its daily `otd.<date>.log` files a block at a time, so no
//! file is ever loaded whole, and one call reads at most [`SCAN_BYTES`]. Every entry is masked
//! ([`redact`]) before it is filtered or leaves `otd`, so a search cannot find what it hides.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jsonrpsee::PendingSubscriptionSink;
use jsonrpsee::core::{RpcResult, SubscriptionResult};
use ot_api::domain::secret_shape::redact;
use ot_api::{
    ApiError, Failure, FailureSource, Failures, HostStats, LogCursor, LogFollow, LogLevel, LogLine,
    LogPage, LogQuery, MemoryPressure, ResourceHistory, ResourceSample, SlowSpan, SpanOutcome,
    TimeRange, TraceReport, TraceSummaryRow,
};
use ot_trace::{Outcome, SpanRecord, spans_since, summarize};

use crate::Service;

/// Lines of a page when none are asked for, and the most of one.
const PAGE_DEFAULT: usize = 200;
const PAGE_MAX: usize = 1000;
/// The most of the log one call reads.
const SCAN_BYTES: usize = 16 * 1024 * 1024;
/// How much is read of a file at once.
const BLOCK_BYTES: usize = 64 * 1024;
/// The most of one line that is kept, and of one entry's further lines.
const LINE_BYTES: usize = 64 * 1024;
const MORE_LINES: usize = 200;
/// How often a subscription looks for new lines, and how much it reads at a time.
const FOLLOW_EVERY: Duration = Duration::from_millis(500);
const FOLLOW_BYTES: usize = 1024 * 1024;
/// The most failure groups and slow spans returned.
const GROUPS_MAX: usize = 100;
const SLOWEST_MAX: usize = 50;
const NAME_CHARS: usize = 200;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const HOUR_MS: u64 = 60 * 60 * 1000;

/// Readings closer than this to the last are not kept: a client asking can sample more often.
const HISTORY_SPACING_MS: u64 = 9_000;
/// A day of readings that far apart.
const HISTORY_MAX: usize = (DAY_MS / HISTORY_SPACING_MS) as usize + 1;
const HISTORY_POINTS: u64 = 720;

/// The last 24 hours of the sampler's readings, which start again with `otd`.
#[derive(Default)]
pub(crate) struct History(VecDeque<ResourceSample>);

impl History {
    pub(crate) fn push(&mut self, stats: &HostStats) {
        let at_ms = u64::try_from(stats.sampled_at.0).unwrap_or_default();
        if self
            .0
            .back()
            .is_some_and(|last| at_ms.abs_diff(last.at_ms) < HISTORY_SPACING_MS)
        {
            return;
        }
        self.0.push_back(ResourceSample {
            at_ms,
            cpu_percent: stats.cpu.usage_percent,
            load1: stats.cpu.load1,
            memory_used_bytes: stats.memory.used_bytes,
            memory_total_bytes: stats.memory.total_bytes,
            pressure: stats.memory.pressure,
        });
        while self.0.len() > HISTORY_MAX
            || self
                .0
                .front()
                .is_some_and(|first| first.at_ms + DAY_MS < at_ms)
        {
            self.0.pop_front();
        }
    }

    /// The readings from `since` to `until`, averaged into at most [`HISTORY_POINTS`] stretches of
    /// equal length.
    fn between(&self, since: u64, until: u64) -> Vec<ResourceSample> {
        let width = (until.saturating_sub(since) / HISTORY_POINTS + 1).max(1);
        let mut out: Vec<ResourceSample> = Vec::new();
        let mut stretch: Vec<ResourceSample> = Vec::new();
        for sample in self.0.iter().filter(|s| (since..=until).contains(&s.at_ms)) {
            if stretch.first().is_some_and(|first| {
                (first.at_ms - since) / width != (sample.at_ms - since) / width
            }) {
                out.extend(average(&stretch));
                stretch.clear();
            }
            stretch.push(*sample);
        }
        out.extend(average(&stretch));
        out
    }
}

fn average(samples: &[ResourceSample]) -> Option<ResourceSample> {
    let last = samples.last()?;
    let count = samples.len();
    let used: u128 = samples
        .iter()
        .map(|s| u128::from(s.memory_used_bytes))
        .sum();
    let worst = |a: MemoryPressure, b: MemoryPressure| {
        let rank = |p| match p {
            MemoryPressure::Normal => 0,
            MemoryPressure::Warning => 1,
            MemoryPressure::Critical => 2,
        };
        if rank(b) > rank(a) { b } else { a }
    };
    Some(ResourceSample {
        at_ms: last.at_ms,
        cpu_percent: samples.iter().map(|s| s.cpu_percent).sum::<f32>() / count as f32,
        load1: samples.iter().map(|s| s.load1).sum::<f64>() / count as f64,
        memory_used_bytes: u64::try_from(used / count as u128).unwrap_or(u64::MAX),
        memory_total_bytes: last.memory_total_bytes,
        pressure: samples
            .iter()
            .fold(MemoryPressure::Normal, |p, s| worst(p, s.pressure)),
    })
}

/// The log files of `dir`, the newest day first, each with its day.
fn log_files(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let name = entry.file_name();
            let day = name.to_str()?.strip_prefix("otd.")?.strip_suffix(".log")?;
            is_day(day).then(|| (day.to_owned(), entry.path()))
        })
        .collect();
    files.sort_unstable_by(|a, b| b.cmp(a));
    files
}

/// Whether `text` is a date as the file names write it.
fn is_day(text: &str) -> bool {
    text.parse::<jiff::civil::Date>()
        .is_ok_and(|day| day.to_string() == text)
}

/// The lines of a file from `end` back to its start.
struct Backwards {
    file: File,
    /// Where `pending` starts in the file.
    at: u64,
    /// Read and not yet given out.
    pending: Vec<u8>,
    done: bool,
}

impl Backwards {
    /// The lines that are whole before `end`: one still being written is left out.
    fn new(path: &Path, end: u64) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let end = end.min(file.metadata()?.len());
        let mut last = [0_u8];
        if end > 0 {
            file.seek(SeekFrom::Start(end - 1))?;
            file.read_exact(&mut last)?;
        }
        let whole = last[0] == b'\n';
        let mut lines = Self {
            file,
            at: if whole { end - 1 } else { end },
            pending: Vec::new(),
            done: end == 0,
        };
        if !whole {
            lines.next_line()?;
        }
        Ok(lines)
    }

    /// The line before those given out, and where it starts.
    fn next_line(&mut self) -> io::Result<Option<(u64, String)>> {
        if self.done {
            return Ok(None);
        }
        loop {
            if let Some(newline) = self.pending.iter().rposition(|byte| *byte == b'\n') {
                let line = String::from_utf8_lossy(&self.pending[newline + 1..]).into_owned();
                self.pending.truncate(newline);
                return Ok(Some((self.at + newline as u64 + 1, line)));
            }
            if self.at == 0 {
                self.done = true;
                return Ok(Some((
                    0,
                    String::from_utf8_lossy(&self.pending).into_owned(),
                )));
            }
            let size = self.at.min(BLOCK_BYTES as u64);
            self.at -= size;
            let mut block = vec![0; usize::try_from(size).unwrap_or(BLOCK_BYTES)];
            self.file.seek(SeekFrom::Start(self.at))?;
            self.file.read_exact(&mut block)?;
            let newline = block.contains(&b'\n');
            block.append(&mut self.pending);
            // A line with no end in sight keeps its start alone.
            if !newline {
                block.truncate(LINE_BYTES);
            }
            self.pending = block;
        }
    }
}

/// Where the whole lines of the file at `path` end.
fn whole_len(path: &Path) -> io::Result<u64> {
    let mut file = File::open(path)?;
    let mut at = file.metadata()?.len();
    let mut block = vec![0; BLOCK_BYTES];
    while at > 0 {
        let size = at.min(BLOCK_BYTES as u64);
        at -= size;
        let block = &mut block[..usize::try_from(size).unwrap_or(BLOCK_BYTES)];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(block)?;
        if let Some(newline) = block.iter().rposition(|byte| *byte == b'\n') {
            return Ok(at + newline as u64 + 1);
        }
    }
    Ok(0)
}

/// `line` without terminal colour codes: span fields formatted for stderr are reused in the file.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next() == Some('[') {
            chars.by_ref().find(|c| c.is_ascii_alphabetic());
        }
    }
    out
}

/// An entry's time, level and what follows them; `None` for a further line of one.
fn header(line: &str) -> Option<(u64, LogLevel, &str)> {
    let (time, rest) = line.split_once(' ')?;
    let rest = rest.trim_start();
    let (level, rest) = rest.split_once(' ').unwrap_or((rest, ""));
    let level = match level {
        "TRACE" => LogLevel::Trace,
        "DEBUG" => LogLevel::Debug,
        "INFO" => LogLevel::Info,
        "WARN" => LogLevel::Warn,
        "ERROR" => LogLevel::Error,
        _ => return None,
    };
    let at = time.parse::<jiff::Timestamp>().ok()?.as_millisecond();
    Some((u64::try_from(at).ok()?, level, rest.trim_start()))
}

/// `text` before and after the first `: ` that is not inside a span's fields.
fn split_segment(text: &str) -> Option<(&str, &str)> {
    let (mut depth, mut quoted, mut escaped) = (0_u32, false, false);
    for (at, c) in text.char_indices() {
        if quoted {
            quoted = escaped || c != '"';
            escaped = !escaped && c == '\\';
            continue;
        }
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            '"' if depth > 0 => quoted = true,
            ':' if depth == 0 && text[at + 1..].starts_with(' ') => {
                return Some((&text[..at], &text[at + 2..]));
            }
            // A message with no target before it.
            ' ' if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

fn parse(at_ms: u64, level: LogLevel, rest: &str) -> LogLine {
    let (mut context, mut target, mut message) = (None, "", rest);
    if let Some((first, after)) = split_segment(rest) {
        (target, message) = (first, after);
        if let Some((second, after)) = split_segment(after)
            && (first.contains('{') || second.contains("::"))
        {
            context = Some(first.to_owned());
            (target, message) = (second, after);
        }
    }
    LogLine {
        at_ms,
        level,
        context,
        target: target.to_owned(),
        message: message.to_owned(),
    }
}

/// One entry of the log as it was read, not yet masked.
struct Entry {
    /// Where its first line starts in its file.
    offset: u64,
    at_ms: u64,
    level: LogLevel,
    text: String,
}

impl Entry {
    fn line(&self, home: &str) -> Option<LogLine> {
        let masked = redact(&self.text, home);
        let (_, _, rest) = header(&masked)?;
        Some(parse(self.at_ms, self.level, rest))
    }
}

/// Give `each` the entries of `dir`'s log before `before`, the newest first, until it breaks or
/// [`SCAN_BYTES`] are read. Returns where to go on from when there is more.
fn walk_back(
    dir: &Path,
    before: Option<&LogCursor>,
    mut each: impl FnMut(Entry) -> ControlFlow<()>,
) -> Option<LogCursor> {
    let mut scanned = 0;
    for (day, path) in log_files(dir) {
        let end = match before {
            Some(before) if day > before.day => continue,
            Some(before) if day == before.day => before.offset,
            _ => u64::MAX,
        };
        let Ok(mut lines) = Backwards::new(&path, end) else {
            continue;
        };
        let mut more: Vec<String> = Vec::new();
        while let Ok(Some((offset, line))) = lines.next_line() {
            scanned += line.len() + 1;
            let line = plain(&line);
            let Some((at_ms, level, _)) = header(&line) else {
                if more.len() == MORE_LINES {
                    more.remove(0);
                }
                more.push(line);
                continue;
            };
            let mut text = line;
            for line in more.drain(..).rev() {
                text.push('\n');
                text.push_str(&line);
            }
            let entry = Entry {
                offset,
                at_ms,
                level,
                text,
            };
            if each(entry).is_break() || scanned >= SCAN_BYTES {
                return Some(LogCursor {
                    day: day.clone(),
                    offset,
                });
            }
        }
    }
    None
}

/// Which lines a caller wants.
struct Filter {
    min_level: LogLevel,
    /// Lower-cased.
    text: Option<String>,
    home: String,
}

impl Filter {
    fn new(min_level: Option<LogLevel>, text: Option<&str>, home: String) -> Self {
        Self {
            min_level: min_level.unwrap_or(LogLevel::Trace),
            text: text.map(str::to_lowercase).filter(|text| !text.is_empty()),
            home,
        }
    }

    /// The masked line of `entry`, when it is wanted.
    fn take(&self, entry: &Entry) -> Option<LogLine> {
        if entry.level < self.min_level {
            return None;
        }
        let line = entry.line(&self.home)?;
        let found = self.text.as_ref().is_none_or(|text| {
            [
                line.context.as_deref().unwrap_or_default(),
                &line.target,
                &line.message,
            ]
            .iter()
            .any(|part| part.to_lowercase().contains(text))
        });
        found.then_some(line)
    }
}

/// The end of the newest file's whole lines.
fn newest(dir: &Path) -> Option<LogCursor> {
    let (day, path) = log_files(dir).into_iter().next()?;
    let offset = whole_len(&path).ok()?;
    Some(LogCursor { day, offset })
}

fn page(dir: &Path, query: &LogQuery, home: String) -> LogPage {
    let filter = Filter::new(query.min_level, query.text.as_deref(), home);
    let limit = query
        .limit
        .map_or(PAGE_DEFAULT, |limit| limit as usize)
        .clamp(1, PAGE_MAX);
    // Before the lines are read, so that one written meanwhile is delivered twice and not lost.
    let newest = newest(dir);
    let mut lines = Vec::new();
    let before = query.before.as_ref().or(newest.as_ref());
    let older = walk_back(dir, before, |entry| {
        lines.extend(filter.take(&entry));
        if lines.len() == limit {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    lines.reverse();
    LogPage {
        lines,
        older,
        newest,
    }
}

/// A subscription's place in the log.
struct Follower {
    dir: PathBuf,
    /// `None` until there is a file.
    at: Option<LogCursor>,
    filter: Filter,
}

impl Follower {
    fn new(dir: PathBuf, follow: &LogFollow, home: String) -> Self {
        Self {
            at: follow.after.clone().or_else(|| newest(&dir)),
            filter: Filter::new(follow.min_level, follow.text.as_deref(), home),
            dir,
        }
    }

    /// The lines written since the last look, at most [`FOLLOW_BYTES`] of each file's.
    fn poll(&mut self) -> Vec<LogLine> {
        // Listed before reading: a file that has a successor now gets no more lines.
        let mut files = log_files(&self.dir);
        files.reverse();
        let mut lines = Vec::new();
        for (day, path) in files {
            let offset = match &self.at {
                Some(at) if day < at.day => continue,
                Some(at) if day == at.day => at.offset,
                _ => 0,
            };
            let Ok((read, more)) = self.read(&path, offset, &mut lines) else {
                break;
            };
            self.at = Some(LogCursor { day, offset: read });
            if more {
                break;
            }
        }
        lines
    }

    /// Read the file at `path` from `offset`. Returns where it got to, and whether more of it is
    /// waiting.
    fn read(&self, path: &Path, offset: u64, lines: &mut Vec<LogLine>) -> io::Result<(u64, bool)> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        // A file that shrank was replaced: go on from its end.
        let offset = offset.min(len);
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        file.take(FOLLOW_BYTES as u64).read_to_end(&mut bytes)?;
        let full = bytes.len() == FOLLOW_BYTES;
        let Some(end) = bytes.iter().rposition(|byte| *byte == b'\n') else {
            // Nothing whole yet, or a line longer than a read, which is skipped.
            let skipped = if full { bytes.len() as u64 } else { 0 };
            return Ok((offset + skipped, full));
        };
        bytes.truncate(end + 1);

        let mut entries: Vec<Entry> = Vec::new();
        let mut start = offset;
        for raw in bytes.split_inclusive(|byte| *byte == b'\n') {
            let line = plain(String::from_utf8_lossy(raw).trim_end_matches(['\n', '\r']));
            if let Some((at_ms, level, _)) = header(&line) {
                entries.push(Entry {
                    offset: start,
                    at_ms,
                    level,
                    text: line,
                });
            } else if let Some(entry) = entries.last_mut() {
                entry.text.push('\n');
                entry.text.push_str(&line);
            }
            start += raw.len() as u64;
        }
        // The last entry of a full read may go on: read it again, whole.
        if full
            && entries.len() > 1
            && let Some(cut) = entries.pop()
        {
            start = cut.offset;
        }
        lines.extend(entries.iter().filter_map(|entry| self.filter.take(entry)));
        Ok((start, full))
    }
}

/// `text` without the fields that follow a message.
fn without_fields(text: &str) -> &str {
    let is_key = |word: &str| {
        word.split_once('=').is_some_and(|(key, _)| {
            !key.is_empty()
                && key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
        })
    };
    let mut start = 0;
    for word in text.split(' ') {
        if is_key(word) {
            break;
        }
        start += word.len() + 1;
    }
    text[..start.min(text.len())].trim_end()
}

/// The groups being counted, by source, level and name.
#[derive(Default)]
struct Groups(HashMap<(bool, LogLevel, String), (u64, u64)>);

impl Groups {
    fn add(&mut self, source: FailureSource, level: LogLevel, name: &str, at_ms: u64) {
        let name = name.chars().take(NAME_CHARS).collect();
        let group = self
            .0
            .entry((source == FailureSource::Span, level, name))
            .or_default();
        group.0 += 1;
        group.1 = group.1.max(at_ms);
    }

    fn into_failures(self) -> Vec<Failure> {
        let mut groups: Vec<Failure> = self
            .0
            .into_iter()
            .map(|((span, level, name), (count, last_at_ms))| Failure {
                source: if span {
                    FailureSource::Span
                } else {
                    FailureSource::Log
                },
                level,
                name,
                count,
                last_at_ms,
            })
            .collect();
        groups.sort_by(|a, b| {
            b.last_at_ms
                .cmp(&a.last_at_ms)
                .then_with(|| a.name.cmp(&b.name))
        });
        groups.truncate(GROUPS_MAX);
        groups
    }
}

/// A span's name and what it was doing: `rpc plan.get`, not every call under `rpc`.
fn span_label(span: &SpanRecord) -> String {
    let what = [
        "rpc.method",
        "job.kind",
        "git.subcommand",
        "textgen.kind",
        "embed.kind",
        "driver",
    ]
    .into_iter()
    .find_map(|key| span.attributes.get(key));
    match what {
        Some(what) => format!("{} {what}", span.name),
        None => span.name.clone(),
    }
}

/// The spans of `dir` that ended in `since..=until`.
fn spans_between(dir: &Path, since: u64, until: u64) -> impl Iterator<Item = SpanRecord> {
    spans_since(dir, since).filter(move |span| span.start_ms + span.duration_us / 1000 <= until)
}

fn failures(dir: &Path, since: u64, until: u64, home: &str) -> Failures {
    let mut groups = Groups::default();
    let mut past_range = false;
    let more = walk_back(dir, None, |entry| {
        if entry.at_ms < since {
            past_range = true;
            return ControlFlow::Break(());
        }
        if entry.at_ms <= until
            && entry.level >= LogLevel::Warn
            && let Some(line) = entry.line(home)
        {
            let message = without_fields(line.message.lines().next().unwrap_or_default());
            let name = if message.is_empty() {
                &line.target
            } else {
                message
            };
            groups.add(FailureSource::Log, line.level, name, line.at_ms);
        }
        ControlFlow::Continue(())
    });
    for span in spans_between(dir, since, until).filter(|span| span.outcome == Outcome::Error) {
        groups.add(
            FailureSource::Span,
            LogLevel::Error,
            &redact(&span_label(&span), home),
            span.start_ms + span.duration_us / 1000,
        );
    }
    Failures {
        groups: groups.into_failures(),
        truncated: more.is_some() && !past_range,
    }
}

fn slow_span(span: SpanRecord, home: &str) -> SlowSpan {
    SlowSpan {
        trace_id: span.trace_id,
        name: span.name,
        start_ms: span.start_ms,
        duration_us: span.duration_us,
        outcome: match span.outcome {
            Outcome::Ok => SpanOutcome::Ok,
            Outcome::Error => SpanOutcome::Error,
            Outcome::Cancelled => SpanOutcome::Cancelled,
        },
        error_code: span.error_code,
        attributes: span
            .attributes
            .into_iter()
            .map(|(key, value)| (key, redact(&value, home)))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn traces(dir: &Path, since: u64, until: u64, home: &str) -> TraceReport {
    let longest_first = |a: &SpanRecord, b: &SpanRecord| b.duration_us.cmp(&a.duration_us);
    let mut slowest: Vec<SpanRecord> = Vec::new();
    let summary = summarize(spans_between(dir, since, until).inspect(|span| {
        slowest.push(span.clone());
        if slowest.len() >= 4 * SLOWEST_MAX {
            slowest.sort_by(longest_first);
            slowest.truncate(SLOWEST_MAX);
        }
    }));
    slowest.sort_by(longest_first);
    slowest.truncate(SLOWEST_MAX);
    TraceReport {
        summary: summary
            .into_iter()
            .map(|row| TraceSummaryRow {
                name: row.name,
                count: row.count,
                failed: row.failed,
                cancelled: row.cancelled,
                failure_rate: row.failure_rate,
                p50_us: row.p50_us,
                p95_us: row.p95_us,
                max_us: row.max_us,
            })
            .collect(),
        slowest: slowest
            .into_iter()
            .map(|span| slow_span(span, home))
            .collect(),
    }
}

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

fn check(cursor: Option<&LogCursor>) -> Result<(), ApiError> {
    match cursor {
        Some(cursor) if !is_day(&cursor.day) => Err(ApiError::Invalid(
            "a log cursor's day is a date, YYYY-MM-DD".to_owned(),
        )),
        _ => Ok(()),
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> RpcResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|err| ApiError::Internal(err.to_string()).into())
}

impl Service {
    /// `range` with its defaults: from `back` before its end, which is now.
    fn range(&self, range: TimeRange, back: u64) -> (u64, u64) {
        let until = range
            .until_ms
            .unwrap_or_else(|| u64::try_from(self.now().0).unwrap_or_default());
        (
            range.since_ms.unwrap_or_else(|| until.saturating_sub(back)),
            until,
        )
    }

    pub(crate) async fn diagnostics_logs(&self, query: LogQuery) -> RpcResult<LogPage> {
        check(query.before.as_ref())?;
        let Some(dir) = self.config.log_dir.clone() else {
            return Ok(LogPage::default());
        };
        blocking(move || page(&dir, &query, home())).await
    }

    /// `diagnostics.subscribeLogs`: look for new lines until the subscriber leaves.
    pub(crate) async fn follow_logs(
        &self,
        pending: PendingSubscriptionSink,
        follow: LogFollow,
    ) -> SubscriptionResult {
        if let Err(err) = check(follow.after.as_ref()) {
            pending.reject(err).await;
            return Ok(());
        }
        // The start is taken before accepting, so no line after the answer is missed.
        let mut follower = match self.config.log_dir.clone() {
            Some(dir) => Some(blocking(move || Follower::new(dir, &follow, home())).await?),
            None => None,
        };
        let sink = pending.accept().await?;
        let mut every = tokio::time::interval(FOLLOW_EVERY);
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = every.tick() => {}
                () = sink.closed() => return Ok(()),
            }
            let Some(mut taken) = follower.take() else {
                continue;
            };
            let (lines, back) = blocking(move || {
                let lines = taken.poll();
                (lines, taken)
            })
            .await?;
            follower = Some(back);
            if !lines.is_empty() {
                sink.send(serde_json::value::to_raw_value(&lines)?).await?;
            }
        }
    }

    pub(crate) async fn diagnostics_failures(&self, range: TimeRange) -> RpcResult<Failures> {
        let (since, until) = self.range(range, DAY_MS);
        let Some(dir) = self.config.log_dir.clone() else {
            return Ok(Failures::default());
        };
        blocking(move || failures(&dir, since, until, &home())).await
    }

    pub(crate) async fn diagnostics_traces(&self, range: TimeRange) -> RpcResult<TraceReport> {
        let (since, until) = self.range(range, HOUR_MS);
        let Some(dir) = self.config.log_dir.clone() else {
            return Ok(TraceReport::default());
        };
        blocking(move || traces(&dir, since, until, &home())).await
    }

    pub(crate) fn diagnostics_history(&self, range: TimeRange) -> ResourceHistory {
        let (since, until) = self.range(range, DAY_MS);
        ResourceHistory {
            samples: self
                .host_state
                .history
                .lock()
                .map(|history| history.between(since, until))
                .unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use ot_api::domain::{AgentTier, DeviceId, DevicePreset, DeviceScope, UnixMillis};
    use ot_api::{HostCpu, HostMemory};

    use super::*;
    use crate::{Caller, Config};

    const HOME: &str = "/Users/pat";

    fn append(dir: &Path, day: &str, text: &str) -> io::Result<()> {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(format!("otd.{day}.log")))?
            .write_all(text.as_bytes())
    }

    fn entry(day: &str, second: u32, level: &str, message: &str) -> String {
        format!("{day}T10:00:{second:02}.000000Z {level:>5} otd::x: {message}\n")
    }

    fn messages(lines: &[LogLine]) -> Vec<&str> {
        lines.iter().map(|line| line.message.as_str()).collect()
    }

    fn query(min_level: Option<LogLevel>, limit: u32) -> LogQuery {
        LogQuery {
            min_level,
            limit: Some(limit),
            ..LogQuery::default()
        }
    }

    #[test]
    fn pages_go_back_across_two_days_and_filter_by_level() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        for (day, at, level, message) in [
            ("2027-01-01", 1, "INFO", "one"),
            ("2027-01-01", 2, "ERROR", "two\n  at a second line"),
            ("2027-01-01", 3, "DEBUG", "three"),
            ("2027-01-02", 4, "WARN", "four"),
            ("2027-01-02", 5, "INFO", "five"),
        ] {
            append(dir.path(), day, &entry(day, at, level, message))?;
        }
        // A line still being written is not there yet.
        append(dir.path(), "2027-01-02", "2027-01-02T10:00:06.000000Z  INF")?;

        let first = page(dir.path(), &query(None, 2), HOME.to_owned());
        assert_eq!(messages(&first.lines), ["four", "five"]);
        let mut next = query(None, 2);
        next.before = first.older;
        let second = page(dir.path(), &next, HOME.to_owned());
        assert_eq!(
            messages(&second.lines),
            ["two\n  at a second line", "three"]
        );
        next.before = second.older;
        let third = page(dir.path(), &next, HOME.to_owned());
        assert_eq!(messages(&third.lines), ["one"]);

        let bad = page(
            dir.path(),
            &query(Some(LogLevel::Warn), 10),
            HOME.to_owned(),
        );
        assert_eq!(messages(&bad.lines), ["two\n  at a second line", "four"]);
        assert_eq!(bad.older, None);
        Ok(())
    }

    #[test]
    fn lines_longer_than_a_block_are_read_back_whole_or_cut() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let day = "2027-01-01";
        let long = "x ".repeat(LINE_BYTES);
        append(dir.path(), day, &entry(day, 1, "INFO", "first"))?;
        append(dir.path(), day, &entry(day, 2, "INFO", &long))?;
        // The end of the log is found whole after a line that long.
        assert_eq!(
            newest(dir.path()).map(|cursor| cursor.offset),
            Some(std::fs::metadata(dir.path().join(format!("otd.{day}.log")))?.len())
        );
        for at in 0..2000 {
            append(
                dir.path(),
                day,
                &entry(day, 3, "INFO", &format!("line {at}")),
            )?;
        }
        let all = page(dir.path(), &query(None, 1000), HOME.to_owned());
        assert_eq!(all.lines.len(), 1000);
        let mut rest = query(None, 1000);
        rest.before = all.older;
        let mut older = page(dir.path(), &rest, HOME.to_owned()).lines;
        assert_eq!(older.last().map(|l| l.message.as_str()), Some("line 999"));
        rest.before = page(dir.path(), &rest, HOME.to_owned()).older;
        older = page(dir.path(), &rest, HOME.to_owned()).lines;
        assert_eq!(older.len(), 2);
        assert_eq!(older[0].message, "first");
        assert!(older[1].message.len() <= LINE_BYTES);
        Ok(())
    }

    #[test]
    fn spans_and_colours_are_read_apart_from_the_message() {
        let line = plain(
            "2027-01-01T10:00:00.000000Z  WARN rpc{\u{1b}[3mrpc.method\u{1b}[0m\u{1b}[2m=\u{1b}[0m\"a: b}\"}:git{n=1}: ot_git::run: failed: badly code=1",
        );
        let (at, level, rest) = header(&line).unwrap();
        let line = parse(at, level, rest);
        assert_eq!(
            line.context.as_deref(),
            Some("rpc{rpc.method=\"a: b}\"}:git{n=1}")
        );
        assert_eq!(line.target, "ot_git::run");
        assert_eq!(line.message, "failed: badly code=1");
        assert_eq!(without_fields(&line.message), "failed: badly");
        assert_eq!(without_fields("err=boom"), "");
    }

    #[test]
    fn a_follower_delivers_new_lines_also_in_the_next_days_file() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        append(
            dir.path(),
            "2027-01-01",
            &entry("2027-01-01", 1, "INFO", "old"),
        )?;
        let mut follower = Follower::new(
            dir.path().to_path_buf(),
            &LogFollow::default(),
            HOME.to_owned(),
        );
        assert!(follower.poll().is_empty());
        append(
            dir.path(),
            "2027-01-01",
            &entry("2027-01-01", 2, "INFO", "new"),
        )?;
        append(dir.path(), "2027-01-01", "2027-01-01T10:00:03.000000Z")?;
        assert_eq!(messages(&follower.poll()), ["new"]);
        append(dir.path(), "2027-01-01", "  INFO otd::x: last of the day\n")?;
        append(
            dir.path(),
            "2027-01-02",
            &entry("2027-01-02", 4, "INFO", "next day"),
        )?;
        assert_eq!(messages(&follower.poll()), ["last of the day", "next day"]);
        assert!(follower.poll().is_empty());
        Ok(())
    }

    #[test]
    fn a_follower_reads_a_burst_over_several_looks_and_loses_nothing() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let day = "2027-01-01";
        append(dir.path(), day, "")?;
        let mut follower = Follower::new(
            dir.path().to_path_buf(),
            &LogFollow::default(),
            HOME.to_owned(),
        );
        let text: String = (0..30_000)
            .map(|n| entry(day, 1, "INFO", &format!("line {n}\n  more of {n}")))
            .collect();
        append(dir.path(), day, &text)?;
        let mut seen = Vec::new();
        loop {
            let lines = follower.poll();
            if lines.is_empty() {
                break;
            }
            seen.extend(lines);
        }
        assert_eq!(seen.len(), 30_000);
        for (n, line) in seen.iter().enumerate() {
            assert_eq!(line.message, format!("line {n}\n  more of {n}"));
        }
        Ok(())
    }

    const SECRET: &str = "ghp_0123456789abcdefghij";

    #[test]
    fn every_answer_from_the_log_is_masked() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let day = "2027-01-01";
        let text =
            format!("cannot read {HOME}/code with {SECRET} password=swordfish\n  in {HOME}/x");
        append(dir.path(), day, "")?;
        let mut follower = Follower::new(
            dir.path().to_path_buf(),
            &LogFollow::default(),
            HOME.to_owned(),
        );
        append(dir.path(), day, &entry(day, 1, "ERROR", &text))?;
        let masked = "cannot read ~/code with [redacted] password=[redacted]\n  in ~/x";
        assert_eq!(messages(&follower.poll()), [masked]);
        let all = page(dir.path(), &LogQuery::default(), HOME.to_owned());
        assert_eq!(messages(&all.lines), [masked]);
        let failed = failures(dir.path(), 0, u64::MAX, HOME);
        assert_eq!(failed.groups.len(), 1);
        assert_eq!(failed.groups[0].name, "cannot read ~/code with [redacted]");
        // A search does not find what is hidden.
        let mut search = LogQuery {
            text: Some(SECRET.to_owned()),
            ..LogQuery::default()
        };
        assert!(page(dir.path(), &search, HOME.to_owned()).lines.is_empty());
        search.text = Some("CANNOT READ ~/".to_owned());
        assert_eq!(page(dir.path(), &search, HOME.to_owned()).lines.len(), 1);
        Ok(())
    }

    fn span(name: &str, duration_us: u64, outcome: &str, attributes: &str) -> String {
        format!(
            "{{\"trace_id\":\"t\",\"span_id\":\"s\",\"name\":\"{name}\",\"start_ms\":1000,\"duration_us\":{duration_us},\"outcome\":\"{outcome}\",\"attributes\":{attributes}}}\n"
        )
    }

    #[test]
    fn failures_and_traces_are_grouped_and_ranked() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let day = "2027-01-01";
        for (at, level, message) in [
            (1, "WARN", "slow statement took=1"),
            (2, "INFO", "job settled"),
            (3, "WARN", "slow statement took=2"),
            (4, "ERROR", "err=boom"),
        ] {
            append(dir.path(), day, &entry(day, at, level, message))?;
        }
        let method = format!("{{\"rpc.method\":\"{SECRET}\"}}");
        let spans = [
            span("rpc", 10, "error", "{\"rpc.method\":\"plan.get\"}"),
            span("rpc", 20, "error", "{\"rpc.method\":\"plan.get\"}"),
            span("rpc", 30, "ok", &method),
        ]
        .concat();
        std::fs::write(dir.path().join("trace.1970-01-01.jsonl"), spans)?;

        let groups = failures(dir.path(), 0, u64::MAX, HOME).groups;
        let found: Vec<(&str, u64, FailureSource)> = groups
            .iter()
            .map(|group| (group.name.as_str(), group.count, group.source))
            .collect();
        assert_eq!(
            found,
            [
                ("otd::x", 1, FailureSource::Log),
                ("slow statement", 2, FailureSource::Log),
                ("rpc plan.get", 2, FailureSource::Span),
            ]
        );

        let report = traces(dir.path(), 0, u64::MAX, HOME);
        assert_eq!((report.summary[0].count, report.summary[0].failed), (3, 2));
        let slowest: Vec<u64> = report.slowest.iter().map(|s| s.duration_us).collect();
        assert_eq!(slowest, [30, 20, 10]);
        assert_eq!(report.slowest[0].attributes["rpc.method"], "[redacted]");
        // Spans outside the range are not counted.
        assert!(traces(dir.path(), 2000, u64::MAX, HOME).summary.is_empty());
        Ok(())
    }

    fn stats(at_ms: u64, cpu: f32) -> HostStats {
        HostStats {
            sampled_at: UnixMillis(i64::try_from(at_ms).unwrap_or_default()),
            memory: HostMemory::default(),
            cpu: HostCpu {
                usage_percent: cpu,
                ..HostCpu::default()
            },
            disks: Vec::new(),
            runs: Vec::new(),
            gates: 0,
        }
    }

    #[test]
    fn history_holds_a_day_and_thins_long_ranges() {
        let mut history = History::default();
        // Two days of readings five seconds apart: every other one is too close to keep.
        let end = 2 * DAY_MS;
        for at in (0..end).step_by(5_000) {
            history.push(&stats(at, 50.0));
        }
        assert!(history.0.len() <= HISTORY_MAX);
        assert!(history.0.front().unwrap().at_ms >= end - DAY_MS - 20_000);
        let day = history.between(end - DAY_MS, end);
        assert!((700..=HISTORY_POINTS as usize).contains(&day.len()));
        assert!(day.iter().all(|s| (s.cpu_percent - 50.0).abs() < 0.01));
        assert_eq!(history.between(end - 60_000, end).len(), 6);
    }

    async fn service(dir: &Path) -> anyhow::Result<Service> {
        let config = Config {
            model_dir: dir.join("no-model"),
            log_dir: Some(dir.join("logs")),
            ..Config::default()
        };
        Ok(Service::open(&dir.join("otd.db"), config).await?)
    }

    #[tokio::test]
    async fn the_subscription_delivers_new_lines_over_the_change_of_day() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let logs = dir.path().join("logs");
        std::fs::create_dir_all(&logs)?;
        append(&logs, "2027-01-01", &entry("2027-01-01", 1, "INFO", "old"))?;
        let methods = service(dir.path()).await?.methods_for(Caller::Local)?;
        let mut params = jsonrpsee::core::params::ObjectParams::new();
        params.insert("query", LogFollow::default())?;
        let mut subscription = methods
            .subscribe_unbounded("diagnostics.subscribeLogs", params)
            .await?;
        for (day, message) in [("2027-01-01", "new"), ("2027-01-02", "next day")] {
            append(&logs, day, &entry(day, 2, "INFO", message))?;
            let (lines, _) =
                tokio::time::timeout(Duration::from_secs(10), subscription.next::<Vec<LogLine>>())
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("the subscription ended"))??;
            assert_eq!(messages(&lines), [message]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn agents_and_devices_without_admin_have_no_diagnostics_method() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = service(dir.path()).await?;
        let of = |methods: &jsonrpsee::Methods| {
            methods
                .method_names()
                .filter(|name| name.starts_with("diagnostics."))
                .count()
        };
        let all = of(&service.methods_for(Caller::Local)?);
        assert_eq!(all, 10);
        for tier in [AgentTier::ReadOnly, AgentTier::Launch, AgentTier::Full] {
            let module = service.methods_for(Caller::Agent { client: None, tier })?;
            assert_eq!(of(&module), 0, "{tier:?}");
        }
        for preset in DevicePreset::ALL {
            let admin = preset.scopes().contains(DeviceScope::Admin);
            let methods = service.methods_for_device(DeviceId::new_v7(), preset.scopes());
            assert_eq!(of(&methods), if admin { all } else { 0 }, "{preset:?}");
        }
        Ok(())
    }
}
