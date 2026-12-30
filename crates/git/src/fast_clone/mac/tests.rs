use std::collections::BTreeMap;
use std::os::unix::fs::{PermissionsExt, symlink};

use super::super::{WORKTREE_CACHE_UNUSED, unused_worktree_caches, worktree_caches_size};
use super::*;
use crate::testing::{repo, sh, write};
use crate::{NewWorktree, Sparse, add_worktree};

/// A repository, and a folder for its worktrees and caches.
struct Rig {
    repo: tempfile::TempDir,
    out: tempfile::TempDir,
    id: RepositoryId,
    git: Git,
}

impl Rig {
    fn new() -> Self {
        let (repo, out) = (repo(), tempfile::tempdir().expect("tempdir"));
        let dir = repo.path();
        write(dir, "src/deep/lib.rs", "fn main() {}\n");
        write(dir, "bin/run", "#!/bin/sh\n");
        std::fs::set_permissions(dir.join("bin/run"), std::fs::Permissions::from_mode(0o755))
            .expect("chmod");
        symlink("src/deep", dir.join("link")).expect("symlink");
        symlink("nowhere", dir.join("src/dangling")).expect("symlink");
        write(dir, "empty", "");
        write(dir, "with space/é.txt", "é\n");
        write(dir, "windows.txt", "one\ntwo\n");
        write(dir, ".gitattributes", "windows.txt text eol=crlf\n");
        write(dir, ".gitignore", "*.log\n");
        commit(dir, "files");
        let git = Git::new("git").with_worktree_caches(Some(out.path().join("caches")));
        Self {
            repo,
            out,
            id: id(1),
            git,
        }
    }

    fn cache(&self) -> PathBuf {
        self.out.path().join("caches").join(self.id.to_string())
    }

    /// Whether the last worktree came from the cache: a failure removes it, and a skipped one
    /// never writes its state.
    fn cached(&self) -> bool {
        self.cache().join(STATE).is_file()
    }

    async fn add_with(&self, git: &Git, name: &str, base: &str, fast: bool) -> PathBuf {
        let path = self.out.path().join("trees").join(name);
        let new = NewWorktree {
            primary: self.repo.path(),
            path: &path,
            branch: name,
            base,
            sparse: Sparse::Off,
            fast_clone: fast.then_some(self.id),
        };
        let notices = add_worktree(git, new, &CancellationToken::new())
            .await
            .expect("add worktree");
        assert_eq!(notices, Vec::<String>::new());
        path
    }

    /// A fast worktree of `base`, checked against a normal checkout of the same commit.
    async fn same(&self, git: &Git, name: &str, base: &str) -> PathBuf {
        let fast = self.add_with(git, name, base, true).await;
        let normal = self
            .add_with(&self.git, &format!("{name}-normal"), base, false)
            .await;
        assert_eq!(held(&fast), held(&normal), "{name}");
        let status = ["status", "--porcelain", "--ignored"];
        assert_eq!(sh(&fast, &status), sh(&normal, &status), "{name}");
        assert_eq!(
            sh(&fast, &["rev-parse", "HEAD"]),
            sh(&normal, &["rev-parse", "HEAD"])
        );
        fast
    }
}

fn id(n: u32) -> RepositoryId {
    let text = format!("00000000-0000-7000-8000-{n:012}");
    text.parse().expect("an id")
}

fn commit(dir: &Path, message: &str) -> String {
    sh(dir, &["add", "-A"]);
    sh(dir, &["commit", "-q", "-m", message]);
    sh(dir, &["rev-parse", "HEAD"]).trim().to_owned()
}

/// Every path of a worktree but `.git`, with its mode and content (a link's target).
fn held(tree: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![tree.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).expect("read dir") {
            let path = entry.expect("entry").path();
            let name = path.strip_prefix(tree).expect("inside").to_owned();
            if name == Path::new(".git") {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path).expect("stat");
            let content = if meta.is_dir() {
                stack.push(path);
                Vec::new()
            } else if meta.is_symlink() {
                let to = std::fs::read_link(&path).expect("link");
                to.as_os_str().as_bytes().to_vec()
            } else {
                std::fs::read(&path).expect("read")
            };
            out.insert(name, (meta.mode(), content));
        }
    }
    out
}

/// A git that runs `script` first; `$sub` in it is the subcommand.
fn wrapped(rig: &Rig, script: &str) -> Git {
    let program = rig.out.path().join("git-wrapper");
    std::fs::write(
        &program,
        format!("#!/bin/sh\nsub=$3\n{script}\nexec git \"$@\"\n"),
    )
    .expect("write");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    Git::new(program).with_worktree_caches(Some(rig.out.path().join("caches")))
}

