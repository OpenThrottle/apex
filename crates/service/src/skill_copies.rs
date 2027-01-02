//! How the copies of one skill differ: which files and how many lines, for `skills.catalog`, and
//! one file compared line by line, for `skills.compareCopies`.

use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use ot_api::{
    ApiError, DiffHunk, DiffLine, DiffLineKind, SKILL_FILE_MAX_BYTES, SkillCopy,
    SkillCopyDifference, SkillDifferences, SkillFileComparison, SkillFileDifference,
    SkillLineDifference,
};
use similar::{Algorithm, DiffOp};

use crate::skills::{SKILL_FILE, as_text, resolve_file};

/// How long one line diff may look for the shortest change; past it the change is still right,
/// only longer. It bounds two large files with nothing in common.
const DIFF_DEADLINE: Duration = Duration::from_millis(250);

/// The unchanged lines around a hunk, as git shows.
const CONTEXT_LINES: usize = 3;

/// How `copies` differ from a reference copy: the one the most others are behind (see
/// [`is_behind`]), then the one holding the most recently modified file, then the first.
pub(crate) fn differences(copies: &[SkillCopy]) -> SkillDifferences {
    // Two repositories' project plugin can be one folder.
    let mut seen = HashSet::new();
    let mut rest: Vec<&SkillCopy> = copies
        .iter()
        .filter(|copy| seen.insert(copy.path.as_str()))
        .collect();
    if rest.is_empty() {
        return SkillDifferences {
            reference: String::new(),
            copies: Vec::new(),
        };
    }
    let mut best: Option<(usize, (usize, Option<SystemTime>))> = None;
    for (index, copy) in rest.iter().enumerate() {
        let holds = rest
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .filter(|(_, other)| {
                let found = difference(copy, other);
                is_behind(copy, other, &found) || is_same(&found)
            })
            .count();
        let time = copy
            .files
            .iter()
            .filter_map(|file| modified(&in_copy(copy, &file.path)))
            .max();
        let rank = (holds, time);
        if best.as_ref().is_none_or(|(_, top)| rank > *top) {
            best = Some((index, rank));
        }
    }
    let reference = rest.remove(best.map_or(0, |(index, _)| index));
    SkillDifferences {
        reference: reference.path.clone(),
        copies: rest
            .into_iter()
            .map(|copy| {
                let mut found = difference(reference, copy);
                found.older = is_behind(reference, copy, &found);
                found
            })
            .collect(),
    }
}

fn difference(reference: &SkillCopy, copy: &SkillCopy) -> SkillCopyDifference {
    let mut out = SkillCopyDifference {
        path: copy.path.clone(),
        ..SkillCopyDifference::default()
    };
    for file in &reference.files {
        let (ours, theirs) = (in_copy(reference, &file.path), in_copy(copy, &file.path));
        match copy.files.iter().find(|other| other.path == file.path) {
            Some(other) if other.bytes == file.bytes && same_contents(&ours, &theirs) => {}
            Some(_) => out.differing.push(file.path.clone()),
            None if !exists(&theirs) => out.missing.push(file.path.clone()),
            // There but not listed: a symlink, or past the listing's bounds.
            None if same_contents(&ours, &theirs) => {}
            None => out.differing.push(file.path.clone()),
        }
    }
    for file in &copy.files {
        if reference.files.iter().any(|other| other.path == file.path) {
            continue;
        }
        let (ours, theirs) = (in_copy(reference, &file.path), in_copy(copy, &file.path));
        if !exists(&ours) {
            out.extra.push(file.path.clone());
        } else if !same_contents(&ours, &theirs) {
            out.differing.push(file.path.clone());
        }
    }
    if out.differing.iter().any(|path| path == SKILL_FILE) {
        out.skill_file = text(&in_copy(reference, SKILL_FILE))
            .zip(text(&in_copy(copy, SKILL_FILE)))
            .map(|(old, new)| count(&LineDiff::new(&old, &new)));
    }
    out
}

