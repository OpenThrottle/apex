//! Keeps a [`FileIndex`] current with a filesystem watcher.
//!
//! A [`WatchedIndex`] owns an index behind an `Arc<RwLock<_>>` and a `notify` watcher (FSEvents on
//! macOS) whose raw events a worker thread gathers into short batches. The debounce is ours rather than
//! `notify-debouncer-full`'s: that crate drops the source of a rename when FSEvents has also flagged the
//! path as created, and the index needs every touched path.
//!
//! Each batch of events is resolved by looking at the disk: a path that exists is
//! inserted (a directory is rescanned, so a moved-in folder brings its contents), a path that is gone is
//! removed with everything under it. That covers renames in both directions without trusting how coarse
//! the platform's event is. Dropping the `WatchedIndex` stops the watcher.
//!
//! Ignore rules are applied before the index is touched: an event under an ignored path (`target/`,
//! `node_modules/`) costs a few cached matcher lookups and nothing else. A changed ignore file rescans
//! the directory that holds it; an overflow or a watcher error rebuilds the whole index.

use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, PoisonError, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher, event::ModifyKind};

use crate::{BuildOptions, FileEntry, FileIndex, FileKind, FileMatch};

/// How many entries the first scan inserts per write lock, so a search never waits long behind it.
const SCAN_CHUNK: usize = 2_000;

/// Called after each chunk the first scan publishes. Tests use it to slow a scan down.
pub type ScanHook = Arc<dyn Fn() + Send + Sync>;

/// How long events are held back to be batched, unless the caller picks another.
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(200);

/// Why a watcher could not start.
pub type WatchError = notify::Error;

/// A [`FileIndex`] kept current by a filesystem watcher. Dropping it stops the watcher, and ends a first
/// scan that is still running.
pub struct WatchedIndex {
    index: Arc<RwLock<FileIndex>>,
    status: Arc<Status>,
    _watcher: RecommendedWatcher,
}

/// Whether the first scan is still going, and the signal to abandon it.
struct Status {
    indexing: Mutex<bool>,
    finished: Condvar,
    cancel: AtomicBool,
}

impl Status {
    fn finish(&self) {
        *self.indexing.lock().unwrap_or_else(PoisonError::into_inner) = false;
        self.finished.notify_all();
    }
}

impl Drop for WatchedIndex {
    fn drop(&mut self) {
        self.status.cancel.store(true, Ordering::Relaxed);
    }
}

impl WatchedIndex {
    /// Indexes and watches `root` with the default cap and [`DEFAULT_DEBOUNCE`], returning once the
    /// first scan is done.
    pub fn start(root: impl AsRef<Path>) -> Result<Self, WatchError> {
        Self::start_with(root, BuildOptions::default(), DEFAULT_DEBOUNCE)
    }

    /// [`WatchedIndex::start`] with build options and a debounce window; returns once the first scan is
    /// done. See [`WatchedIndex::start_background`] for how the scan runs.
    pub fn start_with(
        root: impl AsRef<Path>,
        options: BuildOptions,
        debounce: Duration,
    ) -> Result<Self, WatchError> {
        let started = Self::start_background(root, options, debounce, None)?;
        started.wait_ready(None);
        Ok(started)
    }

    /// Watches `root` and scans it on a background thread, returning at once with an empty index.
    ///
    /// The root is canonicalised first (on macOS a temp dir under `/var` reports events under
    /// `/private/var`). The watcher is attached before the scan starts and the scan inserts its entries
    /// into the shared index in chunks, so [`WatchedIndex::search`] answers from a partial index while
    /// [`WatchedIndex::is_indexing`] is true. Events that arrive during the scan are held, then applied
    /// against the disk once it is done, so a change the scan raced with is never lost. `hook` runs after
    /// each chunk.
    pub fn start_background(
        root: impl AsRef<Path>,
        options: BuildOptions,
        debounce: Duration,
        hook: Option<ScanHook>,
    ) -> Result<Self, WatchError> {
        Self::start_inner(root, options, debounce, hook, None)
    }

    /// [`WatchedIndex::start_background`] with a hook that runs after each subtree rescan's walk.
    #[cfg(test)]
    pub(crate) fn start_with_walk_hook(
        root: impl AsRef<Path>,
        options: BuildOptions,
        debounce: Duration,
        walk_hook: ScanHook,
    ) -> Result<Self, WatchError> {
        Self::start_inner(root, options, debounce, None, Some(walk_hook))
    }

