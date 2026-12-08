//! The `worktree_settings` table (OT plan 4ae66d2c): one row per scope, NULL columns inherit.

use ot_api::domain::{
    BranchNaming, InactiveDays, RepositoryId, ResolvedWorktreeSettings, SettingsScope, Submodules,
    UnixMillis, WorktreeOverrides, WorktreeSettings, WorktreeSettingsPatch,
    resolve_worktree_settings,
};
use sqlx::SqliteConnection;

use crate::events::{Change, record_change};
use crate::{Store, StoreError};

/// A `worktree_settings` row as SQLite returns it.
struct SettingsRow {
    location: Option<String>,
    start_from_remote: Option<bool>,
    submodules: Option<String>,
    branch_naming: Option<String>,
    branch_prefix: Option<String>,
    delete_with_deleted: Option<bool>,
    delete_merged: Option<bool>,
    inactive_days: Option<i64>,
    delete_merged_branches: Option<bool>,
    dry_run: Option<bool>,
}

impl TryFrom<SettingsRow> for WorktreeOverrides {
    type Error = StoreError;

    fn try_from(row: SettingsRow) -> Result<Self, StoreError> {
        Ok(Self {
            location: row.location,
            start_from_remote: row.start_from_remote,
            submodules: row
                .submodules
                .map(|text| {
                    Submodules::parse(&text)
                        .ok_or_else(|| StoreError::corrupt(format!("submodules {text:?}")))
                })
                .transpose()?,
            branch_naming: row
                .branch_naming
                .map(|text| {
                    BranchNaming::parse(&text)
                        .ok_or_else(|| StoreError::corrupt(format!("branch naming {text:?}")))
                })
                .transpose()?,
            branch_prefix: row.branch_prefix,
            delete_with_deleted: row.delete_with_deleted,
            delete_merged: row.delete_merged,
            inactive_days: row
                .inactive_days
                .map(|days| match days {
                    0 => Ok(InactiveDays::Off),
                    days => u32::try_from(days)
                        .map(InactiveDays::Days)
                        .map_err(StoreError::corrupt),
                })
                .transpose()?,
            delete_merged_branches: row.delete_merged_branches,
            dry_run: row.dry_run,
        })
    }
}

fn scope_key(scope: SettingsScope) -> Option<String> {
    match scope {
        SettingsScope::Global => None,
        SettingsScope::Repository(id) => Some(id.to_string()),
    }
}

