//! The log of a command run (plan 735b50a9, C13): the file [`crate::command_runs`] writes a
//! command's output to, and reading it back.
//!
//! The file holds the end of what the run printed, so its first byte is not always the first one
//! printed. How many went before it is in a file beside it (`<run id>.start`, absent while nothing
//! was dropped), which lets a reader name a byte by its place in all of the output. A drop puts a
//! new file in the old one's place, so a file once opened only ever grows.

use std::fs::File;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use ot_api::{Base64Bytes, CommandLogPage};
use tokio::sync::oneshot;

use crate::command_runs::{private_file, private_folder};

/// Held while a log and its `.start` file change together, and while a reader opens the two.
static PAIR: Mutex<()> = Mutex::new(());

fn pair() -> MutexGuard<'static, ()> {
    PAIR.lock().unwrap_or_else(PoisonError::into_inner)
}

fn start_file(log: &Path) -> PathBuf {
    log.with_extension("start")
}

/// How much of the output came before the log's first byte.
fn dropped_before(log: &Path) -> u64 {
    std::fs::read_to_string(start_file(log))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// A run's log: only the user can read it, and it never holds more than `cap` bytes. When the next
/// write would pass that, the oldest tenth goes.
#[derive(Debug)]
pub(crate) struct LogFile {
    path: PathBuf,
    file: File,
    len: u64,
    cap: u64,
    /// How much of the output is no longer in it.
    dropped: u64,
}

impl LogFile {
    pub(crate) fn create(path: &Path, cap: u64) -> io::Result<Self> {
        if let Some(folder) = path.parent() {
            private_folder(folder)?;
        }
        let _pair = pair();
        match std::fs::remove_file(start_file(path)) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
        Ok(Self {
            path: path.to_owned(),
            file: private_file(path)?,
            len: 0,
            cap,
            dropped: 0,
        })
    }

    /// The log of a run that runs again: what it holds stays. A new one when it is gone.
    pub(crate) fn reopen(path: &Path, cap: u64) -> io::Result<Self> {
        let opened = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path);
        let mut file = match opened {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Self::create(path, cap),
            Err(err) => return Err(err),
        };
        let len = file.seek(SeekFrom::End(0))?;
        Ok(Self {
            path: path.to_owned(),
            file,
            len,
            cap,
            dropped: dropped_before(path),
        })
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        let cap = usize::try_from(self.cap).unwrap_or(usize::MAX);
        let cut = bytes.len().saturating_sub(cap);
        let bytes = &bytes[cut..];
        let adds = bytes.len() as u64;
        if self.len + adds > self.cap {
            self.drop_oldest(self.cap - adds.max(self.cap / 10), cut as u64)?;
        }
        self.file.write_all(bytes)?;
        self.len += adds;
        Ok(())
    }

    /// Keep the last `keep` bytes at most, from the start of a line where one is near. `skipped`
    /// is how much of the output is about to be left out after them (all of the log goes then).
    fn drop_oldest(&mut self, keep: u64, skipped: u64) -> io::Result<()> {
        const LINE_SEARCH: usize = 64 * 1024;
        let start = self.len.saturating_sub(keep);
        self.file.seek(SeekFrom::Start(start))?;
        let mut kept = Vec::new();
        self.file.read_to_end(&mut kept)?;
        let line = kept
            .iter()
            .take(LINE_SEARCH)
            .position(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1);
        let kept = &kept[line..];
        let dropped = self.dropped + start + line as u64 + skipped;
        // A new file renamed into place, so a reader never sees half a rewrite.
        let next = self.path.with_extension("tmp");
        let mut file = private_file(&next)?;
        file.write_all(kept)?;
        {
            let _pair = pair();
            private_file(&start_file(&self.path))?.write_all(dropped.to_string().as_bytes())?;
            std::fs::rename(&next, &self.path)?;
        }
        self.file = file;
        self.len = kept.len() as u64;
        self.dropped = dropped;
        Ok(())
    }

    /// A line of otd's own.
    pub(crate) fn note(&mut self, text: &str) {
        if let Err(err) = self.append(format!("[openthrottle] {text}\n").as_bytes()) {
            tracing::warn!(%err, path = %self.path.display(), "could not write a command's log");
        }
    }
}

