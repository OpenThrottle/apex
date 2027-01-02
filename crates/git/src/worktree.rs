//! Creating a git worktree: the branch and base-ref rules and `git worktree add`, shared by the
//! OT Loop and by chat turns that run in a new worktree. Every command is a typed argv through
//! [`Git`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use ot_domain::RepositoryId;
use tokio::sync::OwnedMutexGuard;
use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};
use crate::sparse::{NewWorktree, Sparse, add_worktree};

/// A folder-name-safe slug of `text`: lower-case ASCII letters, digits and single dashes.
pub fn slug(text: &str, max: usize) -> String {
    let mut slug = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= max {
            break;
        }
    }
    slug.trim_matches('-').to_owned()
}

/// One entry of `git worktree list --porcelain`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedWorktree {
    pub path: PathBuf,
    /// The checked-out branch, without `refs/heads/`; `None` when detached or bare.
    pub branch: Option<String>,
    /// The checked-out commit; `None` for a bare entry.
    pub head: Option<String>,
}

/// Parse the output of `git worktree list --porcelain`: blank-line separated blocks of
/// `worktree <path>`, `HEAD <sha>` and `branch refs/heads/<name>` lines.
#[must_use]
pub fn parse_worktree_list(porcelain: &str) -> Vec<ListedWorktree> {
    let mut out: Vec<ListedWorktree> = Vec::new();
    for line in porcelain.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            out.push(ListedWorktree {
                path: PathBuf::from(path),
                branch: None,
                head: None,
            });
        } else if let Some(current) = out.last_mut() {
            if let Some(sha) = line.strip_prefix("HEAD ") {
                current.head = Some(sha.to_owned());
            } else if let Some(branch) = line.strip_prefix("branch ") {
                current.branch = Some(
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(branch)
                        .to_owned(),
                );
            }
        }
    }
    out
}

