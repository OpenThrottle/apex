//! Filling a new worktree from a copy-on-write clone instead of writing every file (OT plan
//! 01a2bf4f, decision 13; the `fast_clone` worktree setting, macOS only).
//!
//! Each repository has one cache in otd's data folder ([`Git::with_worktree_caches`]):
//!
//! - `tree/`: a pristine checkout that only git writes, from commits, so it holds tracked files
//!   only and nothing of the user's primary checkout. It is not a registered worktree: git is
//!   pointed at it with `GIT_DIR`, `GIT_WORK_TREE` and `GIT_INDEX_FILE`.
//! - `index`: its git index.
//! - `state.json`: the commit it is at and what decides how files are written out. Its time is
//!   when the cache was last used.
//!
//! A new worktree is added with `--no-checkout`, `clonefile` copies each top-level entry of `tree/`
//! into it, and the cache's index comes along with the inode and change time of the cloned files
//! put in. That last step is what makes it fast: git trusts an entry only when those match, and
//! would otherwise read and hash every file. Measured, cloning file by file (`cp -c`) or letting
//! git hash them is no faster than a normal checkout.
//!
//! `git status` then has to be clean, ignored files included. Anything else, and any failure, ends
//! in the normal checkout and a log line, never in an error.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ot_domain::RepositoryId;

/// A cache no new worktree was filled from for this long is removed by cleanup.
pub const WORKTREE_CACHE_UNUSED: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The size walk stops here, as the other sizes otd reads do.
const MEASURE_MAX_ENTRIES: u64 = 2_000_000;

const STATE: &str = "state.json";

#[cfg(target_os = "macos")]
pub(crate) use mac::{Ready, fill, ready};
#[cfg(not(target_os = "macos"))]
pub(crate) use other::{Ready, fill, ready};

/// The caches under `root` that cleanup should remove: of a repository not in `known`, or not
/// used since `now` less [`WORKTREE_CACHE_UNUSED`]. A folder not named by a repository id is not a
/// cache and is left alone.
#[must_use]
pub fn unused_worktree_caches(
    root: &Path,
    known: &HashSet<RepositoryId>,
    now: SystemTime,
) -> Vec<(RepositoryId, PathBuf)> {
    let Ok(read) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    read.flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| Some((entry.file_name().to_str()?.parse().ok()?, entry.path())))
        .filter(|(id, path)| !known.contains(id) || is_unused(path, now))
        .collect()
}

fn is_unused(cache: &Path, now: SystemTime) -> bool {
    // One that never got its state file is a build that was cut short.
    let used = std::fs::metadata(cache.join(STATE))
        .or_else(|_| std::fs::metadata(cache))
        .and_then(|meta| meta.modified());
    used.is_ok_and(|at| {
        now.duration_since(at)
            .is_ok_and(|age| age > WORKTREE_CACHE_UNUSED)
    })
}

/// The size of the files of every cache under `root`, disk blocks a worktree still shares with its
/// cache included. It blocks, and gives up counting after two million files.
#[must_use]
pub fn worktree_caches_size(root: &Path) -> u64 {
    let (mut bytes, mut seen) = (0_u64, 0_u64);
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            seen += 1;
            if seen > MEASURE_MAX_ENTRIES {
                return bytes;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                bytes += meta.len();
            }
        }
    }
    bytes
}

#[cfg(not(target_os = "macos"))]
mod other {
    use std::path::Path;

    use ot_domain::RepositoryId;
    use tokio_util::sync::CancellationToken;

    use crate::git::{Git, GitError};

    /// Never made: only macOS clones files here.
    #[derive(Debug)]
    pub(crate) enum Ready {}

    #[allow(clippy::unused_async)]
    pub(crate) async fn ready(
        git: &Git,
        _primary: &Path,
        _path: &Path,
        _start: &str,
        _repository: RepositoryId,
        _cancel: &CancellationToken,
    ) -> Result<Option<Ready>, GitError> {
        if git.worktree_caches().is_some() {
            tracing::info!("fast worktree clone is macOS only; checking out normally");
        }
        Ok(None)
    }

