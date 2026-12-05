//! A folder's paths for `@` file mentions: a gitignore-aware walk ([`FileIndex::build`]), an index a
//! watcher can edit in place ([`FileIndex::insert`], [`FileIndex::remove`], [`FileIndex::rescan`]) and
//! fuzzy path search ([`FileIndex::search`]).
//!
//! [`WatchedIndex`] keeps an index current with a filesystem watcher.
//! [`IndexRegistry`] holds one per root for `otd`: built lazily on first query, shared by concurrent
//! first queries, answering from a partial index while the first scan runs, and evicted when idle.
//!
//! Everything is synchronous and blocking; an async caller wraps it in `spawn_blocking`.
//!
//! Paths are relative to the root, always `/`-separated, and never include the root itself. Match
//! indices are `char` indices into the path (not bytes), so a view can highlight them in any string type.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use ignore::{WalkBuilder, WalkState};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use ot_api as _;

mod dir_watch;
mod watch;

mod registry;

pub use dir_watch::DirWatcher;
pub use registry::{
    DEFAULT_TTL, DEFAULT_WAIT, IndexRegistry, RegistryConfig, RegistryError, SearchOutcome,
};
pub use watch::{DEFAULT_DEBOUNCE, ScanHook, WatchError, WatchedIndex};

/// The default cap on indexed entries.
pub const DEFAULT_MAX_ENTRIES: usize = 200_000;

/// What an entry is. A symlink is a [`FileKind::File`]: links are never followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FileKind {
    /// A file, or anything that is not a directory.
    File,
    /// A directory.
    Dir,
}

/// One indexed path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    /// Relative to the root, `/`-separated, no leading or trailing slash.
    pub path: String,
    /// File or directory.
    pub kind: FileKind,
}

impl FileEntry {
    /// An entry from a relative path.
    pub fn new(path: impl Into<String>, kind: FileKind) -> Self {
        Self {
            path: path.into(),
            kind,
        }
    }
}

/// One search result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileMatch {
    /// Relative path, `/`-separated.
    pub path: String,
    /// File or directory.
    pub kind: FileKind,
    /// The matcher's score; higher is better. Zero for an empty query.
    pub score: u32,
    /// Sorted, deduplicated `char` indices into `path` that matched, for highlighting. Empty for an
    /// empty query.
    pub indices: Vec<u32>,
}

/// Build options.
#[derive(Clone, Copy, Debug)]
pub struct BuildOptions {
    /// Stop walking after this many entries and set [`FileIndex::truncated`].
    pub max_entries: usize,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_MAX_ENTRIES,
        }
    }
}

/// A folder's paths, searchable and editable in place.
///
/// Searching 100,000 synthetic paths with a two-atom query (`mod12 fil99`) took about 6 ms in a
/// release build on the author's Mac (`search_100k_paths_is_fast`).
#[derive(Debug)]
pub struct FileIndex {
    root: PathBuf,
    entries: Vec<FileEntry>,
    /// Position of each path in `entries`.
    positions: HashMap<String, usize>,
    max_entries: usize,
    truncated: bool,
}

impl FileIndex {
    /// Walks `root` with the default cap ([`DEFAULT_MAX_ENTRIES`]).
    ///
    /// Honours `.gitignore`, `.ignore`, `.git/info/exclude` and the global excludes whether or not
    /// `root` is in a git repository. Hidden entries are included, `.git/` never is, and symlinks are
    /// not followed. Unreadable entries are skipped.
    pub fn build(root: impl Into<PathBuf>) -> Self {
        Self::build_with(root, BuildOptions::default())
    }

    /// [`FileIndex::build`] with options.
    pub fn build_with(root: impl Into<PathBuf>, options: BuildOptions) -> Self {
        let root = root.into();
        let (entries, truncated) = walk(&root, &root, options.max_entries);
        let mut index = Self::empty(root, options.max_entries);
        index.truncated = truncated;
        index.extend(entries);
        index
    }

    /// An index over the given entries without touching the disk; `root` is only what
    /// [`FileIndex::rescan`] walks. Later duplicates of a path replace earlier ones, and entries past
    /// `max_entries` are dropped with [`FileIndex::truncated`] set.
    pub fn from_entries(
        root: impl Into<PathBuf>,
        entries: impl IntoIterator<Item = FileEntry>,
        max_entries: usize,
    ) -> Self {
        let mut index = Self::empty(root.into(), max_entries);
        for entry in entries {
            if !index.insert_entry(entry) {
                break;
            }
        }
        index
    }

    fn empty(root: PathBuf, max_entries: usize) -> Self {
        Self {
            root,
            entries: Vec::new(),
            positions: HashMap::new(),
            max_entries,
            truncated: false,
        }
    }

    fn extend(&mut self, entries: Vec<FileEntry>) {
        for entry in entries {
            if !self.insert_entry(entry) {
                break;
            }
        }
    }

