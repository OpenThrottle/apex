//! Screenshots on a task (plans 01a26736 and 01a26879).
//!
//! A `screenshot` artifact is a copy of the image in `<data dir>/runs/<run-id>/`, named
//! `<task-id>-<file name>`, since the run's worktree is deleted when its pull request opens. Only
//! an image is copied (PNG, JPEG, GIF or WebP by its bytes, at most [`MAX_ATTACHMENT_BYTES`]): the
//! path comes from an agent, so otd must not copy any file it is pointed at into its own folder.
//! [`copy_image`] is that one check and copy, for `ledger.recordArtifact` and for the runner.
//!
//! With an approved verify list, each task of a loop run also gets a folder in its worktree,
//! `.openthrottle/screenshots/<task-id>/`, named to the agent as [`SCREENSHOT_DIR_ENV`]. It is
//! emptied when the task starts and kept out of commits by the repository's `.git/info/exclude`,
//! and the runner records what lands there after each of the task's turns.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use ot_store::domain::{AttachmentMime, MAX_ATTACHMENT_BYTES, RunId, TaskId, attachment_name};

/// The variable that names a task's screenshot folder to its agent.
pub const SCREENSHOT_DIR_ENV: &str = "OT_SCREENSHOT_DIR";

/// The folder in a worktree that holds each task's screenshot folder.
pub const SCREENSHOTS_FOLDER: &str = ".openthrottle/screenshots";

/// The line of `.git/info/exclude` that keeps [`SCREENSHOTS_FOLDER`] out of commits.
pub const EXCLUDE_LINE: &str = "/.openthrottle/screenshots/";

/// The folder beside the database that holds every run's screenshots, one folder per run.
pub const RUNS_FOLDER: &str = "runs";

/// The prefix of a copy still being written.
const TEMP_PREFIX: &str = ".tmp-";

/// `task`'s screenshot folder in `worktree`.
#[must_use]
pub fn task_folder(worktree: &Path, task: TaskId) -> PathBuf {
    worktree.join(SCREENSHOTS_FOLDER).join(task.to_string())
}

/// Where the copy of a screenshot named `name` goes: the run's folder in `runs`, and the file in
/// it. The same file name for the same task gives the same path, so a new image replaces the old.
#[must_use]
pub fn copy_target(runs: &Path, run: RunId, task: TaskId, name: &str) -> (PathBuf, PathBuf) {
    let folder = runs.join(run.to_string());
    let target = folder.join(format!("{task}-{}", attachment_name(name)));
    (folder, target)
}

/// Why an image was not copied.
#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    /// The source is missing, unreadable, too big or not an image: the caller's mistake.
    #[error("{0}")]
    Rejected(String),
    /// The copy could not be written.
    #[error("{0}")]
    Failed(String),
}

/// Read `source`, check it is an image of at most [`MAX_ATTACHMENT_BYTES`], and write it to
/// `target` in `folder` (owner-only, created when missing), replacing any file there.
///
/// # Errors
/// [`CopyError::Rejected`] for a source that is not such an image, [`CopyError::Failed`] when the
/// copy cannot be written.
pub fn copy_image(source: &Path, folder: &Path, target: &Path) -> Result<(), CopyError> {
    let shown = source.display();
    let file = std::fs::File::open(source).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => CopyError::Rejected(format!("{shown} does not exist")),
        _ => CopyError::Rejected(format!("could not open {shown}: {err}")),
    })?;
    let mut bytes = Vec::new();
    let limit = u64::try_from(MAX_ATTACHMENT_BYTES).unwrap_or(u64::MAX) + 1;
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|err| CopyError::Rejected(format!("could not read {shown}: {err}")))?;
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(CopyError::Rejected(format!(
            "{shown} is larger than {} MiB",
            MAX_ATTACHMENT_BYTES / (1024 * 1024)
        )));
    }
    if AttachmentMime::sniff(&bytes).is_none() {
        return Err(CopyError::Rejected(format!(
            "{shown} is not a PNG, JPEG, GIF or WebP image"
        )));
    }
    write_private(folder, target, &bytes)
        .map_err(|err| CopyError::Failed(format!("could not copy {shown}: {err}")))
}

/// Write `bytes` to `file` in `folder` through a temporary file and a rename, owner-only.
fn write_private(folder: &Path, file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)?;
    let name = file
        .file_name()
        .ok_or_else(|| std::io::Error::other("no file name"))?;
    let temp = folder.join(format!("{TEMP_PREFIX}{}", name.to_string_lossy()));
    // One left by a crash would make `create_new` fail.
    let _ = std::fs::remove_file(&temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&temp).and_then(|mut out| {
        out.write_all(bytes)?;
        out.sync_all()
    });
    let renamed = written.and_then(|()| std::fs::rename(&temp, file));
    if renamed.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    renamed
}