    fn start_inner(
        root: impl AsRef<Path>,
        options: BuildOptions,
        debounce: Duration,
        hook: Option<ScanHook>,
        walk_hook: Option<ScanHook>,
    ) -> Result<Self, WatchError> {
        let root = ot_platform::files::canonicalize(root.as_ref())?;
        let index = Arc::new(RwLock::new(FileIndex::from_entries(
            root.clone(),
            [],
            options.max_entries,
        )));
        let status = Arc::new(Status {
            indexing: Mutex::new(true),
            finished: Condvar::new(),
            cancel: AtomicBool::new(false),
        });
        let worker = Arc::new(Worker {
            index: Arc::clone(&index),
            rules: Mutex::new(IgnoreRules::new(root.clone())),
            root: root.clone(),
            options,
            status: Arc::clone(&status),
            hook,
            walk_hook,
        });
        let (tx, rx) = mpsc::channel();
        let mut watcher = notify::recommended_watcher(move |result| {
            // The receiver only goes away when the worker thread has, after the watcher is dropped.
            let _ = tx.send(result);
        })?;
        watcher.watch(&root, RecursiveMode::Recursive)?;
        let handler = Arc::clone(&worker);
        std::thread::Builder::new()
            .name("file-index-watch".into())
            .spawn(move || {
                handler.initial_scan();
                handler.run(&rx, debounce);
            })
            .map_err(notify::Error::io)?;
        Ok(Self {
            index,
            status,
            _watcher: watcher,
        })
    }

    /// Whether the first scan is still running, so the index may be missing entries.
    pub fn is_indexing(&self) -> bool {
        *self
            .status
            .indexing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the first scan, up to `timeout` (`None` waits as long as it takes). True when the scan
    /// is done.
    pub fn wait_ready(&self, timeout: Option<Duration>) -> bool {
        let guard = self
            .status
            .indexing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match timeout {
            None => {
                let guard = self
                    .status
                    .finished
                    .wait_while(guard, |indexing| *indexing)
                    .unwrap_or_else(PoisonError::into_inner);
                !*guard
            }
            Some(timeout) => {
                let (guard, _) = self
                    .status
                    .finished
                    .wait_timeout_while(guard, timeout, |indexing| *indexing)
                    .unwrap_or_else(PoisonError::into_inner);
                !*guard
            }
        }
    }

    /// The shared index, for a caller that wants to hold it across threads.
    pub fn index(&self) -> Arc<RwLock<FileIndex>> {
        Arc::clone(&self.index)
    }

    /// A read lock on the index.
    pub fn read(&self) -> RwLockReadGuard<'_, FileIndex> {
        self.index.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// [`FileIndex::search`] on the current contents.
    pub fn search(&self, query: &str, limit: usize) -> Vec<FileMatch> {
        self.read().search(query, limit)
    }
}

impl std::fmt::Debug for WatchedIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchedIndex")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

/// What the debouncer thread owns.
struct Worker {
    index: Arc<RwLock<FileIndex>>,
    rules: Mutex<IgnoreRules>,
    root: PathBuf,
    options: BuildOptions,
    status: Arc<Status>,
    hook: Option<ScanHook>,
    /// Called after a subtree rescan's walk, before its result is applied, with no lock held. Tests
    /// use it to hold a rescan open.
    walk_hook: Option<ScanHook>,
}

impl Worker {
    /// Walks the root once, publishing entries to the shared index in chunks as the walk finds them.
    fn initial_scan(&self) {
        let (tx, rx) = mpsc::channel::<FileEntry>();
        let walked_truncated = std::thread::scope(|scope| {
            let walker = scope.spawn(|| {
                crate::walk_stream(
                    &self.root,
                    &self.root,
                    self.options.max_entries,
                    &self.status.cancel,
                    tx,
                )
            });
            let mut chunk = Vec::with_capacity(SCAN_CHUNK);
            while let Ok(entry) = rx.recv() {
                chunk.push(entry);
                if chunk.len() >= SCAN_CHUNK {
                    self.publish(&mut chunk);
                }
            }
            self.publish(&mut chunk);
            walker.join().unwrap_or(false)
        });
        if walked_truncated {
            self.index
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .truncated = true;
        }
        self.status.finish();
    }

