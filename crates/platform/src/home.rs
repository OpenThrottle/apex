//! The user's home folder: the one place that reads it.

use std::ffi::OsString;
use std::path::PathBuf;

/// The variable that names the home folder. On Windows a `HOME` (Git Bash sets one) is ignored, so
/// every program agrees on the folder whatever shell started it.
pub const HOME_VAR: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

/// The user's home folder, or `None` when it is not known.
///
/// On Unix that is `HOME` alone, with no look at the account record: a caller that runs without
/// `HOME` says so. On Windows it is `USERPROFILE`, else what the system says the profile folder is.
#[must_use]
pub fn home_dir() -> Option<PathBuf> {
    home_from(|name| std::env::var_os(name)).or_else(system_home)
}

/// The home folder in the environment `var` reads, which need not be this process's own.
pub fn home_from(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    var(HOME_VAR)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

#[cfg(windows)]
fn system_home() -> Option<PathBuf> {
    std::env::home_dir().filter(|home| !home.as_os_str().is_empty())
}

#[cfg(not(windows))]
fn system_home() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_home_folder_is_the_variable_of_this_system() {
        let var = |name: &str| (name == HOME_VAR).then(|| OsString::from("/h"));
        assert_eq!(home_from(var), Some(PathBuf::from("/h")));
    }

    #[test]
    fn an_empty_or_missing_variable_is_no_home() {
        assert_eq!(home_from(|_| Some(OsString::new())), None);
        assert_eq!(home_from(|_| None), None);
    }

    #[test]
    fn the_other_systems_variable_is_ignored() {
        let other = if cfg!(windows) { "HOME" } else { "USERPROFILE" };
        assert_eq!(
            home_from(|name| (name == other).then(|| "/other".into())),
            None
        );
    }
}
