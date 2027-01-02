//! The `usage_scan` job: read each transcript's new bytes, store their usage, advance the cursor.
//!
//! ```text
//! per reader whose history the user allowed (Store::usage_consent), per *.jsonl under its roots:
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
//!   with billing details recorded ──▶ priced from the row alone, or left unpriced
//!   without ──▶ read again, from 0, each transcript modified since the oldest of them, until all
//!     are priced: set the cost and the details (Store::price_usage_entries)
//!     found but not priceable (fast mode) in every one ──▶ save the details, no cost
//!       (Store::save_usage_billing)
//!     found only with other token counts ──▶ left unpriced
//!     in no transcript, all of them read ──▶ estimated from the row's token counts and marked
//!       approximate (Pricing::approximate_call); the assumed details are not saved
//!     in no transcript, but one could not be read ──▶ left unpriced for the next scan
//!   no cursor, skill event or other call moves
//!   remember the table (Store::set_usage_pricing_fingerprint) once every file was read; stopped
//!     early or with one unreadable, the next scan runs the pass again. A deleted file is not
//!     unreadable: it is one of those that are gone
//! ```
//!
//! The second pass exists because a call is priced when its line is read, and a cursor never goes
//! back: without it, a model's calls from before its price was added would stay unpriced. A row
//! keeps what a price needs besides its tokens (the 5-minute and 1-hour cache writes apart, the
//! speed, the tier, the geography), so the pass does not need the transcript, which its CLI may
//! have deleted. Only a row from before those were stored is looked for in one, and gets them then,
//! or an approximate cost when its transcript is gone.
//!
//! An agent whose history is not allowed has none of its files opened, by either pass, and nothing
//! of it deleted; its cursors stay, so a later scan catches up. Asked again before each file, so
//! refusing stops a long scan too. The fingerprint names the agents left out, so allowing one runs the
//! second pass again for its calls.
//!
//! Safe to re-run at any point: the cursor moves with its entries, and the store ignores a call it
//! already has.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use ot_jobs::{HandlerError, Job, Jobs, JobsError};
use ot_store::domain::{SkillEvent, UnixMillis, UsageCursor, UsageEntry};
use ot_store::{Store, StoreError};
use tokio_util::sync::CancellationToken;

use crate::claude::ClaudeReader;
use crate::codex::CodexReader;
use crate::pricing::{CallCounts, Pricing};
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
    /// Stored calls that had no cost and now have one, the approximated ones included.
    pub entries_priced: u64,
    /// Those of [`Self::entries_priced`] estimated from their token counts alone, their transcript
    /// being gone.
    pub entries_approximated: u64,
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

/// What a walk found, and what it could not look at.
#[derive(Debug, Default)]
struct Walk {
    /// Sorted by path.
    files: Vec<Found>,
    /// The folders and files that exist but could not be read: transcripts may be missing from
    /// `files` because of them.
    unreadable: Vec<(PathBuf, std::io::Error)>,
}

impl Walk {
    /// Note why `path` could not be read, unless it is simply not there.
    fn skip(&mut self, path: &Path, source: std::io::Error) {
        if source.kind() != ErrorKind::NotFound {
            self.unreadable.push((path.to_owned(), source));
        }
    }
}

/// Every `*.jsonl` under `roots`, stat'd as it is found. Symlinks are not followed, and a missing or
/// unreadable folder or file is skipped, the unreadable ones noted.
///
/// Folders are always walked: appending to a transcript does not change its folder's mtime, so
/// an unchanged folder can still hold a changed file.
fn transcripts(roots: &[PathBuf]) -> Walk {
    let mut walk = Walk::default();
    let mut pending: Vec<PathBuf> = roots.to_vec();
    while let Some(dir) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(source) => {
                walk.skip(&dir, source);
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(source) => {
                    walk.skip(&dir, source);
                    continue;
                }
            };
            let path = entry.path();
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(source) => {
                    walk.skip(&path, source);
                    continue;
                }
            };
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == EXTENSION) {
                let meta = match entry.metadata() {
                    Ok(meta) => meta,
                    Err(source) => {
                        walk.skip(&path, source);
                        continue;
                    }
                };
                walk.files.push(Found {
                    path,
                    size: meta.len(),
                    mtime: mtime_of(&meta),
                });
            }
        }
    }
    walk.files.sort_by(|a, b| a.path.cmp(&b.path));
    walk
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

