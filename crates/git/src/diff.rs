//! A structured diff of a checkout: files and hunks, against `HEAD` or against the merge base
//! with the default branch (OT plan a2a61f62). Tracked files come from `git diff` (a `--raw -z`
//! pass for exact paths and statuses, a `--patch` pass for hunks); untracked files are read from
//! disk and shown as additions.

use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};
use crate::status::ChangeKind;
use crate::worktree::resolves;

/// The most diff lines (hunk lines, across all files) a [`Diff`] carries before it stops adding
/// hunks and sets [`Diff::truncated`].
pub const MAX_DIFF_LINES: usize = 20_000;

/// The most bytes read from one untracked file; a longer file is cut at a line boundary.
pub const MAX_UNTRACKED_BYTES: usize = 256 * 1024;

/// What the working tree is compared against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffBase {
    /// Everything in the working tree (staged, unstaged, untracked) against `HEAD`.
    Head,
    /// The working tree against the merge base of `HEAD` and the default branch: `origin/<name>`
    /// when that ref exists, else the local branch. When neither resolves, `HEAD` is used and
    /// [`Diff::note`] says so.
    MergeBase { default_branch: String },
    /// One revision against another (two snapshot commits, say), or against the working tree when
    /// `to` is `None`. Untracked files are read only for the working-tree case: a snapshot's tree
    /// already holds them. A revision that does not resolve is an error.
    Trees { from: String, to: Option<String> },
}

/// What a diff line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

/// One line of a hunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// The line without its `+`, `-` or space marker, and without its newline.
    pub text: String,
    /// git marked this line "\ No newline at end of file".
    pub no_newline_at_eof: bool,
}

/// One `@@` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    /// The whole `@@ -a,b +c,d @@ section` line.
    pub header: String,
    pub lines: Vec<DiffLine>,
}

/// One changed file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    /// The path, relative to the repository root.
    pub path: String,
    /// For a rename or copy, where it came from.
    pub original_path: Option<String>,
    pub kind: ChangeKind,
    /// The content is binary: no hunks.
    pub binary: bool,
    pub additions: u32,
    pub deletions: u32,
    /// Empty for a binary file, a mode-only change, and files cut by truncation.
    pub hunks: Vec<Hunk>,
    /// The path is a submodule; its hunks are the pointer move (`Subproject commit` lines).
    pub submodule: bool,
}

/// A checkout's changes against a base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diff {
    /// What was compared against: `"HEAD"`, or a commit sha (the merge base; or the empty tree
    /// in a repository with no commits).
    pub base_ref: String,
    pub files: Vec<FileDiff>,
    /// Hunks or file content were left out because of [`MAX_DIFF_LINES`] or
    /// [`MAX_UNTRACKED_BYTES`].
    pub truncated: bool,
    /// Set when the asked-for base could not be used (the default branch did not resolve, or the
    /// repository has no commits).
    pub note: Option<String>,
}

#[derive(Clone, Copy)]
struct Limits {
    lines: usize,
    untracked_bytes: usize,
}

/// Diff the checkout at `dir` against `base`.
///
/// # Errors
/// [`GitError::Failed`] when git refuses (not a repository) or the tree changed between its two
/// passes, [`GitError::Cancelled`] when `cancel` fired, [`GitError::Spawn`] when git could not
/// run.
pub async fn diff(
    git: &Git,
    dir: &Path,
    base: &DiffBase,
    cancel: &CancellationToken,
) -> Result<Diff, GitError> {
    diff_ignoring(git, dir, base, false, cancel).await
}

/// [`diff`], optionally ignoring whitespace (`git diff -w`): a file whose only change is
/// whitespace has no hunks and is left out of the list. An untracked file is still an addition.
///
/// # Errors
/// As [`diff`].
pub async fn diff_ignoring(
    git: &Git,
    dir: &Path,
    base: &DiffBase,
    ignore_whitespace: bool,
    cancel: &CancellationToken,
) -> Result<Diff, GitError> {
    diff_with(
        git,
        dir,
        base,
        Limits {
            lines: MAX_DIFF_LINES,
            untracked_bytes: MAX_UNTRACKED_BYTES,
        },
        ignore_whitespace,
        cancel,
    )
    .await
}

