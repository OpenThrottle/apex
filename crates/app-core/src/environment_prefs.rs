//! This device's favorite environments (plan 01a2a1cb, R10): the daemons it pins to the top of
//! the environment switcher and the new-thread host picker. Per client: a small typed file next to
//! the offline cache, read by the driver at startup and written by it when a star is toggled
//! (`Effect::SaveEnvironmentPrefs`). An environment is named by its id: the pinned certificate's
//! fingerprint for a daemon on another machine (`AppConfig::daemon_key`).

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The file's name inside the cache directory.
pub const FILE: &str = "environment-prefs.json";

/// Bump when the stored shape changes: an older file is ignored.
pub const VERSION: u32 = 1;

/// The stored favorites.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentPrefs {
    pub version: u32,
    /// Environment ids, in the order they were starred.
    pub favorites: Vec<String>,
}

impl Default for EnvironmentPrefs {
    fn default() -> Self {
        Self {
            version: VERSION,
            favorites: Vec::new(),
        }
    }
}

impl EnvironmentPrefs {
    #[must_use]
    pub fn is_favorite(&self, id: &str) -> bool {
        self.favorites.iter().any(|favorite| favorite == id)
    }

    /// Star `id`, or take its star away.
    pub fn toggle(&mut self, id: &str) {
        if self.is_favorite(id) {
            self.favorites.retain(|favorite| favorite != id);
        } else {
            self.favorites.push(id.to_owned());
        }
    }
}

/// Read the favorites in `dir`. A missing, unreadable or older-version file is none.
#[must_use]
pub fn load(dir: &Path) -> EnvironmentPrefs {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<EnvironmentPrefs>(&bytes).ok())
        .filter(|prefs| prefs.version == VERSION)
        .unwrap_or_default()
}

/// Write the favorites to `dir` (created if missing), atomically.
pub fn save(dir: &Path, prefs: &EnvironmentPrefs) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&temp, serde_json::to_vec(prefs).map_err(io::Error::other)?)?;
    std::fs::rename(&temp, dir.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorites_are_read_back_after_a_restart_and_a_broken_file_is_none() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("ot-env-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load(&dir), EnvironmentPrefs::default());
        let mut prefs = EnvironmentPrefs::default();
        prefs.toggle("remote:abc");
        prefs.toggle("remote:def");
        prefs.toggle("remote:abc");
        assert_eq!(prefs.favorites, ["remote:def"]);
        save(&dir, &prefs)?;
        assert_eq!(load(&dir), prefs);
        assert!(load(&dir).is_favorite("remote:def"));
        std::fs::write(dir.join(FILE), "not json")?;
        assert_eq!(load(&dir), EnvironmentPrefs::default());
        std::fs::remove_dir_all(&dir)
    }
}
