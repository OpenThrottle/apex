use std::fs;
use std::path::Path;
use std::time::Instant;

use super::*;

fn touch(root: &Path, rel: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "x").unwrap();
}

fn paths(index: &FileIndex) -> Vec<String> {
    let mut all: Vec<String> = index.entries().iter().map(|e| e.path.clone()).collect();
    all.sort();
    all
}

fn names(matches: &[FileMatch]) -> Vec<&str> {
    matches.iter().map(|m| m.path.as_str()).collect()
}

fn files(list: &[&str]) -> Vec<FileEntry> {
    list.iter()
        .map(|p| FileEntry::new(*p, FileKind::File))
        .collect()
}

#[test]
fn walks_files_and_dirs_without_the_root() {
    let dir = tempfile::tempdir().unwrap();
    touch(dir.path(), "src/main.rs");
    touch(dir.path(), "README.md");
    let index = FileIndex::build(dir.path());
    assert_eq!(paths(&index), ["README.md", "src", "src/main.rs"]);
    let kinds: Vec<_> = index.entries().iter().filter(|e| e.path == "src").collect();
    assert_eq!(kinds[0].kind, FileKind::Dir);
    assert!(!index.truncated());
}

#[test]
fn honours_gitignore_without_a_git_repo() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".gitignore"), "target/\n*.log\n").unwrap();
    touch(dir.path(), "target/debug/app");
    touch(dir.path(), "a.log");
    touch(dir.path(), "keep.rs");
    let index = FileIndex::build(dir.path());
    assert_eq!(paths(&index), [".gitignore", "keep.rs"]);
}

#[test]
fn honours_dot_ignore() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".ignore"), "secret/\n").unwrap();
    touch(dir.path(), "secret/key");
    touch(dir.path(), "open.txt");
    let index = FileIndex::build(dir.path());
    assert_eq!(paths(&index), [".ignore", "open.txt"]);
}

#[test]
fn honours_git_info_exclude() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".git/info")).unwrap();
    fs::write(dir.path().join(".git/info/exclude"), "local.txt\n").unwrap();
    touch(dir.path(), "local.txt");
    touch(dir.path(), "shared.txt");
    let index = FileIndex::build(dir.path());
    assert_eq!(paths(&index), ["shared.txt"]);
}

#[test]
fn includes_hidden_but_never_dot_git() {
    let dir = tempfile::tempdir().unwrap();
    touch(dir.path(), ".env");
    touch(dir.path(), ".github/workflows/ci.yml");
    touch(dir.path(), ".git/HEAD");
    touch(dir.path(), "sub/.git/config");
    let index = FileIndex::build(dir.path());
    assert_eq!(
        paths(&index),
        [
            ".env",
            ".github",
            ".github/workflows",
            ".github/workflows/ci.yml",
            "sub",
        ]
    );
}

#[cfg(unix)]
#[test]
fn does_not_follow_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    touch(outside.path(), "deep/file.txt");
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
    let index = FileIndex::build(dir.path());
    assert_eq!(paths(&index), ["link"]);
    assert_eq!(index.entries()[0].kind, FileKind::File);
}

#[test]
fn caps_entries_and_flags_truncation() {
    let dir = tempfile::tempdir().unwrap();
    for n in 0..20 {
        touch(dir.path(), &format!("f{n}.txt"));
    }
    let index = FileIndex::build_with(dir.path(), BuildOptions { max_entries: 5 });
    assert_eq!(index.len(), 5);
    assert!(index.truncated());
    let exact = FileIndex::build_with(dir.path(), BuildOptions { max_entries: 20 });
    assert_eq!(exact.len(), 20);
    assert!(!exact.truncated());
}

#[test]
fn insert_remove_and_subtree_edit_in_place() {
    let mut index = FileIndex::from_entries(
        "/nowhere",
        files(&["a.rs", "d/b.rs", "d/e/c.rs", "dd/x.rs"]),
        10,
    );
    assert!(index.insert("new.rs", FileKind::File));
    assert!(index.contains("new.rs"));
    assert!(index.remove("a.rs"));
    assert!(!index.remove("a.rs"));
    assert_eq!(index.remove_subtree("d"), 2);
    assert_eq!(paths(&index), ["dd/x.rs", "new.rs"]);
    // Positions stay consistent after swap_remove.
    assert!(index.remove("dd/x.rs"));
    assert_eq!(paths(&index), ["new.rs"]);
}

