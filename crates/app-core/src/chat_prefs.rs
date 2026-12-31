//! What the chat composer remembers between launches: the last model, effort, access and targets
//! per driver. A small typed file next to the offline cache, read by the driver at startup and
//! written by it when a screen asks (`Effect::SaveChatPrefs`), so the models stay pure.

use std::io;
use std::path::Path;

use ot_client::domain::{ChatAccess, CheckoutId};
use serde::{Deserialize, Serialize};

use crate::conversation::{ActivityVisibility, AnnouncementLevel};
use crate::diff_options::{DiffLayout, DiffOptions, DiffPalette};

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

/// A model used lately, for the model picker's "Recent" group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentModel {
    pub driver: String,
    pub model: String,
}

/// What a new thread starts on: "Use this for new threads" in the model picker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub driver: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// The most models the "Recent" list keeps, across every driver.
pub const RECENT_MODELS: usize = 8;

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
    /// A message sent while the agent works steers the running turn instead of queuing behind
    /// it (Settings › Composer). Off by default, so it queues.
    #[serde(default)]
    pub steer_follow_ups: bool,
    /// Suggest the next message in the empty composer after a turn (Settings › Composer). Off by
    /// default: each suggestion is a model call.
    #[serde(default)]
    pub suggest_prompts: bool,
    /// Whether the plan chat dock (the composer at the foot of the plan and task screens) was
    /// left expanded into its thread on a wide window; none until the user expands or collapses it.
    #[serde(default)]
    pub dock_wide: Option<bool>,
    /// The same for a narrow window, where the expanded dock is a sheet.
    #[serde(default)]
    pub dock_narrow: Option<bool>,
    /// The models picked lately, newest first, at most [`RECENT_MODELS`].
    #[serde(default)]
    pub recent_models: Vec<RecentModel>,
    /// The agent, model and effort every new thread starts on, when the user ticked "Use this
    /// for new threads"; it wins over `last_driver` and the driver's last choices.
    #[serde(default)]
    pub new_thread_default: Option<ModelChoice>,
    /// The thread list's grouping ([`crate::chat_list::ChatGrouping::key`]) this device last
    /// picked; none until it picks one.
    #[serde(default)]
    pub chat_grouping: Option<String>,
    /// The projects whose section the user collapsed under the Project grouping, by id.
    #[serde(default)]
    pub collapsed_projects: Vec<String>,
    /// The details a thread row shows (Row details), per device; none until the user changes it.
    #[serde(default)]
    pub row_details: Option<crate::chat_list::RowDetails>,
    /// The rows and sections the thread details column shows ("Show in details"), per device;
    /// none until the user changes it.
    #[serde(default)]
    pub thread_details: Option<crate::thread_details::ThreadDetails>,
    /// How much of a turn's work the thread shows, for every thread.
    #[serde(default)]
    pub activity_visibility: ActivityVisibility,
    /// How much of a thread a screen reader is told.
    #[serde(default)]
    pub announcements: AnnouncementLevel,
    /// Diffs in one column or side by side, on this device.
    #[serde(default)]
    pub diff_layout: DiffLayout,
    /// The colours of added and removed lines.
    #[serde(default)]
    pub diff_palette: DiffPalette,
    /// Leave whitespace-only changes out of diffs.
    #[serde(default)]
    pub diff_hide_whitespace: bool,
    /// Files in a diff start folded.
    #[serde(default)]
    pub diff_collapsed: bool,
    /// The Files view also lists gitignored files, dimmed (plan 01a29eaa).
    #[serde(default)]
    pub files_show_ignored: bool,
    /// Open the Changes view when a turn that edited files finishes (plan 01a29eaa).
    #[serde(default)]
    pub auto_open_changes: bool,
    /// Keep credits to an agent in the commit message proposed for a merge (plan 01a2a1b0). Off
    /// by default: they are stripped.
    #[serde(default)]
    pub keep_agent_credits: bool,
    /// The version of otd this device last saw running, so an update installed since shows
    /// "Updated to <version>" (plan 01a2a1c2).
    #[serde(default)]
    pub last_version: Option<String>,
    /// What "Update everything" left to retry, and machines still owed the release track.
    #[serde(default)]
    pub updates: crate::updates::UpdatesPrefs,
    /// Settings › SnapShots (plan 01a2bf4e).
    #[serde(default)]
    pub snap_shots: crate::snap_shot::SnapShotPrefs,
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

    /// Put `model` of `driver` first in the recent models.
    pub fn note_recent_model(&mut self, driver: &str, model: &str) {
        self.version = VERSION;
        self.recent_models
            .retain(|r| !(r.driver == driver && r.model == model));
        self.recent_models.insert(
            0,
            RecentModel {
                driver: driver.to_owned(),
                model: model.to_owned(),
            },
        );
        self.recent_models.truncate(RECENT_MODELS);
    }

    /// Start every new thread on `choice`, or (`None`) on the last choices again.
    pub fn set_new_thread_default(&mut self, choice: Option<ModelChoice>) {
        self.version = VERSION;
        self.new_thread_default = choice;
    }

    /// Remember the thread list's grouping and its collapsed project sections.
    pub fn set_chat_list(&mut self, grouping: &str, collapsed_projects: Vec<String>) {
        self.version = VERSION;
        self.chat_grouping = Some(grouping.to_owned());
        self.collapsed_projects = collapsed_projects;
    }

    /// Remember the details thread rows show; `None` is the default again.
    pub fn set_row_details(&mut self, details: Option<crate::chat_list::RowDetails>) {
        self.version = VERSION;
        self.row_details = details;
    }

    /// The details thread rows show on this device.
    #[must_use]
    pub fn row_details(&self) -> crate::chat_list::RowDetails {
        self.row_details.unwrap_or_default()
    }

    /// Remember the rows the thread details column shows; `None` is the default again.
    pub fn set_thread_details(&mut self, details: Option<crate::thread_details::ThreadDetails>) {
        self.version = VERSION;
        self.thread_details = details;
    }

    /// The rows the thread details column shows on this device.
    #[must_use]
    pub fn thread_details(&self) -> crate::thread_details::ThreadDetails {
        self.thread_details.unwrap_or_default()
    }

    /// Remember how much of a turn's work the thread shows.
    pub fn set_activity_visibility(&mut self, visibility: ActivityVisibility) {
        self.version = VERSION;
        self.activity_visibility = visibility;
    }

    /// The diff display options of this device.
    #[must_use]
    pub const fn diff_options(&self) -> DiffOptions {
        DiffOptions {
            layout: self.diff_layout,
            palette: self.diff_palette,
            hide_whitespace: self.diff_hide_whitespace,
            collapsed: self.diff_collapsed,
        }
    }

    /// Remember the diff display options.
    pub fn set_diff_options(&mut self, options: DiffOptions) {
        self.version = VERSION;
        self.diff_layout = options.layout;
        self.diff_palette = options.palette;
        self.diff_hide_whitespace = options.hide_whitespace;
        self.diff_collapsed = options.collapsed;
    }

    /// Remember whether the Files view lists ignored files.
    pub fn set_files_show_ignored(&mut self, show: bool) {
        self.version = VERSION;
        self.files_show_ignored = show;
    }

    /// Remember whether a finished turn that edited files opens the Changes view.
    pub fn set_auto_open_changes(&mut self, on: bool) {
        self.version = VERSION;
        self.auto_open_changes = on;
    }

    /// Remember whether a merge message keeps credits to an agent.
    pub fn set_keep_agent_credits(&mut self, keep: bool) {
        self.version = VERSION;
        self.keep_agent_credits = keep;
    }

    /// Remember the version of otd last seen running.
    pub fn set_last_version(&mut self, version: &str) {
        self.version = VERSION;
        self.last_version = Some(version.to_owned());
    }

    /// Remember what the updater has left to do.
    pub fn set_updates(&mut self, updates: crate::updates::UpdatesPrefs) {
        self.version = VERSION;
        self.updates = updates;
    }

    /// Remember the SnapShots settings.
    pub fn set_snap_shots(&mut self, prefs: crate::snap_shot::SnapShotPrefs) {
        self.version = VERSION;
        self.snap_shots = prefs;
    }

    /// Remember how much of a thread a screen reader is told.
    pub fn set_announcements(&mut self, level: AnnouncementLevel) {
        self.version = VERSION;
        self.announcements = level;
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

    /// `shared`, another window's newest (plan 01a2785b), with this window's own layout kept:
    /// whether its drawer, inspector and dock are open is each window's.
    #[must_use]
    pub fn adopt(&self, shared: &Self) -> Self {
        Self {
            drawer_wide: self.drawer_wide,
            drawer_narrow: self.drawer_narrow,
            inspector_wide: self.inspector_wide,
            inspector_narrow: self.inspector_narrow,
            dock_wide: self.dock_wide,
            dock_narrow: self.dock_narrow,
            ..shared.clone()
        }
    }
}