fn is_same(found: &SkillCopyDifference) -> bool {
    found.differing.is_empty() && found.missing.is_empty() && found.extra.is_empty()
}

/// The rule of [`SkillCopyDifference::older`], by content alone: the copy differs, has no file
/// the reference lacks, and every file that differs is text in both whose lines all appear, in
/// order, in the reference's. The reference then holds all of the copy and more.
fn is_behind(reference: &SkillCopy, copy: &SkillCopy, found: &SkillCopyDifference) -> bool {
    if is_same(found) || !found.extra.is_empty() {
        return false;
    }
    found.differing.iter().all(|path| {
        text(&in_copy(reference, path))
            .zip(text(&in_copy(copy, path)))
            .is_some_and(|(ours, theirs)| count(&LineDiff::new(&ours, &theirs)).only_in_copy == 0)
    })
}

fn in_copy(copy: &SkillCopy, file: &str) -> PathBuf {
    Path::new(&copy.path).join(file)
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// A file's modification time; a symlink's own, not its target's.
fn modified(path: &Path) -> Option<SystemTime> {
    path.symlink_metadata().ok()?.modified().ok()
}

/// Whether both are readable regular files (not symlinks) with the same bytes.
fn same_contents(a: &Path, b: &Path) -> bool {
    let regular = |path: &Path| path.symlink_metadata().ok().filter(|meta| meta.is_file());
    match (regular(a), regular(b)) {
        (Some(x), Some(y)) if x.len() == y.len() => same_bytes(a, b).unwrap_or(false),
        _ => false,
    }
}

fn same_bytes(a: &Path, b: &Path) -> std::io::Result<bool> {
    const CHUNK: u64 = 64 * 1024;
    let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let (mut x, mut y) = (Vec::new(), Vec::new());
    loop {
        x.clear();
        y.clear();
        (&mut a).take(CHUNK).read_to_end(&mut x)?;
        (&mut b).take(CHUNK).read_to_end(&mut y)?;
        if x != y {
            return Ok(false);
        }
        if x.is_empty() {
            return Ok(true);
        }
    }
}

/// A regular file's text, when it is text and not too large.
fn text(path: &Path) -> Option<String> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > SKILL_FILE_MAX_BYTES {
        return None;
    }
    as_text(std::fs::read(path).ok()?)
}

/// Compares `file` (relative) in two skill folders, refusing a file outside either.
pub(crate) fn compare_file(
    name: String,
    from: String,
    to: String,
    file: String,
) -> Result<SkillFileComparison, ApiError> {
    let find = |folder: &str| match resolve_file(Path::new(folder), &file) {
        Ok((_, target)) => Ok(Some(target)),
        Err(ApiError::NotFound(_)) => Ok(None),
        Err(err) => Err(err),
    };
    let (old, new) = (find(&from)?, find(&to)?);
    if old.is_none() && new.is_none() {
        return Err(ApiError::NotFound(format!("file {file}")));
    }
    Ok(SkillFileComparison {
        in_from: old.is_some(),
        in_to: new.is_some(),
        difference: file_difference(old.as_deref(), new.as_deref())
            .map_err(|err| ApiError::Internal(format!("{file}: {err}")))?,
        name,
        file,
        from,
        to,
    })
}

fn file_difference(old: Option<&Path>, new: Option<&Path>) -> std::io::Result<SkillFileDifference> {
    let size = |path: Option<&Path>| path.map_or(Ok(0), |p| p.metadata().map(|m| m.len()));
    let (old_size, new_size) = (size(old)?, size(new)?);
    if let (Some(a), Some(b)) = (old, new)
        && old_size == new_size
        && same_bytes(a, b)?
    {
        return Ok(SkillFileDifference::Same);
    }
    if old_size.max(new_size) > SKILL_FILE_MAX_BYTES {
        return Ok(SkillFileDifference::TooLarge);
    }
    let read = |path: Option<&Path>| path.map_or(Ok(Vec::new()), std::fs::read);
    let (Some(old), Some(new)) = (as_text(read(old)?), as_text(read(new)?)) else {
        return Ok(SkillFileDifference::NotPreviewable);
    };
    let diff = LineDiff::new(&old, &new);
    let lines = count(&diff);
    Ok(SkillFileDifference::Lines {
        additions: lines.only_in_copy,
        deletions: lines.only_in_reference,
        hunks: diff.hunks(),
    })
}