#[test]
fn rescan_picks_up_a_changed_subtree() {
    let dir = tempfile::tempdir().unwrap();
    touch(dir.path(), "top.txt");
    touch(dir.path(), "pkg/old.rs");
    let mut index = FileIndex::build(dir.path());
    fs::remove_file(dir.path().join("pkg/old.rs")).unwrap();
    touch(dir.path(), "pkg/new.rs");
    index.rescan("pkg");
    assert_eq!(paths(&index), ["pkg", "pkg/new.rs", "top.txt"]);
    fs::remove_dir_all(dir.path().join("pkg")).unwrap();
    index.rescan("pkg");
    assert_eq!(paths(&index), ["top.txt"]);
}

#[test]
fn basename_hit_beats_a_deep_path_match() {
    let index = FileIndex::from_entries(
        "/nowhere",
        files(&["config/deeply/nested/other/readme.txt", "docs/config.md"]),
        10,
    );
    let found = index.search("config", 10);
    assert_eq!(found[0].path, "docs/config.md");
    assert_eq!(found.len(), 2);
}

#[test]
fn basename_hit_wins_a_score_tie() {
    // Same text matched, same score: the one matching in the last segment goes first.
    let index = FileIndex::from_entries("/nowhere", files(&["zzz/lib", "lib/zzz"]), 10);
    let found = index.search("lib", 10);
    assert_eq!(names(&found), ["zzz/lib", "lib/zzz"]);
}

#[test]
fn shallower_wins_ties_then_lexical() {
    let index = FileIndex::from_entries(
        "/nowhere",
        files(&["a/b/mod.rs", "b/mod.rs", "a/mod.rs", "mod.rs"]),
        10,
    );
    let found = index.search("mod.rs", 10);
    assert_eq!(found[0].path, "mod.rs");
    let depth_of = |m: &FileMatch| m.path.matches('/').count();
    let depths: Vec<usize> = found
        .iter()
        .filter(|m| m.score == found[0].score)
        .map(depth_of)
        .collect();
    assert!(depths.windows(2).all(|w| w[0] <= w[1]));
}

#[test]
fn reports_char_indices_for_highlighting() {
    let index = FileIndex::from_entries("/nowhere", files(&["src/main.rs"]), 10);
    let found = index.search("main", 10);
    assert_eq!(found[0].indices, [4, 5, 6, 7]);
    assert!(found[0].score > 0);
}

#[test]
fn smart_case_and_no_match() {
    let index = FileIndex::from_entries("/nowhere", files(&["Readme.md", "readme.txt"]), 10);
    assert_eq!(index.search("readme", 10).len(), 2);
    assert_eq!(names(&index.search("Readme", 10)), ["Readme.md"]);
    assert!(index.search("zzzzqq", 10).is_empty());
    assert!(index.search("readme", 0).is_empty());
}

#[test]
fn limit_keeps_the_best() {
    let list: Vec<String> = (0..50).map(|n| format!("dir/file{n}.rs")).collect();
    let refs: Vec<&str> = list.iter().map(String::as_str).collect();
    let index = FileIndex::from_entries("/nowhere", files(&refs), 100);
    assert_eq!(index.search("file", 7).len(), 7);
}

#[test]
fn empty_query_lists_top_level_dirs_first() {
    let index = FileIndex::from_entries(
        "/nowhere",
        vec![
            FileEntry::new("zeta.txt", FileKind::File),
            FileEntry::new("Alpha.txt", FileKind::File),
            FileEntry::new("src", FileKind::Dir),
            FileEntry::new("src/deep.rs", FileKind::File),
            FileEntry::new("docs", FileKind::Dir),
        ],
        10,
    );
    for query in ["", "   "] {
        let found = index.search(query, 10);
        assert_eq!(names(&found), ["docs", "src", "Alpha.txt", "zeta.txt"]);
        assert!(found.iter().all(|m| m.indices.is_empty()));
    }
    assert_eq!(index.search("", 3).len(), 3);
}

#[test]
fn from_entries_caps_and_replaces_duplicates() {
    let index = FileIndex::from_entries("/nowhere", files(&["a", "b", "a", "c"]), 2);
    assert_eq!(index.len(), 2);
    assert!(index.truncated());
}

