//! The `usage_scan` job: read each transcript's new bytes, store their usage, advance the cursor.
//!
//! ```text
//! per reader, per *.jsonl under its roots:
//!   stat it during the walk (one blocking task per reader, not one per file)
//!   unchanged (same size and mtime as the cursor) ──▶ skip, with no blocking hop
//!   shrank below the cursor's size (rewritten) ──▶ read from 0 with a fresh context
//!   otherwise ──▶ read from the cursor's offset with its saved context
//!   complete lines only: a torn last line is left for the next scan
//!   skill calls and outcomes first, in their own transaction (Store::record_skill_events)
//!   entries in chunks of INSERT_CHUNK, each its own transaction; the last carries the cursor
//!   (Store::record_usage_scan), so a long catch-up releases the writer between chunks
//! ```
//!
//! then, when the shipped price table is not the one the stored calls were checked against:
//!   the stored calls with no cost whose model now has a price ──▶ none: done
//!   read again, from 0, each transcript modified since the oldest of them, until all are found
//!   set only their cost (Store::price_usage_entries); no cursor, skill event or other call moves
//!   remember the table (Store::set_usage_pricing_fingerprint) once every file was read
//! ```
//!
//! The second pass exists because a call is priced when its line is read, and a cursor never goes
//! back: without it, a model's calls from before its price was added would stay unpriced. It reads
//! the transcript, not the stored row, because the row lacks what a price needs (the 5-minute and
//! 1-hour cache writes apart, the speed, the tier).
//!
//! Safe to re-run at any point: the cursor moves with its entries, and the store ignores a call it
//! already has.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use ot_jobs::{HandlerError, Job, Jobs, JobsError};
use ot_store::domain::{SkillEvent, UnixMillis, UsageCursor, UsageEntry};
use ot_store::{Store, StoreError};
use tokio_util::sync::CancellationToken;

use crate::claude::ClaudeReader;
use crate::codex::CodexReader;
use crate::pricing::Pricing;
use crate::reader::{FileContext, TranscriptReader};

/// The job kind.
pub const USAGE_SCAN: &str = "usage_scan";

/// The transcript extension.
const EXTENSION: &str = "jsonl";

/// The most entries one transaction stores. A catch-up after downtime reads files with
/// thousands of calls; chunking them lets other writers in between.
const INSERT_CHUNK: usize = 500;

/// Why a scan stopped.
#[derive(Debug, thiserror::Error)]
pub enum UsageError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Jobs(#[from] JobsError),
    #[error("reading {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("a scan task stopped: {0}")]
    Join(#[from] tokio::task::JoinError),
}

/// What one scan did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanReport {
    /// Files with new bytes that were read.
    pub files_read: u64,
    /// Calls stored that were not stored before.
    pub entries_added: u64,
    /// Skill calls stored that were not stored before.
    pub skill_calls_added: u64,
    /// Skill outcomes stored that were not stored before.
    pub skill_outcomes_added: u64,
    /// Files read again to price calls stored without a cost.
    pub files_reread: u64,
    /// Stored calls that had no cost and now have one.
    pub entries_priced: u64,
}

/// One file's new usage and where its cursor moves to.
#[derive(Debug)]
struct FileRead {
    entries: Vec<UsageEntry>,
    skills: Vec<SkillEvent>,
    cursor: UsageCursor,
}

/// A transcript found by the walk, with its size and modification time.
#[derive(Debug)]
struct Found {
    path: PathBuf,
    size: u64,
    mtime: i64,
}

impl Found {
    /// Whether `cursor` already read this file as it is now.
    fn unchanged(&self, cursor: Option<&UsageCursor>) -> bool {
        cursor.is_some_and(|cursor| cursor.size == self.size && cursor.mtime.0 == self.mtime)
    }
}

/// A file's modification time in milliseconds, or 0 when the platform has none.
fn mtime_of(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// Every `*.jsonl` under `roots`, sorted, stat'd as it is found. Symlinks are not followed, and a
/// missing or unreadable folder or file is skipped.
///
/// Folders are always walked: appending to a transcript does not change its folder's mtime, so
/// an unchanged folder can still hold a changed file.
fn transcripts(roots: &[PathBuf]) -> Vec<Found> {
    let mut found = Vec::new();
    let mut pending: Vec<PathBuf> = roots.to_vec();
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == EXTENSION) {
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                found.push(Found {
                    path,
                    size: meta.len(),
                    mtime: mtime_of(&meta),
                });
            }
        }
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

/// Give `each` every complete JSON line of `path` from `offset`, and return the offset after the
/// last complete line.
fn read_lines(
    path: &Path,
    mut offset: u64,
    mut each: impl FnMut(&serde_json::Value),
) -> Result<u64, std::io::Error> {
    let mut file = BufReader::new(File::open(path)?);
    file.seek(SeekFrom::Start(offset))?;
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = file.read_until(b'\n', &mut line)?;
        // End of file, or a torn last line still being written: stop before it.
        if read == 0 || line.last() != Some(&b'\n') {
            return Ok(offset);
        }
        offset += u64::try_from(read).unwrap_or(0);
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&line) {
            each(&value);
        }
    }
}