/// The worktrees of the repository at `dir` (its primary checkout first).
///
/// # Errors
/// [`GitError`] when `git worktree list` fails.
pub async fn list_worktrees(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Vec<ListedWorktree>, GitError> {
    let listing = git
        .run(dir, &["worktree", "list", "--porcelain"], cancel)
        .await?;
    Ok(parse_worktree_list(&listing))
}

/// The commit `HEAD` is at in `dir` (`git rev-parse HEAD`).
///
/// # Errors
/// [`GitError`] when git fails, as in a repository without commits.
pub async fn head(git: &Git, dir: &Path, cancel: &CancellationToken) -> Result<String, GitError> {
    Ok(git
        .run(dir, &["rev-parse", "HEAD"], cancel)
        .await?
        .trim()
        .to_owned())
}

/// Whether `name` is a branch name git accepts (and cannot be read as an option).
pub async fn valid_branch(
    git: &Git,
    dir: &Path,
    name: &str,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    if name.is_empty() || name.starts_with('-') {
        return Ok(false);
    }
    Ok(git
        .output(dir, &["check-ref-format", "--branch", name], cancel)
        .await?
        .success)
}

/// Whether git could make a branch called `name`: a valid name that is not a folder of an existing
/// branch, nor under one (git keeps `fix` and `fix/login` from existing together). A branch of
/// exactly this name does not count: the caller numbers those.
///
/// # Errors
/// [`GitError`] when git cannot be run.
pub async fn branch_name_fits(
    git: &Git,
    dir: &Path,
    name: &str,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    if !valid_branch(git, dir, name, cancel).await? {
        return Ok(false);
    }
    for (at, _) in name.match_indices('/') {
        if resolves(git, dir, &format!("refs/heads/{}", &name[..at]), cancel).await {
            return Ok(false);
        }
    }
    let inside = format!("refs/heads/{name}/");
    let found = git
        .run(
            dir,
            &["for-each-ref", "--count=1", "--format=%(refname)", &inside],
            cancel,
        )
        .await?;
    Ok(found.trim().is_empty())
}

pub async fn resolves(git: &Git, dir: &Path, rev: &str, cancel: &CancellationToken) -> bool {
    let object = format!("{rev}^{{commit}}");
    git.output(dir, &["rev-parse", "--verify", "--quiet", &object], cancel)
        .await
        .is_ok_and(|out| out.success)
}

/// The ref a run branches from: the repository's default branch, or, with no default branch
/// recorded, whatever the primary checkout is on.
///
/// With `start_from_remote`, the branch is fetched from `remote` first (a failed fetch is a
/// warning, never an error (see [`base_ref_noting`])) and the start is the branch's configured upstream, else
/// `<remote>/<branch>`, else the local branch. Without it, the local branch wins and the remote
/// copy is only the fallback when no local branch exists.
pub async fn base_ref(
    git: &Git,
    primary: &Path,
    default_branch: Option<&str>,
    remote: &str,
    start_from_remote: bool,
    cancel: &CancellationToken,
) -> Result<String, GitError> {
    base_ref_noting(
        git,
        primary,
        default_branch,
        remote,
        start_from_remote,
        cancel,
    )
    .await
    .map(|(base, _)| base)
}

/// [`base_ref`], also returning why the fetch failed when a configured remote could not be
/// fetched (the ref is then whatever is local).
pub async fn base_ref_noting(
    git: &Git,
    primary: &Path,
    default_branch: Option<&str>,
    remote: &str,
    start_from_remote: bool,
    cancel: &CancellationToken,
) -> Result<(String, Option<String>), GitError> {
    let mut fetch_failure = None;
    let branch = match default_branch.map(str::trim).filter(|b| !b.is_empty()) {
        Some(branch) => branch.to_owned(),
        None => git
            .run(primary, &["symbolic-ref", "--short", "HEAD"], cancel)
            .await?
            .trim()
            .to_owned(),
    };
    if branch.starts_with('-') {
        return Err(GitError::Failed(format!("{branch:?} is not a branch name")));
    }
    let mut candidates = Vec::new();
    if start_from_remote {
        fetch_failure = fetch_base(git, primary, remote, &branch, cancel).await?;
        if let Some(upstream) = upstream_of(git, primary, &branch, cancel).await {
            candidates.push(upstream);
        }
        candidates.push(format!("{remote}/{branch}"));
        candidates.push(branch.clone());
    } else {
        candidates.push(branch.clone());
        candidates.push(format!("{remote}/{branch}"));
    }
    for candidate in candidates {
        if resolves(git, primary, &candidate, cancel).await {
            return Ok((candidate, fetch_failure));
        }
    }
    Err(GitError::Failed(format!(
        "the base branch {branch:?} does not exist in {}",
        primary.display()
    )))
}

/// `git fetch <remote> <branch>`. A repository without that remote is skipped quietly; any other
/// failure is a warning. Only a lost lease is an error.
async fn fetch_base(
    git: &Git,
    primary: &Path,
    remote: &str,
    branch: &str,
    cancel: &CancellationToken,
) -> Result<Option<String>, GitError> {
    if remote.starts_with('-') {
        return Ok(None);
    }
    let configured = git
        .output(primary, &["remote", "get-url", remote], cancel)
        .await?;
    if !configured.success {
        tracing::debug!(remote, "no such remote; starting from the local branch");
        return Ok(None);
    }
    match git.run(primary, &["fetch", remote, branch], cancel).await {
        Ok(_) => Ok(None),
        Err(GitError::Cancelled) => Err(GitError::Cancelled),
        Err(err) => {
            tracing::warn!(remote, branch, %err, "could not fetch the base branch; using what is local");
            Ok(Some(err.to_string()))
        }
    }
}

/// The upstream the local `branch` tracks (`origin/main`), if it has one.
async fn upstream_of(
    git: &Git,
    primary: &Path,
    branch: &str,
    cancel: &CancellationToken,
) -> Option<String> {
    let spec = format!("{branch}@{{upstream}}");
    let out = git
        .output(
            primary,
            &["rev-parse", "--abbrev-ref", "--symbolic-full-name", &spec],
            cancel,
        )
        .await
        .ok()?;
    let name = out.stdout.trim();
    (out.success && !name.is_empty()).then(|| name.to_owned())
}

/// The branch a worktree is on, if it is a git worktree at all.
pub async fn branch_of(git: &Git, dir: &Path, cancel: &CancellationToken) -> Option<String> {
    let out = git
        .output(dir, &["symbolic-ref", "--short", "HEAD"], cancel)
        .await
        .ok()?;
    out.success.then(|| out.stdout.trim().to_owned())
}

/// The branch `remote`'s HEAD points at (`refs/remotes/<remote>/HEAD`, set by `git clone` or
/// `git remote set-head`), without the remote's prefix: the remote's default branch as this
/// checkout last saw it. `None` when the remote has no HEAD recorded.
pub async fn remote_default_branch(
    git: &Git,
    primary: &Path,
    remote: &str,
    cancel: &CancellationToken,
) -> Option<String> {
    if remote.is_empty() || remote.starts_with('-') {
        return None;
    }
    let head = format!("refs/remotes/{remote}/HEAD");
    let out = git
        .output(
            primary,
            &["symbolic-ref", "--quiet", "--short", &head],
            cancel,
        )
        .await
        .ok()?;
    let name = out.stdout.trim();
    let branch = name.strip_prefix(remote)?.strip_prefix('/')?;
    (out.success && !branch.is_empty()).then(|| branch.to_owned())
}

/// Where a run's worktree goes.
#[derive(Clone, Copy, Debug)]
pub struct Placement<'a> {
    /// The repository's primary checkout, where `git worktree add` runs.
    pub primary: &'a Path,
    /// The folder worktrees are created in, and the run's folder name there.
    pub root: &'a Path,
    pub folder: &'a str,
    /// The folder an earlier attempt of the run recorded.
    pub existing: Option<&'a Path>,
    pub branch: &'a str,
    pub base: &'a str,
    /// Which files a worktree made here holds; one that is reused stays as it is.
    pub sparse: Sparse<'a>,
    /// Fill it from this repository's cache (see [`NewWorktree::fast_clone`]).
    pub fast_clone: Option<RepositoryId>,
}