    /// Inserts or replaces; false (and `truncated` set) when a new path would exceed the cap.
    fn insert_entry(&mut self, entry: FileEntry) -> bool {
        if let Some(&at) = self.positions.get(&entry.path) {
            self.entries[at] = entry;
            return true;
        }
        if self.entries.len() >= self.max_entries {
            self.truncated = true;
            return false;
        }
        self.positions
            .insert(entry.path.clone(), self.entries.len());
        self.entries.push(entry);
        true
    }

    /// The folder this index covers.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Every entry, in no particular order after in-place edits.
    pub fn entries(&self) -> &[FileEntry] {
        &self.entries
    }

    /// How many entries are indexed.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when nothing is indexed.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// True when the walk or an insert hit the entry cap, so some paths are missing.
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// Whether `path` (relative, `/`-separated) is indexed.
    pub fn contains(&self, path: &str) -> bool {
        self.positions.contains_key(path)
    }

    /// Adds or replaces one entry. Returns false when the cap stopped it.
    pub fn insert(&mut self, path: impl Into<String>, kind: FileKind) -> bool {
        self.insert_entry(FileEntry::new(path, kind))
    }

    /// Removes one entry (not its children). Returns whether it was there.
    pub fn remove(&mut self, path: &str) -> bool {
        let Some(at) = self.positions.remove(path) else {
            return false;
        };
        self.entries.swap_remove(at);
        if let Some(moved) = self.entries.get(at) {
            self.positions.insert(moved.path.clone(), at);
        }
        true
    }

    /// Removes `dir` and everything under it. Returns how many entries went.
    pub fn remove_subtree(&mut self, dir: &str) -> usize {
        let dir = dir.trim_matches('/');
        let prefix = format!("{dir}/");
        let doomed: Vec<String> = self
            .entries
            .iter()
            .filter(|e| e.path == dir || e.path.starts_with(&prefix))
            .map(|e| e.path.clone())
            .collect();
        for path in &doomed {
            self.remove(path);
        }
        doomed.len()
    }

    /// Forgets `dir` (relative, `/`-separated; empty for the whole root) and walks it again, picking up
    /// what is on disk now. Ignore rules from the root and its parents still apply. The directory itself
    /// is re-listed when it exists, so rescan a directory that is not ignored.
    ///
    /// The walk runs inside `&mut self`. A caller that shares the index behind a lock walks first with
    /// [`FileIndex::walk_subtree`] and applies the result with [`FileIndex::replace_subtree`].
    pub fn rescan(&mut self, dir: &str) {
        let (entries, truncated) = self.walk_subtree(dir);
        self.replace_subtree(dir, entries, truncated);
    }

    /// Walks `dir` (relative; empty for the whole root) as [`FileIndex::rescan`] would, without touching
    /// the index, returning the entries found and whether the entry cap cut the walk short.
    pub fn walk_subtree(&self, dir: &str) -> (Vec<FileEntry>, bool) {
        walk_dir(&self.root, dir, self.max_entries)
    }

    /// Replaces `dir` and everything under it (the whole index when `dir` is empty) with `entries`, as
    /// returned by [`FileIndex::walk_subtree`]. `truncated` is the walk's flag; entries that do not fit
    /// under the cap are dropped and set [`FileIndex::truncated`].
    pub fn replace_subtree(&mut self, dir: &str, entries: Vec<FileEntry>, truncated: bool) {
        let dir = dir.trim_matches('/');
        if dir.is_empty() {
            self.entries.clear();
            self.positions.clear();
            self.truncated = false;
        } else {
            self.remove_subtree(dir);
        }
        self.truncated |= truncated;
        self.extend(entries);
    }

    /// Fuzzy-matches `query` against every path and returns the best `limit`.
    ///
    /// The query uses nucleo's pattern syntax with smart case (an uppercase letter makes it
    /// case-sensitive) and normalisation. Results are ordered by score, then basename hits (every
    /// matched char in the last path segment), then shallower paths, then lexically.
    ///
    /// An empty or whitespace query lists the top-level entries instead: directories first, then
    /// alphabetical.
    pub fn search(&self, query: &str, limit: usize) -> Vec<FileMatch> {
        if limit == 0 {
            return Vec::new();
        }
        if query.trim().is_empty() {
            return self.top_level(limit);
        }
        let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
        let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
        let mut buf = Vec::new();

        let mut scored: Vec<(u32, usize)> = Vec::new();
        for (at, entry) in self.entries.iter().enumerate() {
            let haystack = Utf32Str::new(&entry.path, &mut buf);
            if let Some(score) = pattern.score(haystack, &mut matcher) {
                scored.push((score, at));
            }
        }
        if scored.is_empty() {
            return Vec::new();
        }

        // Keep everything that ties the limit-th score, so the tie-breaks below see all contenders.
        if scored.len() > limit {
            scored.select_nth_unstable_by(limit - 1, |a, b| b.0.cmp(&a.0));
            let cutoff = scored[limit - 1].0;
            scored.retain(|&(score, _)| score >= cutoff);
        }

        let mut ranked: Vec<(FileMatch, bool, usize)> = scored
            .into_iter()
            .map(|(score, at)| {
                let entry = &self.entries[at];
                let mut indices = Vec::new();
                let haystack = Utf32Str::new(&entry.path, &mut buf);
                // The score came from this same pattern and haystack, so indices cannot fail.
                pattern.indices(haystack, &mut matcher, &mut indices);
                indices.sort_unstable();
                indices.dedup();
                let basename = in_basename(&entry.path, &indices);
                let depth = entry.path.matches('/').count();
                let found = FileMatch {
                    path: entry.path.clone(),
                    kind: entry.kind,
                    score,
                    indices,
                };
                (found, basename, depth)
            })
            .collect();
        ranked.sort_by(|(a, a_base, a_depth), (b, b_base, b_depth)| {
            b.score
                .cmp(&a.score)
                .then(b_base.cmp(a_base))
                .then(a_depth.cmp(b_depth))
                .then_with(|| a.path.cmp(&b.path))
        });
        ranked.truncate(limit);
        ranked.into_iter().map(|(found, _, _)| found).collect()
    }

