//! Where the daemon keeps its data (ADR-13): `<home>/.openthrottle/apex`.
//!
//! Pure path logic, no I/O: the caller passes the home folder. `otd` creates and locks this folder,
//! `ot` looks for its socket there, and `ot uninstall --delete-data` removes exactly it. Sibling
//! folders under `~/.openthrottle` (repositories, worktrees, models) are not part of it.

use std::path::{Path, PathBuf};

/// The data folder, relative to the home folder.
pub const DATA_DIR_RELATIVE: &str = ".openthrottle/apex";

/// The daemon's data folder under `home`.
#[must_use]
pub fn data_dir(home: &Path) -> PathBuf {
    home.join(DATA_DIR_RELATIVE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_folder_is_apex_under_dot_openthrottle() {
        assert_eq!(
            data_dir(Path::new("/Users/me")),
            PathBuf::from("/Users/me/.openthrottle/apex")
        );
    }
}
