//! The open tabs, kept between launches (plan 01a2785b): each tab's stack, their order and which
//! one is active, per window. A small typed file beside `chat-prefs.json`, read by the driver at
//! startup and written by it (debounced) when the tabs change, so the models stay pure. History
//! is not kept. Never sent to the daemon.
//!
//! The file holds a list of windows: each one's tabs, whether its sidebar was hidden, its place
//! and size, and which window was used last (plan 01a2785b). A file written before windows had
//! a place (one window, no frame) reads as that one window at the default place. Ids are kept as
//! text: `App` parses them back and treats one that no longer parses, or names
//! something gone, as missing (the tab falls back to the list it belonged to).

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The file's name inside the cache directory.
pub const FILE: &str = "window-tabs.json";

/// Bump when the stored shape changes: an older file is ignored.
pub const VERSION: u32 = 1;

/// Every window's tabs, the primary (the one carrying the status item) first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWindows {
    pub version: u32,
    pub windows: Vec<SavedWindow>,
    /// The window used last (an index into `windows`): it comes back in front.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub last_used: usize,
}

impl SavedWindows {
    /// The window used last, clamped to the list.
    #[must_use]
    pub fn last_used(&self) -> Option<&SavedWindow> {
        self.windows
            .get(self.last_used)
            .or_else(|| self.windows.last())
    }
}

/// One window: its tabs in order, and which is active (an index into `tabs`), its sidebar, and
/// its place and size.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub tabs: Vec<SavedTab>,
    pub active: usize,
    /// The sidebar was hidden (⌘B).
    #[serde(default, skip_serializing_if = "is_false")]
    pub sidebar_hidden: bool,
    /// The sidebar's width in unscaled points, when the user set one; `None`: the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<u32>,
    /// Where the window was and its size, as it is when not maximized; `None`: the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<SavedFrame>,
    /// It was maximized (zoomed): it comes back so, and returns to `frame` when un-zoomed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub maximized: bool,
    /// A split: the index into `tabs` of the tab shown beside the active one. One that names no
    /// tab, or the active one, is ignored: the active tab is shown alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<usize>,
}

/// A window's place and size, in points: its top left in the desktop's coordinates, as the
/// platform places a new window (the content's on macOS, the outer frame's elsewhere), and the
/// size of its content. Also a display's bounds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFrame {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl SavedFrame {
    fn right(self) -> i64 {
        i64::from(self.x) + i64::from(self.width)
    }

    fn bottom(self) -> i64 {
        i64::from(self.y) + i64::from(self.height)
    }

    /// How much of `self` lies on `other`, in square points.
    fn overlap(self, other: Self) -> i64 {
        let width = self.right().min(other.right()) - i64::from(self.x.max(other.x));
        let height = self.bottom().min(other.bottom()) - i64::from(self.y.max(other.y));
        width.max(0) * height.max(0)
    }

    /// The frame moved, and shrunk if it must, to lie fully on one of `displays` (the main display
    /// first): the one it overlaps most, else the main one, as when the display it was saved on
    /// is gone. With no displays known it is left as it is.
    #[must_use]
    pub fn fit(self, displays: &[Self]) -> Self {
        let best = displays
            .iter()
            .copied()
            .map(|display| (self.overlap(display), display))
            .filter(|(overlap, _)| *overlap > 0)
            .max_by_key(|(overlap, _)| *overlap)
            .map(|(_, display)| display);
        let Some(display) = best.or_else(|| displays.first().copied()) else {
            return self;
        };
        let width = self.width.min(display.width);
        let height = self.height.min(display.height);
        let clamp = |at: i32, start: i32, room: u32, size: u32| {
            let last = i64::from(start) + i64::from(room) - i64::from(size);
            i32::try_from(i64::from(at).clamp(i64::from(start), last)).unwrap_or(start)
        };
        Self {
            x: clamp(self.x, display.x, display.width, width),
            y: clamp(self.y, display.y, display.height, height),
            width,
            height,
        }
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if takes a reference
const fn is_false(value: &bool) -> bool {
    !*value
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero(value: &usize) -> bool {
    *value == 0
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
    /// Pinned: it sits with the pinned tabs and the close-tab key skips it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    /// The sub-tab of the plan its stack is on; `None`: the first (Brief), or no plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_tab: Option<crate::plan_layout::PlanTab>,
    /// Its back and forward, while the tab moves to another window (Move Tab to New Window, a
    /// tab dragged out). Never written: the file keeps no history.
    #[serde(skip)]
    pub history: Option<SavedHistory>,
}

/// A tab's back and forward as it moves between windows: earlier stacks, newest last, and the
/// ones gone back from, newest last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedHistory {
    pub back: Vec<SavedStep>,
    pub forward: Vec<SavedStep>,
}

/// One step of a tab's history: its screens, bottom first, how far the top one was scrolled, and
/// the tab a plan on top showed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedStep {
    pub stack: Vec<SavedRoute>,
    pub scroll: i32,
    pub plan_tab: Option<crate::plan_layout::PlanTab>,
}

/// The thread a tab showed: a chat, or a new thread when `chat_id` is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedThread {
    pub chat_id: Option<String>,
}