/// What the transcripts say about a stored call without billing details. A call in none of them has
/// no `Reread`. Ordered: a call can be on several lines and in several files, and the highest wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Reread {
    /// Only with other token counts, so its cost would not be the stored tokens' cost.
    OtherTokens,
    /// With the stored tokens, but billed in a way the price table does not model.
    Unpriceable,
    /// With the stored tokens and a cost.
    Priced,
}

/// The stored calls of one provider being looked for in its transcripts, by message id.
#[derive(Debug, Default)]
struct Search {
    /// Not priced yet.
    wanted: HashMap<String, UsageEntry>,
    /// The best reading so far of each call found.
    found: HashMap<String, (Reread, UsageEntry)>,
}

impl Search {
    /// Note one call read from a transcript, if it is wanted.
    fn note(&mut self, entry: UsageEntry) {
        let Some(stored) = self.wanted.get(&entry.message_id) else {
            return;
        };
        let reread = if !same_tokens(stored, &entry) {
            Reread::OtherTokens
        } else if entry.cost_usd.is_none() {
            Reread::Unpriceable
        } else {
            Reread::Priced
        };
        if self
            .found
            .get(&entry.message_id)
            .is_none_or(|(best, _)| reread > *best)
        {
            self.found.insert(entry.message_id.clone(), (reread, entry));
        }
    }

    /// Move the calls whose best reading is `reread` out of the search.
    fn take(&mut self, reread: Reread) -> Vec<UsageEntry> {
        let taken: Vec<UsageEntry> = self
            .found
            .extract_if(|_, (best, _)| *best == reread)
            .map(|(_, (_, entry))| entry)
            .collect();
        for entry in &taken {
            self.wanted.remove(&entry.message_id);
        }
        taken
    }

    /// The calls no transcript had, in any reading.
    fn into_missing(self) -> impl Iterator<Item = UsageEntry> {
        let found = self.found;
        self.wanted
            .into_values()
            .filter(move |entry| !found.contains_key(&entry.message_id))
    }
}

/// How looking for one provider's calls ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reprice {
    /// Every candidate transcript was read, and every call dealt with.
    Done,
    /// A transcript exists but could not be read, so the calls not found may be in it.
    Unreadable,
    /// The user refused the agent's history meanwhile.
    Refused,
    /// The scan was stopped first.
    Stopped,
}

/// A stored call's tokens, as they are priced.
const fn counts(entry: &UsageEntry) -> CallCounts {
    CallCounts {
        input: entry.input,
        output: entry.output,
        cache_read: entry.cache_read,
        cache_write: entry.cache_write,
    }
}

/// A stored call priced from its token counts alone, or `None` when its model has no price. The
/// entry gets no billing details: they are assumed, not recorded.
fn approximate_stored(mut entry: UsageEntry) -> Option<UsageEntry> {
    let cost =
        Pricing::standard().approximate_call(&entry.provider, &entry.model, counts(&entry))?;
    entry.cost_usd = Some(cost);
    entry.cost_estimated = true;
    entry.cost_approximate = true;
    Some(entry)
}

/// A stored call priced from its recorded billing details, or `None` when it has none or they
/// cannot be priced.
fn price_stored(mut entry: UsageEntry) -> Option<UsageEntry> {
    let cost = Pricing::standard().price_call(
        &entry.provider,
        &entry.model,
        counts(&entry),
        entry.billing.as_ref()?,
    )?;
    entry.cost_usd = Some(cost);
    entry.cost_estimated = true;
    Some(entry)
}

