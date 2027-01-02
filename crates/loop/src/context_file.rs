//! Reading a project context item's repository file (plan 3ec070a7) from a run's worktree, when
//! the prompt is built. Nothing is stored, so a run reads the branch it works on.

use std::fs::File;
use std::io::{ErrorKind, Read as _};
use std::path::Path;

use ot_store::domain::{CONTEXT_TEXT_MAX_BYTES, check_context_path};

/// What a context item's file came to. Only [`Self::Text`] has content; for the rest,
/// [`Self::placeholder`] is what a prompt says instead, so no file ever fails a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextFile {
    Text(String),
    /// There is nothing at the path.
    Missing,
    /// The path leads out of the worktree, by its text or through a symlink.
    Outside,
    /// A folder, or something else that is not a regular file.
    NotAFile,
    /// More than [`CONTEXT_TEXT_MAX_BYTES`].
    TooLarge,
    /// Not UTF-8 text.
    NotText,
    /// The file is there and could not be read.
    Unreadable,
}

impl ContextFile {
    /// What stands in for the file at `path` when it has no text: "(missing: docs/a.md)".
    #[must_use]
    pub fn placeholder(&self, path: &str) -> Option<String> {
        let problem = match self {
            Self::Text(_) => return None,
            Self::Missing => "missing",
            Self::Outside => "outside the repository",
            Self::NotAFile => "not a file",
            Self::TooLarge => "larger than 256 KB",
            Self::NotText => "not UTF-8 text",
            Self::Unreadable => "unreadable",
        };
        Some(format!("({problem}: {path})"))
    }
}

/// Read the file at `path`, relative to `worktree`. A symlink is followed only while it stays in
/// the worktree. Blocking: an async caller wraps it in `spawn_blocking`.
#[must_use]
pub fn read_context_file(worktree: &Path, path: &str) -> ContextFile {
    if check_context_path(path).is_err() {
        return ContextFile::Outside;
    }
    read(worktree, path).unwrap_or_else(|err| match err.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => ContextFile::Missing,
        _ => ContextFile::Unreadable,
    })
}

fn read(worktree: &Path, path: &str) -> std::io::Result<ContextFile> {
    let root = ot_platform::files::canonicalize(worktree)?;
    // Every symlink on the way is resolved here, so this is where the file really is.
    let file = ot_platform::files::canonicalize(root.join(path))?;
    if !file.starts_with(&root) {
        return Ok(ContextFile::Outside);
    }
    // Before opening it: opening a pipe would wait for a writer.
    if !file.metadata()?.is_file() {
        return Ok(ContextFile::NotAFile);
    }
    let mut bytes = Vec::new();
    File::open(&file)?
        .take(CONTEXT_TEXT_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > CONTEXT_TEXT_MAX_BYTES {
        return Ok(ContextFile::TooLarge);
    }
    Ok(String::from_utf8(bytes).map_or(ContextFile::NotText, ContextFile::Text))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// A worktree, beside a file that is not in it.
    fn worktree() -> std::io::Result<(tempfile::TempDir, std::path::PathBuf)> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("tree");
        fs::create_dir_all(root.join("docs"))?;
        fs::write(root.join("docs/spec.md"), "# Spec é")?;
        fs::write(dir.path().join("secret.md"), "secret")?;
        Ok((dir, root))
    }

    fn text(text: &str) -> ContextFile {
        ContextFile::Text(text.to_owned())
    }

    #[test]
    fn a_file_in_the_worktree_is_read() -> std::io::Result<()> {
        let (_dir, root) = worktree()?;
        let file = read_context_file(&root, "docs/spec.md");
        assert_eq!(file, text("# Spec é"));
        assert_eq!(file.placeholder("docs/spec.md"), None);
        Ok(())
    }

    #[test]
    fn a_missing_file_is_missing() -> std::io::Result<()> {
        let (dir, root) = worktree()?;
        for path in ["docs/none.md", "none/spec.md", "docs/spec.md/more"] {
            let file = read_context_file(&root, path);
            assert_eq!(file, ContextFile::Missing, "{path}");
            assert_eq!(file.placeholder(path), Some(format!("(missing: {path})")));
        }
        let gone = read_context_file(&dir.path().join("gone"), "docs/spec.md");
        assert_eq!(gone, ContextFile::Missing);
        Ok(())
    }

    #[test]
    fn a_path_out_of_the_worktree_is_refused() -> std::io::Result<()> {
        let (dir, root) = worktree()?;
        let absolute = dir.path().join("secret.md").display().to_string();
        for path in [
            "../secret.md",
            "docs/../../secret.md",
            "docs/../docs/spec.md",
            "",
            &absolute,
        ] {
            let file = read_context_file(&root, path);
            assert_eq!(file, ContextFile::Outside, "{path}");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_followed_only_inside_the_worktree() -> std::io::Result<()> {
        use std::os::unix::fs::symlink;
        let (dir, root) = worktree()?;
        symlink(dir.path().join("secret.md"), root.join("file.md"))?;
        symlink("../../secret.md", root.join("docs/relative.md"))?;
        symlink(dir.path(), root.join("folder"))?;
        // Its name starts with the worktree's, which does not put it inside.
        fs::create_dir(dir.path().join("tree-2"))?;
        fs::write(dir.path().join("tree-2/a.md"), "secret")?;
        symlink("../tree-2/a.md", root.join("sibling.md"))?;
        for path in [
            "file.md",
            "docs/relative.md",
            "folder/secret.md",
            "sibling.md",
        ] {
            let file = read_context_file(&root, path);
            assert_eq!(file, ContextFile::Outside, "{path}");
        }
        symlink("docs/spec.md", root.join("inside.md"))?;
        assert_eq!(read_context_file(&root, "inside.md"), text("# Spec é"));
        symlink("nowhere", root.join("dangling.md"))?;
        let dangling = read_context_file(&root, "dangling.md");
        assert_eq!(dangling, ContextFile::Missing);
        // The worktree itself may be reached through one.
        let link = dir.path().join("link");
        symlink(&root, &link)?;
        assert_eq!(read_context_file(&link, "docs/spec.md"), text("# Spec é"));
        Ok(())
    }

    #[test]
    fn what_is_not_readable_text_has_a_placeholder() -> std::io::Result<()> {
        let (_dir, root) = worktree()?;
        fs::write(root.join("a.png"), [0x89, b'P', 0xff])?;
        fs::write(root.join("max.md"), "x".repeat(CONTEXT_TEXT_MAX_BYTES))?;
        fs::write(root.join("big.md"), "x".repeat(CONTEXT_TEXT_MAX_BYTES + 1))?;
        for (path, placeholder) in [
            ("a.png", "(not UTF-8 text: a.png)"),
            ("big.md", "(larger than 256 KB: big.md)"),
            ("docs", "(not a file: docs)"),
        ] {
            let file = read_context_file(&root, path);
            assert_eq!(file.placeholder(path).as_deref(), Some(placeholder));
        }
        let max = read_context_file(&root, "max.md");
        assert_eq!(max, text(&"x".repeat(CONTEXT_TEXT_MAX_BYTES)));
        Ok(())
    }
}
