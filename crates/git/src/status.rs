//! `git status --porcelain=v2 --branch -z`, parsed: the branch, its upstream, how far ahead or
//! behind it is, and one entry per changed path (OT plan a2a61f62).

use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};

/// How a path changed on one side (index or working tree).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
}

impl ChangeKind {
    /// The kind a porcelain status letter names; `None` for `.` (unchanged) and letters that are
    /// not a plain change (`U`, handled as a conflict).
    fn from_letter(letter: char) -> Option<Self> {
        match letter {
            'A' => Some(Self::Added),
            'M' => Some(Self::Modified),
            'D' => Some(Self::Deleted),
            'R' => Some(Self::Renamed),
            'C' => Some(Self::Copied),
            'T' => Some(Self::TypeChanged),
            _ => None,
        }
    }
}

/// One changed path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusEntry {
    /// The path, relative to the repository root.
    pub path: String,
    /// For a rename or copy, the path it came from.
    pub original_path: Option<String>,
    /// The change staged in the index, if any.
    pub staged: Option<ChangeKind>,
    /// The change in the working tree not yet staged, if any.
    pub unstaged: Option<ChangeKind>,
    /// The path is not tracked.
    pub untracked: bool,
    /// The path has an unresolved merge conflict.
    pub conflicted: bool,
    /// The path is a submodule.
    pub submodule: bool,
}

/// The state of a checkout.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The checked-out branch; `None` on a detached `HEAD`.
    pub branch: Option<String>,
    /// The branch's upstream (`origin/main`), when it has one.
    pub upstream: Option<String>,
    /// Commits on the branch the upstream lacks.
    pub ahead: u32,
    /// Commits on the upstream the branch lacks.
    pub behind: u32,
    /// Every changed path; ignored files are not listed.
    pub entries: Vec<StatusEntry>,
}

impl Status {
    /// Whether nothing is changed or untracked.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Read the status of the checkout at `dir`, untracked files listed one by one.
///
/// # Errors
/// [`GitError::Failed`] when git refuses (not a repository), [`GitError::Cancelled`] when
/// `cancel` fired, [`GitError::Spawn`] when git could not run.
pub async fn status(git: &Git, dir: &Path, cancel: &CancellationToken) -> Result<Status, GitError> {
    let out = git
        .run(
            dir,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "--untracked-files=all",
                "-z",
            ],
            cancel,
        )
        .await?;
    Ok(parse(&out))
}

fn parse(text: &str) -> Status {
    let mut status = Status::default();
    let mut records = text.split('\0').filter(|record| !record.is_empty());
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix("# ") {
            parse_header(&mut status, header);
            continue;
        }
        let kind = record.as_bytes().first().copied();
        let entry = match kind {
            Some(b'1') => {
                let fields: Vec<&str> = record.splitn(9, ' ').collect();
                (fields.len() == 9).then(|| entry(fields[1], fields[2], fields[8], None))
            }
            Some(b'2') => {
                let fields: Vec<&str> = record.splitn(10, ' ').collect();
                let original = records.next().map(str::to_owned);
                (fields.len() == 10).then(|| entry(fields[1], fields[2], fields[9], original))
            }
            Some(b'u') => {
                let fields: Vec<&str> = record.splitn(11, ' ').collect();
                (fields.len() == 11).then(|| StatusEntry {
                    conflicted: true,
                    ..entry(fields[1], fields[2], fields[10], None)
                })
            }
            Some(b'?') => record.get(2..).map(|path| StatusEntry {
                path: path.to_owned(),
                original_path: None,
                staged: None,
                unstaged: None,
                untracked: true,
                conflicted: false,
                submodule: false,
            }),
            _ => None,
        };
        status.entries.extend(entry);
    }
    status
}

fn entry(xy: &str, sub: &str, path: &str, original_path: Option<String>) -> StatusEntry {
    let mut letters = xy.chars();
    let (x, y) = (letters.next(), letters.next());
    StatusEntry {
        path: path.to_owned(),
        original_path,
        staged: x.and_then(ChangeKind::from_letter),
        unstaged: y.and_then(ChangeKind::from_letter),
        untracked: false,
        conflicted: false,
        submodule: sub.starts_with('S'),
    }
}

fn parse_header(status: &mut Status, header: &str) {
    if let Some(head) = header.strip_prefix("branch.head ") {
        status.branch = (head != "(detached)").then(|| head.to_owned());
    } else if let Some(upstream) = header.strip_prefix("branch.upstream ") {
        status.upstream = Some(upstream.to_owned());
    } else if let Some(counts) = header.strip_prefix("branch.ab ") {
        for part in counts.split(' ') {
            if let Some(n) = part.strip_prefix('+') {
                status.ahead = n.parse().unwrap_or(0);
            } else if let Some(n) = part.strip_prefix('-') {
                status.behind = n.parse().unwrap_or(0);
            }
        }
    }
}

/// Test helpers shared by this crate's modules: a temp repo with an identity, and `git` run
/// synchronously.
#[cfg(test)]
pub(crate) mod testing {
    use std::path::Path;

    pub(crate) fn sh(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A repository on `main` with one commit (`a` containing "a\n") and a test identity.
    pub(crate) fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        sh(dir.path(), &["init", "-q", "-b", "main"]);
        sh(dir.path(), &["config", "user.name", "t"]);
        sh(dir.path(), &["config", "user.email", "t@example.com"]);
        sh(dir.path(), &["config", "commit.gpgsign", "false"]);
        write(dir.path(), "a", "a\n");
        sh(dir.path(), &["add", "--", "a"]);
        sh(dir.path(), &["commit", "-q", "-m", "a"]);
        dir
    }