async fn diff_with(
    git: &Git,
    dir: &Path,
    base: &DiffBase,
    limits: Limits,
    ignore_whitespace: bool,
    cancel: &CancellationToken,
) -> Result<Diff, GitError> {
    let top = crate::inspect::toplevel(git, dir, cancel)
        .await?
        .ok_or_else(|| {
            GitError::Failed(format!(
                "{} is not inside a git working tree",
                dir.display()
            ))
        })?;
    let mut budget = Budget {
        remaining: limits.lines,
        truncated: false,
    };
    let (base_ref, note) = if let DiffBase::Trees { from, to } = base {
        for rev in std::iter::once(from).chain(to) {
            if !resolves(git, &top, rev, cancel).await {
                return Err(GitError::Failed(format!("{rev} is not in this repository")));
            }
        }
        if let Some(to) = to {
            let files = tracked_files(
                git,
                &top,
                &[from, to],
                ignore_whitespace,
                &mut budget,
                cancel,
            )
            .await?;
            return Ok(Diff {
                base_ref: from.clone(),
                files,
                truncated: budget.truncated,
                note: None,
            });
        }
        (from.clone(), None)
    } else {
        resolve_base(git, &top, base, cancel).await?
    };
    let mut files = tracked_files(
        git,
        &top,
        &[&base_ref],
        ignore_whitespace,
        &mut budget,
        cancel,
    )
    .await?;

    let untracked = git
        .run(
            &top,
            &[
                "ls-files",
                "--others",
                "--exclude-standard",
                "--full-name",
                "-z",
            ],
            cancel,
        )
        .await?;
    let mut paths: Vec<&str> = untracked
        .split('\0')
        .filter(|p| !p.is_empty() && !p.ends_with('/'))
        .collect();
    paths.sort_unstable();
    for path in paths {
        if cancel.is_cancelled() {
            return Err(GitError::Cancelled);
        }
        if let Some(file) = untracked_file(&top, path, &mut budget, limits.untracked_bytes).await {
            files.push(file);
        }
    }
    Ok(Diff {
        base_ref,
        files,
        truncated: budget.truncated,
        note,
    })
}

/// Diff the commit `sha` against its first parent (a commit without one, against an empty tree),
/// with the parser and the line limit [`diff`] has. `dir` is any folder of the repository: its
/// working tree is not looked at.
///
/// # Errors
/// [`GitError::Failed`] when `sha` names no commit here or git refuses, [`GitError::Cancelled`]
/// when `cancel` fired, [`GitError::Spawn`] when git could not run.
pub async fn diff_commit(
    git: &Git,
    dir: &Path,
    sha: &str,
    cancel: &CancellationToken,
) -> Result<Diff, GitError> {
    diff_commit_ignoring(git, dir, sha, false, cancel).await
}

/// [`diff_commit`], optionally ignoring whitespace (see [`diff_ignoring`]).
///
/// # Errors
/// As [`diff_commit`].
pub async fn diff_commit_ignoring(
    git: &Git,
    dir: &Path,
    sha: &str,
    ignore_whitespace: bool,
    cancel: &CancellationToken,
) -> Result<Diff, GitError> {
    let verify = async |rev: String| {
        let found = git
            .output(
                dir,
                &["rev-parse", "--verify", "--quiet", "--end-of-options", &rev],
                cancel,
            )
            .await?;
        let name = found.stdout.trim().to_owned();
        Ok::<_, GitError>((found.success && !name.is_empty()).then_some(name))
    };
    let commit = verify(format!("{sha}^{{commit}}"))
        .await?
        .ok_or_else(|| GitError::Failed(format!("commit {sha} is not in this repository")))?;
    let base_ref = match verify(format!("{commit}^")).await? {
        Some(parent) => parent,
        None => empty_tree(git, dir, cancel).await?,
    };
    let mut budget = Budget {
        remaining: MAX_DIFF_LINES,
        truncated: false,
    };
    let files = tracked_files(
        git,
        dir,
        &[&base_ref, &commit],
        ignore_whitespace,
        &mut budget,
        cancel,
    )
    .await?;
    Ok(Diff {
        base_ref,
        files,
        truncated: budget.truncated,
        note: None,
    })
}

