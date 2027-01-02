//! One shared [`WatchedIndex`] per folder, built on first use and dropped when idle.
//!
//! The registry is keyed by canonical root path, so two checkouts that reach the same folder share an
//! index. A root's index is built lazily by the first query that names it; concurrent first queries
//! share that one scan (a [`OnceLock`] per root). A query waits up to [`RegistryConfig::wait`] for a
//! scan that is still running and then answers from the partial index with
//! [`SearchOutcome::indexing`] set.
//!
//! An index idle for [`RegistryConfig::ttl`] is evicted, which drops its [`WatchedIndex`] and with it
//! the watcher. Eviction runs on every query and from [`IndexRegistry::sweep`], which a daemon calls on a
//! timer so an index nobody asks for again is still released.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::{BuildOptions, DEFAULT_DEBOUNCE, FileMatch, ScanHook, WatchedIndex};

/// How long an index may sit unused before it is evicted.
pub const DEFAULT_TTL: Duration = Duration::from_secs(15 * 60);

/// How long a query waits for a first scan before answering from a partial index.
pub const DEFAULT_WAIT: Duration = Duration::from_millis(150);

/// Why a query could not be answered.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    /// The root does not exist or cannot be read.
    #[error("cannot read {path}: {source}")]
    Root {
        /// The root as given.
        path: PathBuf,
        /// What the filesystem said.
        source: std::io::Error,
    },
    /// The filesystem watcher could not start.
    #[error("cannot watch {path}: {message}")]
    Watch {
        /// The canonical root.
        path: PathBuf,
        /// What the watcher said.
        message: String,
    },
}

/// How a registry builds and evicts indexes.
#[derive(Clone)]
pub struct RegistryConfig {
    /// Idle time before an index is evicted.
    pub ttl: Duration,
    /// How long a query waits for a running first scan.
    pub wait: Duration,
    /// The watcher's debounce window.
    pub debounce: Duration,
    /// Build options for every index.
    pub options: BuildOptions,
    /// Called after each chunk a first scan publishes; tests use it to slow a scan down.
    pub scan_hook: Option<ScanHook>,
}

impl Default for RegistryConfig {
    fn default() -> Self {
        Self {
            ttl: DEFAULT_TTL,
            wait: DEFAULT_WAIT,
            debounce: DEFAULT_DEBOUNCE,
            options: BuildOptions::default(),
            scan_hook: None,
        }
    }
}

impl std::fmt::Debug for RegistryConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistryConfig")
            .field("ttl", &self.ttl)
            .field("wait", &self.wait)
            .field("debounce", &self.debounce)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

/// One query's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchOutcome {
    /// The best matches first, at most the limit asked for.
    pub matches: Vec<FileMatch>,
    /// The index hit its entry cap, so some paths are missing.
    pub truncated: bool,
    /// The first scan was still running, so `matches` may be incomplete.
    pub indexing: bool,
}

struct Slot {
    watched: OnceLock<Result<Arc<WatchedIndex>, String>>,
    last_used: Mutex<Instant>,
}

/// Lazily built, idle-evicted [`WatchedIndex`]es keyed by canonical root. Cheap to clone; clones share
/// the same indexes.
#[derive(Clone, Debug)]
pub struct IndexRegistry {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    config: RegistryConfig,
    slots: Mutex<HashMap<PathBuf, Arc<Slot>>>,
}

impl std::fmt::Debug for Slot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Slot").finish_non_exhaustive()
    }
}

impl Default for IndexRegistry {
    fn default() -> Self {
        Self::new(RegistryConfig::default())
    }
}