/// Two texts' lines, each with its newline, and the change between them.
struct LineDiff<'a> {
    old: Vec<&'a str>,
    new: Vec<&'a str>,
    ops: Vec<DiffOp>,
}

impl<'a> LineDiff<'a> {
    fn new(old: &'a str, new: &'a str) -> Self {
        let old: Vec<&str> = old.split_inclusive('\n').collect();
        let new: Vec<&str> = new.split_inclusive('\n').collect();
        let deadline = Instant::now().checked_add(DIFF_DEADLINE);
        let ops = similar::capture_diff_slices_deadline(Algorithm::Myers, &old, &new, deadline);
        Self { old, new, ops }
    }

    fn hunks(&self) -> Vec<DiffHunk> {
        similar::group_diff_ops(self.ops.clone(), CONTEXT_LINES)
            .iter()
            .filter_map(|group| self.hunk(group))
            .collect()
    }

    fn hunk(&self, ops: &[DiffOp]) -> Option<DiffHunk> {
        let (first, last) = (ops.first()?, ops.last()?);
        let (old_start, old_lines) = position(first.old_range().start, last.old_range().end);
        let (new_start, new_lines) = position(first.new_range().start, last.new_range().end);
        let mut lines = Vec::new();
        for op in ops {
            let (old, new) = (&self.old[op.old_range()], &self.new[op.new_range()]);
            if matches!(op, DiffOp::Equal { .. }) {
                lines.extend(
                    old.iter()
                        .map(|line| diff_line(DiffLineKind::Context, line)),
                );
            } else {
                lines.extend(
                    old.iter()
                        .map(|line| diff_line(DiffLineKind::Removed, line)),
                );
                lines.extend(new.iter().map(|line| diff_line(DiffLineKind::Added, line)));
            }
        }
        Some(DiffHunk {
            old_start,
            old_lines,
            new_start,
            new_lines,
            header: format!("@@ -{old_start},{old_lines} +{new_start},{new_lines} @@"),
            lines,
        })
    }
}

/// A hunk side's first line and length, as git counts: from 1, or the line before an empty side.
fn position(start: usize, end: usize) -> (u32, u32) {
    let first = if start == end { start } else { start + 1 };
    (to_u32(first), to_u32(end - start))
}

fn diff_line(kind: DiffLineKind, line: &str) -> DiffLine {
    let text = line.strip_suffix('\n');
    DiffLine {
        kind,
        text: text.unwrap_or(line).to_owned(),
        no_newline_at_eof: text.is_none(),
    }
}

