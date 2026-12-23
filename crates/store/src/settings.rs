//! The `settings` table: typed values per scope (`global` or a repository id), resolved
//! repository, then global, then the built-in default.

use std::collections::BTreeMap;

use ot_api::RepositoryOverrides;
use ot_api::domain::{
    AccessDefaults, ChatAccess, RepositoryAccessDefault, RepositoryId, ResolvedSetting, SettingKey,
    SettingsScope, UnixMillis, resolve_setting,
};
use serde_json::Value;
use sqlx::SqliteConnection;

use crate::{Store, StoreError};

pub(crate) const GLOBAL: &str = "global";

fn scope_text(scope: SettingsScope) -> String {
    match scope {
        SettingsScope::Global => GLOBAL.to_owned(),
        SettingsScope::Repository(id) => id.to_string(),
    }
}

fn parse_value(text: &str) -> Result<Value, StoreError> {
    serde_json::from_str(text).map_err(StoreError::corrupt)
}

async fn ensure_repository(
    conn: &mut SqliteConnection,
    scope: SettingsScope,
) -> Result<(), StoreError> {
    if let SettingsScope::Repository(id) = scope {
        let id = id.to_string();
        let found = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM repositories WHERE id = ?1"#,
            id
        )
        .fetch_one(conn)
        .await?;
        if found == 0 {
            return Err(StoreError::NotFound("repository"));
        }
    }
    Ok(())
}

pub(crate) async fn value_in(
    conn: &mut SqliteConnection,
    scope: &str,
    key: SettingKey,
) -> Result<Option<Value>, StoreError> {
    let name = key.as_str();
    sqlx::query_scalar!(
        "SELECT value_json FROM settings WHERE scope = ?1 AND key = ?2",
        scope,
        name
    )
    .fetch_optional(conn)
    .await?
    .map(|text| parse_value(&text))
    .transpose()
}

impl Store {
    /// The name the user gave this daemon, if they did.
    pub async fn environment_name(&self) -> Result<Option<String>, StoreError> {
        Ok(self
            .get_setting(SettingsScope::Global, SettingKey::EnvironmentName)
            .await?
            .and_then(|value| value.as_str().map(str::to_owned)))
    }

    /// Name this daemon (`None` goes back to the host's name) and tell every subscriber.
    pub async fn set_environment_name(&self, name: Option<&str>) -> Result<(), StoreError> {
        match name {
            Some(name) => {
                self.set_setting(
                    SettingsScope::Global,
                    SettingKey::EnvironmentName,
                    &Value::String(name.to_owned()),
                )
                .await?;
            }
            None => {
                self.clear_setting(SettingsScope::Global, SettingKey::EnvironmentName)
                    .await?;
            }
        }
        let mut tx = self.begin().await?;
        let event = crate::events::record_change(
            &mut tx,
            ot_api::Change::EnvironmentChanged,
            UnixMillis::now(),
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(())
    }

    /// The value a scope itself stores for a key (`None` inherits). A repository that does not
    /// exist has none.
    pub async fn get_setting(
        &self,
        scope: SettingsScope,
        key: SettingKey,
    ) -> Result<Option<Value>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        value_in(&mut conn, &scope_text(scope), key).await
    }

