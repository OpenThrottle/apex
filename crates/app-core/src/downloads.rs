//! Saving a file an MCP App made (plan 01a2344c), once the user allowed it: into the Downloads
//! folder, under a name nothing there has yet. Never on iOS, which has no such folder.

use std::io::Write;
use std::path::{Path, PathBuf};

/// The user's Downloads folder: `~/Downloads` (`%USERPROFILE%\Downloads` on Windows). `None` on
/// iOS, and when the home folder is unknown.
#[must_use]
pub fn downloads_dir() -> Option<PathBuf> {
    if cfg!(target_os = "ios") {
        return None;
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    Some(PathBuf::from(home).join("Downloads"))
}

/// Write `bytes` into `dir` as `name`, or `name (2).ext`, `name (3).ext`, … when that is taken.
/// `name` is a bare file name. Returns the name it was saved under.
pub fn save(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<String> {
    std::fs::create_dir_all(dir)?;
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, Some(ext)),
        _ => (name, None),
    };
    for n in 1..1000 {
        let candidate = match (n, ext) {
            (1, _) => name.to_owned(),
            (n, Some(ext)) => format!("{stem} ({n}).{ext}"),
            (n, None) => format!("{stem} ({n})"),
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(&candidate))
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(candidate);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::other("too many files with that name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_name_gets_a_number() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        assert_eq!(save(dir.path(), "a.csv", b"1")?, "a.csv");
        assert_eq!(save(dir.path(), "a.csv", b"2")?, "a (2).csv");
        assert_eq!(save(dir.path(), "a.csv", b"3")?, "a (3).csv");
        assert_eq!(save(dir.path(), "notes", b"x")?, "notes");
        assert_eq!(save(dir.path(), "notes", b"y")?, "notes (2)");
        assert_eq!(std::fs::read(dir.path().join("a (2).csv"))?, b"2");
        Ok(())
    }
}
