//! Snapshots of a working tree, and restoring one (OT plan a2a61f62, decisions 16 to 19): what
//! `chat.rewind` is built on. A snapshot is one commit under a ref (by convention
//! `refs/openthrottle/snapshots/<chat>/<turn>`) holding every tracked file as it is on disk plus
//! every untracked, non-ignored file: the "stash create plus untracked files" in a single object.
//!
//! # Taking one
//!
//! [`snapshot`] never touches the working tree, the index or `HEAD`. The commands, in order:
//!
//! 1. `git rev-parse --absolute-git-dir` and `git rev-parse --path-format=absolute --git-path index`
//!    find the real index; it is copied to a temporary file inside the git directory.
//! 2. `GIT_INDEX_FILE=<copy> git add -A` stages tracked changes, deletions and untracked files
//!    into the copy (ignored files stay out).
//! 3. `GIT_INDEX_FILE=<copy> git write-tree` writes the tree.
//! 4. `git commit-tree <tree> [-p HEAD] -m ...` makes the commit: its parent is the current `HEAD`
//!    commit (none in a repository without commits), its message carries [`MARKER`], the `HEAD`
//!    sha and the branch.
//! 5. `git update-ref <ref> <commit>` keeps it alive.
//!
//! The temporary index is removed afterwards, success or not.
//!
//! # Restoring one
//!
//! [`restore`] makes the files and `HEAD` match the snapshot, without switching branches:
//!
//! 1. The current branch must equal the snapshot's, else [`GitError::BranchChanged`]. Nothing was
//!    changed by then.
//! 2. `git read-tree --reset -u <snapshot>` makes the index and the working tree equal the
//!    snapshot's tree: files in it are written, tracked files not in it are deleted.
//! 3. `git clean -fdq` removes the untracked, non-ignored files the snapshot did not have (files
//!    created after it). Files the snapshot held untracked are in the index at this point, so they
//!    stay. Ignored files are never touched by either step.
//! 4. `git reset -q --mixed <head>` moves the branch to the snapshot's `HEAD` commit and sets the
//!    index to that commit's tree (`git read-tree --empty` for a snapshot of a repository with no
//!    commits, after deleting the branch ref).
//!
//! **The index is left equal to the snapshot's `HEAD` commit**; everything the snapshot held on top
//! of it is a working-tree change: modified and deleted tracked files are unstaged changes, and
//! files that were new at the time (staged or untracked) are untracked. Whether a change was
//! staged or not when the snapshot was taken is not kept. A submodule's own working tree is not
//! touched by its parent's restore: a submodule is a repository of its own and has its own
//! snapshot.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};
use crate::inspect::{current_branch, remote_tracking_copies};
use crate::sparse::{is_sparse, stage_all};
use crate::worktree::resolves;

/// The line in a snapshot commit's message that says otd made it.
pub const MARKER: &str = "ot-snapshot: v1";

/// The author and committer of a snapshot commit, so no git identity needs to be configured.
const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "OpenThrottle snapshot"),
    ("GIT_AUTHOR_EMAIL", "snapshot@openthrottle.invalid"),
    ("GIT_COMMITTER_NAME", "OpenThrottle snapshot"),
    ("GIT_COMMITTER_EMAIL", "snapshot@openthrottle.invalid"),
];

/// A snapshot read back from its ref.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// The snapshot commit: its tree is the working tree as it was.
    pub commit: String,
    /// The `HEAD` commit when it was taken; `None` in a repository with no commits.
    pub head: Option<String>,
    /// The branch `HEAD` was on; `None` for a detached `HEAD`.
    pub branch: Option<String>,
}

/// The commits a restore would drop from the branch, as counted by [`dropped_commits`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DroppedCommits {
    /// Commits on `HEAD` that the snapshot's `HEAD` does not have.
    pub dropped: u32,
    /// Of those, the ones no remote-tracking ref has.
    pub unpushed: u32,
    /// Of those, the ones the branch's remote-tracking copies or upstream have (a remote that holds
    /// commits the restore drops locally).
    pub on_upstream: u32,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Removes the temporary index when dropped.
