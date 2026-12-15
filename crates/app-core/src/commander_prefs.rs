//! What the ⌘K palette remembers between launches (plan e563d222): the plans and tasks opened lately,
//! from anywhere in the app, and the commands run from the palette. A small typed file beside
//! `chat-prefs.json`, read by the driver at startup and written by it when the app asks
//! (`Effect::SaveCommanderPrefs`), so the models stay pure. Never sent to the daemon.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The file's name inside the cache directory.
pub const FILE: &str = "commander-prefs.json";

/// Bump when the stored shape changes: an older file is ignored.
pub const VERSION: u32 = 1;

/// How many opened plans and tasks are kept.
pub const MAX_ENTITIES: usize = 8;

/// How many run commands are kept.
pub const MAX_COMMANDS: usize = 5;

/// How many recently used projects are kept (the plans list's project picker).
pub const MAX_PROJECTS: usize = 5;

/// What a recent entity is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecentEntityKind {
    Plan,
    Task,
}

/// A plan or task opened lately, with the title known when it was opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentEntity {
    pub kind: RecentEntityKind,
    pub id: String,
    /// The task's plan; `None` for a plan.
    pub plan_id: Option<String>,
    pub title: String,
    /// The task's plan's title; `None` for a plan.
    pub plan_title: Option<String>,
}

/// The palette's recents, most recent first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommanderPrefs {
    pub version: u32,
    pub entities: Vec<RecentEntity>,
    /// Command ids (`ot_commander::CommandId`).
    pub commands: Vec<String>,
    /// Project ids last picked in the plans list's project picker, latest first. It lives here
    /// because this is the one small prefs file the driver already reads and writes; an older file
    /// without it reads as none.
    #[serde(default)]
    pub projects: Vec<String>,
}

impl CommanderPrefs {
    /// The entry for `id` of `kind`, if it is recent.
    #[must_use]
    pub fn entity(&self, kind: RecentEntityKind, id: &str) -> Option<&RecentEntity> {
        self.entities.iter().find(|e| e.kind == kind && e.id == id)
    }

    /// Put `entity` first, dropping an earlier entry for the same plan or task. Returns whether
    /// anything changed.
    pub fn record_entity(&mut self, entity: RecentEntity) -> bool {
        let before = self.clone();
        self.version = VERSION;
        self.entities
            .retain(|e| !(e.kind == entity.kind && e.id == entity.id));
        self.entities.insert(0, entity);
        self.entities.truncate(MAX_ENTITIES);
        *self != before
    }

    /// Put the command `id` first, dropping an earlier entry for it. Returns whether anything
    /// changed.
    pub fn record_command(&mut self, id: &str) -> bool {
        let before = self.clone();
        self.version = VERSION;
        self.commands.retain(|c| c != id);
        self.commands.insert(0, id.to_owned());
        self.commands.truncate(MAX_COMMANDS);
        *self != before
    }

    /// Put the project `id` first, dropping an earlier entry for it. Returns whether anything
    /// changed.
    pub fn record_project(&mut self, id: &str) -> bool {
        let before = self.clone();
        self.version = VERSION;
        self.projects.retain(|p| p != id);
        self.projects.insert(0, id.to_owned());
        self.projects.truncate(MAX_PROJECTS);
        *self != before
    }

    /// Update the titles stored for a plan (and, as their plan title, its tasks), and for the
    /// given tasks of it, without reordering. Returns whether anything changed.
    pub fn retitle(&mut self, plan_id: &str, plan_title: &str, tasks: &[(String, String)]) -> bool {
        let mut changed = false;
        for entity in &mut self.entities {
            match entity.kind {
                RecentEntityKind::Plan if entity.id == plan_id => {
                    if entity.title != plan_title {
                        plan_title.clone_into(&mut entity.title);
                        changed = true;
                    }
                }
                RecentEntityKind::Task if entity.plan_id.as_deref() == Some(plan_id) => {
                    if entity.plan_title.as_deref() != Some(plan_title) {
                        entity.plan_title = Some(plan_title.to_owned());
                        changed = true;
                    }
                    if let Some((_, title)) = tasks.iter().find(|(id, _)| *id == entity.id)
                        && entity.title != *title
                    {
                        title.clone_into(&mut entity.title);
                        changed = true;
                    }
                }
                _ => {}
            }
        }
        changed
    }
}

