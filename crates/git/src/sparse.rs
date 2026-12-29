//! Making a linked worktree, full, sparse (OT plan 01a2bf4f, decision 12) or cloned from the
//! repository's cache (`fast_clone`, decision 13), and what the rest of
//! this crate does differently in a sparse one.
//!
//! A sparse worktree holds only the files that match a pattern file of the repository (git's
//! non-cone sparse-checkout patterns). The patterns are the worktree's own: they live in its
//! `config.worktree` and `info/sparse-checkout`, which needs `extensions.worktreeConfig` on in the
//! repository. The primary checkout and every other worktree keep the files they have.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use ot_domain::{RepositoryId, Submodules, check_sparse_patterns_path};
use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};
use crate::worktree::{delete_branch, head, remove_worktree, resolves, worktree_turn};
use crate::{browser_config, custom_worktree, fast_clone, loop_config};

/// The oldest git that sets up a sparse worktree of its own as this module does.
const MIN_GIT: (u32, u32) = (2, 35);

/// Which files a new worktree holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sparse<'a> {
    /// What `git worktree add` gives.
    #[default]
    Off,
    /// The files matching the patterns in this file of the repository, a repo-relative path read
    /// from the commit the worktree starts from.
    File(&'a str),
    /// The files matching these patterns, as another worktree has them ([`sparse_patterns`]).
    Patterns(&'a str),
}

/// A worktree for [`add_worktree`] to make.
#[derive(Clone, Copy, Debug)]
pub struct NewWorktree<'a> {
    pub primary: &'a Path,
    pub path: &'a Path,
    pub branch: &'a str,
    /// What the branch starts from when it does not exist yet.
    pub base: &'a str,
    pub sparse: Sparse<'a>,
    /// Fill it from this repository's cache instead of writing every file (the `fast_clone`
    /// setting). Only ever a shortcut: whatever stands in its way gives the normal checkout.
    pub fast_clone: Option<RepositoryId>,
}