fn count(diff: &LineDiff<'_>) -> SkillLineDifference {
    let (mut lines, mut old, mut new) = (0, 0, 0);
    for op in &diff.ops {
        if !matches!(op, DiffOp::Equal { .. }) {
            let (removed, added) = (op.old_range().len(), op.new_range().len());
            lines += removed.max(added);
            old += removed;
            new += added;
        }
    }
    SkillLineDifference {
        lines: to_u32(lines),
        only_in_reference: to_u32(old),
        only_in_copy: to_u32(new),
    }
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::catalog;
    use ot_api::domain::RepositoryId;
    use std::fs;

    const HOUR: u64 = 60 * 60;

    /// A skill `x` in one repository per entry: its files as (path, contents, age in hours).
    type Files<'a> = &'a [(&'a str, &'a [u8], u64)];

    struct Fixture {
        _dir: tempfile::TempDir,
        primaries: Vec<(RepositoryId, PathBuf)>,
    }

    impl Fixture {
        fn new(copies: &[Files<'_>]) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let now = SystemTime::now();
            let mut primaries = Vec::new();
            for (index, files) in copies.iter().enumerate() {
                let root = dir.path().join(format!("repo{index}"));
                for (path, contents, age) in *files {
                    let path = root.join(".claude/skills/x").join(path);
                    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
                    fs::write(&path, contents).expect("write");
                    fs::File::options()
                        .write(true)
                        .open(&path)
                        .expect("open")
                        .set_modified(now - Duration::from_secs(age * HOUR))
                        .expect("mtime");
                }
                primaries.push((RepositoryId::new_v7(), root));
            }
            Self {
                _dir: dir,
                primaries,
            }
        }

        fn copy(&self, index: usize) -> String {
            let path = self.primaries[index].1.join(".claude/skills").join("x");
            path.to_string_lossy().into_owned()
        }

        fn differences(&self) -> Option<SkillDifferences> {
            let skills = catalog(&self.primaries, None, &[]);
            assert_eq!(skills.len(), 1, "{skills:?}");
            assert_eq!(skills[0].differs, skills[0].differences.is_some());
            skills[0].differences.clone()
        }

        fn compare(&self, file: &str) -> Result<SkillFileComparison, ApiError> {
            compare_file("x".to_owned(), self.copy(0), self.copy(1), file.to_owned())
        }
    }

    #[test]
    fn the_reference_is_the_copy_others_match_and_the_others_list_what_differs() {
        let f = Fixture::new(&[
            &[
                ("SKILL.md", b"a\nb\nc\n", 100),
                ("extra.md", b"mine", 100),
                ("same.md", b"same", 100),
                ("tool.sh", b"echo 1", 100),
            ],
            &[
                ("SKILL.md", b"a\nB\nc\nd\ne\n", 1),
                ("new/ref.md", b"new", 1),
                ("same.md", b"same", 1),
                ("tool.sh", b"echo 2", 1),
            ],
            &[
                ("SKILL.md", b"a\nB\nc\nd\ne\n", 2),
                ("new/ref.md", b"new", 2),
                ("same.md", b"same", 2),
                ("tool.sh", b"echo 2", 2),
            ],
        ]);
        let found = f.differences().expect("they differ");
        assert_eq!(found.reference, f.copy(1));
        let [first, third] = found.copies.as_slice() else {
            panic!("{found:?}");
        };
        assert_eq!(first.path, f.copy(0));
        assert_eq!(first.differing, ["SKILL.md", "tool.sh"]);
        assert_eq!(first.missing, ["new/ref.md"]);
        assert_eq!(first.extra, ["extra.md"]);
        // `B` for `b`, then two lines more: a changed line counts once.
        assert_eq!(
            first.skill_file,
            Some(SkillLineDifference {
                lines: 3,
                only_in_reference: 3,
                only_in_copy: 1,
            })
        );
        // It has a file the reference lacks, so it is not behind, only different.
        assert!(!first.older);
        // The same as the reference.
        assert_eq!(
            *third,
            SkillCopyDifference {
                path: f.copy(2),
                ..SkillCopyDifference::default()
            }
        );
    }

    #[test]
    fn equal_copies_have_no_differences_and_a_tie_takes_the_first() {
        let f = Fixture::new(&[&[("SKILL.md", b"a\n", 1)], &[("SKILL.md", b"a\n", 99)]]);
        assert_eq!(f.differences(), None);
        let f = Fixture::new(&[&[("SKILL.md", b"a\n", 5)], &[("SKILL.md", b"b\n", 5)]]);
        assert_eq!(f.differences().expect("differ").reference, f.copy(0));
    }

    /// The reference's index and whether the other copy is behind it.
    fn behind(first: Files<'_>, second: Files<'_>) -> (usize, bool) {
        let f = Fixture::new(&[first, second]);
        let found = f.differences().expect("differ");
        let reference = usize::from(found.reference == f.copy(1));
        (reference, found.copies[0].older)
    }

    #[test]
    fn a_copy_is_behind_when_the_reference_holds_all_of_it_whatever_the_file_times() {
        // The copy's lines are all in the reference: behind, though touched more recently.
        assert_eq!(
            behind(
                &[("SKILL.md", b"a\nb\nc\n", 90)],
                &[("SKILL.md", b"a\nc\n", 1)]
            ),
            (0, true)
        );
        // The same, the other way round: the copy holding the other is the reference.
        assert_eq!(
            behind(
                &[("SKILL.md", b"a\nc\n", 1)],
                &[("SKILL.md", b"a\nb\nc\n", 90)]
            ),
            (1, true)
        );
        // A file only the reference has, the rest the same.
        assert_eq!(
            behind(
                &[("SKILL.md", b"a\n", 1)],
                &[("SKILL.md", b"a\n", 2), ("a.md", b"1", 90)]
            ),
            (1, true)
        );
    }

    #[test]
    fn copies_that_each_have_something_the_other_lacks_only_differ() {
        // A changed line: neither holds the other, so the newest file picks the reference.
        assert_eq!(
            behind(
                &[("SKILL.md", b"a\nb\n", 90)],
                &[("SKILL.md", b"a\nB\n", 1)]
            ),
            (1, false)
        );
        // Each has the newer version of one file.
        assert_eq!(
            behind(
                &[("SKILL.md", b"a\nb\n", 1), ("a.md", b"x\n", 1)],
                &[("SKILL.md", b"a\n", 2), ("a.md", b"x\ny\n", 2)]
            ),
            (0, false)
        );
        // A file only the copy has.
        assert_eq!(
            behind(
                &[("SKILL.md", b"a\nb\n", 1)],
                &[("SKILL.md", b"a\n", 2), ("b.md", b"1", 2)]
            ),
            (0, false)
        );
        // A differing file that is not text says nothing of which is ahead.
        assert_eq!(
            behind(
                &[("SKILL.md", b"a\n", 1), ("bin", b"\0\x01\x02", 1)],
                &[("SKILL.md", b"a\n", 2), ("bin", b"\0\x01", 2)]
            ),
            (0, false)
        );
    }

    /// Plan 01a26736: a fresh checkout of the older text, touched an hour ago, no longer
    /// outdates a copy edited a day and a half ago that holds more.
    #[test]
    fn a_newer_touch_of_less_is_behind_a_copy_with_more() {
        let f = Fixture::new(&[
            &[("SKILL.md", b"a\nb\n", 1)],
            &[("SKILL.md", b"a\nb\nc\n", 36)],
        ]);
        let found = f.differences().expect("differ");
        assert_eq!(
            found.reference,
            f.copy(1),
            "the newest text, not the newest file"
        );
        assert_eq!(found.copies[0].path, f.copy(0));
        assert!(found.copies[0].older);
        assert_eq!(
            found.copies[0].skill_file,
            Some(SkillLineDifference {
                lines: 1,
                only_in_reference: 1,
                only_in_copy: 0,
            })
        );
    }

    #[test]
    fn a_binary_skill_file_differs_without_a_line_count() {
        let f = Fixture::new(&[&[("SKILL.md", b"a\n", 1)], &[("SKILL.md", b"\0\0", 2)]]);
        let found = f.differences().expect("differ");
        assert_eq!(found.copies[0].differing, ["SKILL.md"]);
        assert_eq!(found.copies[0].skill_file, None);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_in_one_copy_is_not_called_missing() {
        let f = Fixture::new(&[
            &[("SKILL.md", b"a\n", 1), ("a.md", b"1", 1)],
            &[("SKILL.md", b"a\n", 2)],
        ]);
        std::os::unix::fs::symlink("SKILL.md", Path::new(&f.copy(1)).join("a.md")).expect("link");
        let found = f.differences().expect("differ");
        assert_eq!(found.copies[0].differing, ["a.md"]);
        assert!(found.copies[0].missing.is_empty());
    }

    #[test]
    fn compares_a_file_as_hunks() {
        let f = Fixture::new(&[
            &[("SKILL.md", b"1\n2\n3\n4\n5\n6\n7\n8\n9\n10\nend", 1)],
            &[("SKILL.md", b"1\ntwo\n3\n4\n5\n6\n7\n8\n9\n10\nend\n", 1)],
        ]);
        let got = f.compare("SKILL.md").expect("compare");
        assert!(got.in_from && got.in_to);
        let SkillFileDifference::Lines {
            additions,
            deletions,
            hunks,
        } = got.difference
        else {
            panic!("{got:?}");
        };
        assert_eq!((additions, deletions), (2, 2));
        let shown: Vec<String> = hunks
            .iter()
            .flat_map(|hunk| {
                std::iter::once(hunk.header.clone()).chain(hunk.lines.iter().map(|line| {
                    let mark = match line.kind {
                        DiffLineKind::Context => ' ',
                        DiffLineKind::Added => '+',
                        DiffLineKind::Removed => '-',
                    };
                    let eof = if line.no_newline_at_eof { "\\" } else { "" };
                    format!("{mark}{}{eof}", line.text)
                }))
            })
            .collect();
        assert_eq!(
            shown,
            [
                "@@ -1,5 +1,5 @@",
                " 1",
                "-2",
                "+two",
                " 3",
                " 4",
                " 5",
                "@@ -8,4 +8,4 @@",
                " 8",
                " 9",
                " 10",
                "-end\\",
                "+end",
            ]
        );
    }

    #[test]
    fn compares_a_file_only_one_copy_has_and_ones_without_text() {
        let big = vec![b'a'; 600 * 1024];
        let f = Fixture::new(&[
            &[
                ("SKILL.md", b"a\n", 1),
                ("bin", b"\0\x01", 1),
                ("big", &big, 1),
                ("big-too", &big, 1),
            ],
            &[
                ("SKILL.md", b"a\n", 1),
                ("bin", b"\0\x02", 1),
                ("big", b"small", 1),
                ("big-too", &big, 1),
                ("only.md", b"x\ny\n", 1),
            ],
        ]);
        let difference = |file: &str| f.compare(file).expect(file).difference;
        assert_eq!(difference("SKILL.md"), SkillFileDifference::Same);
        assert_eq!(difference("big-too"), SkillFileDifference::Same);
        assert_eq!(difference("bin"), SkillFileDifference::NotPreviewable);
        assert_eq!(difference("big"), SkillFileDifference::TooLarge);
        let only = f.compare("only.md").expect("compare");
        assert!(!only.in_from && only.in_to);
        let SkillFileDifference::Lines { hunks, .. } = only.difference else {
            panic!("{only:?}");
        };
        assert_eq!(hunks[0].header, "@@ -0,0 +1,2 @@");
        assert!(matches!(f.compare("nope.md"), Err(ApiError::NotFound(_))));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_file_outside_the_copies() {
        let f = Fixture::new(&[&[("SKILL.md", b"a\n", 1)], &[("SKILL.md", b"b\n", 1)]]);
        let secret = f.primaries[0].1.join("secret.txt");
        fs::write(&secret, "secret").expect("write");
        // Refused from either side, through a link too.
        for side in [0, 1] {
            let link = Path::new(&f.copy(side)).join(format!("link{side}.txt"));
            std::os::unix::fs::symlink(&secret, link).expect("link");
        }
        for bad in [
            "../../../secret.txt",
            "a/../../../../secret.txt",
            "/etc/passwd",
            "",
            "link0.txt",
            "link1.txt",
        ] {
            assert!(
                matches!(f.compare(bad), Err(ApiError::Invalid(_))),
                "{bad}: {:?}",
                f.compare(bad)
            );
        }
    }
}
