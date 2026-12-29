//! Where one setting's value comes from, and clearing every project's and repository's value of it
//! at once (OT plan 01a2bf4f), for a `settings` key and a worktree field alike.

use ot_api::domain::{
    AgentSwitches, ProjectId, ScopedSetting, SettingInspection, SettingKey, SettingsScope,
    WorktreeSettings,
};
use serde_json::Value;
use sqlx::SqliteConnection;

use crate::settings::{GLOBAL, clear_in, ensure_scope, parse_scope, parse_value, put_in};
use crate::worktree_settings::{all_overrides_in, clear_field_in};
use crate::{Store, StoreError};

/// Every scope that stores `key`, the global one included, with its value.
async fn key_stored_in(
    conn: &mut SqliteConnection,
    key: SettingKey,
) -> Result<Vec<(SettingsScope, Value)>, StoreError> {
    let name = key.as_str();
    sqlx::query!(
        "SELECT scope, value_json FROM settings WHERE key = ?1 ORDER BY scope",
        name
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| Ok((parse_scope(&row.scope)?, parse_value(&row.value_json)?)))
    .collect()
}

/// Every scope that sets `setting`, the global one included, with its value.
async fn stored_in(
    conn: &mut SqliteConnection,
    setting: &ScopedSetting,
) -> Result<Vec<(SettingsScope, Value)>, StoreError> {
    match setting {
        ScopedSetting::Key(key) => key_stored_in(conn, *key).await,
        ScopedSetting::Agent(driver) => Ok(key_stored_in(conn, SettingKey::AgentsEnabled)
            .await?
            .into_iter()
            .filter_map(|(scope, value)| Some((scope, ScopedSetting::agent_in(driver, &value)?)))
            .collect()),
        ScopedSetting::Worktree(field) => Ok(all_overrides_in(conn)
            .await?
            .into_iter()
            .filter_map(|(scope, row)| Some((scope, field.stored(&row)?)))
            .collect()),
    }
}

/// The projects that hold a repository, the one it follows first: the order of
/// [`crate::projects::project_followed_by`].
async fn projects_holding(
    conn: &mut SqliteConnection,
    repository_id: &str,
) -> Result<Vec<ProjectId>, StoreError> {
    sqlx::query_scalar!(
        r#"SELECT p.id AS "id!"
           FROM project_repositories pr JOIN projects p ON p.id = pr.project_id
           WHERE pr.repository_id = ?1
           ORDER BY p.name COLLATE NOCASE, p.id"#,
        repository_id,
    )
    .fetch_all(conn)
    .await?
    .iter()
    .map(|id| id.parse().map_err(StoreError::corrupt))
    .collect()
}

impl Store {
    /// The chain `setting` resolves through at `scope`, and every project and repository that
    /// sets it. `defaults` are the built-in worktree settings.
    pub async fn inspect_setting(
        &self,
        scope: SettingsScope,
        setting: ScopedSetting,
        defaults: &WorktreeSettings,
    ) -> Result<SettingInspection, StoreError> {
        // One transaction, so the chain and the list agree.
        let mut tx = self.pool.begin().await?;
        ensure_scope(&mut tx, scope).await?;
        let projects = match scope {
            SettingsScope::Repository(id) => projects_holding(&mut tx, &id.to_string()).await?,
            SettingsScope::Global | SettingsScope::Project(_) => Vec::new(),
        };
        let default = match &setting {
            ScopedSetting::Key(key) => key.default_value(),
            ScopedSetting::Worktree(field) => field.default_value(defaults),
            ScopedSetting::Agent(_) => Value::Bool(true),
        };
        let stored = stored_in(&mut tx, &setting).await?;
        Ok(SettingInspection::new(
            setting, scope, projects, default, &stored,
        ))
    }

    /// Clear `setting` in every project and repository that sets it, in one transaction: all of
    /// them inherit again. The global value and every other setting stay. Records a change per
    /// scope for a worktree setting. Returns the scopes that were cleared.
    pub async fn clear_setting_overrides(
        &self,
        setting: ScopedSetting,
    ) -> Result<Vec<SettingsScope>, StoreError> {
        let mut tx = self.begin().await?;
        let mut scopes: Vec<_> = stored_in(&mut tx, &setting)
            .await?
            .into_iter()
            .map(|(scope, _)| scope)
            .collect();
        scopes.retain(|scope| *scope != SettingsScope::Global);
        let mut events = Vec::new();
        match setting {
            ScopedSetting::Key(key) => {
                let name = key.as_str();
                sqlx::query!(
                    "DELETE FROM settings WHERE key = ?1 AND scope <> ?2",
                    name,
                    GLOBAL
                )
                .execute(&mut *tx)
                .await?;
            }
            ScopedSetting::Agent(driver) => {
                let key = SettingKey::AgentsEnabled;
                for (scope, value) in key_stored_in(&mut tx, key).await? {
                    if !scopes.contains(&scope) {
                        continue;
                    }
                    let kept = AgentSwitches::from_value(&value).with(&driver, None);
                    match kept.stored() {
                        Some(value) => put_in(&mut tx, scope, key, &value).await?,
                        None => clear_in(&mut tx, scope, key).await?,
                    }
                }
            }
            ScopedSetting::Worktree(field) => {
                for scope in &scopes {
                    events.push(clear_field_in(&mut tx, *scope, field).await?);
                }
            }
        }
        tx.commit().await?;
        self.publish_changes(events);
        Ok(scopes)
    }
}