/// Merge a window's recents three ways (plan 01a2785b): what `mine` recorded since `base` (what
/// that window last agreed on with the others) first, then `theirs` (the newest any window
/// saved), each list at its cap.
#[must_use]
pub fn merge(
    base: &CommanderPrefs,
    mine: &CommanderPrefs,
    theirs: &CommanderPrefs,
) -> CommanderPrefs {
    use crate::window_group::merge_recent;
    CommanderPrefs {
        version: VERSION,
        entities: merge_recent(
            &base.entities,
            &mine.entities,
            &theirs.entities,
            |e| (e.kind, e.id.clone()),
            MAX_ENTITIES,
        ),
        commands: merge_recent(
            &base.commands,
            &mine.commands,
            &theirs.commands,
            String::clone,
            MAX_COMMANDS,
        ),
        projects: merge_recent(
            &base.projects,
            &mine.projects,
            &theirs.projects,
            String::clone,
            MAX_PROJECTS,
        ),
    }
}

/// Read the recents in `dir`. A missing, unreadable or older-version file is no recents.
#[must_use]
pub fn load(dir: &Path) -> CommanderPrefs {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<CommanderPrefs>(&bytes).ok())
        .filter(|prefs| prefs.version == VERSION)
        .unwrap_or_default()
}

/// Write the recents to `dir` (created if missing), atomically.
pub fn save(dir: &Path, prefs: &CommanderPrefs) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&temp, serde_json::to_vec(prefs).map_err(io::Error::other)?)?;
    std::fs::rename(&temp, dir.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(id: &str) -> RecentEntity {
        RecentEntity {
            kind: RecentEntityKind::Plan,
            id: id.to_owned(),
            plan_id: None,
            title: format!("plan {id}"),
            plan_title: None,
        }
    }

    #[test]
    fn recent_projects_are_latest_first_deduped_capped_and_survive_a_save() {
        let mut prefs = CommanderPrefs::default();
        for n in 0..8 {
            assert!(prefs.record_project(&n.to_string()));
        }
        assert_eq!(prefs.projects, ["7", "6", "5", "4", "3"]);
        assert!(prefs.record_project("5"));
        assert_eq!(prefs.projects, ["5", "7", "6", "4", "3"]);
        assert!(!prefs.record_project("5"), "already first: nothing to save");
        let dir = std::env::temp_dir().join(format!("ot-recent-projects-{}", std::process::id()));
        save(&dir, &prefs).expect("save");
        assert_eq!(load(&dir).projects, prefs.projects);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_from_before_recent_projects_still_loads() {
        let dir = std::env::temp_dir().join(format!("ot-old-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            dir.join(FILE),
            r#"{"version":1,"entities":[],"commands":["a"]}"#,
        )
        .expect("write");
        let prefs = load(&dir);
        assert_eq!(prefs.commands, ["a"]);
        assert!(prefs.projects.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recents_are_most_recent_first_deduped_and_capped() {
        let mut prefs = CommanderPrefs::default();
        for n in 0..10 {
            prefs.record_entity(plan(&n.to_string()));
        }
        assert!(prefs.record_entity(plan("3")));
        let ids: Vec<&str> = prefs.entities.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["3", "9", "8", "7", "6", "5", "4", "2"]);
        assert!(!prefs.record_entity(plan("3")), "already first: no change");

        for id in ["a", "b", "c", "d", "e", "f", "b"] {
            prefs.record_command(id);
        }
        assert_eq!(prefs.commands, ["b", "f", "e", "d", "c"]);
    }

    #[test]
    fn retitle_updates_in_place() {
        let mut prefs = CommanderPrefs::default();
        prefs.record_entity(RecentEntity {
            kind: RecentEntityKind::Task,
            id: "t".to_owned(),
            plan_id: Some("p".to_owned()),
            title: "old task".to_owned(),
            plan_title: None,
        });
        prefs.record_entity(plan("p"));
        assert!(prefs.retitle("p", "New", &[("t".to_owned(), "new task".to_owned())]));
        assert_eq!(prefs.entities[0].title, "New");
        assert_eq!(prefs.entities[1].title, "new task");
        assert_eq!(prefs.entities[1].plan_title.as_deref(), Some("New"));
        assert!(!prefs.retitle("p", "New", &[]));
    }

    #[test]
    fn prefs_round_trip_and_junk_is_ignored() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        assert_eq!(load(dir.path()), CommanderPrefs::default());
        let mut prefs = CommanderPrefs::default();
        prefs.record_entity(plan("p"));
        prefs.record_command("go-plans");
        save(dir.path(), &prefs)?;
        assert_eq!(load(dir.path()), prefs);
        std::fs::write(dir.path().join(FILE), b"junk")?;
        assert_eq!(load(dir.path()), CommanderPrefs::default());
        Ok(())
    }
}