/// What `git diff <revs>` says changed: one revision against the working tree, or two against
/// each other.
async fn tracked_files(
    git: &Git,
    dir: &Path,
    revs: &[&str],
    ignore_whitespace: bool,
    budget: &mut Budget,
    cancel: &CancellationToken,
) -> Result<Vec<FileDiff>, GitError> {
    let mut raw_args = vec![
        "diff",
        "--raw",
        "-z",
        "-M",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
    ];
    let mut patch_args = vec![
        "-c",
        "core.quotePath=false",
        "diff",
        "--patch",
        "-M",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        "--submodule=short",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ];
    for args in [&mut raw_args, &mut patch_args] {
        if ignore_whitespace {
            // After the `diff` word, before the revisions.
            let at = args.iter().position(|a| *a == "diff").map_or(0, |i| i + 1);
            args.insert(at, "-w");
        }
        args.extend(revs);
        args.push("--");
    }
    let raw = git.run(dir, &raw_args, cancel).await?;
    let patch = git.run(dir, &patch_args, cancel).await?;
    let entries = parse_raw(&raw);
    let sections = split_sections(&patch);
    if entries.len() != sections.len() {
        return Err(GitError::Failed(
            "git diff failed: the working tree changed while it was being read".to_owned(),
        ));
    }
    Ok(entries
        .into_iter()
        .zip(sections)
        .map(|(entry, section)| {
            let parsed = parse_section(&section, budget);
            FileDiff {
                path: entry.path,
                original_path: entry.original_path,
                kind: entry.kind,
                binary: parsed.binary,
                additions: parsed.additions,
                deletions: parsed.deletions,
                hunks: parsed.hunks,
                submodule: entry.submodule,
            }
        })
        .collect())
}

async fn empty_tree(git: &Git, dir: &Path, cancel: &CancellationToken) -> Result<String, GitError> {
    let empty = git
        .run(dir, &["hash-object", "-t", "tree", "--stdin"], cancel)
        .await?;
    Ok(empty.trim().to_owned())
}

/// The ref to compare against, and a note when it is not the one asked for.
async fn resolve_base(
    git: &Git,
    top: &Path,
    base: &DiffBase,
    cancel: &CancellationToken,
) -> Result<(String, Option<String>), GitError> {
    if !resolves(git, top, "HEAD", cancel).await {
        return Ok((
            empty_tree(git, top, cancel).await?,
            Some("the repository has no commits yet; compared against an empty tree".to_owned()),
        ));
    }
    let default_branch = match base {
        DiffBase::Head => return Ok(("HEAD".to_owned(), None)),
        DiffBase::Trees { from, .. } => return Ok((from.clone(), None)),
        DiffBase::MergeBase { default_branch } => default_branch,
    };
    let candidates = [
        format!("refs/remotes/origin/{default_branch}"),
        format!("refs/heads/{default_branch}"),
    ];
    for candidate in &candidates {
        if !resolves(git, top, candidate, cancel).await {
            continue;
        }
        let merge_base = git
            .output(top, &["merge-base", "HEAD", candidate], cancel)
            .await?;
        let sha = merge_base.stdout.trim();
        if merge_base.success && !sha.is_empty() {
            return Ok((sha.to_owned(), None));
        }
    }
    Ok((
        "HEAD".to_owned(),
        Some(format!(
            "the default branch `{default_branch}` has no common history with HEAD or does not \
             exist here; compared against HEAD"
        )),
    ))
}

struct RawEntry {
    path: String,
    original_path: Option<String>,
    kind: ChangeKind,
    submodule: bool,
}

/// Parse `git diff --raw -z`: `:<oldmode> <newmode> <oldsha> <newsha> <status>` NUL path NUL
/// (two paths for a rename or copy).
fn parse_raw(raw: &str) -> Vec<RawEntry> {
    let mut entries = Vec::new();
    let mut tokens = raw.split('\0');
    while let Some(meta) = tokens.next() {
        let Some(meta) = meta.strip_prefix(':') else {
            continue;
        };
        let fields: Vec<&str> = meta.split(' ').collect();
        if fields.len() < 5 {
            continue;
        }
        let letter = fields[4].chars().next().unwrap_or('M');
        let kind = match letter {
            'A' => ChangeKind::Added,
            'D' => ChangeKind::Deleted,
            'R' => ChangeKind::Renamed,
            'C' => ChangeKind::Copied,
            'T' => ChangeKind::TypeChanged,
            _ => ChangeKind::Modified,
        };
        let (original_path, path) = if matches!(letter, 'R' | 'C') {
            let from = tokens.next().unwrap_or_default().to_owned();
            (Some(from), tokens.next().unwrap_or_default().to_owned())
        } else {
            (None, tokens.next().unwrap_or_default().to_owned())
        };
        entries.push(RawEntry {
            path,
            original_path,
            kind,
            submodule: fields[0] == "160000" || fields[1] == "160000",
        });
    }
    entries
}

