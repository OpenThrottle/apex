//! A one-level watcher: tells a caller when an entry appears in, disappears from or is renamed
//! within a folder (OT plan a2a61f62). It is the same `notify` wrapper and the same hand-rolled
//! debounce as [`crate::WatchedIndex`] (see its module docs for why the debounce is ours), without
//! an index: the caller decides what to do about the change.
//!
//! The folder is watched non-recursively, so a child's own contents never wake it. Dropping the
//! [`DirWatcher`] stops the watcher and its thread.

use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher, event::ModifyKind};

use crate::WatchError;

/// Watches one folder, one level deep, and calls back once per debounced burst of changes.
#[derive(Debug)]
pub struct DirWatcher {
    _watcher: RecommendedWatcher,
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
        let dir = dir.as_ref().canonicalize()?;
        let (tx, rx) = mpsc::channel();
        let mut watcher = notify::recommended_watcher(move |result| {
            // The receiver only goes away when the worker thread has, after the watcher is dropped.
            let _ = tx.send(result);
        })?;
        watcher.watch(&dir, RecursiveMode::NonRecursive)?;
        let watched = dir.clone();
        std::thread::Builder::new()
            .name("dir-watch".into())
            .spawn(move || run(&watched, &rx, debounce, &on_change))
            .map_err(notify::Error::io)?;
        Ok(Self { _watcher: watcher })
    }
}

/// Whether an event is an entry appearing, going away or moving (or unknowable).
fn is_entry_change(dir: &Path, result: &notify::Result<Event>) -> bool {
    let Ok(event) = result else {
        return true;
    };
    if event.need_rescan() {
        return true;
    }
    // Some platforms report deeper paths too (FSEvents is recursive underneath): only the
    // folder's own entries count.
    !matches!(
        event.kind,
        EventKind::Access(_) | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_))
    ) && (event.paths.is_empty() || event.paths.iter().any(|path| path.parent() == Some(dir)))
}

/// The debounce loop of `WatchedIndex::run` (`watch.rs`), kept as a copy on purpose: that one closes
/// its window a fixed `debounce` after the first event and hands over the events, while this one
/// restarts the window on every event (a clone writing its folder is one call) and only keeps
/// whether any event was an entry change. A shared loop would need a mode flag for that, which is
/// longer than the loop.
fn run(
    dir: &Path,
    rx: &mpsc::Receiver<notify::Result<Event>>,
    debounce: Duration,
    on_change: &dyn Fn(),
) {
    while let Ok(first) = rx.recv() {
        let mut changed = is_entry_change(dir, &first);
        let mut closed = false;
        // The window restarts on every event, so a burst (a clone writing its folder) is one call.
        let mut deadline = Instant::now() + debounce;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(next) => {
                    changed |= is_entry_change(dir, &next);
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
}