    fn top_level(&self, limit: usize) -> Vec<FileMatch> {
        let mut top: Vec<&FileEntry> = self
            .entries
            .iter()
            .filter(|e| !e.path.contains('/'))
            .collect();
        top.sort_by(|a, b| {
            b.kind
                .cmp(&a.kind)
                .then_with(|| a.path.to_lowercase().cmp(&b.path.to_lowercase()))
                .then_with(|| a.path.cmp(&b.path))
        });
        top.into_iter()
            .take(limit)
            .map(|e| FileMatch {
                path: e.path.clone(),
                kind: e.kind,
                score: 0,
                indices: Vec::new(),
            })
            .collect()
    }
}

/// Whether every matched char is in the last path segment.
fn in_basename(path: &str, indices: &[u32]) -> bool {
    let Some(first) = indices.first() else {
        return false;
    };
    let last_slash = path
        .chars()
        .enumerate()
        .filter(|&(_, c)| c == '/')
        .map(|(i, _)| i)
        .last();
    match last_slash {
        Some(slash) => *first as usize > slash,
        None => true,
    }
}

/// Walks `dir` (relative to `root`; empty for the root itself) with a cap of `max`.
pub(crate) fn walk_dir(root: &Path, dir: &str, max: usize) -> (Vec<FileEntry>, bool) {
    let dir = dir.trim_matches('/');
    let start = if dir.is_empty() {
        root.to_path_buf()
    } else {
        root.join(dir)
    };
    walk(root, &start, max)
}

/// Walks `start` (the root or a directory under it) and returns entries relative to `root`, sorted by
/// path, plus whether the cap of `max` cut it short. The root itself is never listed.
fn walk(root: &Path, start: &Path, max: usize) -> (Vec<FileEntry>, bool) {
    let (tx, rx) = mpsc::channel::<FileEntry>();
    let truncated = walk_stream(root, start, max, &AtomicBool::new(false), tx);
    let mut entries: Vec<FileEntry> = rx.into_iter().collect();
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    (entries, truncated)
}

/// The parallel walk behind [`walk`]: sends each entry to `tx` as it is found and returns whether the
/// cap of `max` cut it short. Setting `stop` ends the walk early. Blocks until the walk is over, so a
/// caller that wants entries as they arrive drains the receiver from another thread.
fn walk_stream(
    root: &Path,
    start: &Path,
    max: usize,
    stop: &AtomicBool,
    tx: mpsc::Sender<FileEntry>,
) -> bool {
    let mut builder = WalkBuilder::new(start);
    builder
        .hidden(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|e| e.file_name() != ".git");
    let count = AtomicUsize::new(0);
    let truncated = AtomicBool::new(false);
    builder.build_parallel().run(|| {
        let tx = tx.clone();
        let (count, truncated) = (&count, &truncated);
        Box::new(move |result| {
            if stop.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }
            let Ok(entry) = result else {
                return WalkState::Continue;
            };
            let Some(path) = relative(root, entry.path()) else {
                return WalkState::Continue;
            };
            if count.fetch_add(1, Ordering::Relaxed) >= max {
                truncated.store(true, Ordering::Relaxed);
                return WalkState::Quit;
            }
            let kind = if entry.file_type().is_some_and(|t| t.is_dir()) {
                FileKind::Dir
            } else {
                FileKind::File
            };
            // A closed receiver means the caller no longer wants the walk.
            if tx.send(FileEntry { path, kind }).is_err() {
                return WalkState::Quit;
            }
            WalkState::Continue
        })
    });
    truncated.load(Ordering::Relaxed)
}

/// `path` relative to `root`, `/`-separated; `None` for the root itself or a path outside it.
fn relative(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<_> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests;
