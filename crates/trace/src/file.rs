//! The daily `trace.<date>.jsonl` files.

use std::fs::File;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use jiff::civil::Date;
use tracing_appender::non_blocking::{NonBlocking, WorkerGuard};

/// The most one day's trace file holds; spans past it are dropped.
pub const DAY_CAP_BYTES: u64 = 100 * 1024 * 1024;

const PREFIX: &str = "trace.";
const SUFFIX: &str = ".jsonl";

/// The UTC day a `trace.<date>.jsonl` file holds; `None` for any other name.
#[must_use]
pub fn file_day(name: &str) -> Option<Date> {
    let text = name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
    let day: Date = text.parse().ok()?;
    // The parser takes other spellings; the writer writes only this one.
    (day.to_string() == text).then_some(day)
}

fn today() -> Date {
    jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date()
}

/// A writer to `dir`'s trace file of the day on a thread of its own. A line that finds its queue full
/// is dropped rather than waited for. Hold the guard until exit: dropping it flushes the file.
pub fn non_blocking(dir: &Path) -> (NonBlocking, WorkerGuard) {
    tracing_appender::non_blocking(TraceFile::new(dir))
}

/// Appends lines to the day's trace file, up to a cap. It never fails a write: what cannot be
/// written is dropped, and logged once a day.
#[derive(Debug)]
pub struct TraceFile {
    dir: PathBuf,
    cap: u64,
    day: Option<Date>,
    open: Option<File>,
    bytes: u64,
    /// The last line may be cut short: end it before the next.
    torn: bool,
    warned_full: bool,
    warned_failed: bool,
}

impl TraceFile {
    #[must_use]
    pub fn new(dir: &Path) -> Self {
        Self::with_cap(dir, DAY_CAP_BYTES)
    }

    fn with_cap(dir: &Path, cap: u64) -> Self {
        Self {
            dir: dir.to_owned(),
            cap,
            day: None,
            open: None,
            bytes: 0,
            torn: false,
            warned_full: false,
            warned_failed: false,
        }
    }

    fn append(&mut self, line: &[u8], day: Date) -> io::Result<()> {
        if self.day != Some(day) {
            self.day = Some(day);
            self.open = None;
            self.warned_full = false;
            self.warned_failed = false;
        }
        let file = match &mut self.open {
            Some(file) => file,
            None => {
                let path = self.dir.join(format!("{PREFIX}{day}{SUFFIX}"));
                let mut file = File::options()
                    .read(true)
                    .append(true)
                    .create(true)
                    .open(path)?;
                self.bytes = file.metadata()?.len();
                self.torn = false;
                if self.bytes > 0 {
                    let mut last = [0u8];
                    file.seek(SeekFrom::End(-1))?;
                    file.read_exact(&mut last)?;
                    self.torn = last != *b"\n";
                }
                self.open.insert(file)
            }
        };
        let length = line.len() as u64 + u64::from(self.torn);
        if self.bytes.saturating_add(length) > self.cap {
            if !self.warned_full {
                self.warned_full = true;
                tracing::warn!(
                    cap = self.cap,
                    "today's trace file is full: later spans are not kept"
                );
            }
            return Ok(());
        }
        let written = if self.torn {
            file.write_all(b"\n").and_then(|()| file.write_all(line))
        } else {
            file.write_all(line)
        };
        self.torn = written.is_err();
        written?;
        self.bytes += length;
        Ok(())
    }
}

impl io::Write for TraceFile {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        if let Err(err) = self.append(line, today())
            && !self.warned_failed
        {
            self.warned_failed = true;
            tracing::warn!(%err, dir = %self.dir.display(), "cannot write the trace file");
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if let Ok(mut log) = self.0.lock() {
                log.extend_from_slice(bytes);
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// How many warnings `work` logged.
    fn warnings(work: impl FnOnce()) -> usize {
        let log = Log::default();
        let to = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || to.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, work);
        let text = log
            .0
            .lock()
            .map(|log| String::from_utf8_lossy(&log).into_owned());
        text.map_or(0, |text| text.matches("WARN").count())
    }

    fn the_file(dir: &Path) -> PathBuf {
        dir.join(format!("trace.{}.jsonl", today()))
    }

    #[test]
    fn only_the_writers_own_names_are_traces() {
        assert!(file_day("trace.2026-12-29.jsonl").is_some());
        for other in [
            "trace.jsonl",
            "trace.20261229.jsonl",
            "trace.2026-12-29.jsonl.gz",
            "otd.2026-12-29.log",
        ] {
            assert_eq!(file_day(other), None, "{other}");
        }
    }

    #[test]
    fn a_full_file_takes_no_more_and_warns_once() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut file = TraceFile::with_cap(dir.path(), 10);
        let warned = warnings(|| {
            for line in ["1234\n", "5678\n", "9\n", "10\n"] {
                assert_eq!(file.write(line.as_bytes()).ok(), Some(line.len()));
            }
        });
        assert_eq!(std::fs::read(the_file(dir.path()))?, b"1234\n5678\n");
        assert_eq!(warned, 1);
        // The size on disk counts after a restart too.
        let mut again = TraceFile::with_cap(dir.path(), 10);
        assert_eq!(warnings(|| drop(again.write(b"x\n"))), 1);
        assert_eq!(std::fs::metadata(the_file(dir.path()))?.len(), 10);
        Ok(())
    }

    #[test]
    fn a_file_that_cannot_be_written_warns_once_and_fails_no_write() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        // A folder in the file's place.
        std::fs::create_dir(the_file(dir.path()))?;
        let mut file = TraceFile::new(dir.path());
        let warned = warnings(|| {
            for _ in 0..3 {
                assert_eq!(file.write(b"line\n").ok(), Some(5));
            }
        });
        assert_eq!(warned, 1);
        Ok(())
    }

    #[test]
    fn a_line_cut_short_by_a_crash_does_not_take_the_next_with_it() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(the_file(dir.path()), "{\"trace")?;
        TraceFile::new(dir.path()).write_all(b"next\n")?;
        assert_eq!(std::fs::read(the_file(dir.path()))?, b"{\"trace\nnext\n");
        Ok(())
    }
}