    #[allow(clippy::unused_async)]
    pub(crate) async fn fill(
        _git: &Git,
        _path: &Path,
        ready: Ready,
        _cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        match ready {}
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{CString, OsStr, OsString};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use ot_domain::RepositoryId;
    use sha1::{Digest, Sha1};
    use tokio_util::sync::CancellationToken;

    use super::STATE;
    use crate::git::{Git, GitError};
    use crate::sparse::{is_sparse, parse_version};

    /// The oldest git with everything used here (`git var GIT_ATTR_GLOBAL`, `check-attr --source`).
    const MIN_GIT: (u32, u32) = (2, 42);

    /// The configuration the cache's git runs with, whatever the repository or the user has: a full
    /// checkout and an index [`carry_index`] can read. Hooks are the worktree's business.
    const CONFIG: [(&str, &str); 9] = [
        ("core.sparseCheckout", "false"),
        ("core.splitIndex", "false"),
        ("core.fsmonitor", "false"),
        ("core.untrackedCache", "false"),
        ("core.hooksPath", "/dev/null"),
        ("index.version", "2"),
        ("index.sparse", "false"),
        ("submodule.recurse", "false"),
        // Several files at a time while the cache is built; git's own default is one.
        ("checkout.workers", "4"),
    ];

    /// Why the worktree gets a normal checkout.
    enum Not {
        /// This one cannot be cloned; nothing is wrong.
        Skipped(String),
        Failed(String),
        Cancelled,
    }

    impl From<GitError> for Not {
        fn from(err: GitError) -> Self {
            match err {
                GitError::Cancelled => Self::Cancelled,
                other => Self::Failed(other.to_string()),
            }
        }
    }

    impl From<std::io::Error> for Not {
        fn from(err: std::io::Error) -> Self {
            Self::Failed(err.to_string())
        }
    }

    /// A cache at the commit a new worktree starts from.
    #[derive(Debug)]
    pub(crate) struct Ready {
        cache: PathBuf,
    }

    /// What the cache was last written from.
    #[derive(Debug, PartialEq, Eq)]
    struct State {
        commit: String,
        /// The attributes and configuration that decide how a file is written out. Git rewrites
        /// only files whose content changed, so a change here means starting over.
        rules: String,
    }

    /// Bring the repository's cache to the commit `start` names, for a worktree about to be made
    /// at `path`. `None` when it cannot be used: the worktree is then checked out normally.
    ///
    /// The caller holds the repository's lock.
    ///
    /// # Errors
    /// [`GitError::Cancelled`] only.
    pub(crate) async fn ready(
        git: &Git,
        primary: &Path,
        path: &Path,
        start: &str,
        repository: RepositoryId,
        cancel: &CancellationToken,
    ) -> Result<Option<Ready>, GitError> {
        let Some(root) = git.worktree_caches() else {
            return Ok(None);
        };
        let cache = root.join(repository.to_string());
        match bring(git, primary, path, start, root, &cache, cancel).await {
            Ok(()) => Ok(Some(Ready { cache })),
            Err(Not::Cancelled) => Err(GitError::Cancelled),
            Err(Not::Skipped(why)) => {
                tracing::info!(path = %path.display(), %why, "fast worktree clone skipped; checking out normally");
                Ok(None)
            }
            Err(Not::Failed(why)) => {
                tracing::warn!(path = %path.display(), %why, "fast worktree clone failed; checking out normally");
                discard(&cache).await;
                Ok(None)
            }
        }
    }

    /// Fill the worktree at `path`, made with `--no-checkout`, from the cache. `false` when that did
    /// not give a clean one: it is empty again and needs the normal checkout.
    ///
    /// # Errors
    /// [`GitError::Cancelled`] only.
    pub(crate) async fn fill(
        git: &Git,
        path: &Path,
        ready: Ready,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        let why = match clone_into(git, path, &ready.cache, cancel).await {
            Ok(()) => return Ok(true),
            Err(Not::Cancelled) => return Err(GitError::Cancelled),
            Err(Not::Skipped(why) | Not::Failed(why)) => why,
        };
        tracing::warn!(path = %path.display(), %why, "fast worktree clone failed; checking out normally");
        discard(&ready.cache).await;
        let partial = path.to_owned();
        if let Err(err) = blocking(move || Ok(empty(&partial)?)).await {
            // The normal checkout overwrites tracked files; anything else would show in `git status`.
            let why = match err {
                Not::Skipped(why) | Not::Failed(why) => why,
                Not::Cancelled => return Err(GitError::Cancelled),
            };
            tracing::warn!(path = %path.display(), %why, "could not remove all of a partial clone");
        }
        Ok(false)
    }

    async fn blocking<T: Send + 'static>(
        work: impl FnOnce() -> Result<T, Not> + Send + 'static,
    ) -> Result<T, Not> {
        tokio::task::spawn_blocking(work)
            .await
            .unwrap_or_else(|err| Err(Not::Failed(err.to_string())))
    }