/// A stored call priced from the shipped table: exactly when its billing details were recorded,
/// else approximately. `None` when the table cannot price it. What a call of a mapped model costs at
/// its target's price, with the target as its model.
#[must_use]
pub fn price_at_list(entry: UsageEntry) -> Option<UsageEntry> {
    if entry.billing.is_some() {
        price_stored(entry)
    } else {
        approximate_stored(entry)
    }
}

/// Whether two readings of one call counted the same tokens. A streamed call can be written more
/// than once with a growing count, and its cost must be the cost of the tokens that were stored.
fn same_tokens(a: &UsageEntry, b: &UsageEntry) -> bool {
    (a.input, a.output, a.cache_read, a.cache_write)
        == (b.input, b.output, b.cache_read, b.cache_write)
}

/// Read all of `path` for the calls `search` wants. What was read before an error is kept.
fn reread_file(
    reader: &dyn TranscriptReader,
    path: &Path,
    search: &mut Search,
) -> Result<(), std::io::Error> {
    let mut context = reader.start(path);
    read_lines(path, 0, |value| {
        for entry in reader.read_line(&mut context, value) {
            search.note(entry);
        }
    })?;
    Ok(())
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

    /// The agents whose usage it can read, as [`TranscriptReader::provider`] names them.
    pub fn agents(&self) -> impl Iterator<Item = &str> {
        self.readers.iter().map(|reader| reader.provider())
    }

    /// Whether the user allowed reading `agent`'s transcripts.
    async fn history_allowed(&self, agent: &str) -> Result<bool, StoreError> {
        Ok(self.store.usage_consent(agent).await?.history.is_allowed())
    }

    /// Read the new bytes of every transcript the user allowed. Stops early, keeping what it stored, once `cancel` or
    /// the scanner's stop token fires; the next scan carries on from the cursors.
    pub async fn scan(&self, cancel: &CancellationToken) -> Result<ScanReport, UsageError> {
        let mut report = ScanReport::default();
        for reader in self.readers.iter() {
            if !self.history_allowed(reader.provider()).await? {
                continue;
            }
            let cursors: BTreeMap<String, UsageCursor> =
                self.store.usage_cursors(reader.provider()).await?;
            let roots = reader.roots().to_vec();
            let walk = tokio::task::spawn_blocking(move || transcripts(&roots)).await?;
            for found in walk.files {
                if self.stopped(cancel) {
                    return Ok(report);
                }
                let cursor = cursors.get(&found.path.display().to_string()).cloned();
                // Most files are unchanged: decide that from the walk's stat, with no hop.
                if found.unchanged(cursor.as_ref()) {
                    continue;
                }
                if !self.history_allowed(reader.provider()).await? {
                    break;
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
    /// Does nothing when they were already checked against this table. Stopped early, or with a
    /// transcript it could not read, it keeps what it priced and the next scan starts it again.
    async fn reprice(
        &self,
        cancel: &CancellationToken,
        report: &mut ScanReport,
    ) -> Result<(), UsageError> {
        let mut fingerprint = Pricing::standard_fingerprint();
        let mut left_out = Vec::new();
        for reader in self.readers.iter() {
            if !self.history_allowed(reader.provider()).await? {
                fingerprint.push_str(" without ");
                fingerprint.push_str(reader.provider());
                left_out.push(reader.provider());
            }
        }
        if self.store.usage_pricing_fingerprint().await?.as_deref() == Some(&fingerprint) {
            return Ok(());
        }
        let mut recorded = Vec::new();
        let mut searches: BTreeMap<String, Search> = BTreeMap::new();
        for entry in self.store.unpriced_usage_entries().await? {
            if Pricing::standard()
                .lookup(&entry.provider, &entry.model)
                .is_none()
            {
                continue;
            }
            if entry.billing.is_some() {
                recorded.extend(price_stored(entry));
            } else {
                searches
                    .entry(entry.provider.clone())
                    .or_default()
                    .wanted
                    .insert(entry.message_id.clone(), entry);
            }
        }
        for chunk in recorded.chunks(INSERT_CHUNK) {
            if self.stopped(cancel) {
                return Ok(());
            }
            report.entries_priced += self.store.price_usage_entries(chunk).await?;
        }
        let mut all_read = true;
        for reader in self.readers.iter() {
            let Some(search) = searches.remove(reader.provider()) else {
                continue;
            };
            if left_out.contains(&reader.provider()) {
                continue;
            }
            match self.reread(reader, search, cancel, report).await? {
                Reprice::Done => {}
                Reprice::Unreadable | Reprice::Refused => all_read = false,
                Reprice::Stopped => return Ok(()),
            }
        }
        if !all_read {
            return Ok(());
        }
        self.store
            .set_usage_pricing_fingerprint(&fingerprint, UnixMillis::now())
            .await?;
        Ok(())
    }

    /// Look for `search`'s calls in `reader`'s transcripts, store what they say about them, and
    /// approximate the calls in none of them once all were read.
    async fn reread(
        &self,
        reader: &Arc<dyn TranscriptReader>,
        mut search: Search,
        cancel: &CancellationToken,
        report: &mut ScanReport,
    ) -> Result<Reprice, UsageError> {
        let oldest = search.wanted.values().map(|entry| entry.at.0).min();
        let oldest = oldest.unwrap_or(0);
        let roots = reader.roots().to_vec();
        let walk = tokio::task::spawn_blocking(move || transcripts(&roots)).await?;
        for (path, source) in &walk.unreadable {
            tracing::warn!(path = %path.display(), %source, "could not look for transcripts to price calls from");
        }
        let mut all_read = walk.unreadable.is_empty();
        // A file last written before the oldest call cannot hold any of them. Zero is a platform
        // with no modification times.
        for found in walk
            .files
            .into_iter()
            .filter(|found| found.mtime == 0 || found.mtime >= oldest)
        {
            if search.wanted.is_empty() {
                break;
            }
            if self.stopped(cancel) {
                return Ok(Reprice::Stopped);
            }
            if !self.history_allowed(reader.provider()).await? {
                return Ok(Reprice::Refused);
            }
            let reader = Arc::clone(reader);
            let path = found.path.clone();
            let (left, read) = tokio::task::spawn_blocking(move || {
                let read = reread_file(reader.as_ref(), &path, &mut search);
                (search, read)
            })
            .await?;
            search = left;
            match read {
                Ok(()) => report.files_reread += 1,
                // Deleted since the walk: gone like any other.
                Err(source) if source.kind() == ErrorKind::NotFound => {
                    tracing::debug!(path = %found.path.display(), "a transcript is gone");
                }
                Err(source) => {
                    all_read = false;
                    tracing::warn!(path = %found.path.display(), %source, "could not read a transcript to price calls from");
                }
            }
            for chunk in search.take(Reread::Priced).chunks(INSERT_CHUNK) {
                report.entries_priced += self.store.price_usage_entries(chunk).await?;
            }
        }
        // Only now: once a call has details no transcript is read for it again, and until the last
        // file one could still hold a reading with a price.
        for chunk in search.take(Reread::Unpriceable).chunks(INSERT_CHUNK) {
            if self.stopped(cancel) {
                return Ok(Reprice::Stopped);
            }
            self.store.save_usage_billing(chunk).await?;
        }
        if !all_read {
            return Ok(Reprice::Unreadable);
        }
        let missing: Vec<UsageEntry> = search
            .into_missing()
            .filter_map(approximate_stored)
            .collect();
        for chunk in missing.chunks(INSERT_CHUNK) {
            if self.stopped(cancel) {
                return Ok(Reprice::Stopped);
            }
            let approximated = self.store.price_usage_entries(chunk).await?;
            report.entries_priced += approximated;
            report.entries_approximated += approximated;
        }
        Ok(Reprice::Done)
    }

    /// Whether the scan should stop, for this job or for the daemon.
    fn stopped(&self, cancel: &CancellationToken) -> bool {
        cancel.is_cancelled() || self.stop.is_cancelled()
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
                    approximated = report.entries_approximated,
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