/// The lines of each `diff --git` section of a patch.
fn split_sections(patch: &str) -> Vec<Vec<&str>> {
    let mut sections: Vec<Vec<&str>> = Vec::new();
    for line in patch.split('\n') {
        if line.starts_with("diff --git ") {
            sections.push(Vec::new());
        } else if let Some(section) = sections.last_mut() {
            section.push(line);
        }
    }
    sections
}

struct Budget {
    remaining: usize,
    truncated: bool,
}

impl Budget {
    /// Take `lines` from the budget, or exhaust it and mark the diff truncated.
    fn take(&mut self, lines: usize) -> bool {
        if lines <= self.remaining {
            self.remaining -= lines;
            true
        } else {
            self.remaining = 0;
            self.truncated = true;
            false
        }
    }
}

struct Parsed {
    binary: bool,
    additions: u32,
    deletions: u32,
    hunks: Vec<Hunk>,
}

struct Building {
    hunk: Hunk,
    old_left: u32,
    new_left: u32,
}

fn parse_range(text: &str) -> Option<(u32, u32)> {
    match text.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => Some((text.parse().ok()?, 1)),
    }
}

fn parse_hunk_header(line: &str) -> Option<Building> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let ((old_start, old_lines), (new_start, new_lines)) = (parse_range(old)?, parse_range(new)?);
    Some(Building {
        hunk: Hunk {
            old_start,
            old_lines,
            new_start,
            new_lines,
            header: line.to_owned(),
            lines: Vec::new(),
        },
        old_left: old_lines,
        new_left: new_lines,
    })
}

fn finish(building: Option<Building>, budget: &mut Budget, parsed: &mut Parsed) {
    if let Some(building) = building
        && budget.take(building.hunk.lines.len())
    {
        parsed.hunks.push(building.hunk);
    }
}

/// Parse one file's section: its binary marker, its counts, and its hunks (as many as the budget
/// allows; counts cover them all).
fn parse_section(lines: &[&str], budget: &mut Budget) -> Parsed {
    let mut parsed = Parsed {
        binary: lines
            .iter()
            .any(|l| l.starts_with("Binary files ") || *l == "GIT binary patch"),
        additions: 0,
        deletions: 0,
        hunks: Vec::new(),
    };
    let mut current: Option<Building> = None;
    for line in lines {
        if line.starts_with("@@ ") {
            finish(current.take(), budget, &mut parsed);
            current = parse_hunk_header(line);
            continue;
        }
        let Some(building) = current.as_mut() else {
            continue;
        };
        if line.starts_with('\\') {
            if let Some(last) = building.hunk.lines.last_mut() {
                last.no_newline_at_eof = true;
            }
            continue;
        }
        if building.old_left == 0 && building.new_left == 0 {
            continue;
        }
        let (kind, text) = match line.as_bytes().first() {
            Some(b'+') => (LineKind::Added, &line[1..]),
            Some(b'-') => (LineKind::Removed, &line[1..]),
            Some(b' ') => (LineKind::Context, &line[1..]),
            // A context line whose leading space was stripped by something downstream.
            None => (LineKind::Context, ""),
            Some(_) => continue,
        };
        match kind {
            LineKind::Added => {
                parsed.additions += 1;
                building.new_left = building.new_left.saturating_sub(1);
            }
            LineKind::Removed => {
                parsed.deletions += 1;
                building.old_left = building.old_left.saturating_sub(1);
            }
            LineKind::Context => {
                building.old_left = building.old_left.saturating_sub(1);
                building.new_left = building.new_left.saturating_sub(1);
            }
        }
        building.hunk.lines.push(DiffLine {
            kind,
            text: text.to_owned(),
            no_newline_at_eof: false,
        });
    }
    finish(current.take(), budget, &mut parsed);
    parsed
}

