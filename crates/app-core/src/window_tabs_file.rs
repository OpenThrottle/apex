//! The open tabs, kept between launches (plan 01a2785b): each tab's stack, their order and which
//! one is active, per window. A small typed file beside `chat-prefs.json`, read by the driver at
//! startup and written by it (debounced) when the tabs change, so the models stay pure. History
//! is not kept. Never sent to the daemon.
//!
//! The file holds a list of windows, today always one, so several windows need no new shape.
//! Ids are kept as text: `App` parses them back and treats one that no longer parses, or names
//! something gone, as missing (the tab falls back to the list it belonged to).

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The file's name inside the cache directory.
pub const FILE: &str = "window-tabs.json";

/// Bump when the stored shape changes: an older file is ignored.
pub const VERSION: u32 = 1;

/// Every window's tabs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWindows {
    pub version: u32,
    pub windows: Vec<SavedWindow>,
}

/// One window: its tabs in order, and which is active (an index into `tabs`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub tabs: Vec<SavedTab>,
    pub active: usize,
}

/// One tab: its screens, bottom first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedTab {
    pub stack: Vec<SavedRoute>,
    /// The thread it showed on the Threads section; `None` when it showed none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<SavedThread>,
    /// The stack under Settings, when the tab is on Settings ("Back to app").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings_return: Vec<SavedRoute>,
}

/// The thread a tab showed: a chat, or a new thread when `chat_id` is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedThread {
    pub chat_id: Option<String>,
}

/// One screen of a tab. The editors (project, schedule) are never saved: a tab on one is saved
/// as the screen under it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "route", rename_all = "kebab-case")]
pub enum SavedRoute {
    Plans,
    Plan {
        plan_id: String,
    },
    Task {
        plan_id: String,
        task_id: String,
    },
    Run {
        plan_id: String,
        run_id: Option<String>,
    },
    Projects,
    Project {
        project_id: String,
    },
    Repositories,
    Repository {
        repository_id: String,
    },
    Skill {
        repository_id: String,
        path: String,
    },
    Skills,
    SkillPage {
        name: String,
    },
    Issues,
    Issue {
        repository_id: String,
        key: String,
    },
    Search,
    Usage,
    Loops,
    LoopDetail {
        stack_id: String,
    },
    Settings {
        page: String,
    },
    Threads,
    Thread,
    Scheduled,
    Schedule {
        schedule_id: String,
    },
}

/// Read the tabs in `dir`. A missing, unreadable or older-version file is none.
#[must_use]
pub fn load(dir: &Path) -> Option<SavedWindows> {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SavedWindows>(&bytes).ok())
        .filter(|saved| saved.version == VERSION)
}

/// Write the tabs to `dir` (created if missing), atomically.
pub fn save(dir: &Path, saved: &SavedWindows) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&temp, serde_json::to_vec(saved).map_err(io::Error::other)?)?;
    std::fs::rename(&temp, dir.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SavedWindows {
        SavedWindows {
            version: VERSION,
            windows: vec![SavedWindow {
                tabs: vec![
                    SavedTab {
                        stack: vec![SavedRoute::Plans],
                        ..SavedTab::default()
                    },
                    SavedTab {
                        stack: vec![SavedRoute::Threads],
                        thread: Some(SavedThread {
                            chat_id: Some("c".to_owned()),
                        }),
                        settings_return: Vec::new(),
                    },
                ],
                active: 1,
            }],
        }
    }

    #[test]
    fn tabs_round_trip_through_the_file() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        assert_eq!(load(dir.path()), None);
        save(dir.path(), &sample())?;
        assert_eq!(load(dir.path()), Some(sample()));
        Ok(())
    }

    #[test]
    fn a_corrupt_or_older_file_is_ignored() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join(FILE), b"{ not json")?;
        assert_eq!(load(dir.path()), None);
        let mut older = sample();
        older.version = 0;
        save(dir.path(), &older)?;
        assert_eq!(load(dir.path()), None);
        std::fs::write(
            dir.path().join(FILE),
            r#"{"version":1,"windows":[{"tabs":[{"stack":[{"route":"warp-drive"}]}],"active":0}]}"#,
        )?;
        assert_eq!(load(dir.path()), None, "a route this build does not know");
        Ok(())
    }
}
