//! A one-level watcher: tells a caller when an entry appears in, disappears from or is renamed
//! within a folder (OT plan a2a61f62). It is the same `notify` wrapper and the same hand-rolled
//! debounce as [`crate::WatchedIndex`] (see its module docs for why the debounce is ours), without
//! an index: the caller decides what to do about the change.
//!
//! The folder is watched non-recursively, so a child's own contents never wake it. A caller may
//! add more folders to the same watcher ([`DirWatcher::set_extra`]), each watched one level deep
//! too, on the same thread and callback. Dropping the [`DirWatcher`] stops the watcher and its
//! thread.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher, event::ModifyKind};

use crate::WatchError;

/// Watches one folder (and any extra ones), one level deep, and calls back once per debounced
/// burst of changes.
#[derive(Debug)]
pub struct DirWatcher {
    root: PathBuf,
    watcher: Mutex<RecommendedWatcher>,
    /// Every folder whose own entries count: the root and the extra folders.
    watched: Arc<Mutex<HashSet<PathBuf>>>,
}

impl DirWatcher {
    /// Watches `dir` (canonicalised first) and calls `on_change` on a worker thread after each
    /// burst of entry changes that is followed by `debounce` of quiet. A content or metadata change
    /// to an entry is not a change. A watcher error or an overflow calls `on_change` too: what
    /// changed is unknown, so the caller looks again.
    pub fn start(
        dir: impl AsRef<Path>,
        debounce: Duration,
        on_change: impl Fn() + Send + 'static,
    ) -> Result<Self, WatchError> {
        Self::watch(dir.as_ref(), debounce, false, on_change)
    }

    /// As [`DirWatcher::start`], but a write to one of the folder's files counts as a change too.
    pub fn start_with_contents(
        dir: impl AsRef<Path>,
        debounce: Duration,
        on_change: impl Fn() + Send + 'static,
    ) -> Result<Self, WatchError> {
        Self::watch(dir.as_ref(), debounce, true, on_change)
    }

    fn watch(
        dir: &Path,
        debounce: Duration,
        contents: bool,
        on_change: impl Fn() + Send + 'static,
    ) -> Result<Self, WatchError> {
        let dir = ot_platform::files::canonicalize(dir)?;
        let (tx, rx) = mpsc::channel();
        let mut watcher = notify::recommended_watcher(move |result| {
            // The receiver only goes away when the worker thread has, after the watcher is dropped.
            let _ = tx.send(result);
        })?;
        watcher.watch(&dir, RecursiveMode::NonRecursive)?;
        let watched = Arc::new(Mutex::new(HashSet::from([dir.clone()])));
        let shared = Arc::clone(&watched);
        std::thread::Builder::new()
            .name("dir-watch".into())
            .spawn(move || run(&shared, contents, &rx, debounce, &on_change))
            .map_err(notify::Error::io)?;
        Ok(Self {
            root: dir,
            watcher: Mutex::new(watcher),
            watched,
        })
    }

    /// Make the extra folders exactly `dirs` (beside the root, which always stays): new ones are
    /// watched, ones no longer named are dropped. A folder that cannot be watched (gone already,
    /// or unreadable) is skipped; how many are watched is returned.
    pub fn set_extra(&self, dirs: impl IntoIterator<Item = PathBuf>) -> usize {
        let wanted: HashSet<PathBuf> = dirs
            .into_iter()
            .filter_map(|dir| ot_platform::files::canonicalize(dir).ok())
            .filter(|dir| *dir != self.root)
            .collect();
        let mut watcher = self.watcher.lock().unwrap_or_else(PoisonError::into_inner);
        let mut watched = self.watched.lock().unwrap_or_else(PoisonError::into_inner);
        let stale: Vec<PathBuf> = watched
            .iter()
            .filter(|dir| **dir != self.root && !wanted.contains(*dir))
            .cloned()
            .collect();
        for dir in stale {
            // A folder that went away has already lost its watch.
            let _ = watcher.unwatch(&dir);
            watched.remove(&dir);
        }
        for dir in wanted {
            if !watched.contains(&dir) && watcher.watch(&dir, RecursiveMode::NonRecursive).is_ok() {
                watched.insert(dir);
            }
        }
        watched.len() - 1
    }

    /// How many extra folders are watched beside the root.
    pub fn extra_count(&self) -> usize {
        self.watched
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
            - 1
    }
}