/// The stored calls still to price, by message id.
type Unpriced = HashMap<String, UsageEntry>;

/// Whether two readings of one call counted the same tokens. A streamed call can be written more
/// than once with a growing count, and its cost must be the cost of the tokens that were stored.
fn same_tokens(a: &UsageEntry, b: &UsageEntry) -> bool {
    (a.input, a.output, a.cache_read, a.cache_write)
        == (b.input, b.output, b.cache_read, b.cache_write)
}

/// Read all of `path` for the calls in `wanted`, moving each one found with a price out of it.
fn reread_file(
    reader: &dyn TranscriptReader,
    path: &Path,
    wanted: &mut Unpriced,
) -> Result<Vec<UsageEntry>, std::io::Error> {
    let mut context = reader.start(path);
    let mut priced = Vec::new();
    read_lines(path, 0, |value| {
        for entry in reader.read_line(&mut context, value) {
            if entry.cost_usd.is_some()
                && wanted
                    .get(&entry.message_id)
                    .is_some_and(|stored| same_tokens(stored, &entry))
            {
                wanted.remove(&entry.message_id);
                priced.push(entry);
            }
        }
    })?;
    Ok(priced)
}

/// Read `path` from where `cursor` left it, or `None` when it has not changed. The walk already
/// skipped files it saw unchanged; this stat catches one that changed back since.
fn read_file(
    reader: &dyn TranscriptReader,
    path: &Path,
    cursor: Option<&UsageCursor>,
) -> Result<Option<FileRead>, std::io::Error> {
    let meta = std::fs::metadata(path)?;
    let size = meta.len();
    let mtime = mtime_of(&meta);
    if cursor.is_some_and(|cursor| cursor.size == size && cursor.mtime.0 == mtime) {
        return Ok(None);
    }
    let (mut offset, mut context) = match cursor {
        // Shrank: rewritten, so read it all again; the store ignores calls it already has.
        Some(cursor) if size < cursor.size || size < cursor.offset => (0, reader.start(path)),
        Some(cursor) => (cursor.offset, FileContext::from_json(&cursor.context)),
        None => (0, reader.start(path)),
    };
    let mut entries = Vec::new();
    let mut skills = Vec::new();
    offset = read_lines(path, offset, |value| {
        entries.extend(reader.read_line(&mut context, value));
        skills.extend(reader.read_skills(&mut context, value));
    })?;
    Ok(Some(FileRead {
        entries,
        skills,
        cursor: UsageCursor {
            path: path.display().to_string(),
            provider: reader.provider().to_owned(),
            size,
            mtime: UnixMillis(mtime),
            offset,
            context: context.to_json(),
            scanned_at: UnixMillis::now(),
        },
    }))
}

/// Scans transcripts into the store. Cheap to clone.
#[derive(Clone, Debug)]
pub struct UsageScanner {
    store: Store,
    readers: Arc<[Arc<dyn TranscriptReader>]>,
    /// Fires when the daemon shuts down, so a long first scan never holds up quitting.
    stop: CancellationToken,
}

impl UsageScanner {
    #[must_use]
    pub fn new(store: Store, readers: Vec<Arc<dyn TranscriptReader>>) -> Self {
        Self {
            store,
            readers: readers.into(),
            stop: CancellationToken::new(),
        }
    }

    /// Also stop scanning, keeping what was stored, once `stop` fires: the daemon's shutdown.
    #[must_use]
    pub fn stop_on(self, stop: CancellationToken) -> Self {
        Self { stop, ..self }
    }

    /// Claude Code and Codex, at their default locations.
    #[must_use]
    pub fn local(store: Store) -> Self {
        Self::new(
            store,
            vec![
                Arc::new(ClaudeReader::new(ClaudeReader::default_roots())),
                Arc::new(CodexReader::new(CodexReader::default_roots())),
            ],
        )
    }

    /// Read every transcript's new bytes. Stops early, keeping what it stored, once `cancel` or
    /// the scanner's stop token fires; the next scan carries on from the cursors.
    pub async fn scan(&self, cancel: &CancellationToken) -> Result<ScanReport, UsageError> {
        let mut report = ScanReport::default();
        for reader in self.readers.iter() {
            let cursors: BTreeMap<String, UsageCursor> =
                self.store.usage_cursors(reader.provider()).await?;
            let roots = reader.roots().to_vec();
            let files = tokio::task::spawn_blocking(move || transcripts(&roots)).await?;
            for found in files {
                if cancel.is_cancelled() || self.stop.is_cancelled() {
                    return Ok(report);
                }
                let cursor = cursors.get(&found.path.display().to_string()).cloned();
                // Most files are unchanged: decide that from the walk's stat, with no hop.
                if found.unchanged(cursor.as_ref()) {
                    continue;
                }
                let path = found.path;
                let reader = Arc::clone(reader);
                let read_path = path.clone();
                let read = tokio::task::spawn_blocking(move || {
                    read_file(reader.as_ref(), &read_path, cursor.as_ref())
                })
                .await?;
                let read = match read {
                    Ok(Some(read)) => read,
                    Ok(None) => continue,
                    // Gone since the walk, or unreadable: skip it this time.
                    Err(source) => {
                        tracing::debug!(path = %path.display(), %source, "skipped a transcript");
                        continue;
                    }
                };
                // Skill events first: they are kept once whatever happens to the cursor after.
                let skills = self.store.record_skill_events(&read.skills).await?;
                report.skill_calls_added += skills.calls;
                report.skill_outcomes_added += skills.outcomes;
                report.entries_added += self.record(&read).await?;
                report.files_read += 1;
            }
        }
        self.reprice(cancel, &mut report).await?;
        Ok(report)
    }

