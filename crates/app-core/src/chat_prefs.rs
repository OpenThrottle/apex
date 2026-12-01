//! What the chat composer remembers between launches: the last model, effort, access and targets
//! per driver. A small typed file next to the offline cache, read by the driver at startup and
//! written by it when a screen asks (`Effect::SaveChatPrefs`), so the models stay pure.

use std::io;
use std::path::Path;

use ot_client::domain::{ChatAccess, CheckoutId};
use serde::{Deserialize, Serialize};

/// The file's name inside the cache directory.
pub const FILE: &str = "chat-prefs.json";

/// Bump when the stored shape changes: an older file is ignored.
pub const VERSION: u32 = 1;

/// The composer's last choices for one driver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverPrefs {
    pub driver: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub access: ChatAccess,
    /// Checkout ids in the order picked: the first is the working directory.
    pub targets: Vec<CheckoutId>,
    /// "Remember": keep an elevated `access` in the next app session.
    pub remember_access: bool,
}

impl DriverPrefs {
    #[must_use]
    pub fn new(driver: &str) -> Self {
        Self {
            driver: driver.to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            remember_access: false,
        }
    }
}

/// Every driver's last choices.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatPrefs {
    pub version: u32,
    pub drivers: Vec<DriverPrefs>,
}

impl ChatPrefs {
    /// The choices for `driver`, if any were made.
    #[must_use]
    pub fn driver(&self, driver: &str) -> Option<&DriverPrefs> {
        self.drivers.iter().find(|d| d.driver == driver)
    }

    /// Record `prefs`, replacing that driver's earlier ones.
    pub fn set(&mut self, prefs: DriverPrefs) {
        self.version = VERSION;
        match self.drivers.iter_mut().find(|d| d.driver == prefs.driver) {
            Some(existing) => *existing = prefs,
            None => self.drivers.push(prefs),
        }
    }

    /// What a new app session starts with: elevated access (`autoAcceptEdits`, `fullAccess`)
    /// falls back to supervised unless the user ticked "remember" (ADR-24).
    #[must_use]
    pub fn for_new_session(mut self) -> Self {
        for driver in &mut self.drivers {
            if !driver.remember_access {
                driver.access = ChatAccess::Supervised;
            }
        }
        self
    }
}

/// Read the preferences in `dir`. A missing, unreadable or older-version file is no preferences.
#[must_use]
pub fn load(dir: &Path) -> ChatPrefs {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ChatPrefs>(&bytes).ok())
        .filter(|prefs| prefs.version == VERSION)
        .unwrap_or_default()
}

/// Write the preferences to `dir` (created if missing), atomically.
pub fn save(dir: &Path, prefs: &ChatPrefs) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&temp, serde_json::to_vec(prefs).map_err(io::Error::other)?)?;
    std::fs::rename(&temp, dir.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_round_trip_and_a_new_session_drops_unremembered_elevated_access() -> anyhow::Result<()>
    {
        let dir = std::env::temp_dir().join(format!("ot-prefs-{}", uuid::Uuid::now_v7()));
        assert_eq!(load(&dir), ChatPrefs::default());
        let mut prefs = ChatPrefs::default();
        prefs.set(DriverPrefs {
            access: ChatAccess::FullAccess,
            model: Some("opus".to_owned()),
            ..DriverPrefs::new("claude")
        });
        prefs.set(DriverPrefs {
            access: ChatAccess::AutoAcceptEdits,
            remember_access: true,
            ..DriverPrefs::new("other")
        });
        save(&dir, &prefs)?;
        let loaded = load(&dir);
        assert_eq!(loaded, prefs);
        let fresh = loaded.for_new_session();
        assert_eq!(
            fresh.driver("claude").map(|d| d.access),
            Some(ChatAccess::Supervised)
        );
        assert_eq!(
            fresh.driver("claude").and_then(|d| d.model.as_deref()),
            Some("opus")
        );
        assert_eq!(
            fresh.driver("other").map(|d| d.access),
            Some(ChatAccess::AutoAcceptEdits)
        );
        std::fs::write(dir.join(FILE), b"junk")?;
        assert_eq!(load(&dir), ChatPrefs::default());
        Ok(())
    }
}