#[tokio::test]
async fn a_cloned_worktree_is_what_a_checkout_gives() {
    let rig = Rig::new();
    let first = rig.same(&rig.git, "first", "main").await;
    assert!(rig.cached());
    let windows = std::fs::read(first.join("windows.txt")).expect("read");
    assert_eq!(windows, b"one\r\ntwo\r\n");
    assert_eq!(sh(&first, &["branch", "--show-current"]), "first\n");
    // Git trusts the index: with every object gone it could not have hashed or read a file.
    let index = sh(&first, &["ls-files", "--debug", "empty"]);
    let ino = std::fs::metadata(first.join("empty")).expect("stat").ino();
    #[allow(clippy::cast_possible_truncation)]
    let ino = format!("ino: {}", ino as u32);
    assert!(index.contains(&ino), "{index}");
    // An index git can check and write.
    write(&first, "a", "changed\n");
    commit(&first, "work");
    assert_eq!(sh(&first, &["status", "--porcelain"]), "");
    // The clone is a copy: work in one worktree reaches neither the cache nor the next.
    let second = rig.same(&rig.git, "second", "main").await;
    assert_eq!(std::fs::read(second.join("a")).expect("read"), b"a\n");
    assert!(rig.cached());
    assert_eq!(
        sh(rig.repo.path(), &["worktree", "list"]).lines().count(),
        5
    );
}

#[tokio::test]
async fn a_dirty_primary_changes_nothing() {
    let rig = Rig::new();
    let dir = rig.repo.path();
    let clean = held(&rig.add_with(&rig.git, "before", "main", true).await);
    write(dir, "a", "unstaged\n");
    write(dir, "src/deep/lib.rs", "staged\n");
    sh(dir, &["add", "src"]);
    write(dir, "untracked", "x");
    write(dir, "ignored.log", "x");
    std::fs::remove_file(dir.join("empty")).expect("remove");
    let status = sh(dir, &["status", "--porcelain", "--ignored"]);
    for (name, base) in [("dirty", "main"), ("dirty-head", "HEAD")] {
        let tree = rig.add_with(&rig.git, name, base, true).await;
        assert!(rig.cached());
        assert_eq!(held(&tree), clean);
        assert_eq!(sh(&tree, &["status", "--porcelain", "--ignored"]), "");
    }
    assert_eq!(sh(dir, &["status", "--porcelain", "--ignored"]), status);
}

#[tokio::test]
async fn the_cache_follows_commits_and_attributes() {
    let rig = Rig::new();
    let dir = rig.repo.path();
    let old = sh(dir, &["rev-parse", "HEAD"]).trim().to_owned();
    rig.same(&rig.git, "old", &old).await;
    // A folder becomes a file, files go and come, and one changes its mode only.
    std::fs::remove_dir_all(dir.join("src")).expect("remove");
    write(dir, "src", "now a file\n");
    write(dir, "new/file", "new\n");
    std::fs::set_permissions(dir.join("bin/run"), std::fs::Permissions::from_mode(0o644))
        .expect("chmod");
    let moved = commit(dir, "move");
    // Only how `windows.txt` is written out changes, not its blob.
    write(dir, ".gitattributes", "windows.txt text eol=lf\n");
    let plain = commit(dir, "attributes");
    for (name, base) in [("moved", &moved), ("plain", &plain), ("back", &old)] {
        rig.same(&rig.git, name, base).await;
        assert!(rig.cached(), "{name}");
    }
    // The repository's own attributes count too.
    write(dir, ".git/info/attributes", "a text eol=crlf\n");
    let own = rig.same(&rig.git, "own", &plain).await;
    assert_eq!(std::fs::read(own.join("a")).expect("read"), b"a\r\n");
    // A branch that exists is checked out at its own tip.
    sh(dir, &["branch", "kept", &old]);
    let kept = rig.add_with(&rig.git, "kept", "main", true).await;
    assert!(rig.cached() && kept.join("src/deep/lib.rs").is_file());
}

