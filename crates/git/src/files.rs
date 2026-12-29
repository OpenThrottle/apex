//! `git ls-files -co --exclude-standard -z`: a checkout's files for `@` mentions, tracked plus
//! untracked-but-not-ignored, relative to the checkout root.

use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};

/// A checkout's files, sorted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileList {
    /// Paths relative to the checkout root with `/` separators, sorted and unique, at most the
    /// `limit` asked for.
    pub paths: Vec<String>,
    /// There were more than `limit` files; the first ones in sort order are kept.
    pub truncated: bool,
}

/// List the files of the checkout at `dir`: tracked files and untracked files git does not
/// ignore, sorted, at most `limit`. The paths are relative to `dir` and unquoted (`-z`).
pub async fn list_files(
    git: &Git,
    dir: &Path,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<FileList, GitError> {
    let out = git
        .run(
            dir,
            &[
                "ls-files",
                "-t",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
            ],
            cancel,
        )
        .await?;
    // `<tag> <path>`; `S` is a file a sparse checkout leaves out, unless it is there after all.
    let paths = out
        .split('\0')
        .filter_map(|entry| entry.split_once(' '))
        .filter(|(tag, path)| *tag != "S" || dir.join(path).symlink_metadata().is_ok())
        .map(|(_, path)| path.to_owned())
        .collect();
    Ok(cap(paths, limit))
}

/// The untracked paths git ignores in the checkout at `dir`, relative to it: an ignored folder is
/// listed once, with a trailing `/`, and not by its contents.
pub async fn ignored_paths(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Vec<String>, GitError> {
    let out = git
        .run(
            dir,
            &[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
                "-z",
            ],
            cancel,
        )
        .await?;
    Ok(out
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect())
}

fn cap(mut paths: Vec<String>, limit: usize) -> FileList {
    // A conflicted path is listed once per stage.
    paths.sort_unstable();
    paths.dedup();
    let truncated = paths.len() > limit;
    paths.truncate(limit);
    FileList { paths, truncated }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|&path| path.to_owned()).collect()
    }

    #[test]
    fn sorts_dedups_and_caps() {
        let list = cap(names(&["b.rs", "a/x.rs", "b.rs", "c d.rs"]), 10);
        assert_eq!(list.paths, ["a/x.rs", "b.rs", "c d.rs"]);
        assert!(!list.truncated);
        let capped = cap(names(&["b", "a", "c"]), 2);
        assert_eq!(capped.paths, ["a", "b"]);
        assert!(capped.truncated);
        assert_eq!(cap(Vec::new(), 5), FileList::default());
    }
}