/// Whether an event is an entry appearing, going away or moving (or unknowable) in one of the
/// watched folders.
/// With `contents`, a write to one counts as well.
fn is_change(
    watched: &Mutex<HashSet<PathBuf>>,
    contents: bool,
    result: &notify::Result<Event>,
) -> bool {
    let Ok(event) = result else {
        return true;
    };
    if event.need_rescan() {
        return true;
    }
    let ignored = match event.kind {
        EventKind::Access(_) => true,
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_)) => !contents,
        _ => false,
    };
    if ignored {
        return false;
    }
    if event.paths.is_empty() {
        return true;
    }
    // Some platforms report deeper paths too (FSEvents is recursive underneath): only the
    // watched folders' own entries count.
    let watched = watched.lock().unwrap_or_else(PoisonError::into_inner);
    event
        .paths
        .iter()
        .any(|path| path.parent().is_some_and(|parent| watched.contains(parent)))
}

/// The debounce loop of `WatchedIndex::run` (`watch.rs`), kept as a copy on purpose: that one closes
/// its window a fixed `debounce` after the first event and hands over the events, while this one
/// restarts the window on every event (a clone writing its folder is one call) and only keeps
/// whether any event was an entry change. A shared loop would need a mode flag for that, which is
/// longer than the loop.
fn run(
    watched: &Mutex<HashSet<PathBuf>>,
    contents: bool,
    rx: &mpsc::Receiver<notify::Result<Event>>,
    debounce: Duration,
    on_change: &dyn Fn(),
) {
    while let Ok(first) = rx.recv() {
        let mut changed = is_change(watched, contents, &first);
        let mut closed = false;
        // The window restarts on every event, so a burst (a clone writing its folder) is one call.
        let mut deadline = Instant::now() + debounce;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(next) => {
                    changed |= is_change(watched, contents, &next);
                    deadline = Instant::now() + debounce;
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => {
                    closed = true;
                    break;
                }
            }
        }
        if closed {
            break;
        }
        if changed {
            on_change();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn wait_for(count: &AtomicUsize, at_least: usize) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if count.load(Ordering::SeqCst) >= at_least {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }

    #[test]
    fn a_child_appearing_and_going_each_call_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let _watcher = DirWatcher::start(dir.path(), Duration::from_millis(50), move || {
            seen.fetch_add(1, Ordering::SeqCst);
        })
        .expect("watch");
        std::fs::create_dir(dir.path().join("child")).expect("mkdir");
        assert!(wait_for(&calls, 1), "no call for a new child");
        let after_create = calls.load(Ordering::SeqCst);
        std::fs::remove_dir(dir.path().join("child")).expect("rmdir");
        assert!(
            wait_for(&calls, after_create + 1),
            "no call for a removed child"
        );
    }

    #[test]
    fn a_write_in_place_calls_back_only_when_contents_count() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.json");
        std::fs::write(&file, "one").expect("write");
        // Let the event of making the file settle first.
        std::thread::sleep(Duration::from_millis(300));
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let _watcher =
            DirWatcher::start_with_contents(dir.path(), Duration::from_millis(50), move || {
                seen.fetch_add(1, Ordering::SeqCst);
            })
            .expect("watch");
        std::thread::sleep(Duration::from_millis(300));
        let before = calls.load(Ordering::SeqCst);
        std::fs::write(&file, "another").expect("write");
        assert!(wait_for(&calls, before + 1), "no call for a write");
    }

    #[test]
    fn an_extra_folder_calls_back_until_it_is_dropped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let group = dir.path().join("group");
        std::fs::create_dir(&group).expect("mkdir");
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let watcher = DirWatcher::start(dir.path(), Duration::from_millis(50), move || {
            seen.fetch_add(1, Ordering::SeqCst);
        })
        .expect("watch");
        assert_eq!(
            watcher.set_extra([group.clone(), dir.path().join("gone")]),
            1
        );
        // Let any event from making `group` settle first.
        std::thread::sleep(Duration::from_millis(300));
        let before = calls.load(Ordering::SeqCst);
        std::fs::create_dir(group.join("repo")).expect("mkdir");
        assert!(wait_for(&calls, before + 1), "no call for a nested child");
        assert_eq!(watcher.set_extra([]), 0);
    }
}
