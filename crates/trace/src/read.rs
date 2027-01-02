//! Reading the trace files back, newest first.

use std::io;
use std::path::{Path, PathBuf};

use crate::{SpanRecord, file_day};

/// The spans of `dir`'s trace files, the last written first, which is the last finished. A file is
/// read only when the iterator gets to it. A line that is broken or half written is skipped.
pub fn read_spans(dir: &Path) -> impl Iterator<Item = SpanRecord> {
    spans_of(trace_files(dir).unwrap_or_default())
}

/// [`read_spans`] for the spans that ended at `since_ms` (Unix milliseconds) or later. A day's file
/// holds what ended that day or just before midnight, so the files of earlier days are not read.
pub fn spans_since(dir: &Path, since_ms: u64) -> impl Iterator<Item = SpanRecord> {
    let first_day = i64::try_from(since_ms)
        .ok()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .map(|since| since.to_zoned_datetime(jiff::tz::TimeZone::UTC).date());
    let mut files = trace_files(dir).unwrap_or_default();
    files.retain(|path| {
        let day = path.file_name().and_then(|name| file_day(name.to_str()?));
        first_day.is_none_or(|first| day.is_some_and(|day| day >= first))
    });
    spans_of(files).filter(move |span| span.start_ms + span.duration_us / 1000 >= since_ms)
}

/// `dir`'s trace files, the newest day first; none when there is no such folder.
pub fn trace_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut files: Vec<(jiff::civil::Date, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let day = file_day(entry.file_name().to_str()?)?;
            Some((day, entry.path()))
        })
        .collect();
    files.sort_unstable_by(|a, b| b.cmp(a));
    Ok(files.into_iter().map(|(_, path)| path).collect())
}

fn spans_of(files: Vec<PathBuf>) -> impl Iterator<Item = SpanRecord> {
    files.into_iter().flat_map(|path| spans_in(&path))
}

/// The spans of one trace file, last line first; none when it cannot be read.
#[must_use]
pub fn spans_in(path: &Path) -> Vec<SpanRecord> {
    let bytes = std::fs::read(path).unwrap_or_default();
    bytes
        .rsplit(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect()
}
