//! Settings' values for all repositories on one machine (OT plan 01a2bf4f): read to compare the
//! machines by, and written by "Apply to all".

use ot_client::domain::{
    ScopedSetting, SettingsScope, WorktreeSettingField, WorktreeSettingsPatch,
};
use serde_json::Value;

use super::{Out, agent_switches};
use crate::client::{AppClient, ClientFailure, FailureKind};
use crate::settings_environments::GlobalSetting;

const SCOPE: SettingsScope = SettingsScope::Global;

pub(super) async fn load<C: AppClient>(
    client: &C,
    settings: Vec<ScopedSetting>,
    out: &Out,
) -> Vec<GlobalSetting> {
    let worktrees = |setting: &ScopedSetting| matches!(setting, ScopedSetting::Worktree(_));
    // One read holds every worktree field.
    let state = if settings.iter().any(worktrees) {
        Some(client.worktree_settings(SCOPE).await)
    } else {
        None
    };
    let mut read = Vec::new();
    for setting in settings {
        let value = match (&setting, &state) {
            (ScopedSetting::Worktree(field), Some(Ok(state))) => Ok((
                field.stored(&state.stored),
                field.default_value(&state.defaults),
            )),
            (ScopedSetting::Worktree(_), Some(Err(failure))) => Err(failure.clone()),
            (ScopedSetting::Worktree(_), None) => continue,
            // One agent is read with all of them ([`SettingsScreen::global`]).
            (ScopedSetting::Agent(_), _) => continue,
            (ScopedSetting::Key(key), _) => client
                .get_setting(SCOPE, *key)
                .await
                .map(|entry| (entry.is_set.then_some(entry.value), key.default_value())),
        };
        if let Err(failure) = &value {
            out.failed(failure);
        }
        read.push(GlobalSetting { setting, value });
    }
    read
}

pub(super) async fn write<C: AppClient>(
    client: &C,
    setting: ScopedSetting,
    value: Option<Value>,
) -> Result<(), ClientFailure> {
    match (setting, value) {
        (ScopedSetting::Key(key), Some(value)) => {
            client.set_setting(SCOPE, key, value).await.map(drop)
        }
        (ScopedSetting::Key(key), None) => client.clear_setting(SCOPE, key).await.map(drop),
        // The machine keeps its other agents' switches.
        (ScopedSetting::Agent(driver), value) => {
            let on = value.as_ref().and_then(Value::as_bool);
            agent_switches::write(client, SCOPE, &driver, on).await
        }
        (ScopedSetting::Worktree(field), value) => {
            let patch = patch(field, value)
                .map_err(|err| ClientFailure::new(FailureKind::Invalid, err.to_string()))?;
            client.set_worktree_settings(SCOPE, patch).await.map(drop)
        }
    }
}

/// The patch that stores `value` in one field, or clears it, and keeps the others.
fn patch(
    field: WorktreeSettingField,
    value: Option<Value>,
) -> serde_json::Result<WorktreeSettingsPatch> {
    match value {
        None => Ok(field.clearing()),
        Some(value) => {
            let mut object = serde_json::Map::new();
            object.insert(field.as_str().to_owned(), value);
            serde_json::from_value(Value::Object(object))
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{InactiveDays, Patch, Submodules, WorktreeOverrides};

    use super::*;

    #[test]
    fn a_stored_field_comes_back_as_the_patch_that_sets_it_alone() -> anyhow::Result<()> {
        let row = WorktreeOverrides {
            location: Some("~/trees".to_owned()),
            submodules: Some(Submodules::Top),
            inactive_days: Some(InactiveDays::Off),
            dry_run: Some(true),
            ..WorktreeOverrides::default()
        };
        let set = |field: WorktreeSettingField| patch(field, field.stored(&row));
        let expected = WorktreeSettingsPatch {
            location: Patch::Set("~/trees".to_owned()),
            ..WorktreeSettingsPatch::default()
        };
        assert_eq!(set(WorktreeSettingField::Location)?, expected);
        let submodules = set(WorktreeSettingField::Submodules)?.submodules;
        assert_eq!(submodules, Patch::Set(Submodules::Top));
        let days = set(WorktreeSettingField::InactiveDays)?.inactive_days;
        assert_eq!(days, Patch::Set(InactiveDays::Off));
        assert_eq!(set(WorktreeSettingField::DryRun)?.dry_run, Patch::Set(true));
        let cleared = set(WorktreeSettingField::BranchPrefix)?;
        assert_eq!(cleared.branch_prefix, Patch::Clear);
        Ok(())
    }
}