    /// Remove a cache that cannot be trusted; the next worktree builds it again.
    async fn discard(cache: &Path) {
        let doomed = cache.to_owned();
        if let Err(Not::Failed(why)) = blocking(move || Ok(remove(&doomed)?)).await {
            tracing::warn!(cache = %cache.display(), %why, "could not remove a worktree cache");
        }
    }

    fn remove(dir: &Path) -> std::io::Result<()> {
        match std::fs::remove_dir_all(dir) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        }
    }

    /// Everything in a worktree but its `.git`.
    fn empty(worktree: &Path) -> std::io::Result<()> {
        for entry in std::fs::read_dir(worktree)? {
            let entry = entry?;
            if entry.file_name() == ".git" {
                continue;
            }
            if entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(entry.path())?;
            } else {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    async fn bring(
        git: &Git,
        primary: &Path,
        path: &Path,
        start: &str,
        root: &Path,
        cache: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), Not> {
        let skip = |why: &str| Err(Not::Skipped(why.to_owned()));
        let version = git.run(primary, &["--version"], cancel).await?;
        if parse_version(&version).is_none_or(|found| found < MIN_GIT) {
            return skip(&format!(
                "it needs git {}.{} or newer, and this is {}",
                MIN_GIT.0,
                MIN_GIT.1,
                version.trim()
            ));
        }
        // `git worktree add` gives a new worktree the sparse patterns of the one it runs in.
        if is_sparse(git, primary, cancel).await? {
            return skip("the primary checkout is sparse");
        }
        let commit = format!("{start}^{{commit}}");
        let commit = git
            .run(primary, &["rev-parse", "--verify", &commit], cancel)
            .await?;
        let commit = commit.trim();
        let about = git
            .run(
                primary,
                &[
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-common-dir",
                    "--show-object-format",
                ],
                cancel,
            )
            .await?;
        let Some((common, format)) = about.trim_end().rsplit_once('\n') else {
            return Err(Not::Failed("git rev-parse gave no answer".to_owned()));
        };
        if format != "sha1" {
            return skip("the repository does not use SHA-1 object names");
        }

        let (caches, beside) = (root.to_owned(), path.to_owned());
        blocking(move || can_clone(&caches, &beside)).await?;

        let repo = CacheGit {
            git,
            tree: cache.join("tree"),
            env: environment(common, cache),
            cancel,
        };
        let tree = repo.tree.clone();
        blocking(move || Ok(std::fs::create_dir_all(tree)?)).await?;
        let listed = repo
            .run(&["ls-tree", "-r", "-z", "--full-tree", commit])
            .await?;
        if listed.contains('\u{fffd}') {
            return skip("the repository has a file name that is not UTF-8");
        }
        let now = State {
            commit: commit.to_owned(),
            rules: rules(&repo, &listed, common).await?,
        };
        let before = read_state(cache);
        if before.as_ref() != Some(&now) {
            if let Some(file) = filtered(&repo, commit, &listed).await? {
                return skip(&format!("{file} goes through a clean/smudge filter"));
            }
            if before.is_none_or(|before| before.rules != now.rules)
                || !cache.join("index").is_file()
            {
                let dir = cache.to_owned();
                blocking(move || {
                    remove(&dir)?;
                    Ok(std::fs::create_dir_all(dir.join("tree"))?)
                })
                .await?;
            }
        }
        // Not trusted while it moves: a cut-off checkout starts over.
        let state = cache.join(STATE);
        if let Err(err) = std::fs::remove_file(&state)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(err.into());
        }
        // Also puts back a file someone changed or deleted in the cache.
        repo.run(&["read-tree", "--reset", "-u", commit]).await?;
        // Git hashes every file written in the same second as the index (one may have changed since
        // unnoticed), which for a small repository is all of them. Nobody edits files in here, so
        // the index is dated past them.
        std::fs::File::options()
            .append(true)
            .open(cache.join("index"))?
            .set_modified(SystemTime::now() + Duration::from_secs(2))?;
        let text = serde_json::json!({ "commit": now.commit, "rules": now.rules });
        std::fs::write(&state, text.to_string())?;
        Ok(())
    }

    fn read_state(cache: &Path) -> Option<State> {
        let text = std::fs::read_to_string(cache.join(STATE)).ok()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        let field = |name: &str| Some(value.get(name)?.as_str()?.to_owned());
        Some(State {
            commit: field("commit")?,
            rules: field("rules")?,
        })
    }

    /// Git working in the cache.
    struct CacheGit<'a> {
        git: &'a Git,
        tree: PathBuf,
        env: Vec<(String, OsString)>,
        cancel: &'a CancellationToken,
    }

    impl CacheGit<'_> {
        fn env(&self) -> Vec<(&str, &OsStr)> {
            let pairs = self.env.iter();
            pairs.map(|(k, v)| (k.as_str(), v.as_os_str())).collect()
        }

        async fn run(&self, args: &[&str]) -> Result<String, GitError> {
            self.git
                .run_env(&self.tree, args, &self.env(), self.cancel)
                .await
        }

        /// What a question that may have no answer (a failure) printed.
        async fn ask(&self, args: &[&str]) -> Result<String, GitError> {
            let out = self
                .git
                .output_env(&self.tree, args, &self.env(), self.cancel)
                .await?;
            Ok(if out.success {
                out.stdout
            } else {
                String::new()
            })
        }
    }

    fn environment(common: &str, cache: &Path) -> Vec<(String, OsString)> {
        let mut env = vec![
            ("GIT_DIR".to_owned(), common.into()),
            ("GIT_WORK_TREE".to_owned(), cache.join("tree").into()),
            ("GIT_INDEX_FILE".to_owned(), cache.join("index").into()),
            (
                "GIT_CONFIG_COUNT".to_owned(),
                CONFIG.len().to_string().into(),
            ),
        ];
        for (n, (key, value)) in CONFIG.into_iter().enumerate() {
            env.push((format!("GIT_CONFIG_KEY_{n}"), key.into()));
            env.push((format!("GIT_CONFIG_VALUE_{n}"), value.into()));
        }
        env
    }

    /// A digest of what decides how a blob is written to disk, beside the blob: every attributes
    /// file (committed, the repository's own, the user's and the system's) and git's `core` and
    /// `filter` settings.
    async fn rules(repo: &CacheGit<'_>, listed: &str, common: &str) -> Result<String, GitError> {
        let mut hash = Sha1::new();
        for entry in listed.split('\0') {
            let path = entry.split_once('\t').map_or("", |(_, path)| path);
            if path == ".gitattributes" || path.ends_with("/.gitattributes") {
                hash.update(entry);
                hash.update([0]);
            }
        }
        hash.update(
            repo.ask(&["config", "--get-regexp", r"^(core|filter)\."])
                .await?,
        );
        let mut files = vec![PathBuf::from(common).join("info/attributes")];
        for name in ["GIT_ATTR_GLOBAL", "GIT_ATTR_SYSTEM"] {
            files.extend(repo.ask(&["var", name]).await?.lines().map(PathBuf::from));
        }
        for file in files {
            hash.update([0]);
            hash.update(std::fs::read(file).unwrap_or_default());
        }
        Ok(hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    /// The first file of the commit with a `filter` attribute (Git LFS is one).
    async fn filtered(
        repo: &CacheGit<'_>,
        commit: &str,
        listed: &str,
    ) -> Result<Option<String>, GitError> {
        let mut paths = String::with_capacity(listed.len());
        for (_, path) in listed.split('\0').filter_map(|e| e.split_once('\t')) {
            paths.push_str(path);
            paths.push('\0');
        }
        let source = format!("--source={commit}");
        let said = repo
            .git
            .run_env_with_input(
                &repo.tree,
                &["check-attr", &source, "--stdin", "-z", "filter"],
                &repo.env(),
                paths.as_bytes(),
                repo.cancel,
            )
            .await?;
        // `<path>`, `filter`, `<value>`, each ended by a NUL.
        let mut words = said.split('\0');
        while let (Some(path), Some(_), Some(value)) = (words.next(), words.next(), words.next()) {
            if value != "unspecified" && value != "unset" {
                return Ok(Some(path.to_owned()));
            }
        }
        Ok(None)
    }

    /// Whether a file of the cache can be cloned to where the worktree goes: the same volume, and a
    /// file system that clones. Tried, not guessed.
    fn can_clone(caches: &Path, worktree: &Path) -> Result<(), Not> {
        let beside = worktree
            .parent()
            .ok_or_else(|| Not::Failed("the worktree has no parent folder".to_owned()))?;
        std::fs::create_dir_all(caches)?;
        std::fs::create_dir_all(beside)?;
        let from = tempfile::Builder::new()
            .prefix(".ot-clone-")
            .tempfile_in(caches)?;
        let to = tempfile::Builder::new()
            .prefix(".ot-clone-")
            .tempdir_in(beside)?;
        clone(from.path(), &to.path().join("probe")).map_err(|err| {
            Not::Skipped(format!(
                "files cannot be cloned from {} to {}: {err}",
                caches.display(),
                beside.display()
            ))
        })
    }

    /// `clonefile(2)`: a copy-on-write clone of a file, a symbolic link or a whole folder. Apple
    /// advises `copyfile(3)` for folders, which clones file by file and loses the whole gain; what
    /// it guards against (a clone cut off half way) is caught by the caller's checks.
    #[allow(unsafe_code)]
    fn clone(from: &Path, to: &Path) -> std::io::Result<()> {
        let from = CString::new(from.as_os_str().as_bytes())?;
        let to = CString::new(to.as_os_str().as_bytes())?;
        // `CLONE_NOFOLLOW` in <sys/clonefile.h>, which libc does not name: clone a link itself.
        const NOFOLLOW: u32 = 1;
        // SAFETY: both are NUL-terminated paths that outlive the call.
        let status = unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), NOFOLLOW) };
        if status == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    async fn clone_into(
        git: &Git,
        path: &Path,
        cache: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), Not> {
        let index = git
            .run(
                path,
                &["rev-parse", "--path-format=absolute", "--git-path", "index"],
                cancel,
            )
            .await?;
        let index = PathBuf::from(index.trim_end_matches(['\r', '\n']));
        let (cache, worktree, stop) = (cache.to_owned(), path.to_owned(), cancel.clone());
        blocking(move || {
            for entry in std::fs::read_dir(cache.join("tree"))? {
                if stop.is_cancelled() {
                    return Err(Not::Cancelled);
                }
                let entry = entry?;
                clone(&entry.path(), &worktree.join(entry.file_name()))?;
            }
            let carried = carry_index(std::fs::read(cache.join("index"))?, &worktree)?;
            Ok(std::fs::write(index, carried)?)
        })
        .await?;
        // Compares with the commit too, and lists anything in the cache git did not put there.
        let status = git
            .run(
                path,
                &[
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                    "--ignored",
                    "--ignore-submodules=none",
                ],
                cancel,
            )
            .await?;
        match status.lines().next() {
            None => Ok(()),
            Some(line) => Err(Not::Failed(format!(
                "the cloned worktree was not clean: {}",
                line.trim()
            ))),
        }
    }

    /// The cache's index for the clone of its files in `worktree`: the same entries, with each
    /// file's inode, device and change time replaced by the clone's. The modification time and size
    /// came along in the clone, so they must still be the entry's; one that differs was changed
    /// behind git's back.
    ///
    /// The format is git's `gitformat-index(5)`, versions 2 and 3: a 12-byte header, then entries of
    /// ten 32-bit numbers, a 20-byte object name, 16 bits of flags (and 16 more when bit 14 is
    /// set) and the path, padded with 1 to 8 NULs to a multiple of 8. A SHA-1 of it all ends it.
    fn carry_index(mut index: Vec<u8>, worktree: &Path) -> Result<Vec<u8>, Not> {
        let bad = || Not::Failed("the cache's index could not be read".to_owned());
        let word = |index: &[u8], at: usize| {
            let bytes = index.get(at..at + 4)?;
            Some(u32::from_be_bytes(bytes.try_into().ok()?))
        };
        if index.get(..4) != Some(b"DIRC") || !matches!(word(&index, 4), Some(2 | 3)) {
            return Err(bad());
        }
        let count = word(&index, 8).ok_or_else(bad)?;
        let body = index.len().checked_sub(20).ok_or_else(bad)?;
        let mut at = 12;
        for _ in 0..count {
            let flags = word(&index, at + 60).ok_or_else(bad)? >> 16;
            let name_at = at + if flags & 0x4000 == 0 { 62 } else { 64 };
            let name = index.get(name_at..body).ok_or_else(bad)?;
            let length = name.iter().position(|b| *b == 0).ok_or_else(bad)?;
            let name = Path::new(OsStr::from_bytes(&name[..length]));
            let mode = word(&index, at + 24).ok_or_else(bad)?;
            // A submodule's folder: git compares its commit, not its times.
            if mode & 0o170_000 != 0o160_000 {
                let meta = std::fs::symlink_metadata(worktree.join(name))
                    .map_err(|err| Not::Failed(format!("{}: {err}", name.display())))?;
                // Git keeps the low 32 bits of each number.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let low = |number: i64| number as u32;
                #[allow(clippy::cast_possible_truncation)]
                let (ino, dev, size) = (meta.ino() as u32, meta.dev() as u32, meta.size() as u32);
                let nanos = word(&index, at + 12);
                let same = word(&index, at + 8) == Some(low(meta.mtime()))
                    // Zero from a git built without sub-second times.
                    && (nanos == Some(0) || nanos == Some(low(meta.mtime_nsec())))
                    && word(&index, at + 36) == Some(size);
                if !same {
                    return Err(Not::Failed(format!(
                        "{} was changed in the cache",
                        name.display()
                    )));
                }
                for (offset, value) in [
                    (0, low(meta.ctime())),
                    (4, low(meta.ctime_nsec())),
                    (16, dev),
                    (20, ino),
                    (28, meta.uid()),
                    (32, meta.gid()),
                ] {
                    index[at + offset..at + offset + 4].copy_from_slice(&value.to_be_bytes());
                }
            }
            at += ((name_at - at + length) / 8 + 1) * 8;
        }
        let sum = Sha1::digest(index.get(..body).ok_or_else(bad)?);
        index[body..].copy_from_slice(&sum);
        Ok(index)
    }

    #[cfg(test)]
    mod tests;
}