async fn ensure_repository(
    conn: &mut SqliteConnection,
    scope: SettingsScope,
) -> Result<(), StoreError> {
    if let Some(id) = scope_key(scope) {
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

/// A scope's stored overrides; every field `None` when it has no row.
async fn overrides_in(
    conn: &mut SqliteConnection,
    scope: SettingsScope,
) -> Result<WorktreeOverrides, StoreError> {
    let key = scope_key(scope);
    sqlx::query_as!(
        SettingsRow,
        r#"SELECT location, start_from_remote AS "start_from_remote: bool", submodules,
                  branch_naming, branch_prefix,
                  delete_with_deleted AS "delete_with_deleted: bool",
                  delete_merged AS "delete_merged: bool", inactive_days,
                  delete_merged_branches AS "delete_merged_branches: bool",
                  dry_run AS "dry_run: bool"
           FROM worktree_settings WHERE repository_id IS ?1"#,
        key,
    )
    .fetch_optional(conn)
    .await?
    .map(WorktreeOverrides::try_from)
    .transpose()
    .map(Option::unwrap_or_default)
}

impl Store {
    /// What a scope stores: a field is `None` when it inherits. A scope with no row, or one
    /// that does not exist, has every field `None` (use [`Self::set_worktree_settings`] to learn
    /// that a repository is missing).
    pub async fn worktree_overrides(
        &self,
        scope: SettingsScope,
    ) -> Result<WorktreeOverrides, StoreError> {
        let mut conn = self.pool.acquire().await?;
        overrides_in(&mut conn, scope).await
    }

    /// The effective settings of a scope and where each value came from, resolved against the
    /// built-in `default`: `None` is the global scope, `Some(id)` a repository (which inherits the
    /// global row). The runner and the reaper call this per repository.
    pub async fn resolve_worktree_settings(
        &self,
        repository_id: Option<RepositoryId>,
        default: &WorktreeSettings,
    ) -> Result<ResolvedWorktreeSettings, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let global = overrides_in(&mut conn, SettingsScope::Global).await?;
        let repository = match repository_id {
            Some(id) => Some(overrides_in(&mut conn, SettingsScope::Repository(id)).await?),
            None => None,
        };
        Ok(resolve_worktree_settings(
            &global,
            repository.as_ref(),
            default,
        ))
    }

    /// Save a patch to a scope's row, creating it if need be, and record a change event. The patch
    /// is validated and normalized first ([`WorktreeSettingsPatch::normalized`]); an invalid one is
    /// [`StoreError::Invalid`] and nothing is written. Returns the stored overrides.
    pub async fn set_worktree_settings(
        &self,
        scope: SettingsScope,
        patch: WorktreeSettingsPatch,
    ) -> Result<WorktreeOverrides, StoreError> {
        let patch = patch
            .normalized()
            .map_err(|err| StoreError::Invalid(err.to_string()))?;
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        ensure_repository(&mut tx, scope).await?;
        let mut row = overrides_in(&mut tx, scope).await?;
        row.apply(&patch);
        let key = scope_key(scope);
        let submodules = row.submodules.map(Submodules::as_str);
        let branch_naming = row.branch_naming.map(BranchNaming::as_str);
        let inactive_days = row.inactive_days.map(|days| match days {
            InactiveDays::Off => 0,
            InactiveDays::Days(days) => i64::from(days),
        });
        let updated = sqlx::query!(
            "UPDATE worktree_settings SET
                 location = ?2, start_from_remote = ?3, submodules = ?4, branch_naming = ?5,
                 branch_prefix = ?6, delete_with_deleted = ?7, delete_merged = ?8,
                 inactive_days = ?9, delete_merged_branches = ?10, dry_run = ?11, updated_at = ?12
             WHERE repository_id IS ?1",
            key,
            row.location,
            row.start_from_remote,
            submodules,
            branch_naming,
            row.branch_prefix,
            row.delete_with_deleted,
            row.delete_merged,
            inactive_days,
            row.delete_merged_branches,
            row.dry_run,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            sqlx::query!(
                "INSERT INTO worktree_settings
                     (repository_id, location, start_from_remote, submodules, branch_naming,
                      branch_prefix, delete_with_deleted, delete_merged, inactive_days,
                      delete_merged_branches, dry_run, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                key,
                row.location,
                row.start_from_remote,
                submodules,
                branch_naming,
                row.branch_prefix,
                row.delete_with_deleted,
                row.delete_merged,
                inactive_days,
                row.delete_merged_branches,
                row.dry_run,
                now.0,
            )
            .execute(&mut *tx)
            .await?;
        }
        let event = record_change(&mut tx, Change::WorktreeSettingsChanged(scope), now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(row)
    }

    /// Delete a scope's row, so every field inherits again: a repository goes back to the global
    /// values, and the global scope back to the built-in defaults. Records a change event.
    pub async fn reset_worktree_settings(&self, scope: SettingsScope) -> Result<(), StoreError> {
        let key = scope_key(scope);
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        ensure_repository(&mut tx, scope).await?;
        sqlx::query!(
            "DELETE FROM worktree_settings WHERE repository_id IS ?1",
            key
        )
        .execute(&mut *tx)
        .await?;
        let event = record_change(&mut tx, Change::WorktreeSettingsChanged(scope), now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(())
    }
}

impl Store {
    /// The ids of the repositories whose worktree row sets at least one field.
    pub(crate) async fn worktree_override_repositories(&self) -> Result<Vec<String>, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT repository_id AS "repository_id!" FROM worktree_settings
               WHERE repository_id IS NOT NULL
                 AND (location IS NOT NULL OR start_from_remote IS NOT NULL
                      OR submodules IS NOT NULL OR branch_naming IS NOT NULL
                      OR branch_prefix IS NOT NULL OR delete_with_deleted IS NOT NULL
                      OR delete_merged IS NOT NULL OR inactive_days IS NOT NULL
                      OR delete_merged_branches IS NOT NULL OR dry_run IS NOT NULL)
               ORDER BY repository_id"#
        )
        .fetch_all(&self.pool)
        .await?)
    }
}