    /// Price the stored calls the shipped table can price now and could not when they were read.
    /// Does nothing when they were already checked against this table. Stopped early, it keeps
    /// what it priced and the next scan starts it again.
    async fn reprice(
        &self,
        cancel: &CancellationToken,
        report: &mut ScanReport,
    ) -> Result<(), UsageError> {
        let fingerprint = Pricing::standard_fingerprint();
        if self.store.usage_pricing_fingerprint().await?.as_deref() == Some(&fingerprint) {
            return Ok(());
        }
        let mut unpriced: BTreeMap<String, Unpriced> = BTreeMap::new();
        for entry in self.store.unpriced_usage_entries().await? {
            if Pricing::standard()
                .lookup(&entry.provider, &entry.model)
                .is_some()
            {
                unpriced
                    .entry(entry.provider.clone())
                    .or_default()
                    .insert(entry.message_id.clone(), entry);
            }
        }
        for reader in self.readers.iter() {
            let Some(mut wanted) = unpriced.remove(reader.provider()) else {
                continue;
            };
            let oldest = wanted.values().map(|entry| entry.at.0).min().unwrap_or(0);
            let roots = reader.roots().to_vec();
            let files = tokio::task::spawn_blocking(move || transcripts(&roots)).await?;
            // A file last written before the oldest call cannot hold any of them. Zero is a
            // platform with no modification times.
            for found in files
                .into_iter()
                .filter(|found| found.mtime == 0 || found.mtime >= oldest)
            {
                if wanted.is_empty() {
                    break;
                }
                if cancel.is_cancelled() || self.stop.is_cancelled() {
                    return Ok(());
                }
                let reader = Arc::clone(reader);
                let (left, read) = tokio::task::spawn_blocking(move || {
                    let read = reread_file(reader.as_ref(), &found.path, &mut wanted);
                    if let Err(source) = &read {
                        tracing::debug!(path = %found.path.display(), %source, "skipped a transcript");
                    }
                    (wanted, read)
                })
                .await?;
                wanted = left;
                let Ok(priced) = read else { continue };
                report.files_reread += 1;
                for chunk in priced.chunks(INSERT_CHUNK) {
                    report.entries_priced += self.store.price_usage_entries(chunk).await?;
                }
            }
        }
        self.store
            .set_usage_pricing_fingerprint(&fingerprint, UnixMillis::now())
            .await?;
        Ok(())
    }

    /// Store one file's entries in chunks, the cursor moving with the last. A crash between
    /// chunks only re-reads the file next time: the store ignores calls it already has.
    async fn record(&self, read: &FileRead) -> Result<u64, StoreError> {
        let mut added = 0;
        let mut chunks = read.entries.chunks(INSERT_CHUNK).peekable();
        while let Some(chunk) = chunks.next() {
            if chunks.peek().is_some() {
                added += self.store.insert_usage_entries(chunk).await?;
            } else {
                return Ok(added + self.store.record_usage_scan(chunk, &read.cursor).await?);
            }
        }
        // No entries: the cursor still moves.
        self.store.record_usage_scan(&[], &read.cursor).await
    }

    /// The `usage_scan` job's handler.
    pub async fn handle(&self, job: Job, cancel: CancellationToken) -> Result<(), HandlerError> {
        match self.scan(&cancel).await {
            Ok(report) => {
                tracing::info!(
                    job_id = %job.id,
                    files = report.files_read,
                    added = report.entries_added,
                    skill_calls = report.skill_calls_added,
                    skill_outcomes = report.skill_outcomes_added,
                    reread = report.files_reread,
                    priced = report.entries_priced,
                    "usage scan finished"
                );
                Ok(())
            }
            Err(err) => Err(HandlerError::retry(err.to_string())),
        }
    }
}

/// Queues `usage_scan` jobs.
#[derive(Clone, Debug)]
pub struct UsageQueue {
    jobs: Jobs,
}

impl UsageQueue {
    #[must_use]
    pub const fn new(jobs: Jobs) -> Self {
        Self { jobs }
    }

    /// Queue a scan unless one is already waiting (it will see the same files). Returns whether
    /// it queued one.
    pub async fn enqueue_if_idle(&self) -> Result<bool, JobsError> {
        if self.jobs.has_queued(USAGE_SCAN).await? {
            return Ok(false);
        }
        self.enqueue().await?;
        Ok(true)
    }

    /// Queue a scan.
    pub async fn enqueue(&self) -> Result<Job, JobsError> {
        self.jobs.enqueue(USAGE_SCAN, &serde_json::json!({})).await
    }
}