/// What [`prepare`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub path: PathBuf,
    /// Whether it was made now, not reused.
    pub created: bool,
    /// Lines worth showing the user (see [`add_worktree`]).
    pub notices: Vec<String>,
}

/// Wait to be the only one making a worktree of the repository at `primary`, or deleting a branch
/// there, until the guard is dropped. Both write the shared `.git/config` (the branch's upstream),
/// and git does not wait for another git that holds its lock: it fails.
///
/// # Errors
/// `Cancelled` when `cancel` fires first.
pub async fn worktree_turn(
    primary: &Path,
    cancel: &CancellationToken,
) -> Result<OwnedMutexGuard<()>, GitError> {
    static TURNS: Mutex<Option<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = Mutex::new(None);
    let turn = {
        let mut turns = TURNS.lock().unwrap_or_else(PoisonError::into_inner);
        let turns = turns.get_or_insert_default();
        Arc::clone(turns.entry(primary.to_path_buf()).or_default())
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(GitError::Cancelled),
        guard = turn.lock_owned() => Ok(guard),
    }
}

/// Reuse the run's worktree if it still exists on its branch, else create one under the root:
/// a new branch from the base, or the existing branch when an earlier run left it. The
/// caller holds the repository's lock ([`crate::lock_repository`]).
pub async fn prepare(
    git: &Git,
    placement: Placement<'_>,
    cancel: &CancellationToken,
) -> Result<Prepared, GitError> {
    let Placement {
        primary,
        root,
        folder,
        existing,
        branch,
        base,
        sparse,
        fast_clone,
    } = placement;
    let path = root.join(folder);
    for candidate in existing.into_iter().chain([path.as_path()]) {
        if candidate.is_dir() {
            match branch_of(git, candidate, cancel).await {
                Some(on) if on == branch => {
                    return Ok(Prepared {
                        path: candidate.to_path_buf(),
                        created: false,
                        notices: Vec::new(),
                    });
                }
                on if candidate == path => {
                    return Err(GitError::Failed(format!(
                        "{} exists but is not a worktree on {branch} (it is on {on:?})",
                        path.display()
                    )));
                }
                _ => {}
            }
        }
    }
    std::fs::create_dir_all(root)
        .map_err(|err| GitError::Failed(format!("could not create {}: {err}", root.display())))?;
    // A worktree folder deleted by hand is still registered until pruned.
    git.run(primary, &["worktree", "prune"], cancel).await?;
    let new = NewWorktree {
        primary,
        path: &path,
        branch,
        base,
        sparse,
        fast_clone,
    };
    let notices = add_worktree(git, new, cancel).await?;
    Ok(Prepared {
        path,
        created: true,
        notices,
    })
}