#[tokio::test]
async fn a_cache_someone_touched_is_repaired_or_thrown_away() {
    let rig = Rig::new();
    rig.add_with(&rig.git, "first", "main", true).await;
    let tree = rig.cache().join("tree");
    write(&tree, "a", "tampered with\n");
    std::fs::remove_file(tree.join("empty")).expect("remove");
    rig.same(&rig.git, "repaired", "main").await;
    assert!(rig.cached());
    for (n, junk) in ["untracked", "src/ignored.log"].into_iter().enumerate() {
        write(&rig.cache().join("tree"), junk, "junk");
        rig.same(&rig.git, &format!("junk-{n}"), "main").await;
        assert!(!rig.cache().exists(), "{junk}");
        rig.same(&rig.git, &format!("rebuilt-{n}"), "main").await;
        assert!(rig.cached());
    }
    std::fs::write(rig.cache().join("index"), "not an index").expect("write");
    rig.same(&rig.git, "bad-index", "main").await;
    assert!(!rig.cached());
}

#[tokio::test]
async fn whatever_cannot_be_cloned_is_checked_out() {
    // Git LFS, or any filter: in the commit, or only in the repository's own attributes.
    for own in [false, true] {
        let rig = Rig::new();
        let dir = rig.repo.path();
        sh(dir, &["config", "filter.up.smudge", "tr a-z A-Z"]);
        sh(dir, &["config", "filter.up.clean", "tr A-Z a-z"]);
        rig.add_with(&rig.git, "before", "main", true).await;
        if own {
            write(dir, ".git/info/attributes", "a filter=up\n");
        } else {
            // Only `run`: `*` also matches this file, whose upper-cased checkout no longer names the
            // filter, and git then lists it as modified or not from one run to the next.
            write(dir, "bin/.gitattributes", "run filter=up\n");
            commit(dir, "filter");
        }
        let tree = rig.same(&rig.git, "filtered", "main").await;
        let file = if own { "a" } else { "bin/run" };
        let text = std::fs::read_to_string(tree.join(file)).expect("read");
        assert_eq!(text, text.to_uppercase());
        assert_eq!(
            std::fs::read(rig.cache().join("tree/a")).expect("read"),
            b"a\n"
        );
    }

    let rig = Rig::new();
    let old = wrapped(
        &rig,
        "[ \"$sub\" = --version ] && { echo 'git version 2.41.0'; exit; }",
    );
    rig.same(&old, "old-git", "main").await;
    assert!(!rig.cached());
    // No clone across volumes or on a file system without it: `/dev` stands in for one.
    assert!(can_clone(&rig.out.path().join("caches"), Path::new("/dev/w")).is_err());
    // Caches somewhere unwritable.
    let nowhere = Git::new("git").with_worktree_caches(Some("/dev/null/caches".into()));
    rig.same(&nowhere, "nowhere", "main").await;

    // A sparse primary's patterns are copied to a new worktree, by git itself.
    let dir = rig.repo.path();
    sh(dir, &["config", "core.sparseCheckout", "true"]);
    write(dir, ".git/info/sparse-checkout", "/bin/\n");
    let tree = rig.same(&rig.git, "sparse-primary", "main").await;
    assert!(tree.join("bin/run").is_file() && !tree.join("a").exists());
    assert!(!rig.cached());
}

#[tokio::test]
async fn a_sha256_repository_is_checked_out() {
    let rig = Rig::new();
    let dir = tempfile::tempdir().expect("tempdir");
    sh(
        dir.path(),
        &["init", "-q", "-b", "main", "--object-format=sha256"],
    );
    write(dir.path(), "a", "a\n");
    commit(dir.path(), "a");
    let rig = Rig { repo: dir, ..rig };
    rig.same(&rig.git, "wide", "main").await;
    assert!(!rig.cached());
}

#[tokio::test]
async fn a_failure_at_any_step_still_gives_a_whole_worktree() {
    let rig = Rig::new();
    for (n, broken) in [
        "[ \"$sub\" = ls-tree ] && exit 1",
        "[ \"$sub\" = check-attr ] && exit 1",
        "[ \"$sub\" = read-tree ] && exit 1",
        // Cut off after the files are written.
        "[ \"$sub\" = read-tree ] && { git \"$@\"; exit 1; }",
        "[ \"$sub $4 $5\" = 'rev-parse --path-format=absolute --git-path' ] && exit 1",
        "[ \"$sub\" = status ] && { echo ' M a'; exit; }",
    ]
    .into_iter()
    .enumerate()
    {
        rig.same(&wrapped(&rig, broken), &format!("w{n}"), "main")
            .await;
        assert!(!rig.cached(), "{broken}");
    }
    rig.same(&rig.git, "after", "main").await;
    assert!(rig.cached());
}