    /// Store an override. The value is validated against the key's type first (and a
    /// repository-only key is refused at global scope); an invalid one is
    /// [`StoreError::Invalid`] and nothing is written. A repository scope must exist. Returns the
    /// stored (normalized) value.
    pub async fn set_setting(
        &self,
        scope: SettingsScope,
        key: SettingKey,
        value: &Value,
    ) -> Result<Value, StoreError> {
        let value = key
            .validate_for(value, matches!(scope, SettingsScope::Global))
            .map_err(|err| StoreError::Invalid(err.to_string()))?;
        let text = value.to_string();
        let scope_text = scope_text(scope);
        let name = key.as_str();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        ensure_repository(&mut tx, scope).await?;
        sqlx::query!(
            "INSERT INTO settings (scope, key, value_json, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (scope, key) DO UPDATE
                 SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            scope_text,
            name,
            text,
            now,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(value)
    }

    /// Delete an override so the key inherits again. Clearing what is not set is not an error.
    pub async fn clear_setting(
        &self,
        scope: SettingsScope,
        key: SettingKey,
    ) -> Result<(), StoreError> {
        let scope_text = scope_text(scope);
        let name = key.as_str();
        let mut tx = self.begin().await?;
        ensure_repository(&mut tx, scope).await?;
        sqlx::query!(
            "DELETE FROM settings WHERE scope = ?1 AND key = ?2",
            scope_text,
            name
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Every override a scope stores, by key name.
    pub async fn list_settings(
        &self,
        scope: SettingsScope,
    ) -> Result<Vec<(SettingKey, Value)>, StoreError> {
        let scope_text = scope_text(scope);
        let rows = sqlx::query!(
            "SELECT key, value_json FROM settings WHERE scope = ?1 ORDER BY key",
            scope_text
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let key = SettingKey::parse(&row.key).map_err(StoreError::corrupt)?;
                Ok((key, parse_value(&row.value_json)?))
            })
            .collect()
    }

    /// The effective value of a key: the repository's override, else the global one, else the
    /// built-in default, with the layer it came from. `None` is the global scope.
    pub async fn resolve_setting(
        &self,
        key: SettingKey,
        repository_id: Option<RepositoryId>,
    ) -> Result<ResolvedSetting, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let repository = match repository_id {
            Some(id) => value_in(&mut conn, &id.to_string(), key).await?,
            None => None,
        };
        let global = value_in(&mut conn, GLOBAL, key).await?;
        Ok(resolve_setting(key, repository, global))
    }
}

impl Store {
    /// The global default permission mode and every repository's override of it.
    pub async fn access_defaults(&self) -> Result<AccessDefaults, StoreError> {
        let key = SettingKey::ChatDefaultAccess.as_str();
        let rows = sqlx::query!(
            "SELECT scope, value_json FROM settings WHERE key = ?1 ORDER BY scope",
            key
        )
        .fetch_all(&self.pool)
        .await?;
        let mut defaults = AccessDefaults::default();
        for row in rows {
            let value = parse_value(&row.value_json)?;
            let access = value
                .as_str()
                .map(|text| text.parse::<ChatAccess>().map_err(StoreError::corrupt))
                .transpose()?;
            if row.scope == GLOBAL {
                defaults.global = access;
            } else {
                defaults.repositories.push(RepositoryAccessDefault {
                    repository_id: row.scope.parse().map_err(StoreError::corrupt)?,
                    access,
                });
            }
        }
        Ok(defaults)
    }

    /// Every repository that stores something of its own: its overridden `settings` keys (in
    /// [`SettingKey::ALL`] order) and whether its worktree row sets any field. Repositories that
    /// store nothing are left out; the list is ordered by repository id.
    pub async fn repository_overrides(&self) -> Result<Vec<RepositoryOverrides>, StoreError> {
        let mut by_repository: BTreeMap<String, (Vec<SettingKey>, bool)> = BTreeMap::new();
        let rows = sqlx::query!(
            "SELECT scope, key FROM settings WHERE scope <> ?1 ORDER BY scope",
            GLOBAL
        )
        .fetch_all(&self.pool)
        .await?;
        for row in rows {
            let key = SettingKey::parse(&row.key).map_err(StoreError::corrupt)?;
            by_repository.entry(row.scope).or_default().0.push(key);
        }
        for id in self.worktree_override_repositories().await? {
            by_repository.entry(id).or_default().1 = true;
        }
        by_repository
            .into_iter()
            .map(|(id, (mut keys, worktrees))| {
                keys.sort_by_key(|key| SettingKey::ALL.iter().position(|k| k == key));
                Ok(RepositoryOverrides {
                    repository_id: id.parse().map_err(StoreError::corrupt)?,
                    keys,
                    worktrees,
                })
            })
            .collect()
    }
}
