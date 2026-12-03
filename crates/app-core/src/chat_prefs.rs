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

/// The window's width class, which decides whether the session drawer is open until the user
/// says (OT plan 180bae08): the drawer is a column on a wide window and a sheet on a narrow one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WidthClass {
    #[default]
    Wide,
    Narrow,
}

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
    /// Whether the session drawer was left open on a wide window; none until the user toggles it.
    #[serde(default)]
    pub drawer_wide: Option<bool>,
    /// The same for a narrow window.
    #[serde(default)]
    pub drawer_narrow: Option<bool>,
    /// The driver the user last picked for a new chat: the next new chat starts on it.
    #[serde(default)]
    pub last_driver: Option<String>,
    /// Whether the plan and task inspector (details and run configuration, OT plan 2472466d) was
    /// left open on a wide window; none until the user toggles it.
    #[serde(default)]
    pub inspector_wide: Option<bool>,
    /// The same for a narrow window.
    #[serde(default)]
    pub inspector_narrow: Option<bool>,
    /// The composer is a plain text field: the live Markdown editor (styling while typing, list,
    /// quote and code-block keys, chips) is off. Off by default, so the live editor is on.
    #[serde(default)]
    pub plain_composer: bool,
    /// Whether the plan chat dock (the composer at the foot of the plan and task screens) was
    /// left expanded into its thread on a wide window; none until the user expands or collapses it.
    #[serde(default)]
    pub dock_wide: Option<bool>,
    /// The same for a narrow window, where the expanded dock is a sheet.
    #[serde(default)]
    pub dock_narrow: Option<bool>,
}

impl ChatPrefs {
    /// The choices for `driver`, if any were made.
    #[must_use]
    pub fn driver(&self, driver: &str) -> Option<&DriverPrefs> {
        self.drivers.iter().find(|d| d.driver == driver)
    }

    /// Whether the session drawer is open: the user's last choice for this width class, else open
    /// on a wide window and closed on a narrow one.
    #[must_use]
    pub fn drawer_open(&self, width: WidthClass) -> bool {
        match width {
            WidthClass::Wide => self.drawer_wide.unwrap_or(true),
            WidthClass::Narrow => self.drawer_narrow.unwrap_or(false),
        }
    }

    /// Remember the drawer open or closed for `width`.
    pub fn set_drawer_open(&mut self, width: WidthClass, open: bool) {
        self.version = VERSION;
        match width {
            WidthClass::Wide => self.drawer_wide = Some(open),
            WidthClass::Narrow => self.drawer_narrow = Some(open),
        }
    }

    /// Whether the plan and task inspector is open: the user's last choice for this width class,
    /// else open on a wide window and closed on a narrow one, like the session drawer.
    #[must_use]
    pub fn inspector_open(&self, width: WidthClass) -> bool {
        match width {
            WidthClass::Wide => self.inspector_wide.unwrap_or(true),
            WidthClass::Narrow => self.inspector_narrow.unwrap_or(false),
        }
    }

    /// Remember the inspector open or closed for `width`.
    pub fn set_inspector_open(&mut self, width: WidthClass, open: bool) {
        self.version = VERSION;
        match width {
            WidthClass::Wide => self.inspector_wide = Some(open),
            WidthClass::Narrow => self.inspector_narrow = Some(open),
        }
    }

    /// Whether the plan chat dock is expanded into its thread: the user's last choice for this
    /// width class, else collapsed to its composer row on both.
    #[must_use]
    pub fn dock_expanded(&self, width: WidthClass) -> bool {
        match width {
            WidthClass::Wide => self.dock_wide.unwrap_or(false),
            WidthClass::Narrow => self.dock_narrow.unwrap_or(false),
        }
    }

    /// Remember the dock expanded or collapsed for `width`.
    pub fn set_dock_expanded(&mut self, width: WidthClass, expanded: bool) {
        self.version = VERSION;
        match width {
            WidthClass::Wide => self.dock_wide = Some(expanded),
            WidthClass::Narrow => self.dock_narrow = Some(expanded),
        }
    }

    /// Remember the driver picked for a new chat.
    pub fn set_last_driver(&mut self, driver: &str) {
        self.version = VERSION;
        self.last_driver = Some(driver.to_owned());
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
        prefs.set_last_driver("codex");
        save(&dir, &prefs)?;
        let loaded = load(&dir);
        assert_eq!(loaded, prefs);
        assert_eq!(loaded.last_driver.as_deref(), Some("codex"));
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

    #[test]
    fn the_drawer_defaults_open_when_wide_and_is_remembered_per_width_class() -> anyhow::Result<()>
    {
        let mut prefs = ChatPrefs::default();
        assert!(prefs.drawer_open(WidthClass::Wide));
        assert!(!prefs.drawer_open(WidthClass::Narrow));
        prefs.set_drawer_open(WidthClass::Wide, false);
        assert!(!prefs.drawer_open(WidthClass::Wide));
        assert!(!prefs.drawer_open(WidthClass::Narrow));
        prefs.set_drawer_open(WidthClass::Narrow, true);
        assert!(prefs.drawer_open(WidthClass::Narrow));
        let dir = std::env::temp_dir().join(format!("ot-prefs-{}", uuid::Uuid::now_v7()));
        save(&dir, &prefs)?;
        assert_eq!(load(&dir), prefs);
        // A file written before the drawer existed still loads.
        std::fs::write(dir.join(FILE), br#"{"version":1,"drivers":[]}"#)?;
        assert_eq!(
            load(&dir),
            ChatPrefs {
                version: 1,
                ..ChatPrefs::default()
            }
        );
        Ok(())
    }

    #[test]
    fn the_dock_starts_collapsed_and_is_remembered_per_width_class_across_a_relaunch()
    -> anyhow::Result<()> {
        let mut prefs = ChatPrefs::default();
        assert!(!prefs.dock_expanded(WidthClass::Wide));
        assert!(!prefs.dock_expanded(WidthClass::Narrow));
        prefs.set_dock_expanded(WidthClass::Wide, true);
        assert!(prefs.dock_expanded(WidthClass::Wide));
        assert!(!prefs.dock_expanded(WidthClass::Narrow));
        let dir = std::env::temp_dir().join(format!("ot-prefs-{}", uuid::Uuid::now_v7()));
        save(&dir, &prefs)?;
        // A relaunch reads the file and starts a new session from it.
        let relaunched = load(&dir).for_new_session();
        assert!(relaunched.dock_expanded(WidthClass::Wide));
        assert!(!relaunched.dock_expanded(WidthClass::Narrow));
        Ok(())
    }
}