    fn publish(&self, chunk: &mut Vec<FileEntry>) {
        if chunk.is_empty() {
            return;
        }
        {
            let mut index = self.index.write().unwrap_or_else(PoisonError::into_inner);
            for entry in chunk.drain(..) {
                index.insert_entry(entry);
            }
        }
        if let Some(hook) = &self.hook {
            hook();
        }
    }

    /// Gathers events into batches of `debounce` and applies each, until the watcher is dropped.
    fn run(&self, rx: &mpsc::Receiver<notify::Result<Event>>, debounce: Duration) {
        while let Ok(first) = rx.recv() {
            if self.status.cancel.load(Ordering::Relaxed) {
                break;
            }
            let mut batch = vec![first];
            let deadline = Instant::now() + debounce;
            let mut closed = false;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                match rx.recv_timeout(left) {
                    Ok(next) => batch.push(next),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => {
                        closed = true;
                        break;
                    }
                }
            }
            self.handle(batch);
            if closed {
                break;
            }
        }
    }

    fn handle(&self, batch: Vec<notify::Result<Event>>) {
        let mut paths = BTreeSet::new();
        for result in batch {
            // The watcher lost its footing (overflow, a dropped watch): what changed is unknown.
            let Ok(event) = result else {
                return self.rebuild();
            };
            if event.need_rescan() {
                return self.rebuild();
            }
            let content_only = matches!(
                event.kind,
                EventKind::Access(_)
                    | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_))
            );
            for path in event.paths {
                // A content edit changes nothing in the index, unless it edits an ignore file.
                if !content_only || ignore_file_dir(&self.root, &path).is_some() {
                    paths.insert(path);
                }
            }
        }
        if !paths.is_empty() {
            self.apply(&paths);
        }
    }

    fn rebuild(&self) {
        self.rules
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let fresh = FileIndex::build_with(self.root.clone(), self.options);
        *self.index.write().unwrap_or_else(PoisonError::into_inner) = fresh;
    }

    /// Walks `dir` with no lock held, then swaps the result in under a short write lock, so a search
    /// never waits on the disk.
    fn rescan(&self, dir: &str) {
        let (entries, truncated) = crate::walk_dir(&self.root, dir, self.options.max_entries);
        if let Some(hook) = &self.walk_hook {
            hook();
        }
        self.index
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .replace_subtree(dir, entries, truncated);
    }

    /// Resolves each path against the disk and edits the index in place.
    fn apply(&self, paths: &BTreeSet<PathBuf>) {
        let mut rules = self.rules.lock().unwrap_or_else(PoisonError::into_inner);

        // Ignore files first, so the rest of the batch is judged by the new rules.
        let mut rescans = BTreeSet::new();
        for path in paths {
            if let Some(dir) = ignore_file_dir(&self.root, path) {
                rules.clear();
                rescans.insert(dir);
            }
        }
        for dir in &rescans {
            let absolute = self.root.join(dir);
            if dir.is_empty() || (absolute.is_dir() && !rules.is_ignored(&absolute, true)) {
                self.rescan(dir);
            } else {
                self.index
                    .write()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove_subtree(dir);
            }
        }

        for path in paths {
            let Some(rel) = relative(&self.root, path) else {
                continue;
            };
            if has_git_component(&rel) || rules.ancestors_ignored(path) {
                continue;
            }
            let rel = to_slashes(&rel);
            match std::fs::symlink_metadata(path) {
                Err(_) => {
                    self.index
                        .write()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove_subtree(&rel);
                }
                Ok(meta) => {
                    let is_dir = meta.is_dir();
                    if rules.is_ignored(path, is_dir) {
                        continue;
                    }
                    if is_dir {
                        self.rescan(&rel);
                        self.index
                            .write()
                            .unwrap_or_else(PoisonError::into_inner)
                            .insert(rel, FileKind::Dir);
                    } else {
                        self.index
                            .write()
                            .unwrap_or_else(PoisonError::into_inner)
                            .insert(rel, FileKind::File);
                    }
                }
            }
        }
    }
}