/// `git worktree add`: on the existing branch, or on a new one from the base. Returns lines worth
/// showing the user: why a worktree asked to be sparse is a full one (a git too old, no such
/// pattern file), or that the patterns leave out a file OpenThrottle reads.
///
/// The caller holds the repository's lock ([`crate::lock_repository`]).
///
/// # Errors
/// [`GitError`] when git refuses; a sparse or cloned worktree that was half made is taken back first.
pub async fn add_worktree(
    git: &Git,
    new: NewWorktree<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<String>, GitError> {
    let NewWorktree {
        primary,
        path,
        branch,
        base,
        sparse,
        fast_clone,
    } = new;
    let path_text = path.to_string_lossy().into_owned();
    let local = format!("refs/heads/{branch}");
    let existed = resolves(git, primary, &local, cancel).await;
    let mut notices = Vec::new();
    let patterns = match sparse {
        Sparse::Off => None,
        Sparse::Patterns(patterns) => Some(patterns.to_owned()),
        Sparse::File(file) => {
            let start = if existed { local.as_str() } else { base };
            match read_patterns(git, primary, start, file, cancel).await? {
                Ok(patterns) => Some(patterns),
                Err(why) => {
                    tracing::warn!(path = %path.display(), %why, "made a full worktree instead of a sparse one");
                    notices.push(format!(
                        "sparse checkout was skipped and the worktree has every file: {why}"
                    ));
                    None
                }
            }
        }
    };
    let cache = match fast_clone {
        Some(repository) if patterns.is_none() => {
            let start = if existed { local.as_str() } else { base };
            fast_clone::ready(git, primary, path, start, repository, cancel).await?
        }
        _ => None,
    };
    // Only for the steps that write the shared configuration: `delete_branch` below takes its own.
    let turn = worktree_turn(primary, cancel).await?;
    let mut args = vec!["worktree", "add"];
    if patterns.is_some() {
        enable_worktree_config(git, primary, cancel).await?;
    }
    if patterns.is_some() || cache.is_some() {
        args.push("--no-checkout");
    }
    if existed {
        args.extend([path_text.as_str(), branch]);
    } else {
        args.extend(["-b", branch, path_text.as_str(), base]);
    }
    git.run(primary, &args, cancel).await?;
    drop(turn);
    let filled = match (patterns, cache) {
        (Some(patterns), _) => check_out_sparse(git, path, &patterns, cancel).await,
        (None, Some(cache)) => check_out_cloned(git, path, cache, cancel).await,
        (None, None) => return Ok(notices),
    };
    if let Err(err) = filled {
        let fresh = CancellationToken::new();
        if let Err(err) = remove_worktree(git, primary, &path_text, true, &fresh).await {
            tracing::warn!(%err, path = %path.display(), "could not take back a half-made worktree");
        }
        if !existed && let Err(err) = delete_branch(git, primary, branch, true, &fresh).await {
            tracing::warn!(%err, branch, "could not delete the branch of a half-made worktree");
        }
        return Err(err);
    }
    if let Sparse::File(file) = sparse {
        notices.extend(left_out_config(git, path, file, cancel).await?);
    }
    Ok(notices)
}

/// The patterns in `file` at the commit `start`, or why there are none to use.
async fn read_patterns(
    git: &Git,
    primary: &Path,
    start: &str,
    file: &str,
    cancel: &CancellationToken,
) -> Result<Result<String, String>, GitError> {
    let version = git.run(primary, &["--version"], cancel).await?;
    if parse_version(&version).is_none_or(|found| found < MIN_GIT) {
        return Ok(Err(format!(
            "it needs git {}.{} or newer, and this is {}",
            MIN_GIT.0,
            MIN_GIT.1,
            version.trim()
        )));
    }
    // Checked when it was saved; a row written any other way must not reach git unchecked.
    let file = match check_sparse_patterns_path(file) {
        Ok(file) if !file.is_empty() => file,
        Ok(_) => return Ok(Err("no pattern file is named".to_owned())),
        Err(err) => return Ok(Err(err.to_string())),
    };
    let listed = git
        .run(
            primary,
            &["ls-tree", "--full-tree", "-z", start, "--", &file],
            cancel,
        )
        .await?;
    // `<mode> <type> <sha>\t<path>`
    let entry = listed.split('\0').next().unwrap_or_default();
    let mut words = entry.split(['\t', ' ']);
    let (mode, kind, object) = (words.next(), words.next(), words.next());
    let (Some(mode), Some("blob"), Some(object)) = (mode, kind, object) else {
        let why = if entry.is_empty() {
            "is not in the commit the worktree starts from"
        } else {
            "is not a file"
        };
        return Ok(Err(format!("the pattern file {file} {why}")));
    };
    if mode == "120000" {
        return Ok(Err(format!("the pattern file {file} is a symbolic link")));
    }
    let text = git
        .run(primary, &["cat-file", "blob", object], cancel)
        .await?;
    let blank = |line: &str| line.trim().is_empty() || line.starts_with('#');
    if text.lines().all(blank) {
        return Ok(Err(format!("the pattern file {file} has no patterns")));
    }
    Ok(Ok(text))
}

/// The major and minor number in `git version 2.54.0 (Apple Git-157)`.
pub(crate) fn parse_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text
        .trim()
        .strip_prefix("git version ")?
        .split(|c: char| !c.is_ascii_digit());
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// Turn on `extensions.worktreeConfig`, so a worktree can have settings of its own.
///
/// Until it is on, git applies a shared `core.bare = true` or `core.worktree` to the primary
/// checkout alone; once it is on they would count in every linked worktree too. So both move to the
/// primary's own `config.worktree`, as `git help worktree` ("CONFIGURATION FILE") says to. They are
/// written there first, so stopping anywhere in between leaves the primary as it was.
async fn enable_worktree_config(
    git: &Git,
    primary: &Path,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    let common = git
        .run(
            primary,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            cancel,
        )
        .await?;
    let common = PathBuf::from(common.trim_end_matches(['\r', '\n']));
    let shared = common.join("config").to_string_lossy().into_owned();
    let own = common
        .join("config.worktree")
        .to_string_lossy()
        .into_owned();
    let get = async |file: &str, key: &str| {
        let out = git
            .output(primary, &["config", "--file", file, "--get", key], cancel)
            .await?;
        Ok::<_, GitError>(out.success.then(|| out.stdout.trim_end().to_owned()))
    };
    let on = |value: &str| {
        // A key with no value (`bare`) reads as an empty string and means true.
        ["", "true", "yes", "on", "1"].contains(&value.to_ascii_lowercase().as_str())
    };
    let mut moving = Vec::new();
    for key in ["core.bare", "core.worktree"] {
        let Some(value) = get(&shared, key).await? else {
            continue;
        };
        // `core.bare = false` says nothing a linked worktree would trip over.
        if key == "core.bare" && !on(&value) {
            continue;
        }
        if get(&own, key).await?.is_none() {
            let value = if key == "core.bare" { "true" } else { &value };
            git.run(primary, &["config", "--file", &own, key, value], cancel)
                .await?;
        }
        moving.push(key);
    }
    let extension = "extensions.worktreeConfig";
    if !get(&shared, extension).await?.is_some_and(|v| on(&v)) {
        git.run(
            primary,
            &["config", "--file", &shared, extension, "true"],
            cancel,
        )
        .await?;
    }
    for key in moving {
        git.run(
            primary,
            &["config", "--file", &shared, "--unset-all", key],
            cancel,
        )
        .await?;
    }
    Ok(())
}

/// Give the empty worktree at `path` its patterns and check out the files that match.
async fn check_out_sparse(
    git: &Git,
    path: &Path,
    patterns: &str,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    git.run_with_input(
        path,
        &["sparse-checkout", "set", "--no-cone", "--stdin"],
        patterns.as_bytes(),
        cancel,
    )
    .await?;
    check_out(git, path, cancel).await?;
    run_post_checkout(git, path, cancel).await
}

/// Fill the empty worktree at `path` from the repository's cache, or normally when that fails.
async fn check_out_cloned(
    git: &Git,
    path: &Path,
    cache: fast_clone::Ready,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    if !fast_clone::fill(git, path, cache, cancel).await? {
        check_out(git, path, cancel).await?;
    }
    run_post_checkout(git, path, cancel).await
}

/// What `git worktree add` itself runs to fill a worktree.
async fn check_out(git: &Git, path: &Path, cancel: &CancellationToken) -> Result<(), GitError> {
    git.run(
        path,
        &["reset", "--hard", "--quiet", "--no-recurse-submodules"],
        cancel,
    )
    .await?;
    Ok(())
}

/// The hook `git worktree add` runs once it has filled a worktree, which `--no-checkout` leaves out.
pub(crate) async fn run_post_checkout(
    git: &Git,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    let head = head(git, path, cancel).await?;
    let none = "0".repeat(head.len());
    let hook = git
        .output(
            path,
            &[
                "hook",
                "run",
                "--ignore-missing",
                "post-checkout",
                "--",
                &none,
                &head,
                "1",
            ],
            cancel,
        )
        .await?;
    if !hook.success {
        // `git hook` came with 2.36; a failing hook does not undo a worktree either.
        tracing::warn!(path = %path.display(), output = %hook.combined.trim(), "the post-checkout hook of a new worktree did not succeed");
    }
    Ok(())
}

/// A line naming the files OpenThrottle reads from a worktree that its patterns leave out: without
/// them its setup list, loop commands or browser sites silently would not apply.
async fn left_out_config(
    git: &Git,
    path: &Path,
    file: &str,
    cancel: &CancellationToken,
) -> Result<Option<String>, GitError> {
    let listed = git
        .run(
            path,
            &[
                "ls-files",
                "-t",
                "-z",
                "--",
                custom_worktree::CONFIG_PATH,
                loop_config::CONFIG_PATH,
                browser_config::CONFIG_PATH,
            ],
            cancel,
        )
        .await?;
    let out: Vec<&str> = listed
        .split('\0')
        .filter_map(|entry| entry.strip_prefix("S "))
        .collect();
    Ok((!out.is_empty()).then(|| {
        format!(
            "the sparse checkout leaves out {}, so what is set there does not apply in this worktree; add it to {file} if it should",
            out.join(" and ")
        )
    }))
}

/// Whether the working tree at `dir` is a sparse one.
///
/// # Errors
/// [`GitError`] when git cannot be run.
pub async fn is_sparse(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    let out = git
        .output(
            dir,
            &["config", "--type=bool", "--get", "core.sparseCheckout"],
            cancel,
        )
        .await?;
    Ok(out.success && out.stdout.trim() == "true")
}

/// The patterns of the working tree at `dir`, for another worktree to be made like it; `None` for a
/// full one.
///
/// # Errors
/// [`GitError`] when git cannot be run or the patterns cannot be read.
pub async fn sparse_patterns(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Option<String>, GitError> {
    if !is_sparse(git, dir, cancel).await? {
        return Ok(None);
    }
    let file = git
        .run(
            dir,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "info/sparse-checkout",
            ],
            cancel,
        )
        .await?;
    std::fs::read_to_string(file.trim_end_matches(['\r', '\n']))
        .map(Some)
        .map_err(|err| GitError::Failed(format!("could not read the sparse patterns: {err}")))
}

/// `git add -A` (with `rest` after it), which in a sparse worktree also takes files outside the
/// patterns: git otherwise refuses the whole command over one new file there. The files the
/// patterns leave out are not on disk and stay as they are, not deleted.
///
/// # Errors
/// [`GitError`] when git refuses.
pub async fn stage_all(
    git: &Git,
    dir: &Path,
    rest: &[&str],
    env: &[(&str, &OsStr)],
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    let mut args = vec!["add", "-A"];
    if is_sparse(git, dir, cancel).await? {
        args.push("--sparse");
    }
    args.extend_from_slice(rest);
    git.run_env(dir, &args, env, cancel).await?;
    Ok(())
}

/// Initialise the submodules of a new worktree as the setting says. In a sparse one only those the
/// patterns keep. A failure is not an error, as the work can go on without them: it comes back as
/// a line saying so.
///
/// # Errors
/// [`GitError::Cancelled`], or [`GitError`] when git cannot say which submodules a sparse
/// worktree keeps.
pub async fn init_submodules(
    git: &Git,
    path: &Path,
    submodules: Submodules,
    cancel: &CancellationToken,
) -> Result<Option<String>, GitError> {
    let mut args = match submodules {
        Submodules::None => return Ok(None),
        Submodules::Top => vec!["submodule", "update", "--init"],
        Submodules::Recursive => vec!["submodule", "update", "--init", "--recursive"],
    };
    let listed;
    if is_sparse(git, path, cancel).await? {
        listed = git
            .run(path, &["ls-files", "-t", "-s", "-z"], cancel)
            .await?;
        // `<tag> <mode> <sha> <stage>\t<path>`; 160000 is a submodule, `S` one left out.
        let kept: Vec<&str> = listed
            .split('\0')
            .filter(|entry| entry.starts_with("H 160000 "))
            .filter_map(|entry| Some(entry.split_once('\t')?.1))
            .collect();
        if kept.is_empty() {
            return Ok(None);
        }
        args.push("--");
        args.extend(kept);
    }
    match git.run(path, &args, cancel).await {
        Ok(_) => Ok(None),
        Err(GitError::Cancelled) => Err(GitError::Cancelled),
        Err(err) => {
            tracing::warn!(path = %path.display(), %err, "could not initialise the submodules");
            Ok(Some(format!("could not initialise the submodules: {err}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{repo, sh, write};
    use crate::{read_snapshot, restore, snapshot};

    const PATTERNS: &str = "# the app only\n\n/src/\n!/src/skip\n";

    /// [`repo`] with `src`, `docs` and a pattern file committed.
    fn fixture() -> tempfile::TempDir {
        let dir = repo();
        write(dir.path(), "src/app", "app\n");
        write(dir.path(), "src/skip", "skip\n");
        write(dir.path(), "docs/guide", "guide\n");
        write(dir.path(), "config/sparse", PATTERNS);
        sh(dir.path(), &["add", "-A"]);
        sh(dir.path(), &["commit", "-q", "-m", "files"]);
        dir
    }

    /// The files under `dir`, sorted, without git's own.
    fn files(dir: &Path) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).expect("read dir") {
                let path = entry.expect("entry").path();
                if path.file_name().is_some_and(|name| name == ".git") {
                    continue;
                }
                if path.is_dir() {
                    walk(root, &path, found);
                } else {
                    let name = path.strip_prefix(root).expect("inside");
                    found.push(name.to_string_lossy().into_owned());
                }
            }
        }
        let mut found = Vec::new();
        walk(dir, dir, &mut found);
        found.sort();
        found
    }

    async fn add(git: &Git, primary: &Path, path: &Path, sparse: Sparse<'_>) -> Vec<String> {
        let branch = path.file_name().expect("name").to_string_lossy();
        let new = NewWorktree {
            primary,
            path,
            branch: &branch,
            base: "main",
            sparse,
            fast_clone: None,
        };
        add_worktree(git, new, &CancellationToken::new())
            .await
            .expect("worktree")
    }

    const ALL: [&str; 5] = ["a", "config/sparse", "docs/guide", "src/app", "src/skip"];

    #[tokio::test]
    async fn a_sparse_worktree_holds_what_matches_and_the_others_keep_every_file() {
        let (dir, trees) = (fixture(), tempfile::tempdir().expect("tempdir"));
        let git = Git::new("git");
        let hook = dir.path().join(".git/hooks/post-checkout");
        write(
            dir.path(),
            ".git/hooks/post-checkout",
            "#!/bin/sh\necho \"$3\" > hooked\n",
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let (full, sparse) = (trees.path().join("full"), trees.path().join("sparse"));
        assert!(add(&git, dir.path(), &full, Sparse::Off).await.is_empty());
        std::fs::remove_file(full.join("hooked")).expect("the hook ran");
        // The working tree's pattern file is not the one that counts.
        write(dir.path(), "config/sparse", "/docs/\n");
        let notices = add(&git, dir.path(), &sparse, Sparse::File("config/sparse")).await;
        assert_eq!(notices, Vec::<String>::new());
        std::fs::remove_file(sparse.join("hooked")).expect("the hook ran in the sparse one too");
        assert_eq!(files(&sparse), ["src/app"]);
        assert_eq!(sh(&sparse, &["status", "--porcelain"]), "");
        write(dir.path(), "config/sparse", PATTERNS);
        for tree in [dir.path(), full.as_path()] {
            assert_eq!(files(tree), ALL);
            assert_eq!(sh(tree, &["status", "--porcelain"]), "");
            // Git filling them again keeps every file: they have no patterns.
            sh(tree, &["read-tree", "-mu", "HEAD"]);
            assert_eq!(files(tree), ALL);
        }
        // One made after it is full again.
        let later = trees.path().join("later");
        add(&git, dir.path(), &later, Sparse::Off).await;
        std::fs::remove_file(later.join("hooked")).expect("hook");
        assert_eq!(files(&later), ALL);
    }

    #[tokio::test]
    async fn an_existing_branch_brings_its_own_pattern_file() {
        let (dir, trees) = (fixture(), tempfile::tempdir().expect("tempdir"));
        sh(dir.path(), &["switch", "-q", "-c", "docs"]);
        write(dir.path(), "config/sparse", "/docs/\n");
        sh(dir.path(), &["commit", "-q", "-am", "docs only"]);
        sh(dir.path(), &["switch", "-q", "main"]);
        let path = trees.path().join("docs");
        let git = Git::new("git");
        add(&git, dir.path(), &path, Sparse::File("config/sparse")).await;
        assert_eq!(files(&path), ["docs/guide"]);
    }

    /// `core.bare = true` and `core.worktree` in the shared config are the primary's alone; with
    /// `extensions.worktreeConfig` on they would reach every linked worktree.
    #[tokio::test]
    async fn turning_worktree_config_on_moves_what_is_the_primarys_own() {
        let trees = tempfile::tempdir().expect("tempdir");
        let git = Git::new("git");
        let source = fixture();
        let from = source.path().to_string_lossy().into_owned();

        // A bare primary.
        let bare = trees.path().join("bare.git");
        let bare_text = bare.to_string_lossy().into_owned();
        sh(trees.path(), &["clone", "-q", "--bare", &from, &bare_text]);
        let (old, new) = (trees.path().join("old"), trees.path().join("new"));
        add(&git, &bare, &old, Sparse::Off).await;
        add(&git, &bare, &new, Sparse::File("config/sparse")).await;
        assert_eq!(files(&new), ["src/app"]);
        assert_eq!(files(&old), ALL);
        for tree in [&old, &new] {
            assert_eq!(sh(tree, &["status", "--porcelain"]), "");
            assert_eq!(sh(tree, &["rev-parse", "--is-bare-repository"]), "false\n");
        }
        assert_eq!(sh(&bare, &["rev-parse", "--is-bare-repository"]), "true\n");
        let shared = |repo: &Path, key: &str| {
            let common = sh(
                repo,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            );
            let config = std::fs::read_to_string(Path::new(common.trim()).join("config"))
                .expect("shared config");
            config.contains(key)
        };
        assert!(!shared(&bare, "bare = true"));

        // A primary whose working tree is named in its config, as a submodule's is.
        let (gitdir, tree) = (trees.path().join("apart.git"), trees.path().join("apart"));
        let gitdir_text = gitdir.to_string_lossy().into_owned();
        let tree_text = tree.to_string_lossy().into_owned();
        sh(
            trees.path(),
            &[
                "clone",
                "-q",
                "--separate-git-dir",
                &gitdir_text,
                &from,
                &tree_text,
            ],
        );
        sh(&tree, &["config", "core.worktree", "../apart"]);
        assert!(shared(&tree, "worktree = ../apart"));
        let (old, new) = (trees.path().join("old2"), trees.path().join("new2"));
        add(&git, &tree, &old, Sparse::Off).await;
        add(&git, &tree, &new, Sparse::File("config/sparse")).await;
        // Again, with the extension already on.
        add(
            &git,
            &tree,
            &trees.path().join("again"),
            Sparse::File("config/sparse"),
        )
        .await;
        assert!(!shared(&tree, "worktree = ../apart"));
        assert_eq!(files(&new), ["src/app"]);
        for full in [&tree, &old] {
            assert_eq!(files(full), ALL);
            assert_eq!(sh(full, &["status", "--porcelain"]), "");
            let top = sh(full, &["rev-parse", "--show-toplevel"]);
            assert_eq!(
                Path::new(top.trim()).canonicalize().expect("top"),
                full.canonicalize().expect("tree")
            );
        }
        let top = sh(&gitdir, &["config", "--worktree", "core.worktree"]);
        assert_eq!(top, "../apart\n");
    }

    #[tokio::test]
    async fn a_pattern_file_that_cannot_be_used_gives_a_full_worktree_and_says_why() {
        let (dir, trees) = (fixture(), tempfile::tempdir().expect("tempdir"));
        write(dir.path(), "config/empty", "# nothing\n\n");
        sh(dir.path(), &["add", "-A"]);
        sh(dir.path(), &["commit", "-q", "-m", "empty"]);
        // Only in the working tree, so not in the commit.
        write(dir.path(), "uncommitted", "/src/\n");
        let git = Git::new("git");
        for (n, (file, why)) in [
            ("uncommitted", "is not in the commit"),
            ("config", "is not a file"),
            ("config/empty", "has no patterns"),
            ("../outside", "cannot leave the repository"),
        ]
        .into_iter()
        .enumerate()
        {
            let path = trees.path().join(format!("w{n}"));
            let notices = add(&git, dir.path(), &path, Sparse::File(file)).await;
            assert_eq!(notices.len(), 1);
            assert!(notices[0].contains(why), "{notices:?}");
            assert!(path.join("docs/guide").is_file());
            assert!(
                !is_sparse(&git, &path, &CancellationToken::new())
                    .await
                    .expect("git")
            );
        }
        let config = sh(dir.path(), &["config", "--list", "--local"]);
        assert!(!config.to_lowercase().contains("worktreeconfig"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_old_git_gives_a_full_worktree_and_says_so() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, trees) = (fixture(), tempfile::tempdir().expect("tempdir"));
        let program = trees.path().join("git");
        std::fs::write(
            &program,
            "#!/bin/sh\n[ \"$3\" = --version ] && { echo 'git version 2.34.1'; exit; }\nexec git \"$@\"\n",
        )
        .expect("write");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let path = trees.path().join("w");
        let notices = add(
            &Git::new(&program),
            dir.path(),
            &path,
            Sparse::File("config/sparse"),
        )
        .await;
        assert_eq!(files(&path), ALL);
        assert_eq!(notices.len(), 1);
        assert!(
            notices[0].contains("needs git 2.35 or newer, and this is git version 2.34.1"),
            "{notices:?}"
        );
        assert_eq!(
            parse_version("git version 2.54.0 (Apple Git-157)"),
            Some((2, 54))
        );
        assert_eq!(parse_version("git version 2.35.rc1"), Some((2, 35)));
        assert_eq!(parse_version("nonsense"), None);
    }

    #[tokio::test]
    async fn patterns_that_leave_out_our_own_files_are_named() {
        let (dir, trees) = (fixture(), tempfile::tempdir().expect("tempdir"));
        write(dir.path(), loop_config::CONFIG_PATH, "{}");
        sh(dir.path(), &["add", "-A"]);
        sh(dir.path(), &["commit", "-q", "-m", "loop"]);
        let path = trees.path().join("w");
        let notices = add(
            &Git::new("git"),
            dir.path(),
            &path,
            Sparse::File("config/sparse"),
        )
        .await;
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains(loop_config::CONFIG_PATH), "{notices:?}");
    }

    /// New files outside the patterns are committed, captured and restored; the ones left out are
    /// never taken for deleted.
    #[tokio::test]
    async fn work_outside_the_patterns_is_staged_captured_and_restored() {
        let (dir, trees) = (fixture(), tempfile::tempdir().expect("tempdir"));
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        let path = trees.path().join("w");
        add(&git, dir.path(), &path, Sparse::File("config/sparse")).await;
        write(&path, "docs/new", "one\n");
        write(&path, "src/app", "changed\n");
        let reference = "refs/openthrottle/test/1";
        snapshot(&git, &path, reference, &cancel)
            .await
            .expect("snapshot");
        let listed = crate::list_files(&git, &path, 100, &cancel)
            .await
            .expect("files");
        assert_eq!(listed.paths, ["docs/new", "src/app"]);

        let request = crate::CommitRequest {
            message: "feat: both".to_owned(),
            all: true,
        };
        crate::commit(&git, &path, request, &cancel)
            .await
            .expect("commit");
        let changed = sh(&path, &["show", "--name-status", "--format=", "HEAD"]);
        assert_eq!(changed, "A\tdocs/new\nM\tsrc/app\n");
        assert_eq!(sh(&path, &["status", "--porcelain"]), "");

        write(&path, "docs/new", "two\n");
        let snap = read_snapshot(&git, &path, reference, &cancel)
            .await
            .expect("read")
            .expect("there");
        restore(&git, &path, &snap, &cancel).await.expect("restore");
        assert_eq!(files(&path), ["docs/new", "src/app"]);
        let read = |name: &str| std::fs::read_to_string(path.join(name)).expect("read");
        assert_eq!(
            (read("docs/new"), read("src/app")),
            ("one\n".into(), "changed\n".into())
        );
        assert_eq!(
            sh(&path, &["status", "--porcelain", "-uall"]),
            " M src/app\n?? docs/new\n"
        );
    }

    /// A worktree made like another one, and only the submodules the patterns keep.
    #[tokio::test]
    async fn patterns_are_copied_and_submodules_outside_them_left_alone() {
        let (dir, trees) = (fixture(), tempfile::tempdir().expect("tempdir"));
        let leaf = repo();
        let from = leaf.path().to_string_lossy().into_owned();
        let allow = ["-c", "protocol.file.allow=always"];
        for at in ["src/leaf", "docs/leaf"] {
            let mut args = allow.to_vec();
            args.extend(["submodule", "add", "-q", &from, at]);
            sh(dir.path(), &args);
        }
        sh(dir.path(), &["commit", "-q", "-m", "submodules"]);
        let cancel = CancellationToken::new();
        let git = Git::new("git");
        let (first, second) = (trees.path().join("first"), trees.path().join("second"));
        add(&git, dir.path(), &first, Sparse::File("config/sparse")).await;
        let patterns = sparse_patterns(&git, &first, &cancel)
            .await
            .expect("git")
            .expect("sparse");
        add(&git, dir.path(), &second, Sparse::Patterns(&patterns)).await;
        assert_eq!(files(&second), files(&first));
        let primary = sparse_patterns(&git, dir.path(), &cancel).await;
        assert_eq!(primary.expect("git"), None);

        // A git that refuses `file://` submodules says so and is no error.
        let none = init_submodules(&git, &second, Submodules::None, &cancel).await;
        assert_eq!(none.expect("git"), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let program = trees.path().join("git");
            std::fs::write(
                &program,
                "#!/bin/sh\nGIT_ALLOW_PROTOCOL=file exec git \"$@\"\n",
            )
            .expect("write");
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
            let git = Git::new(&program);
            let said = init_submodules(&git, &first, Submodules::Top, &cancel).await;
            assert_eq!(said.expect("git"), None);
            assert_eq!(files(&first), ["src/app", "src/leaf/a"]);
            assert_eq!(sh(&first, &["status", "--porcelain"]), "");
        }
    }
}