impl IndexRegistry {
    /// An empty registry.
    pub fn new(config: RegistryConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                slots: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Fuzzy-searches the folder at `root`, building its index first if no query has yet.
    ///
    /// Blocking: waits up to [`RegistryConfig::wait`] on a running scan, and the first query for a root
    /// also pays for starting its watcher. Call it from a blocking thread.
    pub fn search(
        &self,
        root: &Path,
        query: &str,
        limit: usize,
    ) -> Result<SearchOutcome, RegistryError> {
        self.sweep();
        let canonical =
            ot_platform::files::canonicalize(root).map_err(|source| RegistryError::Root {
                path: root.to_owned(),
                source,
            })?;
        let slot = self.slot(&canonical);
        let config = &self.inner.config;
        let started = slot.watched.get_or_init(|| {
            WatchedIndex::start_background(
                &canonical,
                config.options,
                config.debounce,
                config.scan_hook.clone(),
            )
            .map(Arc::new)
            .map_err(|source| source.to_string())
        });
        let watched = match started {
            Ok(watched) => Arc::clone(watched),
            Err(message) => {
                // Forget the failure so a later query tries again.
                self.forget(&canonical, &slot);
                return Err(RegistryError::Watch {
                    path: canonical,
                    message: message.clone(),
                });
            }
        };
        watched.wait_ready(Some(config.wait));
        // Read before searching: a scan that ends in between only makes this conservative.
        let indexing = watched.is_indexing();
        let guard = watched.read();
        Ok(SearchOutcome {
            matches: guard.search(query, limit),
            truncated: guard.truncated(),
            indexing,
        })
    }

    /// Evicts every index idle for longer than the TTL, stopping its watcher. Returns how many went.
    pub fn sweep(&self) -> usize {
        let ttl = self.inner.config.ttl;
        let now = Instant::now();
        // Collect the evicted slots under the lock and drop them after releasing it: dropping a
        // watched index joins its watcher thread, which must not block other queries.
        let evicted: Vec<Arc<Slot>> = {
            let mut slots = self.lock();
            let expired: Vec<PathBuf> = slots
                .iter()
                .filter(|(_, slot)| {
                    let last = *slot
                        .last_used
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    now.saturating_duration_since(last) >= ttl
                })
                .map(|(root, _)| root.clone())
                .collect();
            expired
                .iter()
                .filter_map(|root| slots.remove(root))
                .collect()
        };
        evicted.len()
    }

    /// How many roots currently hold an index.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// True when no root holds an index.
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// Whether `root` currently holds an index.
    pub fn contains(&self, root: &Path) -> bool {
        ot_platform::files::canonicalize(root)
            .is_ok_and(|canonical| self.lock().contains_key(&canonical))
    }

    /// The slot for `root`, created if needed, marked used now.
    fn slot(&self, root: &Path) -> Arc<Slot> {
        let slot = Arc::clone(self.lock().entry(root.to_owned()).or_insert_with(|| {
            Arc::new(Slot {
                watched: OnceLock::new(),
                last_used: Mutex::new(Instant::now()),
            })
        }));
        *slot
            .last_used
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Instant::now();
        slot
    }

    /// Drops `slot` from the map if it is still the one stored for `root`.
    fn forget(&self, root: &Path, slot: &Arc<Slot>) {
        let mut slots = self.lock();
        if slots
            .get(root)
            .is_some_and(|stored| Arc::ptr_eq(stored, slot))
        {
            slots.remove(root);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, Arc<Slot>>> {
        self.inner
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    const DEADLINE: Duration = Duration::from_secs(20);

    fn tree(root: &Path, files: usize) {
        for i in 0..files {
            let dir = root.join(format!("d{}", i % 10));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("file{i}.txt")), "x").unwrap();
        }
    }

    fn poll(what: &str, mut check: impl FnMut() -> bool) {
        let end = Instant::now() + DEADLINE;
        while !check() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn config() -> RegistryConfig {
        RegistryConfig {
            wait: Duration::from_secs(10),
            debounce: Duration::from_millis(30),
            ..RegistryConfig::default()
        }
    }

    #[test]
    fn concurrent_first_queries_share_one_scan() {
        let dir = tempfile::tempdir().unwrap();
        tree(dir.path(), 60);
        let scans = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&scans);
        let registry = IndexRegistry::new(RegistryConfig {
            scan_hook: Some(Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            })),
            ..config()
        });
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| registry.search(dir.path(), "file1", 5).unwrap()))
                .collect();
            for handle in handles {
                let outcome = handle.join().unwrap();
                assert!(!outcome.indexing);
                assert!(!outcome.matches.is_empty());
            }
        });
        // Sixty entries are one chunk, so one publish means one scan.
        assert_eq!(scans.load(Ordering::SeqCst), 1);
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn an_idle_index_is_evicted_and_rebuilt_on_demand() {
        let dir = tempfile::tempdir().unwrap();
        tree(dir.path(), 5);
        let registry = IndexRegistry::new(RegistryConfig {
            ttl: Duration::from_millis(60),
            ..config()
        });
        registry.search(dir.path(), "file", 5).unwrap();
        assert!(registry.contains(dir.path()));
        poll("the idle index to be evicted", || registry.sweep() > 0);
        assert!(registry.is_empty());
        assert!(!registry.contains(dir.path()));
        let again = registry.search(dir.path(), "file", 5).unwrap();
        assert_eq!(again.matches.len(), 5);
        assert!(registry.contains(dir.path()));
    }

    #[test]
    fn a_used_index_is_not_evicted() {
        let dir = tempfile::tempdir().unwrap();
        tree(dir.path(), 3);
        let registry = IndexRegistry::new(RegistryConfig {
            ttl: Duration::from_secs(60),
            ..config()
        });
        registry.search(dir.path(), "file", 5).unwrap();
        assert_eq!(registry.sweep(), 0);
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn a_slow_first_scan_answers_partially_then_completes() {
        let dir = tempfile::tempdir().unwrap();
        tree(dir.path(), 5_000);
        let reached = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let (hook_reached, hook_release) = (Arc::clone(&reached), Arc::clone(&release));
        let registry = IndexRegistry::new(RegistryConfig {
            wait: Duration::from_millis(20),
            scan_hook: Some(Arc::new(move || {
                hook_reached.store(true, Ordering::SeqCst);
                let end = Instant::now() + DEADLINE;
                while !hook_release.load(Ordering::SeqCst) && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(5));
                }
            })),
            ..config()
        });
        // Start the scan, then hold it after its first chunk.
        let first = registry.search(dir.path(), "file", 5).unwrap();
        assert!(first.indexing);
        poll("the first chunk", || reached.load(Ordering::SeqCst));

        let started = Instant::now();
        let partial = registry.search(dir.path(), "file", 5).unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(partial.indexing);
        assert_eq!(partial.matches.len(), 5, "answers from the entries so far");

        release.store(true, Ordering::SeqCst);
        poll("the scan to finish", || {
            let outcome = registry.search(dir.path(), "file4999", 3).unwrap();
            !outcome.indexing
                && outcome
                    .matches
                    .iter()
                    .any(|m| m.path.ends_with("file4999.txt"))
        });
    }

    #[test]
    fn a_change_made_during_the_scan_is_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        tree(dir.path(), 5_000);
        let reached = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let (hook_reached, hook_release) = (Arc::clone(&reached), Arc::clone(&release));
        let registry = IndexRegistry::new(RegistryConfig {
            wait: Duration::from_millis(10),
            scan_hook: Some(Arc::new(move || {
                hook_reached.store(true, Ordering::SeqCst);
                let end = Instant::now() + DEADLINE;
                while !hook_release.load(Ordering::SeqCst) && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(5));
                }
            })),
            ..config()
        });
        registry.search(dir.path(), "x", 1).unwrap();
        poll("the first chunk", || reached.load(Ordering::SeqCst));
        fs::write(dir.path().join("added-mid-scan.rs"), "x").unwrap();
        fs::remove_file(dir.path().join("d0").join("file0.txt")).unwrap();
        release.store(true, Ordering::SeqCst);
        poll("the mid-scan changes to show", || {
            let added = registry.search(dir.path(), "added-mid-scan", 3).unwrap();
            let removed = registry.search(dir.path(), "d0/file0.txt", 3).unwrap();
            !added.indexing
                && added.matches.iter().any(|m| m.path == "added-mid-scan.rs")
                && removed.matches.iter().all(|m| m.path != "d0/file0.txt")
        });
    }

    #[test]
    fn a_missing_root_is_an_error_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let registry = IndexRegistry::new(config());
        let result = registry.search(&dir.path().join("nope"), "x", 5);
        assert!(matches!(result, Err(RegistryError::Root { .. })));
        assert!(registry.is_empty());
    }
}