struct TempIndex(PathBuf);

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn rev_parse_path(
    git: &Git,
    dir: &Path,
    args: &[&str],
    cancel: &CancellationToken,
) -> Result<PathBuf, GitError> {
    let out = git.run(dir, args, cancel).await?;
    let path = out.trim();
    if path.is_empty() {
        return Err(GitError::Failed(format!(
            "git {} printed nothing",
            args.first().copied().unwrap_or("rev-parse")
        )));
    }
    Ok(PathBuf::from(path))
}

/// The tree of the working tree at `dir` right now: tracked files as on disk (staged and unstaged
/// changes, deletions) and untracked, non-ignored files, built in a temporary copy of the index.
/// Changes nothing in the repository but adds objects to its database.
pub async fn capture_tree(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<String, GitError> {
    let git_dir = rev_parse_path(git, dir, &["rev-parse", "--absolute-git-dir"], cancel).await?;
    let index = rev_parse_path(
        git,
        dir,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        cancel,
    )
    .await?;
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = TempIndex(git_dir.join(format!("ot-snapshot-{}-{n}.index", std::process::id())));
    if index.exists() {
        std::fs::copy(&index, &temp.0).map_err(|err| {
            GitError::Failed(format!("could not copy the index for a snapshot: {err}"))
        })?;
    }
    let env: [(&str, &std::ffi::OsStr); 1] = [("GIT_INDEX_FILE", temp.0.as_os_str())];
    stage_all(git, dir, &[], &env, cancel).await?;
    let tree = git.run_env(dir, &["write-tree"], &env, cancel).await?;
    Ok(tree.trim().to_owned())
}

async fn head_commit(git: &Git, dir: &Path, cancel: &CancellationToken) -> Option<String> {
    let out = git
        .output(
            dir,
            &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
            cancel,
        )
        .await
        .ok()?;
    let sha = out.stdout.trim();
    (out.success && !sha.is_empty()).then(|| sha.to_owned())
}

/// Capture the working tree at `dir` under `ref_name` without changing it, the index or `HEAD`
/// (see the module docs for the commands). A repository without commits gets a parentless
/// snapshot. An existing ref of that name is replaced.
pub async fn snapshot(
    git: &Git,
    dir: &Path,
    ref_name: &str,
    cancel: &CancellationToken,
) -> Result<Snapshot, GitError> {
    let head = head_commit(git, dir, cancel).await;
    let branch = current_branch(git, dir, cancel).await?;
    let tree = capture_tree(git, dir, cancel).await?;
    let mut message = format!("openthrottle snapshot\n\n{MARKER}\n");
    if let Some(head) = &head {
        message.push_str(&format!("head: {head}\n"));
    }
    if let Some(branch) = &branch {
        message.push_str(&format!("branch: {branch}\n"));
    }
    let mut args: Vec<&str> = vec!["commit-tree", &tree];
    if let Some(head) = &head {
        args.extend(["-p", head]);
    }
    args.extend(["-m", &message]);
    let env: Vec<(&str, OsString)> = IDENTITY
        .iter()
        .map(|(key, value)| (*key, OsString::from(value)))
        .collect();
    let env_refs: Vec<(&str, &std::ffi::OsStr)> = env
        .iter()
        .map(|(key, value)| (*key, value.as_os_str()))
        .collect();
    let commit = git
        .run_env(dir, &args, &env_refs, cancel)
        .await?
        .trim()
        .to_owned();
    git.run(dir, &["update-ref", ref_name, &commit], cancel)
        .await?;
    Ok(Snapshot {
        commit,
        head,
        branch,
    })
}

/// Read the snapshot under `ref_name`: `None` when the ref does not exist, an error when it holds
/// something that is not a snapshot of otd's.
pub async fn read_snapshot(
    git: &Git,
    dir: &Path,
    ref_name: &str,
    cancel: &CancellationToken,
) -> Result<Option<Snapshot>, GitError> {
    let object = format!("{ref_name}^{{commit}}");
    let out = git
        .output(dir, &["rev-parse", "--verify", "--quiet", &object], cancel)
        .await?;
    let commit = out.stdout.trim().to_owned();
    if !out.success || commit.is_empty() {
        return Ok(None);
    }
    let raw = git
        .run(dir, &["cat-file", "commit", &commit], cancel)
        .await?;
    let message = raw.split_once("\n\n").map_or("", |(_, message)| message);
    if !message.lines().any(|line| line == MARKER) {
        return Err(GitError::Failed(format!("{ref_name} is not a snapshot")));
    }
    let field = |name: &str| {
        message
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    Ok(Some(Snapshot {
        commit,
        head: field("head: "),
        branch: field("branch: "),
    }))
}

/// Make the working tree at `dir` equal to `snap` and `HEAD` equal to its `head`, on the branch it
/// was taken on (see the module docs for the commands and the index state left behind).
///
/// [`GitError::BranchChanged`] when the branch differs; nothing has been touched then. Any other
/// error may leave the tree part way: callers that need all-or-none take a snapshot of the current
/// state first and restore that on failure.
pub async fn restore(
    git: &Git,
    dir: &Path,
    snap: &Snapshot,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    let current = current_branch(git, dir, cancel).await?;
    if current != snap.branch {
        return Err(GitError::BranchChanged {
            snapshot: snap.branch.clone(),
            current,
        });
    }
    // A snapshot of a repository with no commits: the branch must not exist afterwards.
    if snap.head.is_none()
        && let Some(branch) = &snap.branch
        && head_commit(git, dir, cancel).await.is_some()
    {
        let full = format!("refs/heads/{branch}");
        git.run(dir, &["update-ref", "-d", &full], cancel).await?;
    }
    git.run(dir, &["read-tree", "--reset", "-u", &snap.commit], cancel)
        .await?;
    git.run(dir, &["clean", "-fdq"], cancel).await?;
    if is_sparse(git, dir, cancel).await? {
        restore_outside_patterns(git, dir, snap, cancel).await?;
    }
    match &snap.head {
        Some(head) => {
            git.run(dir, &["reset", "-q", "--mixed", head, "--"], cancel)
                .await?;
        }
        None => {
            git.run(dir, &["read-tree", "--empty"], cancel).await?;
        }
    }
    Ok(())
}

/// In a sparse working tree `read-tree` leaves out what the patterns do, and with it any change the
/// snapshot holds there. Put the files that differ from the snapshot's `head` on disk after all.
async fn restore_outside_patterns(
    git: &Git,
    dir: &Path,
    snap: &Snapshot,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    let mut args = vec![
        "diff-tree",
        "-r",
        "--root",
        "--no-commit-id",
        "--name-only",
        "--no-renames",
        "--diff-filter=d",
        "-z",
    ];
    if let Some(head) = &snap.head {
        args.push(head);
    }
    args.push(&snap.commit);
    let changed = git.run(dir, &args, cancel).await?;
    let paths: Vec<&str> = changed
        .split('\0')
        .filter(|path| !path.is_empty())
        .collect();
    let literal: [(&str, &std::ffi::OsStr); 1] = [("GIT_LITERAL_PATHSPECS", "1".as_ref())];
    // In batches, so a large change does not outgrow the command line.
    for batch in paths.chunks(200) {
        let mut args = vec![
            "checkout",
            "--quiet",
            "--ignore-skip-worktree-bits",
            &snap.commit,
            "--",
        ];
        args.extend_from_slice(batch);
        git.run_env(dir, &args, &literal, cancel).await?;
    }
    Ok(())
}

/// The paths that differ between the working tree at `dir` now (untracked files included) and
/// `snap`: what a restore would change. Sorted.
pub async fn files_changed(
    git: &Git,
    dir: &Path,
    snap: &Snapshot,
    cancel: &CancellationToken,
) -> Result<Vec<String>, GitError> {
    let now = capture_tree(git, dir, cancel).await?;
    let then = format!("{}^{{tree}}", snap.commit);
    let out = git
        .run(
            dir,
            &[
                "diff-tree",
                "-r",
                "--name-only",
                "--no-renames",
                "-z",
                &then,
                &now,
            ],
            cancel,
        )
        .await?;
    let mut paths: Vec<String> = out
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect();
    paths.sort();
    Ok(paths)
}

async fn count(
    git: &Git,
    dir: &Path,
    args: &[&str],
    cancel: &CancellationToken,
) -> Result<u32, GitError> {
    let out = git.run(dir, args, cancel).await?;
    out.trim()
        .parse()
        .map_err(|_| GitError::Failed(format!("git rev-list printed {:?}", out.trim())))
}

/// The commits on `HEAD` that restoring `snap` would drop from the branch, and which of them a
/// remote has. Reads local refs only (no fetch). A repository with no commits drops none.
pub async fn dropped_commits(
    git: &Git,
    dir: &Path,
    snap: &Snapshot,
    cancel: &CancellationToken,
) -> Result<DroppedCommits, GitError> {
    if head_commit(git, dir, cancel).await.is_none() {
        return Ok(DroppedCommits::default());
    }
    let range = snap
        .head
        .as_ref()
        .map_or_else(|| "HEAD".to_owned(), |head| format!("{head}..HEAD"));
    let dropped = count(git, dir, &["rev-list", "--count", &range], cancel).await?;
    if dropped == 0 {
        return Ok(DroppedCommits::default());
    }
    let unpushed = count(
        git,
        dir,
        &["rev-list", "--count", &range, "--not", "--remotes"],
        cancel,
    )
    .await?;
    let mut copies = match &snap.branch {
        Some(branch) => remote_tracking_copies(git, dir, branch, cancel).await?,
        None => Vec::new(),
    };
    let upstream = git
        .output(
            dir,
            &[
                "rev-parse",
                "--symbolic-full-name",
                "--verify",
                "--quiet",
                "@{upstream}",
            ],
            cancel,
        )
        .await?;
    let upstream = upstream.stdout.trim();
    if upstream_is_usable(snap, upstream, &copies) {
        copies.push(upstream.to_owned());
    }
    let on_upstream = if copies.is_empty() {
        0
    } else {
        let mut args: Vec<&str> = vec!["rev-list", "--count", &range, "--not"];
        args.extend(copies.iter().map(String::as_str));
        dropped - count(git, dir, &args, cancel).await?.min(dropped)
    };
    Ok(DroppedCommits {
        dropped,
        unpushed: unpushed.min(dropped),
        on_upstream,
    })
}

fn upstream_is_usable(snap: &Snapshot, upstream: &str, copies: &[String]) -> bool {
    snap.branch.is_some()
        && upstream.starts_with("refs/remotes/")
        && !copies.iter().any(|c| c == upstream)
}

/// The refs under `prefix` (a ref prefix ending in `/`), as full names.
pub async fn list_refs(
    git: &Git,
    dir: &Path,
    prefix: &str,
    cancel: &CancellationToken,
) -> Result<Vec<String>, GitError> {
    let out = git
        .run(
            dir,
            &["for-each-ref", "--format=%(refname)", prefix],
            cancel,
        )
        .await?;
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Delete the named refs; one that is already gone is not an error. Returns how many went.
pub async fn delete_refs(
    git: &Git,
    dir: &Path,
    refs: &[String],
    cancel: &CancellationToken,
) -> Result<u32, GitError> {
    let mut deleted = 0;
    for name in refs {
        if git
            .output(dir, &["update-ref", "-d", name], cancel)
            .await?
            .success
        {
            deleted += 1;
        }
    }
    Ok(deleted)
}

/// Delete every ref under `prefix` that is not in `keep`. Returns how many went.
pub async fn prune_snapshots(
    git: &Git,
    dir: &Path,
    prefix: &str,
    keep: &[String],
    cancel: &CancellationToken,
) -> Result<u32, GitError> {
    let stale: Vec<String> = list_refs(git, dir, prefix, cancel)
        .await?
        .into_iter()
        .filter(|name| !keep.contains(name))
        .collect();
    delete_refs(git, dir, &stale, cancel).await
}

/// Delete every ref under `prefix` (a chat's snapshots). Returns how many went.
pub async fn delete_snapshot_refs(
    git: &Git,
    dir: &Path,
    prefix: &str,
    cancel: &CancellationToken,
) -> Result<u32, GitError> {
    prune_snapshots(git, dir, prefix, &[], cancel).await
}

/// Whether a ref exists.
pub async fn ref_exists(git: &Git, dir: &Path, name: &str, cancel: &CancellationToken) -> bool {
    resolves(git, dir, name, cancel).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    use crate::testing::{sh, write};

    fn read(dir: &Path, file: &str) -> Option<String> {
        std::fs::read_to_string(dir.join(file)).ok()
    }

    /// A repository on `main` with `a.txt`, `b.txt` and an ignore file for `*.log`.
    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        sh(dir.path(), &["init", "-q", "-b", "main"]);
        write(dir.path(), "a.txt", "a1");
        write(dir.path(), "b.txt", "b1");
        write(dir.path(), ".gitignore", "*.log\n");
        sh(dir.path(), &["add", "-A"]);
        sh(dir.path(), &["commit", "-q", "-m", "one"]);
        dir
    }

    const REF: &str = "refs/openthrottle/snapshots/chat/turn1";

    fn tools() -> (Git, CancellationToken) {
        (Git::new("git"), CancellationToken::new())
    }

    #[tokio::test]
    async fn a_snapshot_captures_everything_and_changes_nothing() {
        let dir = repo();
        let p = dir.path();
        let (git, cancel) = tools();
        write(p, "a.txt", "a2 staged");
        sh(p, &["add", "a.txt"]);
        write(p, "b.txt", "b2 unstaged");
        write(p, "new-untracked.txt", "u");
        write(p, "deep/er/untracked.txt", "d");
        write(p, "noise.log", "ignored");
        let before_status = sh(p, &["status", "--porcelain", "--untracked-files=all"]);
        let before_index = sh(p, &["ls-files", "--stage"]);
        let before_head = sh(p, &["rev-parse", "HEAD"]);

        let snap = snapshot(&git, p, REF, &cancel).await.expect("snapshot");

        assert_eq!(
            sh(p, &["status", "--porcelain", "--untracked-files=all"]),
            before_status
        );
        assert_eq!(sh(p, &["ls-files", "--stage"]), before_index);
        assert_eq!(sh(p, &["rev-parse", "HEAD"]), before_head);
        assert_eq!(read(p, "a.txt").as_deref(), Some("a2 staged"));
        assert_eq!(snap.head.as_deref(), Some(before_head.trim()));
        assert_eq!(snap.branch.as_deref(), Some("main"));
        let files = sh(p, &["ls-tree", "-r", "--name-only", &snap.commit]);
        let files: Vec<&str> = files.lines().collect();
        assert!(files.contains(&"new-untracked.txt"), "{files:?}");
        assert!(files.contains(&"deep/er/untracked.txt"), "{files:?}");
        assert!(!files.contains(&"noise.log"), "{files:?}");
        assert_eq!(
            sh(p, &["show", &format!("{}:a.txt", snap.commit)]),
            "a2 staged"
        );
        assert_eq!(
            sh(p, &["show", &format!("{}:b.txt", snap.commit)]),
            "b2 unstaged"
        );
        assert_eq!(
            sh(p, &["rev-parse", &format!("{}^", snap.commit)]),
            before_head
        );
        let read_back = read_snapshot(&git, p, REF, &cancel).await.expect("read");
        assert_eq!(read_back, Some(snap));
        // No temporary index left behind.
        let leftovers = std::fs::read_dir(p.join(".git"))
            .expect("read_dir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("ot-snapshot-"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[tokio::test]
    async fn a_missing_ref_reads_as_none_and_a_foreign_one_is_refused() {
        let dir = repo();
        let p = dir.path();
        let (git, cancel) = tools();
        assert_eq!(
            read_snapshot(&git, p, REF, &cancel).await.expect("read"),
            None
        );
        sh(p, &["update-ref", REF, "HEAD"]);
        assert!(read_snapshot(&git, p, REF, &cancel).await.is_err());
    }

    #[tokio::test]
    async fn restore_brings_back_files_commits_and_removes_what_came_after() {
        let dir = repo();
        let p = dir.path();
        let (git, cancel) = tools();
        let head = sh(p, &["rev-parse", "HEAD"]).trim().to_owned();
        write(p, "a.txt", "a-snap");
        write(p, "untracked-then.txt", "kept");
        write(p, "keep.log", "ignored at snapshot");
        let snap = snapshot(&git, p, REF, &cancel).await.expect("snapshot");

        // Afterwards: a commit, edits, a new file, a deleted file, a new ignored file.
        write(p, "a.txt", "a-later");
        write(p, "created-after.txt", "x");
        write(p, "dir-after/x.txt", "x");
        std::fs::remove_file(p.join("b.txt")).expect("rm");
        std::fs::remove_file(p.join("untracked-then.txt")).expect("rm");
        write(p, "keep.log", "changed ignored");
        write(p, "second.log", "ignored later");
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "two"]);
        write(p, "c.txt", "c");
        write(p, "created-last.txt", "y");

        restore(&git, p, &snap, &cancel).await.expect("restore");

        assert_eq!(sh(p, &["rev-parse", "HEAD"]).trim(), head);
        assert_eq!(sh(p, &["symbolic-ref", "--short", "HEAD"]).trim(), "main");
        assert_eq!(read(p, "a.txt").as_deref(), Some("a-snap"));
        assert_eq!(read(p, "b.txt").as_deref(), Some("b1"));
        assert_eq!(read(p, "untracked-then.txt").as_deref(), Some("kept"));
        assert_eq!(read(p, "created-after.txt"), None);
        assert_eq!(read(p, "created-last.txt"), None);
        assert_eq!(read(p, "c.txt"), None);
        assert!(!p.join("dir-after").exists());
        // Ignored files are untouched, never restored or removed.
        assert_eq!(read(p, "keep.log").as_deref(), Some("changed ignored"));
        assert_eq!(read(p, "second.log").as_deref(), Some("ignored later"));
        // The index equals HEAD; the snapshot's changes are working-tree changes.
        assert_eq!(sh(p, &["diff", "--cached", "--name-only"]), "");
        let status = sh(p, &["status", "--porcelain", "--untracked-files=all"]);
        assert_eq!(status, " M a.txt\n?? untracked-then.txt\n");
        // A snapshot taken now is the same tree as the one restored.
        assert_eq!(
            files_changed(&git, p, &snap, &cancel).await.expect("diff"),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    async fn restore_refuses_another_branch_and_changes_nothing() {
        let dir = repo();
        let p = dir.path();
        let (git, cancel) = tools();
        let snap = snapshot(&git, p, REF, &cancel).await.expect("snapshot");
        sh(p, &["switch", "-q", "-c", "other"]);
        write(p, "a.txt", "changed");
        let err = restore(&git, p, &snap, &cancel).await.expect_err("refused");
        assert!(
            matches!(
                &err,
                GitError::BranchChanged { snapshot: Some(s), current: Some(c) } if s == "main" && c == "other"
            ),
            "{err:?}"
        );
        assert_eq!(read(p, "a.txt").as_deref(), Some("changed"));
        sh(p, &["checkout", "-q", "--detach"]);
        assert!(matches!(
            restore(&git, p, &snap, &cancel).await,
            Err(GitError::BranchChanged { current: None, .. })
        ));
    }

    #[tokio::test]
    async fn a_detached_head_is_restored_as_detached() {
        let dir = repo();
        let p = dir.path();
        let (git, cancel) = tools();
        sh(p, &["checkout", "-q", "--detach"]);
        let head = sh(p, &["rev-parse", "HEAD"]).trim().to_owned();
        let snap = snapshot(&git, p, REF, &cancel).await.expect("snapshot");
        assert_eq!(snap.branch, None);
        write(p, "a.txt", "later");
        sh(p, &["commit", "-q", "-am", "later"]);
        restore(&git, p, &snap, &cancel).await.expect("restore");
        assert_eq!(sh(p, &["rev-parse", "HEAD"]).trim(), head);
        assert_eq!(read(p, "a.txt").as_deref(), Some("a1"));
    }

    #[tokio::test]
    async fn a_repository_with_no_commits_snapshots_and_restores() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path();
        sh(p, &["init", "-q", "-b", "main"]);
        let (git, cancel) = tools();
        write(p, "first.txt", "1");
        let snap = snapshot(&git, p, REF, &cancel).await.expect("snapshot");
        assert_eq!(snap.head, None);
        assert_eq!(snap.branch.as_deref(), Some("main"));
        assert_eq!(
            sh(p, &["rev-list", "--parents", "-n1", &snap.commit]).trim(),
            snap.commit
        );
        assert_eq!(
            read_snapshot(&git, p, REF, &cancel).await.expect("read"),
            Some(snap.clone())
        );
        write(p, "second.txt", "2");
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "first commit"]);
        write(p, "third.txt", "3");
        restore(&git, p, &snap, &cancel).await.expect("restore");
        assert_eq!(read(p, "first.txt").as_deref(), Some("1"));
        assert_eq!(read(p, "second.txt"), None);
        assert_eq!(read(p, "third.txt"), None);
        let unborn = Command::new("git")
            .arg("-C")
            .arg(p)
            .args(["rev-parse", "--verify", "-q", "HEAD"])
            .status()
            .expect("git");
        assert!(!unborn.success(), "the branch has no commits again");
        assert_eq!(sh(p, &["ls-files"]), "");
    }

    #[tokio::test]
    async fn drift_counts_files_and_commits_and_sees_the_remote() {
        let origin = tempfile::tempdir().expect("tempdir");
        sh(origin.path(), &["init", "-q", "--bare", "-b", "main"]);
        let dir = repo();
        let p = dir.path();
        let (git, cancel) = tools();
        sh(
            p,
            &[
                "remote",
                "add",
                "origin",
                origin.path().to_str().expect("utf8"),
            ],
        );
        sh(p, &["push", "-q", "-u", "origin", "main"]);
        let snap = snapshot(&git, p, REF, &cancel).await.expect("snapshot");
        assert_eq!(
            dropped_commits(&git, p, &snap, &cancel)
                .await
                .expect("count"),
            DroppedCommits::default()
        );
        write(p, "a.txt", "two");
        sh(p, &["commit", "-q", "-am", "two"]);
        write(p, "n.txt", "n");
        assert_eq!(
            files_changed(&git, p, &snap, &cancel).await.expect("files"),
            vec!["a.txt".to_owned(), "n.txt".to_owned()]
        );
        let local = dropped_commits(&git, p, &snap, &cancel)
            .await
            .expect("count");
        assert_eq!(
            local,
            DroppedCommits {
                dropped: 1,
                unpushed: 1,
                on_upstream: 0
            }
        );
        sh(p, &["push", "-q"]);
        write(p, "a.txt", "three");
        sh(p, &["commit", "-q", "-am", "three"]);
        let pushed = dropped_commits(&git, p, &snap, &cancel)
            .await
            .expect("count");
        assert_eq!(
            pushed,
            DroppedCommits {
                dropped: 2,
                unpushed: 1,
                on_upstream: 1
            }
        );
    }

    #[tokio::test]
    async fn pruning_keeps_the_named_refs_and_deleting_takes_the_prefix() {
        let dir = repo();
        let p = dir.path();
        let (git, cancel) = tools();
        let prefix = "refs/openthrottle/snapshots/chat/";
        for turn in ["t1", "t2", "t3"] {
            snapshot(&git, p, &format!("{prefix}{turn}"), &cancel)
                .await
                .expect("snapshot");
        }
        snapshot(&git, p, "refs/openthrottle/snapshots/other/t1", &cancel)
            .await
            .expect("snapshot");
        let keep = vec![format!("{prefix}t3")];
        assert_eq!(
            prune_snapshots(&git, p, prefix, &keep, &cancel)
                .await
                .expect("prune"),
            2
        );
        assert_eq!(
            list_refs(&git, p, prefix, &cancel).await.expect("list"),
            keep
        );
        assert_eq!(
            delete_snapshot_refs(&git, p, prefix, &cancel)
                .await
                .expect("delete"),
            1
        );
        assert!(
            list_refs(&git, p, prefix, &cancel)
                .await
                .expect("list")
                .is_empty()
        );
        assert!(ref_exists(&git, p, "refs/openthrottle/snapshots/other/t1", &cancel).await);
    }

    #[tokio::test]
    async fn a_linked_worktree_snapshots_and_restores_on_its_own() {
        let dir = repo();
        let parent = tempfile::tempdir().expect("tempdir");
        let wt = parent.path().join("wt");
        sh(
            dir.path(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat",
                wt.to_str().expect("utf8"),
            ],
        );
        let (git, cancel) = tools();
        write(&wt, "w.txt", "w");
        let snap = snapshot(&git, &wt, REF, &cancel).await.expect("snapshot");
        assert_eq!(snap.branch.as_deref(), Some("feat"));
        write(&wt, "w.txt", "later");
        write(&wt, "x.txt", "x");
        restore(&git, &wt, &snap, &cancel).await.expect("restore");
        assert_eq!(read(&wt, "w.txt").as_deref(), Some("w"));
        assert_eq!(read(&wt, "x.txt"), None);
        // The primary checkout was never touched.
        assert_eq!(read(dir.path(), "w.txt"), None);
    }
}