/// One screen of a tab. The editors (project, automation) are never saved: a tab on one is saved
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
    PullRequests,
    PullRequest {
        repository_id: String,
        number: u64,
    },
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
    // Before plan 73054dd5 an automation was a schedule: the aliases read tabs saved then.
    #[serde(alias = "scheduled")]
    Automations,
    #[serde(alias = "schedule")]
    Automation {
        #[serde(alias = "schedule_id")]
        automation_id: String,
    },
    /// A command run of an automation.
    #[serde(alias = "schedule-run")]
    AutomationRun {
        #[serde(alias = "schedule_id")]
        automation_id: String,
        run_id: String,
    },
    /// The runs of every automation by subject and tag.
    AutomationRuns {
        #[serde(default)]
        filter: crate::automation_runs::AutomationRunsFilter,
    },
    /// A standalone Browser page (plan 01a27bad), by its page id: its browser tabs are otd's.
    Browser {
        page_id: String,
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
                        pinned: false,
                        plan_tab: None,
                        history: None,
                    },
                ],
                active: 1,
                ..SavedWindow::default()
            }],
            last_used: 0,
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

    #[test]
    fn two_windows_round_trip_with_their_places_and_the_one_used_last() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut saved = sample();
        saved.windows[0].frame = Some(SavedFrame {
            x: 40,
            y: 60,
            width: 900,
            height: 640,
        });
        saved.windows.push(SavedWindow {
            tabs: vec![SavedTab {
                stack: vec![SavedRoute::Search],
                ..SavedTab::default()
            }],
            active: 0,
            sidebar_hidden: true,
            sidebar_width: Some(300),
            frame: Some(SavedFrame {
                x: -1400,
                y: 100,
                width: 1200,
                height: 800,
            }),
            maximized: true,
            split: None,
        });
        saved.last_used = 1;
        save(dir.path(), &saved)?;
        let read = load(dir.path());
        assert_eq!(read, Some(saved.clone()));
        assert_eq!(
            read.as_ref().and_then(SavedWindows::last_used),
            saved.windows.get(1)
        );
        Ok(())
    }

    #[test]
    fn tabs_saved_before_schedules_became_automations_still_read() {
        let json = br#"{"version":1,"windows":[{"active":0,"tabs":[{"stack":[{"route":"scheduled"},
            {"route":"schedule","schedule_id":"s"},
            {"route":"schedule-run","schedule_id":"s","run_id":"r"}]}]}]}"#;
        let read: SavedWindows = serde_json::from_slice(json).expect("reads");
        let stack = &read.windows[0].tabs[0].stack;
        let automation_id = "s".to_owned();
        assert_eq!(
            *stack,
            [
                SavedRoute::Automations,
                SavedRoute::Automation {
                    automation_id: automation_id.clone()
                },
                SavedRoute::AutomationRun {
                    automation_id,
                    run_id: "r".to_owned()
                },
            ]
        );
        let written = serde_json::to_string(stack).expect("writes");
        assert!(!written.contains("schedule"), "{written}");
    }

    #[test]
    fn a_file_from_before_windows_had_places_reads_as_one_window() {
        let json = br#"{"version":1,"windows":[{"tabs":[{"stack":[{"route":"plans"}]},{"stack":[{"route":"search"}]}],"active":1}]}"#;
        let read: SavedWindows = serde_json::from_slice(json).expect("reads");
        assert_eq!(read.windows.len(), 1);
        let window = &read.windows[0];
        assert_eq!((window.tabs.len(), window.active), (2, 1));
        assert_eq!(window.frame, None);
        assert!(!window.sidebar_hidden && !window.maximized);
        assert_eq!(read.last_used, 0);
    }

    const MAIN: SavedFrame = SavedFrame {
        x: 0,
        y: 0,
        width: 1512,
        height: 982,
    };
    const LEFT: SavedFrame = SavedFrame {
        x: -1920,
        y: 0,
        width: 1920,
        height: 1080,
    };

    #[test]
    fn a_window_on_a_gone_display_comes_back_fully_on_the_main_one() {
        let frame = SavedFrame {
            x: -1400,
            y: 200,
            width: 1200,
            height: 800,
        };
        assert_eq!(
            frame.fit(&[MAIN, LEFT]),
            frame,
            "its display is still there"
        );
        let fitted = frame.fit(&[MAIN]);
        assert_eq!(
            fitted,
            SavedFrame {
                x: 0,
                y: 182,
                width: 1200,
                height: 800
            }
        );
        assert_eq!(fitted.overlap(MAIN), 1200 * 800, "fully on screen");
    }

    #[test]
    fn a_window_partly_off_screen_or_too_big_is_moved_and_shrunk_onto_it() {
        let hanging = SavedFrame {
            x: 1000,
            y: 700,
            width: 800,
            height: 600,
        };
        assert_eq!(
            hanging.fit(&[MAIN]),
            SavedFrame {
                x: 712,
                y: 382,
                width: 800,
                height: 600
            }
        );
        let huge = SavedFrame {
            x: -50,
            y: -50,
            width: 4000,
            height: 3000,
        };
        assert_eq!(huge.fit(&[MAIN]), MAIN);
        assert_eq!(huge.fit(&[]), huge, "no displays known: left alone");
    }
}
