//! Settings › Browser's **Open links in** (plan 01a29767): whether a web page clicked in the app
//! opens in OpenThrottle's Browser pane or in the system's browser. This device only: a small
//! typed file next to the offline cache, read by the driver at startup and written by it when the
//! setting changes (`Effect::SaveLinkPrefs`). [`crate::link_router::route`] applies it.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The file's name inside the cache directory.
pub const FILE: &str = "link-prefs.json";

/// Bump when the stored shape changes: an older file is ignored.
pub const VERSION: u32 = 1;

/// Where an http or https page clicked in the app opens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpenLinksIn {
    /// The Browser pane.
    #[default]
    OpenThrottle,
    /// The system's default browser; while that is OpenThrottle, the one before it.
    SystemBrowser,
}

/// The stored setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPrefs {
    pub version: u32,
    pub open_links_in: OpenLinksIn,
}

impl Default for LinkPrefs {
    fn default() -> Self {
        Self {
            version: VERSION,
            open_links_in: OpenLinksIn::default(),
        }
    }
}

/// Read the setting in `dir`. A missing, unreadable or older-version file is the default.
#[must_use]
pub fn load(dir: &Path) -> LinkPrefs {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<LinkPrefs>(&bytes).ok())
        .filter(|prefs| prefs.version == VERSION)
        .unwrap_or_default()
}

/// Write the setting to `dir` (created if missing), atomically.
pub fn save(dir: &Path, prefs: &LinkPrefs) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&temp, serde_json::to_vec(prefs).map_err(io::Error::other)?)?;
    std::fs::rename(&temp, dir.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_is_read_back_and_a_broken_file_is_the_default() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("ot-link-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load(&dir), LinkPrefs::default());
        let prefs = LinkPrefs {
            open_links_in: OpenLinksIn::SystemBrowser,
            ..LinkPrefs::default()
        };
        save(&dir, &prefs)?;
        assert_eq!(load(&dir), prefs);
        std::fs::write(dir.join(FILE), "not json")?;
        assert_eq!(load(&dir), LinkPrefs::default());
        std::fs::remove_dir_all(&dir)
    }
}