/// Remove the worktree at `path` (`git worktree remove [--force] -- <path>`). Without `force` git itself declines one with changes or a lock; with it, git
/// drops the changes too, so only pass `force` for a worktree the user confirmed.
///
/// On Windows a folder with an open file, or that a program runs in, cannot be deleted, and git
/// would stop halfway with the worktree already forgotten. So it is only asked once nothing uses
/// the folder; one still in use after [`BUSY_LIMIT`] is refused whole, and can be removed later. What
/// git leaves all the same, a file opened meanwhile, is deleted here.
pub async fn remove_worktree(
    git: &Git,
    primary: &Path,
    path: &str,
    force: bool,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.extend(["--", path]);
    if cfg!(windows) {
        until_unused(Path::new(path), cancel).await?;
    }
    match git.run(primary, &args, cancel).await {
        Err(GitError::Failed(why)) if cfg!(windows) && Path::new(path).is_dir() => {
            let all = list_worktrees(git, primary, cancel).await?;
            if all.iter().any(|one| one.path == Path::new(path)) {
                return Err(GitError::Failed(why));
            }
            let folder = PathBuf::from(path);
            let removed =
                tokio::task::spawn_blocking(move || ot_platform::files::remove_tree(&folder))
                    .await
                    .map_err(|err| GitError::Failed(err.to_string()))?;
            removed.map_err(|err| {
                GitError::Failed(format!(
                    "could not delete all of {path}, which is in use: {err}"
                ))
            })
        }
        done => done.map(drop),
    }
}