#[tokio::test]
async fn submodules_and_the_hook_are_as_after_a_checkout() {
    let rig = Rig::new();
    let dir = rig.repo.path();
    let leaf = repo();
    let from = leaf.path().to_string_lossy().into_owned();
    let allow = ["-c", "protocol.file.allow=always"];
    let mut args = allow.to_vec();
    args.extend(["submodule", "add", "-q", &from, "leaf"]);
    sh(dir, &args);
    commit(dir, "submodule");
    write(
        dir,
        ".git/hooks/post-checkout",
        "#!/bin/sh\necho \"$1 $3\" >> hooked.log\n",
    );
    std::fs::set_permissions(
        dir.join(".git/hooks/post-checkout"),
        std::fs::Permissions::from_mode(0o755),
    )
    .expect("chmod");
    let tree = rig.same(&rig.git, "hooked", "main").await;
    assert!(rig.cached() && tree.join("leaf").is_dir());
    let ran = std::fs::read_to_string(tree.join("hooked.log")).expect("the hook ran");
    assert_eq!(ran, format!("{} 1\n", "0".repeat(40)));
}

#[test]
fn caches_of_deleted_or_idle_repositories_are_unused() {
    let root = tempfile::tempdir().expect("tempdir");
    let (kept, gone, cut) = (id(1), id(2), id(3));
    for id in [kept, gone] {
        write(&root.path().join(id.to_string()), STATE, "{}");
        write(&root.path().join(id.to_string()), "tree/a", "four");
    }
    std::fs::create_dir(root.path().join(cut.to_string())).expect("mkdir");
    std::fs::create_dir(root.path().join("someone-elses")).expect("mkdir");
    let now = std::time::SystemTime::now();
    let unused = |known: &[RepositoryId], at| {
        let known = known.iter().copied().collect();
        let mut ids: Vec<_> = unused_worktree_caches(root.path(), &known, at)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        ids.sort();
        ids
    };
    assert_eq!(unused(&[kept, cut], now), [gone]);
    let hour = std::time::Duration::from_secs(3600);
    assert_eq!(
        unused(&[kept, gone, cut], now + WORKTREE_CACHE_UNUSED - hour),
        []
    );
    let later = now + WORKTREE_CACHE_UNUSED + hour;
    assert_eq!(unused(&[kept, gone, cut], later).len(), 3);
    assert_eq!(worktree_caches_size(root.path()), 12);
    assert_eq!(worktree_caches_size(&root.path().join("none")), 0);
}

/// Times a new worktree with and without the clone: `OT_BENCH_REPO=<checkout> cargo nextest run
/// --workspace -E 'test(measure_a_new_worktree)' --run-ignored only --no-capture`, for about
/// `OT_BENCH_SECS` (50).
#[tokio::test]
#[ignore = "a measurement, not a check"]
async fn measure_a_new_worktree() {
    let source = std::env::var("OT_BENCH_REPO").expect("OT_BENCH_REPO names a checkout");
    let out = tempfile::tempdir().expect("tempdir");
    let repo = out.path().join("repo");
    let to = repo.to_string_lossy().into_owned();
    sh(
        out.path(),
        &["clone", "-q", "--shared", "--no-checkout", &source, &to],
    );
    let git = Git::new("git").with_worktree_caches(Some(out.path().join("caches")));
    let id = id(1);
    let cancel = CancellationToken::new();
    let mut n = 0;
    let seconds = std::env::var("OT_BENCH_SECS").map_or(50, |s| s.parse().expect("seconds"));
    let started = std::time::Instant::now();
    let mut times: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    while started.elapsed().as_secs() < seconds {
        for kind in ["normal", "cold cache", "warm cache", "warm cache"] {
            n += 1;
            if kind == "cold cache" {
                remove(&out.path().join("caches")).expect("remove");
            }
            let (path, branch) = (out.path().join(format!("w{n}")), format!("b{n}"));
            let new = NewWorktree {
                primary: &repo,
                path: &path,
                branch: &branch,
                base: "HEAD",
                sparse: Sparse::Off,
                fast_clone: (kind != "normal").then_some(id),
            };
            let began = std::time::Instant::now();
            add_worktree(&git, new, &cancel).await.expect("add");
            let took = began.elapsed().as_secs_f64();
            times.entry(kind).or_default().push(took);
            let state = out.path().join("caches").join(id.to_string()).join(STATE);
            assert!(kind == "normal" || state.is_file(), "{kind} was not cloned");
            assert_eq!(sh(&path, &["status", "--porcelain"]), "");
            let path = path.to_string_lossy().into_owned();
            sh(&repo, &["worktree", "remove", "--force", &path]);
        }
    }
    for (kind, mut times) in times {
        times.sort_by(f64::total_cmp);
        let median = times[times.len() / 2];
        println!("{kind:18} median {median:.2}s  all {times:.2?}");
    }
}
