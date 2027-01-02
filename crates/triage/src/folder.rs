//! Where triages are kept, and which of them are old.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ot_platform::files::OwnerOnly as _;

/// The folder in the data folder that holds every triage.
pub const TRIAGE_FOLDER: &str = "triage";
/// The clone in it that each triage's source is checked out from.
pub const SOURCE_CLONE: &str = "source.git";

/// Where the triages of the data folder `data` are.
#[must_use]
pub fn root(data: &Path) -> PathBuf {
    data.join(TRIAGE_FOLDER)
}

/// Make the folder of a new triage in `root`, for this user only. It is named after the time, in
/// seconds, so they sort; a second one in the same second gets `-2`.
pub fn new_folder(root: &Path) -> io::Result<PathBuf> {
    make_dir(root, true)?;
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |at| at.as_secs());
    let mut n = 1_u32;
    loop {
        let folder = root.join(match n {
            1 => seconds.to_string(),
            _ => format!("{seconds}-{n}"),
        });
        match make_dir(&folder, false) {
            Ok(()) => return Ok(folder),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(err) => return Err(err),
        }
    }
}

fn make_dir(dir: &Path, recursive: bool) -> io::Result<()> {
    if recursive {
        return ot_platform::files::create_private_dir(dir);
    }
    // On Windows it takes the access list of the folder it is in.
    std::fs::DirBuilder::new().owner_only().create(dir)
}

/// Whether [`new_folder`] made a folder of this name: nothing else in the triage folder is deleted.
fn is_triage_name(name: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    match name.split_once('-') {
        Some((seconds, n)) => digits(seconds) && digits(n),
        None => digits(name),
    }
}

/// The triages in `root` made more than `age` before `now` that are not `in_use`, as absolute paths.
/// A symbolic link is never one.
#[must_use]
pub fn expired(
    root: &Path,
    in_use: &HashSet<PathBuf>,
    age: Duration,
    now: SystemTime,
) -> Vec<PathBuf> {
    let Some(before) = now
        .checked_sub(age)
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
    else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| {
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|name| is_triage_name(name)) else {
                return false;
            };
            let seconds = name.split('-').next().and_then(|s| s.parse::<u64>().ok());
            seconds.is_some_and(|made| made < before.as_secs())
        })
        .map(|entry| entry.path())
        .filter(|path| !in_use.contains(path))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    #[test]
    fn two_in_one_second_get_a_folder_each() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = root(dir.path());
        let made: HashSet<_> = (0..3)
            .map(|_| new_folder(&root))
            .collect::<io::Result<_>>()?;
        assert_eq!(made.len(), 3);
        for folder in made {
            let name = folder.file_name().and_then(|n| n.to_str());
            assert!(name.is_some_and(is_triage_name), "{}", folder.display());
        }
        Ok(())
    }

    #[test]
    fn only_old_unused_triages_are_expired() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let now = UNIX_EPOCH + DAY * 1_000;
        let at = |days: u32| (DAY * (1_000 - days)).as_secs().to_string();
        for name in [&at(1), &at(9), &format!("{}-2", at(9)), &at(20)] {
            std::fs::create_dir(root.join(name))?;
        }
        for other in [SOURCE_CLONE, "notes", "1-b"] {
            std::fs::create_dir(root.join(other))?;
        }
        std::fs::write(root.join("5"), "a file")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("notes"), root.join("6"))?;
        let in_use = HashSet::from([root.join(at(20))]);
        let mut found = expired(root, &in_use, DAY * 7, now);
        found.sort();
        assert_eq!(found, [root.join(at(9)), root.join(format!("{}-2", at(9)))]);
        assert!(expired(&root.join("missing"), &in_use, DAY, now).is_empty());
        Ok(())
    }
}