/// Merge a window's save three ways (plan 01a2785b): each field `mine` changed since `base` (what
/// that window last agreed on with the others) in its new value, every other field as `theirs`
/// (the newest any window saved) has it. Each driver's choices count as one field; the recent
/// models keep both sides' newest.
#[must_use]
pub fn merge(base: &ChatPrefs, mine: &ChatPrefs, theirs: &ChatPrefs) -> ChatPrefs {
    use crate::window_group::{merge_recent, pick};
    let mut drivers: Vec<DriverPrefs> = Vec::new();
    let names = theirs
        .drivers
        .iter()
        .chain(&mine.drivers)
        .map(|d| d.driver.as_str());
    for name in names {
        if drivers.iter().any(|d| d.driver == name) {
            continue;
        }
        let one = |prefs: &ChatPrefs| prefs.driver(name).cloned();
        if let Some(driver) = pick(&one(base), &one(mine), &one(theirs)) {
            drivers.push(driver);
        }
    }
    ChatPrefs {
        version: VERSION,
        drivers,
        drawer_wide: pick(&base.drawer_wide, &mine.drawer_wide, &theirs.drawer_wide),
        drawer_narrow: pick(
            &base.drawer_narrow,
            &mine.drawer_narrow,
            &theirs.drawer_narrow,
        ),
        last_driver: pick(&base.last_driver, &mine.last_driver, &theirs.last_driver),
        inspector_wide: pick(
            &base.inspector_wide,
            &mine.inspector_wide,
            &theirs.inspector_wide,
        ),
        inspector_narrow: pick(
            &base.inspector_narrow,
            &mine.inspector_narrow,
            &theirs.inspector_narrow,
        ),
        plain_composer: pick(
            &base.plain_composer,
            &mine.plain_composer,
            &theirs.plain_composer,
        ),
        steer_follow_ups: pick(
            &base.steer_follow_ups,
            &mine.steer_follow_ups,
            &theirs.steer_follow_ups,
        ),
        suggest_prompts: pick(
            &base.suggest_prompts,
            &mine.suggest_prompts,
            &theirs.suggest_prompts,
        ),
        dock_wide: pick(&base.dock_wide, &mine.dock_wide, &theirs.dock_wide),
        dock_narrow: pick(&base.dock_narrow, &mine.dock_narrow, &theirs.dock_narrow),
        recent_models: merge_recent(
            &base.recent_models,
            &mine.recent_models,
            &theirs.recent_models,
            |r| (r.driver.clone(), r.model.clone()),
            RECENT_MODELS,
        ),
        new_thread_default: pick(
            &base.new_thread_default,
            &mine.new_thread_default,
            &theirs.new_thread_default,
        ),
        chat_grouping: pick(
            &base.chat_grouping,
            &mine.chat_grouping,
            &theirs.chat_grouping,
        ),
        collapsed_projects: pick(
            &base.collapsed_projects,
            &mine.collapsed_projects,
            &theirs.collapsed_projects,
        ),
        row_details: pick(&base.row_details, &mine.row_details, &theirs.row_details),
        thread_details: pick(
            &base.thread_details,
            &mine.thread_details,
            &theirs.thread_details,
        ),
        activity_visibility: pick(
            &base.activity_visibility,
            &mine.activity_visibility,
            &theirs.activity_visibility,
        ),
        announcements: pick(
            &base.announcements,
            &mine.announcements,
            &theirs.announcements,
        ),
        diff_layout: pick(&base.diff_layout, &mine.diff_layout, &theirs.diff_layout),
        diff_palette: pick(&base.diff_palette, &mine.diff_palette, &theirs.diff_palette),
        diff_hide_whitespace: pick(
            &base.diff_hide_whitespace,
            &mine.diff_hide_whitespace,
            &theirs.diff_hide_whitespace,
        ),
        diff_collapsed: pick(
            &base.diff_collapsed,
            &mine.diff_collapsed,
            &theirs.diff_collapsed,
        ),
        files_show_ignored: pick(
            &base.files_show_ignored,
            &mine.files_show_ignored,
            &theirs.files_show_ignored,
        ),
        auto_open_changes: pick(
            &base.auto_open_changes,
            &mine.auto_open_changes,
            &theirs.auto_open_changes,
        ),
        keep_agent_credits: pick(
            &base.keep_agent_credits,
            &mine.keep_agent_credits,
            &theirs.keep_agent_credits,
        ),
        last_version: pick(&base.last_version, &mine.last_version, &theirs.last_version),
        updates: pick(&base.updates, &mine.updates, &theirs.updates),
        snap_shots: crate::snap_shot::SnapShotPrefs::merge(
            &base.snap_shots,
            &mine.snap_shots,
            &theirs.snap_shots,
        ),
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
        prefs.steer_follow_ups = true;
        prefs.note_recent_model("claude", "opus");
        prefs.set_new_thread_default(Some(ModelChoice {
            driver: "codex".to_owned(),
            model: Some("gpt".to_owned()),
            effort: Some("high".to_owned()),
        }));
        save(&dir, &prefs)?;
        let loaded = load(&dir);
        assert_eq!(loaded, prefs);
        assert_eq!(loaded.last_driver.as_deref(), Some("codex"));
        assert_eq!(
            loaded.clone().for_new_session().new_thread_default,
            prefs.new_thread_default
        );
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
    fn the_activity_visibility_survives_a_restart_and_a_merge() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(format!("ot-prefs-{}", uuid::Uuid::now_v7()));
        let base = ChatPrefs::default();
        assert_eq!(base.activity_visibility, ActivityVisibility::ShowAll);
        let mut prefs = base.clone();
        prefs.set_activity_visibility(ActivityVisibility::Zen);
        assert_eq!(base.announcements, AnnouncementLevel::StatusOnly);
        prefs.set_announcements(AnnouncementLevel::Everything);
        save(&dir, &prefs)?;
        assert_eq!(
            load(&dir).for_new_session().activity_visibility,
            ActivityVisibility::Zen
        );
        let mut theirs = base.clone();
        theirs.plain_composer = true;
        let merged = merge(&base, &prefs, &theirs);
        assert_eq!(merged.activity_visibility, ActivityVisibility::Zen);
        assert_eq!(load(&dir).announcements, AnnouncementLevel::Everything);
        assert_eq!(merged.announcements, AnnouncementLevel::Everything);
        Ok(())
    }

    #[test]
    fn the_diff_options_survive_a_restart_and_merge_across_windows() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(format!("ot-prefs-{}", uuid::Uuid::now_v7()));
        let base = ChatPrefs::default();
        assert_eq!(base.diff_options(), DiffOptions::default());
        let mut mine = base.clone();
        mine.set_diff_options(DiffOptions {
            layout: DiffLayout::Split,
            palette: DiffPalette::Colourblind,
            hide_whitespace: true,
            collapsed: false,
        });
        save(&dir, &mine)?;
        assert_eq!(load(&dir).diff_options(), mine.diff_options());

        // Another window turned on "collapsed" meanwhile: both changes survive the merge.
        let mut theirs = base.clone();
        theirs.set_diff_options(DiffOptions {
            collapsed: true,
            ..DiffOptions::default()
        });
        let merged = merge(&base, &mine, &theirs);
        assert_eq!(
            merged.diff_options(),
            DiffOptions {
                layout: DiffLayout::Split,
                palette: DiffPalette::Colourblind,
                hide_whitespace: true,
                collapsed: true,
            }
        );
        // A file from before the options reads as the defaults.
        std::fs::write(dir.join(FILE), br#"{"version":1,"drivers":[]}"#)?;
        assert_eq!(load(&dir).diff_options(), DiffOptions::default());
        Ok(())
    }

    #[test]
    fn show_ignored_files_is_kept_per_device_and_merged() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(format!("ot-prefs-{}", uuid::Uuid::now_v7()));
        let base = ChatPrefs::default();
        assert!(!base.files_show_ignored);
        let mut mine = base.clone();
        mine.set_files_show_ignored(true);
        save(&dir, &mine)?;
        assert!(load(&dir).files_show_ignored);
        // Another window changed something else meanwhile: the choice survives the merge.
        let mut theirs = base.clone();
        theirs.set_diff_options(DiffOptions {
            collapsed: true,
            ..DiffOptions::default()
        });
        let merged = merge(&base, &mine, &theirs);
        assert!(merged.files_show_ignored && merged.diff_collapsed);
        // A file from before the choice reads as off.
        std::fs::write(dir.join(FILE), br#"{"version":1,"drivers":[]}"#)?;
        assert!(!load(&dir).files_show_ignored);
        Ok(())
    }

    #[test]
    fn recent_models_put_the_newest_first_without_repeats_and_keep_a_few() {
        let mut prefs = ChatPrefs::default();
        prefs.note_recent_model("claude", "opus");
        prefs.note_recent_model("codex", "gpt");
        prefs.note_recent_model("claude", "opus");
        let ids: Vec<_> = prefs
            .recent_models
            .iter()
            .map(|r| r.model.as_str())
            .collect();
        assert_eq!(ids, ["opus", "gpt"]);
        for n in 0..20 {
            prefs.note_recent_model("claude", &format!("m{n}"));
        }
        assert_eq!(prefs.recent_models.len(), RECENT_MODELS);
        assert_eq!(prefs.recent_models[0].model, "m19");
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

    #[test]
    fn a_merge_takes_what_each_side_changed() {
        let base = ChatPrefs::default();
        let mut mine = base.clone();
        mine.set_last_driver("codex");
        mine.note_recent_model("codex", "gpt-5");
        let mut claude = DriverPrefs::new("claude");
        claude.model = Some("opus".to_owned());
        mine.set(claude.clone());
        let mut theirs = base.clone();
        theirs.plain_composer = true;
        theirs.note_recent_model("claude", "sonnet");
        let mut codex = DriverPrefs::new("codex");
        codex.effort = Some("high".to_owned());
        theirs.set(codex.clone());

        let merged = merge(&base, &mine, &theirs);
        assert_eq!(merged.last_driver.as_deref(), Some("codex"));
        assert!(merged.plain_composer);
        assert_eq!(merged.driver("claude"), Some(&claude));
        assert_eq!(merged.driver("codex"), Some(&codex));
        let recent: Vec<&str> = merged
            .recent_models
            .iter()
            .map(|r| r.model.as_str())
            .collect();
        assert_eq!(recent, ["gpt-5", "sonnet"]);
        // Details rows hidden in one window reach the other, and survive a relaunch.
        let hidden = crate::thread_details::ThreadDetails {
            context: false,
            ..crate::thread_details::ThreadDetails::default()
        };
        let mut one = base.clone();
        one.set_thread_details(Some(hidden));
        let shared = merge(&base, &one, &theirs);
        assert_eq!(shared.thread_details(), hidden);
        assert!(shared.plain_composer);
        // Nothing changed on one side: the other side as it is.
        assert_eq!(merge(&base, &base, &theirs), theirs);
    }
}