/// For an ignore file, the directory (relative to `root`, `/`-separated, empty for the root) whose
/// subtree its rules govern; `None` for any other path.
fn ignore_file_dir(root: &Path, path: &Path) -> Option<String> {
    let rel = relative(root, path)?;
    let parts: Vec<&str> = rel.iter().filter_map(|p| p.to_str()).collect();
    match parts.as_slice() {
        [".git", "info", "exclude"] => Some(String::new()),
        [dirs @ .., ".gitignore" | ".ignore"] if !dirs.contains(&".git") => Some(dirs.join("/")),
        _ => None,
    }
}

fn relative(root: &Path, path: &Path) -> Option<PathBuf> {
    let rel = path.strip_prefix(root).ok()?;
    (!rel.as_os_str().is_empty()).then(|| rel.to_path_buf())
}

/// `.git/` is never indexed, at any depth (the walk drops a nested one too); `.git/info/exclude` only
/// matters as an ignore file, handled before this check.
fn has_git_component(rel: &Path) -> bool {
    rel.components().any(|c| c.as_os_str() == ".git")
}

fn to_slashes(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// The ignore rules a walk would apply, built lazily and cached per directory.
struct IgnoreRules {
    root: PathBuf,
    global: Gitignore,
    /// Rules found in each directory (`None` when it has no ignore file).
    dirs: HashMap<PathBuf, Option<Arc<Gitignore>>>,
}

impl IgnoreRules {
    fn new(root: PathBuf) -> Self {
        let (global, _) = Gitignore::global();
        Self {
            root,
            global,
            dirs: HashMap::new(),
        }
    }

    fn clear(&mut self) {
        self.dirs.clear();
    }

    /// The rules written in `dir`: `.git/info/exclude` (root only), `.gitignore`, then `.ignore`,
    /// later files winning.
    fn dir_rules(&mut self, dir: &Path) -> Option<Arc<Gitignore>> {
        if let Some(found) = self.dirs.get(dir) {
            return found.clone();
        }
        let mut builder = GitignoreBuilder::new(dir);
        let mut candidates = Vec::new();
        if dir == self.root {
            candidates.push(dir.join(".git").join("info").join("exclude"));
        }
        candidates.push(dir.join(".gitignore"));
        candidates.push(dir.join(".ignore"));
        let mut any = false;
        for file in candidates.iter().filter(|f| f.is_file()) {
            any = true;
            // A line that fails to parse is skipped, as the walk does.
            let _ = builder.add(file);
        }
        let rules = if any {
            builder.build().ok().map(Arc::new)
        } else {
            None
        };
        self.dirs.insert(dir.to_path_buf(), rules.clone());
        rules
    }

    /// Whether any directory above `path` (inside the root) is ignored.
    fn ancestors_ignored(&mut self, path: &Path) -> bool {
        let Some(parent) = path.parent() else {
            return false;
        };
        parent != self.root && parent.starts_with(&self.root) && self.is_ignored(parent, true)
    }

    /// Whether `path` is ignored, itself or through an ignored directory above it.
    fn is_ignored(&mut self, path: &Path, is_dir: bool) -> bool {
        let Ok(rel) = path.strip_prefix(&self.root) else {
            return true;
        };
        let parts: Vec<&std::ffi::OsStr> = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(name) => Some(name),
                _ => None,
            })
            .collect();
        let mut chain: Vec<Arc<Gitignore>> = Vec::new();
        let mut current = self.root.clone();
        if let Some(rules) = self.dir_rules(&current.clone()) {
            chain.push(rules);
        }
        for (i, name) in parts.iter().enumerate() {
            current.push(name);
            let dir = i + 1 < parts.len() || is_dir;
            if self.matches(&chain, &current, dir) {
                return true;
            }
            if i + 1 < parts.len()
                && let Some(rules) = self.dir_rules(&current.clone())
            {
                chain.push(rules);
            }
        }
        false
    }

    /// Deepest ignore file first, then the global excludes; the first rule that speaks decides.
    fn matches(&self, chain: &[Arc<Gitignore>], path: &Path, is_dir: bool) -> bool {
        for rules in chain.iter().rev() {
            match rules.matched(path, is_dir) {
                Match::Ignore(_) => return true,
                Match::Whitelist(_) => return false,
                Match::None => {}
            }
        }
        self.global.matched(path, is_dir).is_ignore()
    }
}