/// An untracked file as an addition: its content (up to `cap` bytes) as one hunk, or `binary`
/// with no hunk. `None` when it is not a readable regular file or symlink (it vanished, or is a
/// socket).
async fn untracked_file(
    top: &Path,
    path: &str,
    budget: &mut Budget,
    cap: usize,
) -> Option<FileDiff> {
    let full = top.join(path);
    let read = tokio::task::spawn_blocking(move || read_untracked(&full, cap))
        .await
        .ok()??;
    let mut file = FileDiff {
        path: path.to_owned(),
        original_path: None,
        kind: ChangeKind::Added,
        binary: false,
        additions: 0,
        deletions: 0,
        hunks: Vec::new(),
        submodule: false,
    };
    let (mut bytes, cut) = read;
    if cut {
        budget.truncated = true;
        match bytes.iter().rposition(|b| *b == b'\n') {
            Some(at) => bytes.truncate(at + 1),
            None => bytes.clear(),
        }
    }
    let text = match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => text,
        _ => {
            file.binary = true;
            return Some(file);
        }
    };
    if text.is_empty() {
        return Some(file);
    }
    let ends_with_newline = text.ends_with('\n');
    let body = text.strip_suffix('\n').unwrap_or(&text);
    let mut lines: Vec<DiffLine> = body
        .split('\n')
        .map(|line| DiffLine {
            kind: LineKind::Added,
            text: line.to_owned(),
            no_newline_at_eof: false,
        })
        .collect();
    if !ends_with_newline
        && !cut
        && let Some(last) = lines.last_mut()
    {
        last.no_newline_at_eof = true;
    }
    let count = u32::try_from(lines.len()).unwrap_or(u32::MAX);
    file.additions = count;
    if budget.take(lines.len()) {
        file.hunks.push(Hunk {
            old_start: 0,
            old_lines: 0,
            new_start: 1,
            new_lines: count,
            header: format!("@@ -0,0 +1,{count} @@"),
            lines,
        });
    }
    Some(file)
}