    pub(crate) fn write(dir: &Path, name: &str, content: &str) {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(path, content).expect("write");
    }

    /// A bare repository to use as a remote.
    pub(crate) fn bare() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        sh(dir.path(), &["init", "-q", "--bare", "-b", "main"]);
        dir
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{bare, repo, sh, write};
    use super::*;

    async fn read(dir: &Path) -> Status {
        status(&Git::new("git"), dir, &CancellationToken::new())
            .await
            .expect("status")
    }

    #[tokio::test]
    async fn a_fresh_repository_is_clean_on_its_branch() {
        let dir = repo();
        let s = read(dir.path()).await;
        assert!(s.is_clean());
        assert_eq!(s.branch.as_deref(), Some("main"));
        assert_eq!((s.upstream, s.ahead, s.behind), (None, 0, 0));
    }

    #[tokio::test]
    async fn staged_unstaged_and_untracked_changes_are_told_apart() {
        let dir = repo();
        let p = dir.path();
        write(p, "new", "n\n");
        sh(p, &["add", "--", "new"]);
        write(p, "a", "changed\n");
        write(p, "loose/deep.txt", "x\n");
        let s = read(p).await;
        assert!(!s.is_clean());
        let find = |path: &str| s.entries.iter().find(|e| e.path == path).expect(path);
        assert_eq!(find("new").staged, Some(ChangeKind::Added));
        assert_eq!(find("new").unstaged, None);
        assert_eq!(find("a").unstaged, Some(ChangeKind::Modified));
        assert_eq!(find("a").staged, None);
        let loose = find("loose/deep.txt");
        assert!(loose.untracked && loose.staged.is_none());
    }

    #[tokio::test]
    async fn a_rename_names_both_paths() {
        let dir = repo();
        let p = dir.path();
        sh(p, &["mv", "a", "b c"]);
        let s = read(p).await;
        assert_eq!(s.entries.len(), 1);
        let e = &s.entries[0];
        assert_eq!(e.path, "b c");
        assert_eq!(e.original_path.as_deref(), Some("a"));
        assert_eq!(e.staged, Some(ChangeKind::Renamed));
    }

    #[tokio::test]
    async fn spaces_and_non_ascii_names_come_through_unquoted() {
        let dir = repo();
        write(dir.path(), "with space.txt", "x");
        write(dir.path(), "caf\u{e9} \u{65e5}\u{672c}.txt", "x");
        let s = read(dir.path()).await;
        let paths: Vec<&str> = s.entries.iter().map(|e| e.path.as_str()).collect();
        assert!(paths.contains(&"with space.txt"), "{paths:?}");
        assert!(
            paths.contains(&"caf\u{e9} \u{65e5}\u{672c}.txt"),
            "{paths:?}"
        );
    }

    #[tokio::test]
    async fn ahead_and_behind_count_against_the_upstream() {
        let remote = bare();
        let dir = repo();
        let p = dir.path();
        let url = remote.path().to_string_lossy().into_owned();
        sh(p, &["remote", "add", "origin", &url]);
        sh(p, &["push", "-q", "-u", "origin", "main"]);
        write(p, "b", "b\n");
        sh(p, &["add", "--", "b"]);
        sh(p, &["commit", "-q", "-m", "b"]);
        write(p, "c", "c\n");
        sh(p, &["add", "--", "c"]);
        sh(p, &["commit", "-q", "-m", "c"]);
        let s = read(p).await;
        assert_eq!(s.upstream.as_deref(), Some("origin/main"));
        assert_eq!((s.ahead, s.behind), (2, 0));

        sh(p, &["reset", "-q", "--hard", "HEAD~2"]);
        let other = tempfile::tempdir().expect("tempdir");
        sh(other.path(), &["clone", "-q", &url, "."]);
        sh(other.path(), &["config", "user.name", "t"]);
        sh(other.path(), &["config", "user.email", "t@example.com"]);
        write(other.path(), "r", "r\n");
        sh(other.path(), &["add", "--", "r"]);
        sh(other.path(), &["commit", "-q", "-m", "r"]);
        sh(other.path(), &["push", "-q"]);
        sh(p, &["fetch", "-q"]);
        let s = read(p).await;
        assert_eq!((s.ahead, s.behind), (0, 1));
    }

    #[tokio::test]
    async fn a_detached_head_has_no_branch() {
        let dir = repo();
        sh(dir.path(), &["checkout", "-q", "--detach"]);
        assert_eq!(read(dir.path()).await.branch, None);
    }

    #[tokio::test]
    async fn a_conflict_is_flagged() {
        let dir = repo();
        let p = dir.path();
        sh(p, &["checkout", "-q", "-b", "x"]);
        write(p, "a", "x\n");
        sh(p, &["commit", "-q", "-am", "x"]);
        sh(p, &["checkout", "-q", "main"]);
        write(p, "a", "y\n");
        sh(p, &["commit", "-q", "-am", "y"]);
        let merge = std::process::Command::new("git")
            .arg("-C")
            .arg(p)
            .args(["merge", "x"])
            .output()
            .expect("git");
        assert!(!merge.status.success());
        let s = read(p).await;
        assert!(s.entries.iter().any(|e| e.path == "a" && e.conflicted));
    }
}
