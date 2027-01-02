//! Files and folders only their owner may open.
//!
//! On Unix that is the mode: 0700 for a folder, 0600 for a file. Windows has no modes: what is made
//! there takes the access list of the folder it is in. So [`OwnerOnly`] adds nothing on Windows and
//! [`mode`] has no answer; [`create_private_dir`] makes a folder whose list, and so that of all in
//! it, lets in only the user, administrators and the system.

use std::fs::{DirBuilder, Metadata, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// Make what is created readable by its owner only, from the start.
pub trait OwnerOnly {
    /// Mode 0700 for a folder, 0600 for a file. It is only given to what is new.
    fn owner_only(&mut self) -> &mut Self;
}

impl OwnerOnly for DirBuilder {
    fn owner_only(&mut self) -> &mut Self {
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(self, 0o700);
        self
    }
}

impl OwnerOnly for OpenOptions {
    fn owner_only(&mut self) -> &mut Self {
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(self, 0o600);
        self
    }
}

/// Make `dir`, and the folders above it that are missing, open to their owner only from the start.
/// A folder that exists is left as it is.
///
/// # Errors
///
/// Returns the I/O error.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::windows::acl::create_private_dir(dir)
    }
    #[cfg(not(windows))]
    {
        DirBuilder::new().recursive(true).owner_only().create(dir)
    }
}

/// The permission bits (`0o777` at most). `None` where files have none.
#[must_use]
pub fn mode(meta: &Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        Some(std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// Give `path` the permission bits `mode`. Does nothing where files have none.
///
/// # Errors
///
/// Returns the I/O error.
pub fn set_mode(path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// Whether `path` is a file that can be run. Without permission bits, that it is a file is all
/// that can be said: its ending is for [`crate::program`] to judge.
#[must_use]
pub fn is_executable(path: &Path) -> bool {
    // A program from the Microsoft Store is on the PATH as a link that starts but cannot be read.
    #[cfg(windows)]
    if path.metadata().is_err() {
        return path.symlink_metadata().is_ok_and(|meta| !meta.is_dir());
    }
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && mode(&meta).is_none_or(|mode| mode & 0o111 != 0))
}

/// Make `link` a link to the folder `target`, an absolute path: a symbolic link, or on Windows a
/// junction, which unlike one needs no administrator rights there.
///
/// # Errors
///
/// Returns the I/O error, as when `link` exists.
pub fn link_folder(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        let quoted = |path: &Path| {
            // `cmd.exe` replaces `%name%` inside quotes too, and no path holds a quote.
            let text = path.to_string_lossy().replace('/', "\\");
            if text.contains(['%', '"', '\n', '\r']) {
                return Err(io::Error::from(io::ErrorKind::InvalidInput));
            }
            Ok(format!("\"{text}\""))
        };
        let line = format!("/d /c mklink /J {} {}", quoted(link)?, quoted(target)?);
        let made = std::process::Command::new("cmd").raw_arg(line).output()?;
        if made.status.success() {
            return Ok(());
        }
        let said = [made.stderr, made.stdout].concat();
        Err(io::Error::other(
            String::from_utf8_lossy(&said).trim().to_owned(),
        ))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// How long [`remove_tree`] goes on trying.
#[cfg(windows)]
const REMOVE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Delete the folder `path` and all in it. Blocking.
///
/// Windows does not delete a file another program has open, nor the folder one is running in. Most
/// let go soon (a virus scanner, a program that is ending), so it is tried for a few seconds there;
/// what is still held then is an error that says so.
///
/// # Errors
///
/// Returns the I/O error.
pub fn remove_tree(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        /// Access denied, sharing violation, folder not empty: what a file in use gives.
        const IN_USE: [i32; 3] = [5, 32, 145];
        let deadline = std::time::Instant::now() + REMOVE_WAIT;
        loop {
            match std::fs::remove_dir_all(path) {
                Err(err)
                    if err
                        .raw_os_error()
                        .is_some_and(|code| IN_USE.contains(&code)) =>
                {
                    if std::time::Instant::now() >= deadline {
                        return Err(io::Error::new(
                            err.kind(),
                            format!(
                                "a program is using it; close the terminals, editors and dev servers open in it and try again ({err})"
                            ),
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                done => return done,
            }
        }
    }
    #[cfg(not(windows))]
    {
        std::fs::remove_dir_all(path)
    }
}

/// [`std::fs::canonicalize`], as [`plain`] writes it.
///
/// # Errors
///
/// Returns the I/O error: the path does not exist, or is not readable.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::canonicalize(path).map(plain)
}

/// `path` as people and other programs write it. The system resolves one on Windows to
/// `\\?\C:\x`, which git, the agents and `cmd` do not take for `C:\x`. The same path elsewhere.
#[must_use]
pub fn plain(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let Some(text) = path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) else {
        return path;
    };
    match text.strip_prefix(r"UNC\") {
        Some(share) => PathBuf::from(format!(r"\\{share}")),
        // `\\?\Volume{…}` has no other name.
        None if text.get(1..2) == Some(":") => PathBuf::from(text),
        None => path,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn what_is_made_is_the_owners_alone() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("a/b");
        create_private_dir(&folder)?;
        assert_eq!(mode(&folder.metadata()?), Some(0o700));
        let file = folder.join("f");
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .owner_only()
            .open(&file)?;
        assert_eq!(mode(&file.metadata()?), Some(0o600));
        assert!(!is_executable(&file));
        set_mode(&file, 0o700)?;
        assert!(is_executable(&file));
        assert!(!is_executable(&folder), "a folder is not a program");
        Ok(())
    }
}