/// The first `cap` bytes of the file (or a symlink's target), and whether there was more.
fn read_untracked(path: &Path, cap: usize) -> Option<(Vec<u8>, bool)> {
    use std::io::Read;
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(path).ok()?;
        return Some((target.to_string_lossy().into_owned().into_bytes(), false));
    }
    if !meta.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    let cut = bytes.len() > cap;
    bytes.truncate(cap);
    Some((bytes, cut))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{repo, sh, write};

    async fn run(dir: &Path, base: &DiffBase) -> Diff {
        diff(&Git::new("git"), dir, base, &CancellationToken::new())
            .await
            .expect("diff")
    }

    fn file<'a>(d: &'a Diff, path: &str) -> &'a FileDiff {
        d.files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("{path} in {:?}", d.files))
    }

    #[tokio::test]
    async fn two_trees_show_an_edit_an_add_a_delete_and_a_rename() {
        let dir = repo();
        let p = dir.path();
        let rev = |rev: &str| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(p)
                .args(["rev-parse", rev])
                .output()
                .expect("git");
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let body = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";
        write(p, "edit", "a\nb\n");
        write(p, "gone", "bye\n");
        write(p, "old-name", body);
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "from"]);
        let from = rev("HEAD");
        write(p, "edit", "a\nB\n");
        write(p, "new", "n\n");
        sh(p, &["rm", "-q", "gone"]);
        sh(p, &["mv", "old-name", "new-name"]);
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "to"]);
        let to = rev("HEAD");
        write(p, "dirty", "untracked\n");

        let trees = DiffBase::Trees {
            from: from.clone(),
            to: Some(to),
        };
        let d = run(p, &trees).await;
        assert_eq!(d.base_ref, from);
        assert_eq!(file(&d, "edit").kind, ChangeKind::Modified);
        assert_eq!(file(&d, "new").kind, ChangeKind::Added);
        assert_eq!(file(&d, "gone").kind, ChangeKind::Deleted);
        let renamed = file(&d, "new-name");
        assert_eq!(renamed.kind, ChangeKind::Renamed);
        assert_eq!(renamed.original_path.as_deref(), Some("old-name"));
        assert!(d.files.iter().all(|f| f.path != "dirty"), "{:?}", d.files);

        // Against the working tree, untracked files count.
        let live = run(p, &DiffBase::Trees { from, to: None }).await;
        assert_eq!(file(&live, "dirty").kind, ChangeKind::Added);
        let missing = diff(
            &Git::new("git"),
            p,
            &DiffBase::Trees {
                from: "0".repeat(40),
                to: None,
            },
            &CancellationToken::new(),
        )
        .await;
        assert!(missing.is_err());
    }

    #[tokio::test]
    async fn a_commits_diff_is_against_its_parent_and_ignores_the_working_tree() {
        let dir = repo();
        let p = dir.path();
        let rev = |rev: &str| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(p)
                .args(["rev-parse", rev])
                .output()
                .expect("git");
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let commit = async |sha: &str| {
            diff_commit(&Git::new("git"), p, sha, &CancellationToken::new()).await
        };
        write(p, "keep", "one\ntwo\n");
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "more"]);
        let first = rev("HEAD");
        write(p, "keep", "one\n2\n");
        sh(p, &["commit", "-qam", "change it"]);
        let second = rev("HEAD");
        write(p, "keep", "dirty\n");
        write(p, "untracked", "x\n");

        let d = commit(&second).await.expect("diff");
        assert_eq!(d.base_ref, first);
        assert_eq!(d.files.len(), 1, "{:?}", d.files);
        let keep = file(&d, "keep");
        assert_eq!((keep.additions, keep.deletions), (1, 1));
        let added: Vec<&str> = keep.hunks[0]
            .lines
            .iter()
            .filter(|l| l.kind == LineKind::Added)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(added, ["2"]);

        // The root commit has no parent: all of it is added.
        let root = commit(&rev("HEAD~2")).await.expect("root diff");
        assert!(!root.files.is_empty());
        assert!(root.files.iter().all(|f| f.kind == ChangeKind::Added));
        assert!(commit(&"0".repeat(40)).await.is_err());
        assert!(commit("--output=x").await.is_err());
    }

    #[tokio::test]
    async fn a_clean_tree_has_no_files() {
        let dir = repo();
        let d = run(dir.path(), &DiffBase::Head).await;
        assert!(d.files.is_empty() && !d.truncated);
        assert_eq!(d.base_ref, "HEAD");
    }

    #[tokio::test]
    async fn modify_add_delete_and_rename_are_told_apart() {
        let dir = repo();
        let p = dir.path();
        write(p, "keep", "one\ntwo\nthree\nfour\nfive\nsix\n");
        write(p, "gone", "bye\n");
        write(p, "old name", "same content\nsecond line\nthird line\n");
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "more"]);
        write(p, "keep", "one\n2\nthree\nfour\nfive\nsix\nseven\n");
        sh(p, &["rm", "-q", "gone"]);
        sh(p, &["mv", "old name", "new name"]);
        write(p, "added", "x\ny\n");
        sh(p, &["add", "--", "added"]);
        let d = run(p, &DiffBase::Head).await;

        let keep = file(&d, "keep");
        assert_eq!(keep.kind, ChangeKind::Modified);
        assert_eq!((keep.additions, keep.deletions), (2, 1));
        assert_eq!(keep.hunks.len(), 1);
        let hunk = &keep.hunks[0];
        assert!(
            hunk.header.starts_with("@@ -1,6 +1,7 @@"),
            "{}",
            hunk.header
        );
        assert_eq!((hunk.old_start, hunk.old_lines), (1, 6));
        assert!(
            hunk.lines
                .iter()
                .any(|l| l.kind == LineKind::Removed && l.text == "two")
        );

        assert_eq!(file(&d, "gone").kind, ChangeKind::Deleted);
        assert_eq!(file(&d, "gone").deletions, 1);
        assert_eq!(file(&d, "added").kind, ChangeKind::Added);
        let renamed = file(&d, "new name");
        assert_eq!(renamed.kind, ChangeKind::Renamed);
        assert_eq!(renamed.original_path.as_deref(), Some("old name"));
        assert!(renamed.hunks.is_empty());
    }

    #[tokio::test]
    async fn untracked_files_are_additions_and_binary_ones_have_no_hunks() {
        let dir = repo();
        let p = dir.path();
        write(p, "sub/new file.txt", "hello\nworld\n");
        write(p, "caf\u{e9}.txt", "x\n");
        std::fs::write(p.join("blob.bin"), [0u8, 1, 2, 0, 255]).expect("write");
        write(p, "empty", "");
        let d = run(p, &DiffBase::Head).await;
        let text = file(&d, "sub/new file.txt");
        assert_eq!(text.kind, ChangeKind::Added);
        assert_eq!(text.additions, 2);
        assert_eq!(text.hunks[0].header, "@@ -0,0 +1,2 @@");
        assert_eq!(text.hunks[0].lines[1].text, "world");
        assert!(!text.hunks[0].lines[1].no_newline_at_eof);
        assert!(!file(&d, "caf\u{e9}.txt").hunks.is_empty());
        let bin = file(&d, "blob.bin");
        assert!(bin.binary && bin.hunks.is_empty());
        let empty = file(&d, "empty");
        assert!(!empty.binary && empty.hunks.is_empty());
    }

    #[tokio::test]
    async fn a_tracked_binary_change_is_flagged() {
        let dir = repo();
        let p = dir.path();
        std::fs::write(p.join("img.bin"), [0u8, 1, 2]).expect("write");
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "bin"]);
        std::fs::write(p.join("img.bin"), [0u8, 9, 9, 9]).expect("write");
        let d = run(p, &DiffBase::Head).await;
        let bin = file(&d, "img.bin");
        assert!(bin.binary && bin.hunks.is_empty());
        assert_eq!(bin.kind, ChangeKind::Modified);
    }

    #[tokio::test]
    async fn missing_newlines_at_eof_are_marked() {
        let dir = repo();
        let p = dir.path();
        write(p, "a", "a");
        write(p, "loose", "no newline");
        let d = run(p, &DiffBase::Head).await;
        let a = file(&d, "a");
        let lines = &a.hunks[0].lines;
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0].kind, LineKind::Removed);
        assert!(!lines[0].no_newline_at_eof);
        assert_eq!(lines[1].kind, LineKind::Added);
        assert!(lines[1].no_newline_at_eof);
        let loose = file(&d, "loose");
        assert!(loose.hunks[0].lines[0].no_newline_at_eof);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_mode_only_change_has_no_hunks() {
        let dir = repo();
        let p = dir.path();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(p.join("a"), std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
        }
        let d = run(p, &DiffBase::Head).await;
        let a = file(&d, "a");
        assert_eq!(a.kind, ChangeKind::Modified);
        assert!(a.hunks.is_empty() && !a.binary);
    }

    #[tokio::test]
    async fn the_merge_base_includes_commits_on_the_branch_and_the_working_tree() {
        let dir = repo();
        let p = dir.path();
        let base_sha = {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(p)
                .args(["rev-parse", "HEAD"])
                .output()
                .expect("git");
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        sh(p, &["checkout", "-q", "-b", "feature"]);
        write(p, "on_branch", "committed\n");
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "branch work"]);
        // main moves on; the merge base must stay where the branches diverged.
        sh(p, &["checkout", "-q", "main"]);
        write(p, "main_only", "m\n");
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "main work"]);
        sh(p, &["checkout", "-q", "feature"]);
        write(p, "a", "edited\n");
        write(p, "loose", "untracked\n");

        let merge_base = DiffBase::MergeBase {
            default_branch: "main".to_owned(),
        };
        let d = run(p, &merge_base).await;
        assert_eq!(d.base_ref, base_sha);
        assert!(d.note.is_none());
        assert_eq!(file(&d, "on_branch").kind, ChangeKind::Added);
        assert_eq!(file(&d, "a").kind, ChangeKind::Modified);
        assert_eq!(file(&d, "loose").kind, ChangeKind::Added);
        assert!(d.files.iter().all(|f| f.path != "main_only"));

        let head = run(p, &DiffBase::Head).await;
        assert!(head.files.iter().all(|f| f.path != "on_branch"));
        assert_eq!(head.base_ref, "HEAD");
    }

    #[tokio::test]
    async fn the_remote_default_branch_wins_over_the_local_one() {
        let dir = repo();
        let p = dir.path();
        let first = {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(p)
                .args(["rev-parse", "HEAD"])
                .output()
                .expect("git");
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        sh(p, &["update-ref", "refs/remotes/origin/main", &first]);
        write(p, "b", "b\n");
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "local main moved"]);
        let d = run(
            p,
            &DiffBase::MergeBase {
                default_branch: "main".to_owned(),
            },
        )
        .await;
        assert_eq!(d.base_ref, first);
        assert_eq!(file(&d, "b").kind, ChangeKind::Added);
    }

    #[tokio::test]
    async fn an_unknown_default_branch_falls_back_to_head_with_a_note() {
        let dir = repo();
        write(dir.path(), "a", "x\n");
        let d = run(
            dir.path(),
            &DiffBase::MergeBase {
                default_branch: "nope".to_owned(),
            },
        )
        .await;
        assert_eq!(d.base_ref, "HEAD");
        assert!(d.note.as_deref().is_some_and(|n| n.contains("nope")));
        assert_eq!(d.files.len(), 1);
    }

    #[tokio::test]
    async fn a_submodule_pointer_move_is_one_file() {
        let sub = repo();
        let dir = repo();
        let p = dir.path();
        let url = sub.path().to_string_lossy().into_owned();
        sh(
            p,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                &url,
                "vendor",
            ],
        );
        sh(p, &["commit", "-q", "-m", "add submodule"]);
        write(&p.join("vendor"), "next", "n\n");
        sh(&p.join("vendor"), &["add", "-A"]);
        sh(&p.join("vendor"), &["commit", "-q", "-m", "next"]);
        let d = run(p, &DiffBase::Head).await;
        assert_eq!(d.files.len(), 1, "{:?}", d.files);
        let v = file(&d, "vendor");
        assert!(v.submodule);
        assert!(
            v.hunks
                .iter()
                .flat_map(|h| &h.lines)
                .all(|l| l.text.starts_with("Subproject commit"))
        );
    }

    #[tokio::test]
    async fn ignoring_whitespace_drops_a_whitespace_only_change() {
        let dir = repo();
        let p = dir.path();
        write(p, "ws", "a\n b\nc\n");
        write(p, "real", "x\n");
        sh(p, &["add", "-A"]);
        sh(p, &["commit", "-q", "-m", "base"]);
        write(p, "ws", "a\n      b\nc\n");
        write(p, "real", "x\ny\n");
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let plain = diff_ignoring(&git, p, &DiffBase::Head, false, &cancel)
            .await
            .expect("diff");
        assert_eq!(file(&plain, "ws").hunks.len(), 1);
        let quiet = diff_ignoring(&git, p, &DiffBase::Head, true, &cancel)
            .await
            .expect("diff");
        assert!(
            quiet.files.iter().all(|f| f.path != "ws"),
            "{:?}",
            quiet.files
        );
        assert_eq!(file(&quiet, "real").hunks.len(), 1);
    }

    #[tokio::test]
    async fn output_past_the_budget_is_truncated_but_files_stay_listed() {
        let dir = repo();
        let p = dir.path();
        let big: String = (0..50).map(|n| format!("line {n}\n")).collect();
        write(p, "big1", &big);
        write(p, "big2", &big);
        write(p, "long", &"x".repeat(2000));
        let d = diff_with(
            &Git::new("git"),
            p,
            &DiffBase::Head,
            Limits {
                lines: 60,
                untracked_bytes: 1000,
            },
            false,
            &CancellationToken::new(),
        )
        .await
        .expect("diff");
        assert!(d.truncated);
        assert_eq!(file(&d, "big1").hunks.len(), 1);
        let big2 = file(&d, "big2");
        assert!(big2.hunks.is_empty());
        assert_eq!(big2.additions, 50);
        // Over the per-file byte cap with no newline to cut at: listed, no content.
        assert!(file(&d, "long").hunks.is_empty());
    }

    #[tokio::test]
    async fn a_repository_without_commits_diffs_against_an_empty_tree() {
        let dir = tempfile::tempdir().expect("tempdir");
        sh(dir.path(), &["init", "-q", "-b", "main"]);
        write(dir.path(), "f", "x\n");
        sh(dir.path(), &["add", "--", "f"]);
        let d = run(dir.path(), &DiffBase::Head).await;
        assert!(d.note.is_some());
        assert_eq!(file(&d, "f").kind, ChangeKind::Added);
    }
}
