//! The demo daemon's side of a repository's loop commands: the setting in otd, a committed
//! `.openthrottle/ot-loop.json` as the demo reads it, and the approval of each file list. The data
//! is canned and small, enough for the UIs' demo mode and for tests.

use std::collections::HashMap;

use ot_client::Change;
use ot_client::domain::{
    LoopCommandList, LoopCommands, LoopCommandsSetting, LoopFileList, LoopListKind, RepositoryId,
    SettingsScope,
};

use super::multi_repo::hash_of;
use super::{MemoryDaemon, State, not_found};
use crate::client::{ClientFailure, FailureKind, Fallible};

fn invalid(message: &str) -> ClientFailure {
    ClientFailure::new(FailureKind::Invalid, message)
}

/// One list of the committed file, as the demo reads it.
#[derive(Clone, Debug)]
struct FileRow {
    kind: LoopListKind,
    commands: Vec<String>,
    timeout_minutes: Option<u32>,
}

/// What the demo holds of one repository's loop commands.
#[derive(Clone, Debug, Default)]
struct Row {
    setting: LoopCommandsSetting,
    file: Vec<FileRow>,
    file_error: Option<String>,
    /// The hash approved for each file list.
    approved: HashMap<LoopListKind, String>,
}

#[derive(Debug, Default)]
pub(super) struct LoopCommandsState {
    rows: HashMap<RepositoryId, Row>,
}

fn text(commands: &[String]) -> String {
    commands.join("\n")
}

fn strings(commands: &[&str]) -> Vec<String> {
    commands.iter().map(|c| (*c).to_owned()).collect()
}

/// Seed the first repository with a setting for the per-task list, an approved file list (setup)
/// and an unapproved one (final); the others have nothing.
pub(super) fn seed(state: &mut State) {
    let Some(apex) = state.repositories.first() else {
        return;
    };
    let setup = strings(&["bash skills/ot-skill-sync/scripts/sync.sh"]);
    let approved = HashMap::from([(LoopListKind::Setup, hash_of(&text(&setup)))]);
    state.loop_commands.rows.insert(
        apex.id,
        Row {
            setting: LoopCommandsSetting {
                validation: Some(LoopCommandList {
                    commands: strings(&["cargo check --workspace", "cargo xtask validate-task"]),
                    timeout_minutes: Some(20),
                }),
                ..LoopCommandsSetting::default()
            },
            file: vec![
                FileRow {
                    kind: LoopListKind::Setup,
                    commands: setup,
                    timeout_minutes: None,
                },
                FileRow {
                    kind: LoopListKind::Validation,
                    commands: strings(&["cargo nextest run --workspace"]),
                    timeout_minutes: None,
                },
                FileRow {
                    kind: LoopListKind::Final,
                    commands: strings(&["cargo xtask ci"]),
                    timeout_minutes: Some(45),
                },
            ],
            file_error: None,
            approved,
        },
    );
}

impl MemoryDaemon {
    fn loop_commands_of(state: &State, id: RepositoryId) -> Fallible<LoopCommands> {
        if !state.repositories.iter().any(|r| r.id == id) {
            return Err(not_found("repository"));
        }
        let row = state
            .loop_commands
            .rows
            .get(&id)
            .cloned()
            .unwrap_or_default();
        Ok(LoopCommands {
            repository_id: id,
            setting: row.setting,
            file: row
                .file
                .iter()
                .filter(|list| !list.commands.is_empty())
                .map(|list| {
                    let hash = hash_of(&text(&list.commands));
                    LoopFileList {
                        kind: list.kind,
                        commands: list.commands.clone(),
                        timeout_minutes: list.timeout_minutes,
                        approved: row.approved.get(&list.kind) == Some(&hash),
                        hash,
                    }
                })
                .collect(),
            file_error: row.file_error,
        })
    }

    fn loop_changed(state: &mut State, id: RepositoryId) {
        Self::publish(
            state,
            Change::WorktreeSettingsChanged(SettingsScope::Repository(id)),
        );
    }

    pub(crate) fn loop_commands_now(&self, id: RepositoryId) -> Fallible<LoopCommands> {
        Self::loop_commands_of(&self.state(), id)
    }

    pub(crate) fn loop_commands_set_now(
        &self,
        id: RepositoryId,
        setting: LoopCommandsSetting,
    ) -> Fallible<LoopCommands> {
        let setting = setting
            .normalized()
            .map_err(|err| invalid(&err.to_string()))?;
        let mut state = self.state();
        Self::loop_commands_of(&state, id)?;
        state.loop_commands.rows.entry(id).or_default().setting = setting;
        Self::loop_changed(&mut state, id);
        Self::loop_commands_of(&state, id)
    }

    pub(crate) fn loop_commands_approve_now(
        &self,
        id: RepositoryId,
        kind: LoopListKind,
        hash: &str,
    ) -> Fallible<LoopCommands> {
        let mut state = self.state();
        let current = Self::loop_commands_of(&state, id)?;
        if !current
            .file
            .iter()
            .any(|list| list.kind == kind && list.hash == hash)
        {
            return Err(invalid("the commands changed, review them again"));
        }
        state
            .loop_commands
            .rows
            .entry(id)
            .or_default()
            .approved
            .insert(kind, hash.to_owned());
        Self::loop_changed(&mut state, id);
        Self::loop_commands_of(&state, id)
    }

    pub(crate) fn loop_commands_withdraw_now(
        &self,
        id: RepositoryId,
        kind: LoopListKind,
    ) -> Fallible<LoopCommands> {
        let mut state = self.state();
        Self::loop_commands_of(&state, id)?;
        state
            .loop_commands
            .rows
            .entry(id)
            .or_default()
            .approved
            .remove(&kind);
        Self::loop_changed(&mut state, id);
        Self::loop_commands_of(&state, id)
    }

    /// Change a list of the demo's committed file, for a test of the file changing under the
    /// user: `commands` empty removes the list. Its approval stays, so a new text is unapproved.
    pub fn set_loop_file_list(
        &self,
        repository_id: RepositoryId,
        kind: LoopListKind,
        commands: &[&str],
        timeout_minutes: Option<u32>,
    ) {
        let mut state = self.state();
        let row = state.loop_commands.rows.entry(repository_id).or_default();
        row.file.retain(|list| list.kind != kind);
        if !commands.is_empty() {
            row.file.push(FileRow {
                kind,
                commands: strings(commands),
                timeout_minutes,
            });
        }
        row.file.sort_by_key(|list| list.kind);
        Self::loop_changed(&mut state, repository_id);
    }
}