/// Add [`EXCLUDE_LINE`] to `<common git dir>/info/exclude` unless it is there already. The file is
/// shared by every worktree of the repository, so the line is added once.
///
/// # Errors
/// The file cannot be read or written.
pub fn exclude_screenshots(common_git_dir: &Path) -> std::io::Result<()> {
    let info = common_git_dir.join("info");
    let path = info.join("exclude");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    if text.lines().any(|line| line.trim() == EXCLUDE_LINE) {
        return Ok(());
    }
    std::fs::create_dir_all(&info)?;
    let mut updated = text;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(EXCLUDE_LINE);
    updated.push('\n');
    std::fs::write(&path, updated)
}

/// Make `folder` exist and hold nothing.
///
/// # Errors
/// It cannot be removed or created.
pub fn empty_folder(folder: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    std::fs::create_dir_all(folder)
}

/// What a screenshot folder holds, by name: each entry with whether it is a regular file (a link,
/// a folder or anything else is not). A missing folder holds nothing.
///
/// # Errors
/// The folder cannot be listed.
pub fn entries(folder: &Path) -> std::io::Result<Vec<(String, PathBuf, bool)>> {
    let read = match std::fs::read_dir(folder) {
        Ok(read) => read,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut found = Vec::new();
    for entry in read {
        let entry = entry?;
        let is_file = entry.file_type().is_ok_and(|kind| kind.is_file());
        found.push((
            entry.file_name().to_string_lossy().into_owned(),
            entry.path(),
            is_file,
        ));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    #[test]
    fn the_exclude_line_is_added_once() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        exclude_screenshots(dir.path())?;
        let path = dir.path().join("info/exclude");
        assert_eq!(std::fs::read_to_string(&path)?, format!("{EXCLUDE_LINE}\n"));
        std::fs::write(&path, format!("target/\n{EXCLUDE_LINE}\n*.log"))?;
        exclude_screenshots(dir.path())?;
        assert_eq!(
            std::fs::read_to_string(&path)?,
            format!("target/\n{EXCLUDE_LINE}\n*.log")
        );
        std::fs::write(&path, "target/")?;
        exclude_screenshots(dir.path())?;
        exclude_screenshots(dir.path())?;
        assert_eq!(
            std::fs::read_to_string(&path)?,
            format!("target/\n{EXCLUDE_LINE}\n")
        );
        Ok(())
    }

    #[test]
    fn only_an_image_of_at_most_the_limit_is_copied() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let out = dir.path().join("out");
        let target = out.join("t-shot.png");
        let image = dir.path().join("shot.png");
        std::fs::write(&image, PNG)?;
        copy_image(&image, &out, &target)?;
        assert_eq!(std::fs::read(&target)?, PNG);

        let text = dir.path().join("notes.png");
        std::fs::write(&text, "not an image")?;
        let big = dir.path().join("big.png");
        let mut bytes = PNG.to_vec();
        bytes.resize(MAX_ATTACHMENT_BYTES + 1, 0);
        std::fs::write(&big, bytes)?;
        for (source, why) in [
            (text, "is not a PNG"),
            (big, "larger than"),
            (dir.path().join("gone.png"), "does not exist"),
        ] {
            let err = copy_image(&source, &out, &target).err();
            assert!(
                matches!(&err, Some(CopyError::Rejected(text)) if text.contains(why)),
                "{err:?}"
            );
        }
        assert_eq!(
            std::fs::read(&target)?,
            PNG,
            "a rejected copy leaves the old one"
        );
        Ok(())
    }

    #[test]
    fn a_folder_is_emptied_and_listed_by_name() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("shots");
        assert!(entries(&folder)?.is_empty());
        std::fs::create_dir_all(folder.join("sub"))?;
        std::fs::write(folder.join("b.png"), PNG)?;
        std::fs::write(folder.join("a.png"), PNG)?;
        let names: Vec<_> = entries(&folder)?
            .into_iter()
            .map(|(name, _, file)| (name, file))
            .collect();
        assert_eq!(
            names,
            [
                ("a.png".to_owned(), true),
                ("b.png".to_owned(), true),
                ("sub".to_owned(), false)
            ]
        );
        empty_folder(&folder)?;
        assert!(folder.is_dir() && entries(&folder)?.is_empty());
        Ok(())
    }
}