/// One query over 100,000 synthetic paths. Release builds must answer in under 10 ms (measured:
/// see [`FileIndex`]); debug builds only print the time, so a slow CI box cannot flake it.
#[test]
fn search_100k_paths_is_fast() {
    let entries: Vec<FileEntry> = (0..100_000)
        .map(|n| {
            FileEntry::new(
                format!("crates/pkg{}/src/module{}/file{}.rs", n % 97, n % 1013, n),
                FileKind::File,
            )
        })
        .collect();
    let index = FileIndex::from_entries("/nowhere", entries, DEFAULT_MAX_ENTRIES);
    assert_eq!(index.len(), 100_000);
    let start = Instant::now();
    let found = index.search("mod12 fil99", 50);
    let elapsed = start.elapsed();
    println!("search over 100k paths: {elapsed:?} ({} hits)", found.len());
    assert!(!found.is_empty());
    if !cfg!(debug_assertions) {
        assert!(elapsed.as_millis() < 10, "took {elapsed:?}");
    }
}

mod watch {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;

    const DEBOUNCE: Duration = Duration::from_millis(50);

    fn start(root: &Path) -> WatchedIndex {
        WatchedIndex::start_with(root, BuildOptions::default(), DEBOUNCE).unwrap()
    }

    /// Polls until `check` holds, failing after five seconds.
    fn wait_for(what: &str, watched: &WatchedIndex, check: impl Fn(&FileIndex) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if check(&watched.read()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let all = paths(&watched.read());
        panic!("timed out waiting for {what}; index holds {all:?}");
    }

    /// Lets the watcher settle, then asserts `check` still holds after a marker file shows up (events
    /// are delivered in order, so the marker arriving means earlier events were applied).
    fn marker(root: &Path, watched: &WatchedIndex, name: &str) {
        touch(root, name);
        wait_for(name, watched, |i| i.contains(name));
    }

    #[test]
    fn sees_created_files_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "a.txt");
        let watched = start(dir.path());
        touch(dir.path(), "src/deep/new.rs");
        wait_for("new files", &watched, |i| {
            i.contains("src") && i.contains("src/deep") && i.contains("src/deep/new.rs")
        });
    }

    #[test]
    fn sees_deleted_files_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "gone.txt");
        touch(dir.path(), "dir/a.rs");
        touch(dir.path(), "keep.txt");
        let watched = start(dir.path());
        fs::remove_file(dir.path().join("gone.txt")).unwrap();
        fs::remove_dir_all(dir.path().join("dir")).unwrap();
        wait_for("deletes", &watched, |i| paths(i) == ["keep.txt"]);
    }

    #[test]
    fn sees_a_renamed_file_and_folder() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "old.txt");
        touch(dir.path(), "olddir/inner.rs");
        let watched = start(dir.path());
        fs::rename(dir.path().join("old.txt"), dir.path().join("new.txt")).unwrap();
        fs::rename(dir.path().join("olddir"), dir.path().join("newdir")).unwrap();
        wait_for("renames", &watched, |i| {
            paths(i) == ["new.txt", "newdir", "newdir/inner.rs"]
        });
    }

    #[test]
    fn sees_a_file_moved_between_folders() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "a/f.rs");
        touch(dir.path(), "b/keep.rs");
        let watched = start(dir.path());
        fs::rename(dir.path().join("a/f.rs"), dir.path().join("b/f.rs")).unwrap();
        wait_for("move", &watched, |i| {
            !i.contains("a/f.rs") && i.contains("b/f.rs") && i.contains("b/keep.rs")
        });
    }

    #[test]
    fn indexes_a_folder_moved_in_from_outside() {
        let outside = tempfile::tempdir().unwrap();
        touch(outside.path(), "moved/a/b.rs");
        let dir = tempfile::tempdir().unwrap();
        let watched = start(dir.path());
        fs::rename(outside.path().join("moved"), dir.path().join("moved")).unwrap();
        wait_for("moved-in folder", &watched, |i| {
            i.contains("moved/a/b.rs") && i.contains("moved/a")
        });
    }

    #[test]
    fn gitignore_edits_hide_and_restore_entries() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "keep.rs");
        touch(dir.path(), "sub/secret.txt");
        touch(dir.path(), "sub/open.txt");
        touch(dir.path(), "build/out.o");
        let watched = start(dir.path());
        assert!(watched.read().contains("sub/secret.txt"));

        fs::write(dir.path().join(".gitignore"), "secret.txt\nbuild/\n").unwrap();
        wait_for("hidden entries", &watched, |i| {
            !i.contains("sub/secret.txt") && !i.contains("build") && !i.contains("build/out.o")
        });
        assert!(watched.read().contains("sub/open.txt"));

        fs::write(dir.path().join(".gitignore"), "build/\n").unwrap();
        wait_for("restored entry", &watched, |i| i.contains("sub/secret.txt"));
        assert!(!watched.read().contains("build/out.o"));

        fs::remove_file(dir.path().join(".gitignore")).unwrap();
        wait_for("everything back", &watched, |i| i.contains("build/out.o"));
    }

    #[test]
    fn a_nested_gitignore_rescans_only_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "a/x.tmp");
        touch(dir.path(), "b/x.tmp");
        let watched = start(dir.path());
        fs::write(dir.path().join("a/.gitignore"), "*.tmp\n").unwrap();
        wait_for("a/x.tmp hidden", &watched, |i| !i.contains("a/x.tmp"));
        assert!(watched.read().contains("b/x.tmp"));
    }

    #[test]
    fn new_files_in_ignored_folders_stay_out() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".gitignore"), "target/\n*.log\n").unwrap();
        touch(dir.path(), "src/lib.rs");
        let watched = start(dir.path());
        touch(dir.path(), "target/debug/app");
        touch(dir.path(), "src/noise.log");
        marker(dir.path(), &watched, "zz-marker.txt");
        let all = paths(&watched.read());
        assert!(
            !all.iter()
                .any(|p| p.starts_with("target") || p.ends_with(".log")),
            "{all:?}"
        );
    }

    #[test]
    fn git_internals_are_not_indexed_but_git_info_exclude_is_honoured() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".git/info")).unwrap();
        touch(dir.path(), "secret.txt");
        touch(dir.path(), "open.txt");
        let watched = start(dir.path());
        assert!(watched.read().contains("secret.txt"));
        fs::write(dir.path().join(".git/info/exclude"), "secret.txt\n").unwrap();
        wait_for("excluded", &watched, |i| !i.contains("secret.txt"));
        touch(dir.path(), ".git/HEAD");
        marker(dir.path(), &watched, "zz-marker.txt");
        assert!(
            paths(&watched.read())
                .iter()
                .all(|p| !p.starts_with(".git"))
        );
    }

    #[test]
    fn nested_git_internals_are_not_indexed() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "keep.txt");
        let watched = start(dir.path());
        touch(dir.path(), "vendor/foo/.git/objects/x");
        touch(dir.path(), "vendor/foo/.git/HEAD");
        touch(dir.path(), "vendor/foo/real.txt");
        wait_for("sibling", &watched, |i| i.contains("vendor/foo/real.txt"));
        marker(dir.path(), &watched, "zz-marker.txt");
        let all = paths(&watched.read());
        assert!(
            all.iter().all(|p| !p.split('/').any(|c| c == ".git")),
            "{all:?}"
        );
    }

    #[test]
    fn a_rescan_walks_without_blocking_a_search() {
        use std::sync::mpsc;
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "a.txt");
        fs::write(dir.path().join(".gitignore"), "").unwrap();
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let entered_tx = Mutex::new(entered_tx);
        let release_rx = Mutex::new(release_rx);
        let hook: ScanHook = Arc::new(move || {
            let _ = entered_tx.lock().unwrap().send(());
            // Bounded, so a failing test cannot hang the suite.
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10));
        });
        let watched =
            WatchedIndex::start_with_walk_hook(dir.path(), BuildOptions::default(), DEBOUNCE, hook)
                .unwrap();
        watched.wait_ready(Some(Duration::from_secs(5)));
        // A root .gitignore edit rescans the whole root; the hook holds it between walk and apply.
        fs::write(dir.path().join(".gitignore"), "ignored.txt\n").unwrap();
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the rescan never started");
        // The walk is done and parked: neither readers nor a writer may be stuck behind it.
        let (done_tx, done_rx) = mpsc::channel();
        let index = watched.index();
        std::thread::spawn(move || {
            let found = index.read().unwrap().search("a.txt", 5).len();
            let _ = done_tx.send(found);
        });
        let found = done_rx.recv_timeout(Duration::from_secs(2));
        let _ = release_tx.send(());
        assert_eq!(found, Ok(1), "search blocked behind the rescan");
    }

    #[test]
    fn dropping_the_watched_index_leaves_a_usable_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "a.txt");
        let watched = start(dir.path());
        let shared = watched.index();
        drop(watched);
        assert!(shared.read().unwrap().contains("a.txt"));
    }
}
