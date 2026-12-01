//! The `usage_scan` job: read each transcript's new bytes, store their usage, advance the cursor.
//!
//! ```text
//! per reader, per *.jsonl under its roots:
//!   unchanged (same size and mtime as the cursor) ──▶ skip
//!   shrank below the cursor's size (rewritten) ──▶ read from 0 with a fresh context
//!   otherwise ──▶ read from the cursor's offset with its saved context
//!   complete lines only: a torn last line is left for the next scan
//!   entries + cursor ──▶ one transaction (Store::record_usage_scan)
//! ```
//!
//! Safe to re-run at any point: the cursor moves with its entries, and the store ignores a call it
//! already has.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use ot_jobs::{HandlerError, Job, Jobs, JobsError};
use ot_store::domain::{UnixMillis, UsageCursor, UsageEntry};
use ot_store::{Store, StoreError};
use tokio_util::sync::CancellationToken;

use crate::claude::ClaudeReader;
use crate::codex::CodexReader;
use crate::reader::{FileContext, TranscriptReader};

/// The job kind.
pub const USAGE_SCAN: &str = "usage_scan";

/// The transcript extension.
const EXTENSION: &str = "jsonl";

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
}

/// One file's new usage and where its cursor moves to.
#[derive(Debug)]
struct FileRead {
    entries: Vec<UsageEntry>,
    cursor: UsageCursor,
}

/// Every `*.jsonl` under `roots`, sorted. Symlinks are not followed, and a missing or unreadable
/// folder is skipped.
fn transcripts(roots: &[PathBuf]) -> Vec<PathBuf> {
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
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Read `path` from where `cursor` left it, or `None` when it has not changed.
fn read_file(
    reader: &dyn TranscriptReader,
    path: &Path,
    cursor: Option<&UsageCursor>,
) -> Result<Option<FileRead>, std::io::Error> {
    let meta = std::fs::metadata(path)?;
    let size = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        });
    if cursor.is_some_and(|cursor| cursor.size == size && cursor.mtime.0 == mtime) {
        return Ok(None);
    }
    let (mut offset, mut context) = match cursor {
        // Shrank: rewritten, so read it all again; the store ignores calls it already has.
        Some(cursor) if size < cursor.size || size < cursor.offset => (0, reader.start(path)),
        Some(cursor) => (cursor.offset, FileContext::from_json(&cursor.context)),
        None => (0, reader.start(path)),
    };
    let mut file = BufReader::new(File::open(path)?);
    file.seek(SeekFrom::Start(offset))?;
    let mut entries = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = file.read_until(b'\n', &mut line)?;
        // End of file, or a torn last line still being written: stop before it.
        if read == 0 || line.last() != Some(&b'\n') {
            break;
        }
        offset += u64::try_from(read).unwrap_or(0);
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&line) else {
            continue;
        };
        entries.extend(reader.read_line(&mut context, &value));
    }
    Ok(Some(FileRead {
        entries,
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
            for path in files {
                if cancel.is_cancelled() || self.stop.is_cancelled() {
                    return Ok(report);
                }
                let cursor = cursors.get(&path.display().to_string()).cloned();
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
                report.entries_added += self
                    .store
                    .record_usage_scan(&read.entries, &read.cursor)
                    .await?;
                report.files_read += 1;
            }
        }
        Ok(report)
    }

    /// The `usage_scan` job's handler.
    pub async fn handle(&self, job: Job, cancel: CancellationToken) -> Result<(), HandlerError> {
        match self.scan(&cancel).await {
            Ok(report) => {
                tracing::info!(
                    job_id = %job.id,
                    files = report.files_read,
                    added = report.entries_added,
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