/// How long a worktree still in use is waited for: a virus scanner or an indexer lets go of a file
/// within moments, a program somebody runs in it does not.
const BUSY_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Wait until the folder `path` can be renamed, which Windows only allows while nothing in it is
/// open and no program runs in it.
async fn until_unused(path: &Path, cancel: &CancellationToken) -> Result<(), GitError> {
    let Some(name) = path.file_name().filter(|_| path.is_dir()) else {
        return Ok(());
    };
    let mut aside = name.to_owned();
    aside.push(".removing");
    let aside = path.with_file_name(aside);
    let deadline = tokio::time::Instant::now() + BUSY_LIMIT;
    loop {
        let busy = match std::fs::rename(path, &aside) {
            Ok(()) => {
                // Back at once: git knows it by its name. Something may look into it just now.
                while let Err(err) = std::fs::rename(&aside, path) {
                    if tokio::time::Instant::now() >= deadline {
                        return Err(GitError::Failed(format!(
                            "could not rename {} back to {}: {err}",
                            aside.display(),
                            path.display()
                        )));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                return Ok(());
            }
            Err(err) => err,
        };
        if tokio::time::Instant::now() >= deadline {
            return Err(GitError::Failed(format!(
                "{} is in use, so it was left as it is. Close the programs and terminals that run \
                 in it, or have one of its files open, and try again ({busy})",
                path.display()
            )));
        }
        tokio::select! {
            () = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
            () = cancel.cancelled() => return Err(GitError::Cancelled),
        }
    }
}

/// Delete a local branch the caller has already proven merged. `git branch -d` first, which
/// refuses a branch git cannot see merged; only with `force_unmerged` (the caller's own proof,
/// such as a merged pull request, since `-d` refuses a squash- or rebase-merged branch) is
/// `-D` then tried. A name that is empty or could be read as an option is refused. On failure the
/// error is the one from `-d`.
pub async fn delete_branch(
    git: &Git,
    primary: &Path,
    branch: &str,
    force_unmerged: bool,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    if branch.is_empty() || branch.starts_with('-') {
        return Err(GitError::Failed(format!("{branch:?} is not a branch name")));
    }
    let _turn = worktree_turn(primary, cancel).await?;
    let soft = match git
        .run(primary, &["branch", "-d", "--", branch], cancel)
        .await
    {
        Ok(_) => return Ok(()),
        Err(GitError::Cancelled) => return Err(GitError::Cancelled),
        Err(err) => err,
    };
    if force_unmerged {
        match git
            .run(primary, &["branch", "-D", "--", branch], cancel)
            .await
        {
            Ok(_) => return Ok(()),
            Err(GitError::Cancelled) => return Err(GitError::Cancelled),
            Err(_) => {}
        }
    }
    Err(soft)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{repo, sh};

    #[test]
    fn the_worktree_list_gives_path_branch_and_head() {
        let listed = parse_worktree_list(
            "worktree /r\nHEAD aaa\nbranch refs/heads/main\n\nworktree /w\nHEAD bbb\ndetached\n",
        );
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].path, PathBuf::from("/r"));
        assert_eq!(listed[0].branch.as_deref(), Some("main"));
        assert_eq!(listed[0].head.as_deref(), Some("aaa"));
        assert_eq!(listed[1].branch, None);
        assert_eq!(listed[1].head.as_deref(), Some("bbb"));
    }

    #[test]
    fn slugs_are_folder_safe() {
        assert_eq!(
            slug("Add the OT Loop: runner!", 60),
            "add-the-ot-loop-runner"
        );
        assert_eq!(slug("--x--", 60), "x");
        assert_eq!(slug("abcdefghij", 4), "abcd");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn worktrees_made_at_the_same_time_do_not_fail_each_other() {
        let dir = repo();
        let root = tempfile::tempdir().expect("tempdir");
        // A base with an upstream, which `worktree add` writes to the shared config.
        sh(dir.path(), &["branch", "-f", "base"]);
        sh(dir.path(), &["config", "branch.autoSetupMerge", "always"]);
        let mut made = tokio::task::JoinSet::new();
        for n in 0..12 {
            let (primary, root) = (dir.path().to_path_buf(), root.path().to_path_buf());
            made.spawn(async move {
                let name = format!("side-{n}");
                let placement = Placement {
                    primary: &primary,
                    root: &root,
                    folder: &name,
                    existing: None,
                    branch: &name,
                    base: "base",
                    sparse: Sparse::Off,
                    fast_clone: None,
                };
                prepare(&Git::new("git"), placement, &CancellationToken::new()).await
            });
        }
        for result in made.join_all().await {
            let made = result.expect("a worktree");
            assert!(made.created && made.path.is_dir());
        }
    }

    #[tokio::test]
    async fn a_name_that_is_a_folder_of_a_branch_or_under_one_does_not_fit() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        for branch in ["fix", "team/login/one"] {
            sh(dir.path(), &["branch", branch]);
        }
        for (name, fits) in [
            ("feat/login", true),
            ("fix", true),
            ("fixes/login", true),
            ("team/log", true),
            ("fix/login", false),
            ("team", false),
            ("team/login", false),
            ("a b", false),
        ] {
            let got = branch_name_fits(&git, dir.path(), name, &cancel).await;
            assert_eq!(got.expect("git"), fits, "{name}");
        }
    }

    #[tokio::test]
    async fn removing_a_worktree_needs_force_for_changes() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        let tree = tempfile::tempdir().expect("tempdir");
        let path = tree.path().join("-odd name");
        let text = path.to_string_lossy().into_owned();
        sh(
            dir.path(),
            &["worktree", "add", "-q", "-b", "side", "--", &text],
        );
        std::fs::write(path.join("dirty"), "x").expect("write");
        let refused = remove_worktree(&git, dir.path(), &text, false, &cancel).await;
        assert!(refused.is_err() && path.is_dir());
        remove_worktree(&git, dir.path(), &text, true, &cancel)
            .await
            .expect("forced removal");
        assert!(!path.exists());
    }

    /// A worktree `side` of `dir`, in a new folder under `parent`.
    async fn side(git: &Git, dir: &Path, parent: &Path) -> String {
        let text = parent.join("tree").to_string_lossy().into_owned();
        let args = ["worktree", "add", "-q", "-b", "side", "--", &text];
        let added = git.run(dir, &args, &CancellationToken::new()).await;
        added.expect("worktree add");
        text
    }

    /// Windows' own limit is 260 characters unless a program asks for more.
    #[tokio::test]
    async fn a_worktree_with_a_path_past_260_characters_is_made_and_removed() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        std::fs::write(dir.path().join("short"), "deep").expect("write");
        let deep = format!("{0}/{0}/{0}/{0}/{0}/{0}/file.txt", "d".repeat(50));
        // Into the index alone: the primary checkout's own tools need not write such a path.
        let blob = git.run(dir.path(), &["hash-object", "-w", "short"], &cancel);
        let blob = blob.await.expect("hash-object");
        let entry = format!("100644,{},{deep}", blob.trim());
        sh(
            dir.path(),
            &["update-index", "--add", "--cacheinfo", &entry],
        );
        sh(dir.path(), &["commit", "-q", "-m", "deep"]);

        let tree = tempfile::tempdir().expect("tempdir");
        let text = side(&git, dir.path(), tree.path()).await;
        let file = Path::new(&text).join(&deep);
        assert!(file.as_os_str().len() > 260);
        assert_eq!(std::fs::read_to_string(&file).expect("read"), "deep");
        std::fs::write(&file, "changed").expect("write");
        let status = git.run(Path::new(&text), &["status", "--porcelain"], &cancel);
        assert_eq!(status.await.expect("status").trim(), format!("M {deep}"));
        remove_worktree(&git, dir.path(), &text, true, &cancel)
            .await
            .expect("removed");
        assert!(!Path::new(&text).exists());
    }

    /// What Git for Windows sets up by default. A checkout it wrote with CRLF is not a changed one.
    #[tokio::test]
    async fn a_worktree_with_crlf_files_is_clean_and_removed_without_force() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        std::fs::write(dir.path().join("lines"), "one\ntwo\n").expect("write");
        sh(dir.path(), &["add", "--", "lines"]);
        sh(dir.path(), &["commit", "-q", "-m", "lines"]);
        sh(dir.path(), &["config", "core.autocrlf", "true"]);

        let tree = tempfile::tempdir().expect("tempdir");
        let text = side(&git, dir.path(), tree.path()).await;
        let lines = std::fs::read(Path::new(&text).join("lines")).expect("read");
        assert_eq!(lines, b"one\r\ntwo\r\n");
        let status = git.run(Path::new(&text), &["status", "--porcelain"], &cancel);
        assert_eq!(status.await.expect("status"), "");
        remove_worktree(&git, dir.path(), &text, false, &cancel)
            .await
            .expect("removed");
        assert!(!Path::new(&text).exists());
    }

    /// A file open in `tree` in a way that keeps Windows from deleting it, as an editor may.
    #[cfg(windows)]
    fn hold(tree: &str) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt as _;
        /// `FILE_SHARE_READ`.
        const READ_ONLY: u32 = 1;
        let mut options = std::fs::File::options();
        options.read(true).share_mode(READ_ONLY);
        options.open(Path::new(tree).join("a")).expect("open")
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_worktree_in_use_for_a_moment_is_removed_all_the_same() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        let tree = tempfile::tempdir().expect("tempdir");
        let text = side(&git, dir.path(), tree.path()).await;
        let held = hold(&text);
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(2));
            drop(held);
        });
        remove_worktree(&git, dir.path(), &text, false, &cancel)
            .await
            .expect("removed");
        release.join().expect("released");
        assert!(!Path::new(&text).exists());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_worktree_that_stays_in_use_says_why_it_is_still_there() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        let tree = tempfile::tempdir().expect("tempdir");
        let text = side(&git, dir.path(), tree.path()).await;
        let held = hold(&text);
        let kept = remove_worktree(&git, dir.path(), &text, false, &cancel).await;
        let why = kept.expect_err("a file is open").to_string();
        assert!(why.contains("is in use"), "{why}");
        // Nothing of it was deleted.
        assert!(Path::new(&text).join("a").is_file());
        assert!(Path::new(&text).is_dir());
        drop(held);
    }

    #[tokio::test]
    async fn deleting_a_branch_is_soft_unless_forced() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        sh(dir.path(), &["branch", "merged"]);
        delete_branch(&git, dir.path(), "merged", false, &cancel)
            .await
            .expect("merged branch");
        // A branch with a commit main lacks: `-d` refuses, `-D` is allowed only when asked.
        sh(dir.path(), &["switch", "-q", "-c", "ahead"]);
        std::fs::write(dir.path().join("b"), "b").expect("write");
        sh(dir.path(), &["add", "--", "b"]);
        sh(dir.path(), &["commit", "-q", "-m", "b"]);
        sh(dir.path(), &["switch", "-q", "main"]);
        assert!(
            delete_branch(&git, dir.path(), "ahead", false, &cancel)
                .await
                .is_err()
        );
        assert!(resolves(&git, dir.path(), "refs/heads/ahead", &cancel).await);
        delete_branch(&git, dir.path(), "ahead", true, &cancel)
            .await
            .expect("forced");
        assert!(!resolves(&git, dir.path(), "refs/heads/ahead", &cancel).await);
    }

    #[tokio::test]
    async fn a_remote_default_branch_comes_from_its_head() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        assert_eq!(
            remote_default_branch(&git, dir.path(), "origin", &cancel).await,
            None
        );
        sh(dir.path(), &["branch", "trunk"]);
        sh(
            dir.path(),
            &["update-ref", "refs/remotes/origin/trunk", "trunk"],
        );
        sh(
            dir.path(),
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/trunk",
            ],
        );
        assert_eq!(
            remote_default_branch(&git, dir.path(), "origin", &cancel)
                .await
                .as_deref(),
            Some("trunk")
        );
        assert_eq!(
            remote_default_branch(&git, dir.path(), "upstream", &cancel).await,
            None
        );
        assert_eq!(
            remote_default_branch(&git, dir.path(), "-x", &cancel).await,
            None
        );
    }

    #[tokio::test]
    async fn an_option_shaped_branch_is_refused_without_running_git() {
        let dir = repo();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        assert!(
            delete_branch(&git, dir.path(), "-D", true, &cancel)
                .await
                .is_err()
        );
        assert!(
            delete_branch(&git, dir.path(), "", true, &cancel)
                .await
                .is_err()
        );
    }
}