/// Copy `output` to `log` until every writer has closed it. On a thread of its own: the reads
/// block, and one that a daemonized process holds open must not hold up the runtime's shutdown.
pub(crate) fn copy_to_log(
    mut output: io::PipeReader,
    mut log: LogFile,
) -> io::Result<oneshot::Receiver<()>> {
    let (done, copied) = oneshot::channel();
    std::thread::Builder::new()
        .name("command-log".to_owned())
        .spawn(move || {
            let mut buf = vec![0_u8; 64 * 1024];
            let mut broken = false;
            loop {
                match output.read(&mut buf) {
                    Ok(0) => break,
                    Ok(read) => {
                        // A full disk must not block the command: go on reading, write no more.
                        if !broken && let Err(err) = log.append(&buf[..read]) {
                            broken = true;
                            tracing::warn!(%err, path = %log.path.display(), "could not write a command's log");
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            let _ = done.send(());
        })?;
    Ok(copied)
}

/// A log opened to read: the bytes `first..end` of the run's output.
struct Opened {
    file: File,
    first: u64,
    end: u64,
}

impl Opened {
    /// `None` when there is no log: the run has not started, or its log was deleted.
    fn open(path: &Path) -> io::Result<Option<Self>> {
        let _pair = pair();
        let file = match File::open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        let first = dropped_before(path);
        let end = first + file.metadata()?.len();
        Ok(Some(Self { file, first, end }))
    }

    /// The bytes `start..end`, which it has.
    fn read(&mut self, start: u64, end: u64) -> io::Result<Vec<u8>> {
        self.file.seek(SeekFrom::Start(start - self.first))?;
        let mut data = Vec::new();
        (&mut self.file).take(end - start).read_to_end(&mut data)?;
        Ok(data)
    }
}

/// The page of the log at `path` that ends at `before`, or at its end: at most `limit` bytes.
pub(crate) fn read_page(
    path: &Path,
    before: Option<u64>,
    limit: u32,
) -> io::Result<CommandLogPage> {
    let Some(mut log) = Opened::open(path)? else {
        return Ok(CommandLogPage {
            start: 0,
            end: 0,
            data: Base64Bytes(Vec::new()),
            first: 0,
        });
    };
    let end = before.unwrap_or(log.end).clamp(log.first, log.end);
    let mut start = end.saturating_sub(u64::from(limit)).max(log.first);
    let mut data = log.read(start, end)?;
    // The rest of a line that began earlier goes to the page before, unless that is all there is.
    if start > log.first
        && let Some(at) = data.iter().position(|byte| *byte == b'\n')
        && at + 1 < data.len()
    {
        data.drain(..=at);
        start += at as u64 + 1;
    }
    Ok(CommandLogPage {
        start,
        end,
        data: Base64Bytes(data),
        first: log.first,
    })
}

/// At most `limit` bytes of the log at `path` from `from` on, or from its first byte when that is
/// later, with the offset they start at.
pub(crate) fn read_from(path: &Path, from: u64, limit: u64) -> io::Result<(u64, Vec<u8>)> {
    let Some(mut log) = Opened::open(path)? else {
        return Ok((from, Vec::new()));
    };
    let start = from.clamp(log.first, log.end);
    let end = log.end.min(start + limit);
    Ok((start, log.read(start, end)?))
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn a_log_is_private_and_keeps_the_end_within_its_cap() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("logs/run.log");
        let mut log = LogFile::create(&path, 1000)?;
        for n in 0..500 {
            log.append(format!("line {n}\n").as_bytes())?;
            let meta = std::fs::metadata(&path)?;
            assert!(meta.len() <= 1000, "{} at line {n}", meta.len());
            assert_eq!(meta.len(), log.len);
            assert_eq!(ot_platform::files::mode(&meta), cfg!(unix).then_some(0o600));
        }
        let text = std::fs::read_to_string(&path)?;
        assert!(text.ends_with("line 498\nline 499\n"));
        assert!(text.starts_with("line "), "cut at a line: {text:?}");
        assert!(text.len() > 800, "only the oldest goes: {}", text.len());
        // One write larger than the whole log leaves its end.
        log.append(&[b'x'; 5000])?;
        assert_eq!(std::fs::metadata(&path)?.len(), 1000);
        let folder = std::fs::metadata(dir.path().join("logs"))?;
        assert_eq!(
            ot_platform::files::mode(&folder),
            cfg!(unix).then_some(0o700)
        );
        // The log and where it starts.
        assert_eq!(std::fs::read_dir(dir.path().join("logs"))?.count(), 2);
        // A resumed run goes on after what is there, within the same cap.
        let mut log = LogFile::reopen(&path, 1000)?;
        log.append(b"\nagain\n")?;
        let text = std::fs::read_to_string(&path)?;
        assert!(
            text.starts_with('x') && text.ends_with("x\nagain\n"),
            "{text:?}"
        );
        assert!(text.len() <= 1000);
        Ok(())
    }

    #[test]
    fn pages_and_offsets_hold_while_the_oldest_part_is_dropped() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("run.log");
        assert_eq!(read_page(&path, None, 100)?.end, 0, "no log yet");
        let mut all = Vec::new();
        let mut log = LogFile::create(&path, 1000)?;
        let print = |log: &mut LogFile, all: &mut Vec<u8>, text: &[u8]| {
            all.extend_from_slice(text);
            log.append(text)
        };
        let mut followed = 0;
        for n in 0..300 {
            print(&mut log, &mut all, format!("line {n}\n").as_bytes())?;
            // One that keeps up misses nothing.
            let (start, data) = read_from(&path, followed, 1 << 20)?;
            assert_eq!(start, followed);
            assert_eq!(data, &all[start as usize..]);
            followed = start + data.len() as u64;
        }

        // Back from the end, a page at a time, to the oldest byte kept.
        let mut before = None;
        let mut pages = Vec::new();
        loop {
            let page = read_page(&path, before, 100)?;
            let (start, end) = (page.start as usize, page.end as usize);
            assert_eq!(page.data.0, &all[start..end]);
            assert!(page.data.0.starts_with(b"line "), "whole lines");
            pages.splice(0..0, page.data.0);
            before = Some(page.start);
            if page.start == page.first {
                break;
            }
        }
        let first = before.unwrap_or(0);
        assert!(first > 0);
        assert_eq!(pages, &all[first as usize..]);
        // What a reader wanted next is gone by now.
        assert_eq!(read_page(&path, Some(5), 100)?.data.0, b"");
        assert_eq!(read_from(&path, 5, 10)?.0, first);

        // One write larger than the whole log, then a run that is resumed.
        print(&mut log, &mut all, &[b'x'; 5000])?;
        drop(log);
        let mut log = LogFile::reopen(&path, 1000)?;
        print(&mut log, &mut all, b"\nagain\n")?;
        let page = read_page(&path, None, 1000)?;
        assert_eq!(page.end, all.len() as u64);
        assert_eq!(page.data.0, &all[page.start as usize..]);

        // A new log at the same place counts from its own start.
        LogFile::create(&path, 1000)?.append(b"new\n")?;
        assert_eq!(read_page(&path, None, 1000)?.end, 4);
        Ok(())
    }
}
