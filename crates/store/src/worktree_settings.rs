//! The `worktree_settings` table (OT plan 4ae66d2c): one row per scope, NULL columns inherit.

use ot_api::domain::{
    BranchNaming, InactiveDays, ProjectWorktreeDefaults, RepositoryId, ResolvedWorktreeSettings,
    SettingsScope, Submodules, UnixMillis, WorktreeLayers, WorktreeOverrides, WorktreeSettingField,
    WorktreeSettings, WorktreeSettingsPatch, resolve_worktree_settings,
};
use sqlx::SqliteConnection;

use crate::events::{Change, record_change};
use crate::settings::{ensure_scope, layers_of};
use crate::{Store, StoreError};

/// A `worktree_settings` row as SQLite returns it.
struct SettingsRow {
    location: Option<String>,
    start_from_remote: Option<bool>,
    submodules: Option<String>,
    sparse_patterns_path: Option<String>,
    fast_clone: Option<bool>,
    prepare_while_typing: Option<bool>,
    branch_naming: Option<String>,
    branch_prefix: Option<String>,
    branch_instructions: Option<String>,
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
            sparse_patterns_path: row.sparse_patterns_path,
            fast_clone: row.fast_clone,
            prepare_while_typing: row.prepare_while_typing,
            branch_naming: row
                .branch_naming
                .map(|text| {
                    BranchNaming::parse(&text)
                        .ok_or_else(|| StoreError::corrupt(format!("branch naming {text:?}")))
                })
                .transpose()?,
            branch_prefix: row.branch_prefix,
            branch_instructions: row.branch_instructions,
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

/// A scope as its row's `(repository_id, project_id)`; both NULL is the global row.
fn scope_ids(scope: SettingsScope) -> (Option<String>, Option<String>) {
    match scope {
        SettingsScope::Global => (None, None),
        SettingsScope::Project(id) => (None, Some(id.to_string())),
        SettingsScope::Repository(id) => (Some(id.to_string()), None),
    }
}

/// A scope's stored overrides; every field `None` when it has no row.
async fn overrides_in(
    conn: &mut SqliteConnection,
    scope: SettingsScope,
) -> Result<WorktreeOverrides, StoreError> {
    let (repository, project) = scope_ids(scope);
    sqlx::query_as!(
        SettingsRow,
        r#"SELECT location, start_from_remote AS "start_from_remote: bool", submodules,
                  sparse_patterns_path, fast_clone AS "fast_clone: bool",
                  prepare_while_typing AS "prepare_while_typing: bool",
                  branch_naming, branch_prefix, branch_instructions,
                  delete_with_deleted AS "delete_with_deleted: bool",
                  delete_merged AS "delete_merged: bool", inactive_days,
                  delete_merged_branches AS "delete_merged_branches: bool",
                  dry_run AS "dry_run: bool"
           FROM worktree_settings WHERE repository_id IS ?1 AND project_id IS ?2"#,
        repository,
        project,
    )
    .fetch_optional(conn)
    .await?
    .map(WorktreeOverrides::try_from)
    .transpose()
    .map(Option::unwrap_or_default)
}

/// Write a scope's whole row, made when missing.
async fn write_overrides(
    conn: &mut SqliteConnection,
    scope: SettingsScope,
    row: &WorktreeOverrides,
    now: UnixMillis,
) -> Result<(), StoreError> {
    let (repository, project) = scope_ids(scope);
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
             inactive_days = ?9, delete_merged_branches = ?10, dry_run = ?11, updated_at = ?12,
             branch_instructions = ?14, sparse_patterns_path = ?15, fast_clone = ?16,
             prepare_while_typing = ?17
         WHERE repository_id IS ?1 AND project_id IS ?13",
        repository,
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
        project,
        row.branch_instructions,
        row.sparse_patterns_path,
        row.fast_clone,
        row.prepare_while_typing,
    )
    .execute(&mut *conn)
    .await?;
    if updated.rows_affected() == 0 {
        sqlx::query!(
            "INSERT INTO worktree_settings
                 (repository_id, location, start_from_remote, submodules, branch_naming,
                  branch_prefix, delete_with_deleted, delete_merged, inactive_days,
                  delete_merged_branches, dry_run, updated_at, project_id, branch_instructions,
                  sparse_patterns_path, fast_clone, prepare_while_typing)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                     ?17)",
            repository,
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
            project,
            row.branch_instructions,
            row.sparse_patterns_path,
            row.fast_clone,
            row.prepare_while_typing,
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Every scope with a row, the global one included, and what it stores.
pub(crate) async fn all_overrides_in(
    conn: &mut SqliteConnection,
) -> Result<Vec<(SettingsScope, WorktreeOverrides)>, StoreError> {
    let scopes = sqlx::query!("SELECT repository_id, project_id FROM worktree_settings")
        .fetch_all(&mut *conn)
        .await?;
    let mut rows = Vec::with_capacity(scopes.len());
    for ids in scopes {
        let scope = match (ids.repository_id, ids.project_id) {
            (Some(id), _) => SettingsScope::Repository(id.parse().map_err(StoreError::corrupt)?),
            (None, Some(id)) => SettingsScope::Project(id.parse().map_err(StoreError::corrupt)?),
            (None, None) => SettingsScope::Global,
        };
        rows.push((scope, overrides_in(conn, scope).await?));
    }
    Ok(rows)
}

/// Make one field of a scope inherit and record the change.
pub(crate) async fn clear_field_in(
    conn: &mut SqliteConnection,
    scope: SettingsScope,
    field: WorktreeSettingField,
) -> Result<ot_api::EntityChanged, StoreError> {
    let now = UnixMillis::now();
    let mut row = overrides_in(conn, scope).await?;
    row.apply(&field.clearing());
    write_overrides(conn, scope, &row, now).await?;
    record_change(conn, Change::WorktreeSettingsChanged(scope), now).await
}

impl Store {
    /// What a scope stores: a field is `None` when it inherits. A scope with no row, or one
    /// that does not exist, has every field `None` (use [`Self::set_worktree_settings`] to learn
    /// that a project or repository is missing).
    pub async fn worktree_overrides(
        &self,
        scope: SettingsScope,
    ) -> Result<WorktreeOverrides, StoreError> {
        let mut conn = self.pool.acquire().await?;
        overrides_in(&mut conn, scope).await
    }

    /// The effective settings of a repository and where each value came from, resolved against the
    /// built-in `default`: its own row, that of the project it follows, the global one, then `file`.
    /// `None` is the global scope. The runner and the reaper call this per repository.
    ///
    /// `file` is what the repository's `project.json` gives now, which the store cannot read
    /// itself: whatever creates a worktree passes
    /// `ot_git::project_config::read_worktree_defaults`. It fills only `start_from_remote` and
    /// `submodules`, so a caller that uses neither may pass an empty one.
    pub async fn resolve_worktree_settings(
        &self,
        repository_id: Option<RepositoryId>,
        file: ProjectWorktreeDefaults,
        default: &WorktreeSettings,
    ) -> Result<ResolvedWorktreeSettings, StoreError> {
        let scope = repository_id.map_or(SettingsScope::Global, SettingsScope::Repository);
        self.resolve_worktree_settings_at(scope, file, default)
            .await
    }

    /// The effective settings of any scope ([`Self::resolve_worktree_settings`]): a project's are
    /// its own row over the global one.
    pub async fn resolve_worktree_settings_at(
        &self,
        scope: SettingsScope,
        file: ProjectWorktreeDefaults,
        default: &WorktreeSettings,
    ) -> Result<ResolvedWorktreeSettings, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let (mut repository, mut project) = (None, None);
        let mut global = WorktreeOverrides::default();
        for layer in layers_of(&mut conn, scope).await? {
            let row = overrides_in(&mut conn, layer).await?;
            match layer {
                SettingsScope::Repository(_) => repository = Some(row),
                SettingsScope::Project(_) => project = Some(row),
                SettingsScope::Global => global = row,
            }
        }
        let layers = WorktreeLayers {
            repository: repository.as_ref(),
            project: project.as_ref(),
            global: &global,
            file,
        };
        Ok(resolve_worktree_settings(layers, default))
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
        ensure_scope(&mut tx, scope).await?;
        let mut row = overrides_in(&mut tx, scope).await?;
        row.apply(&patch);
        write_overrides(&mut tx, scope, &row, now).await?;
        let event = record_change(&mut tx, Change::WorktreeSettingsChanged(scope), now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(row)
    }

    /// Delete a scope's row, so every field inherits again: a repository goes back to its
    /// project's or the global values, a project to the global ones, and the global scope back to the built-in defaults. Records a change event.
    pub async fn reset_worktree_settings(&self, scope: SettingsScope) -> Result<(), StoreError> {
        let (repository, project) = scope_ids(scope);
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        ensure_scope(&mut tx, scope).await?;
        sqlx::query!(
            "DELETE FROM worktree_settings WHERE repository_id IS ?1 AND project_id IS ?2",
            repository,
            project,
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
    /// The projects and repositories whose worktree row sets at least one field.
    pub(crate) async fn worktree_override_scopes(&self) -> Result<Vec<SettingsScope>, StoreError> {
        sqlx::query!(
            "SELECT repository_id, project_id FROM worktree_settings
             WHERE (repository_id IS NOT NULL OR project_id IS NOT NULL)
               AND (location IS NOT NULL OR start_from_remote IS NOT NULL
                    OR submodules IS NOT NULL OR sparse_patterns_path IS NOT NULL
                    OR fast_clone IS NOT NULL OR prepare_while_typing IS NOT NULL
                    OR branch_naming IS NOT NULL
                    OR branch_prefix IS NOT NULL OR branch_instructions IS NOT NULL
                    OR delete_with_deleted IS NOT NULL
                    OR delete_merged IS NOT NULL OR inactive_days IS NOT NULL
                    OR delete_merged_branches IS NOT NULL OR dry_run IS NOT NULL)"
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .filter_map(|row| match (row.repository_id, row.project_id) {
            (Some(id), _) => Some(id.parse().map(SettingsScope::Repository)),
            (None, Some(id)) => Some(id.parse().map(SettingsScope::Project)),
            (None, None) => None,
        })
        .map(|scope| scope.map_err(StoreError::corrupt))
        .collect()
    }
}
