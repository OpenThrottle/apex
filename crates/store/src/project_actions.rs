//! Project actions (`project_actions`): named shell commands saved per repository.
//!
//! A repository holds at most [`MAX_ACTIONS_PER_REPOSITORY`]. Names are unique per repository
//! ignoring ASCII case, and so are shortcuts. The rules are checked inside one `BEGIN IMMEDIATE`
//! transaction so a refusal names the rule; the unique indexes of migration 0044 are the backstop.

use ot_api::domain::{
    ActionShortcut, MAX_ACTIONS_PER_REPOSITORY, NewProjectAction, ProjectAction, ProjectActionId,
    ProjectActionPatch, RepositoryId, UnixMillis, clean_action_command, clean_action_name,
};

use crate::error::ProjectActionRefusal;
use crate::events::{Change, record_change};
use crate::{Store, StoreError};

struct ActionRow {
    id: String,
    repository_id: String,
    name: String,
    command: String,
    shortcut: Option<String>,
    sort_order: i64,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<ActionRow> for ProjectAction {
    type Error = StoreError;

    fn try_from(row: ActionRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
            name: row.name,
            command: row.command,
            shortcut: row
                .shortcut
                .as_deref()
                .map(ActionShortcut::from_stored)
                .transpose()
                .map_err(StoreError::corrupt)?,
            sort_order: row.sort_order,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

fn invalid(err: impl std::fmt::Display) -> StoreError {
    StoreError::Invalid(err.to_string())
}

async fn list_in(
    conn: &mut sqlx::SqliteConnection,
    repository: &str,
) -> Result<Vec<ProjectAction>, StoreError> {
    sqlx::query_as!(
        ActionRow,
        r#"SELECT id AS "id!", repository_id AS "repository_id!", name AS "name!",
                  command AS "command!", shortcut AS "shortcut?", sort_order AS "sort_order!",
                  created_at AS "created_at!", updated_at AS "updated_at!"
           FROM project_actions WHERE repository_id = ?1 ORDER BY sort_order, id"#,
        repository,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(ProjectAction::try_from)
    .collect()
}

/// Refuse a name or shortcut another action of the repository already has.
async fn check_unique(
    conn: &mut sqlx::SqliteConnection,
    repository: &str,
    except: Option<&str>,
    name: &str,
    shortcut: Option<&str>,
) -> Result<(), StoreError> {
    let except = except.unwrap_or_default();
    let name_taken = sqlx::query_scalar!(
        r#"SELECT id AS "id!" FROM project_actions
           WHERE repository_id = ?1 AND lower(name) = lower(?2) AND id != ?3"#,
        repository,
        name,
        except,
    )
    .fetch_optional(&mut *conn)
    .await?;
    if name_taken.is_some() {
        return Err(ProjectActionRefusal::NameTaken {
            name: name.to_owned(),
        }
        .into());
    }
    if let Some(shortcut) = shortcut {
        let holder = sqlx::query_scalar!(
            r#"SELECT name AS "name!" FROM project_actions
               WHERE repository_id = ?1 AND shortcut = ?2 AND id != ?3"#,
            repository,
            shortcut,
            except,
        )
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(action) = holder {
            return Err(ProjectActionRefusal::ShortcutTaken {
                shortcut: shortcut.to_owned(),
                action,
            }
            .into());
        }
    }
    Ok(())
}

impl Store {
    /// A repository's actions in order (`sort_order`). Empty for an unknown repository.
    pub async fn list_project_actions(
        &self,
        repository: RepositoryId,
    ) -> Result<Vec<ProjectAction>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        list_in(&mut conn, &repository.to_string()).await
    }

    /// One action. `NotFound` when there is none.
    pub async fn get_project_action(
        &self,
        id: ProjectActionId,
    ) -> Result<ProjectAction, StoreError> {
        let key = id.to_string();
        let row = sqlx::query_as!(
            ActionRow,
            r#"SELECT id AS "id!", repository_id AS "repository_id!", name AS "name!",
                      command AS "command!", shortcut AS "shortcut?", sort_order AS "sort_order!",
                      created_at AS "created_at!", updated_at AS "updated_at!"
               FROM project_actions WHERE id = ?1"#,
            key,
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound("project action"))?;
        ProjectAction::try_from(row)
    }

    /// Add an action after the repository's last one. The name is trimmed. `Invalid` for a blank
    /// or over-long name or a blank command; `NotFound` for an unknown repository; refused as a
    /// [`ProjectActionRefusal`] when the repository already has 50, or the name or shortcut is
    /// taken.
    pub async fn create_project_action(
        &self,
        new: NewProjectAction,
    ) -> Result<ProjectAction, StoreError> {
        let name = clean_action_name(&new.name).map_err(invalid)?;
        let command = clean_action_command(&new.command).map_err(invalid)?;
        let shortcut = new.shortcut.as_ref().map(ToString::to_string);
        let repository = new.repository_id.to_string();
        let id = ProjectActionId::new_v7().to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let found = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM repositories WHERE id = ?1"#,
            repository,
        )
        .fetch_one(&mut *tx)
        .await?;
        if found == 0 {
            return Err(StoreError::NotFound("repository"));
        }
        let held = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM project_actions WHERE repository_id = ?1"#,
            repository,
        )
        .fetch_one(&mut *tx)
        .await?;
        if usize::try_from(held).map_err(StoreError::corrupt)? >= MAX_ACTIONS_PER_REPOSITORY {
            return Err(ProjectActionRefusal::CapReached {
                max: MAX_ACTIONS_PER_REPOSITORY,
            }
            .into());
        }
        check_unique(&mut tx, &repository, None, name, shortcut.as_deref()).await?;
        let row = sqlx::query_as!(
            ActionRow,
            r#"INSERT INTO project_actions
                   (id, repository_id, name, command, shortcut, sort_order, created_at, updated_at)
               VALUES (?1, ?2, ?3, ?4, ?5,
                       (SELECT COALESCE(MAX(sort_order), -1) + 1 FROM project_actions
                        WHERE repository_id = ?2), ?6, ?6)
               RETURNING id AS "id!", repository_id AS "repository_id!", name AS "name!",
                         command AS "command!", shortcut AS "shortcut?", sort_order AS "sort_order!",
                         created_at AS "created_at!", updated_at AS "updated_at!""#,
            id,
            repository,
            name,
            command,
            shortcut,
            now,
        )
        .fetch_one(&mut *tx)
        .await?;
        let event = record_change(
            &mut tx,
            Change::ProjectActionsChanged(new.repository_id),
            UnixMillis(now),
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([event]);
        ProjectAction::try_from(row)
    }

    /// Change an action's name, command or shortcut; what the patch leaves out stays. The same
    /// checks as [`create_project_action`](Self::create_project_action), except the cap.
    /// `NotFound` for an unknown action.
    pub async fn update_project_action(
        &self,
        id: ProjectActionId,
        patch: ProjectActionPatch,
    ) -> Result<ProjectAction, StoreError> {
        let name = patch
            .name
            .as_deref()
            .map(clean_action_name)
            .transpose()
            .map_err(invalid)?;
        let command = patch
            .command
            .as_deref()
            .map(clean_action_command)
            .transpose()
            .map_err(invalid)?;
        let (set_shortcut, shortcut) = patch.shortcut.into_parts();
        let shortcut = shortcut.as_ref().map(ToString::to_string);
        let key = id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let current = sqlx::query!(
            r#"SELECT repository_id AS "repository_id!", name AS "name!", shortcut
               FROM project_actions WHERE id = ?1"#,
            key,
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("project action"))?;
        let new_shortcut = if set_shortcut {
            shortcut.as_deref()
        } else {
            current.shortcut.as_deref()
        };
        check_unique(
            &mut tx,
            &current.repository_id,
            Some(&key),
            name.unwrap_or(&current.name),
            new_shortcut,
        )
        .await?;
        let row = sqlx::query_as!(
            ActionRow,
            r#"UPDATE project_actions
               SET name = COALESCE(?2, name), command = COALESCE(?3, command),
                   shortcut = CASE WHEN ?4 THEN ?5 ELSE shortcut END, updated_at = ?6
               WHERE id = ?1
               RETURNING id AS "id!", repository_id AS "repository_id!", name AS "name!",
                         command AS "command!", shortcut AS "shortcut?", sort_order AS "sort_order!",
                         created_at AS "created_at!", updated_at AS "updated_at!""#,
            key,
            name,
            command,
            set_shortcut,
            shortcut,
            now,
        )
        .fetch_one(&mut *tx)
        .await?;
        let repository = current.repository_id.parse().map_err(StoreError::corrupt)?;
        let event = record_change(
            &mut tx,
            Change::ProjectActionsChanged(repository),
            UnixMillis(now),
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([event]);
        ProjectAction::try_from(row)
    }

    /// Delete an action. The others keep their `sort_order` (a gap is fine). `NotFound` for an
    /// unknown action.
    pub async fn delete_project_action(&self, id: ProjectActionId) -> Result<(), StoreError> {
        let key = id.to_string();
        let mut tx = self.begin().await?;
        let repository = sqlx::query_scalar!(
            r#"DELETE FROM project_actions WHERE id = ?1 RETURNING repository_id AS "repository_id!""#,
            key,
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("project action"))?;
        let event = record_change(
            &mut tx,
            Change::ProjectActionsChanged(repository.parse().map_err(StoreError::corrupt)?),
            UnixMillis::now(),
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(())
    }

    /// Put a repository's actions in the order of `ids`: `sort_order` becomes 0, 1, 2, … in that
    /// order. Unknown (or other repositories') and repeated ids are skipped, and actions left out
    /// follow in their existing order, so a client with a stale list cannot lose one. Returns the
    /// actions in their new order.
    pub async fn reorder_project_actions(
        &self,
        repository: RepositoryId,
        ids: &[ProjectActionId],
    ) -> Result<Vec<ProjectAction>, StoreError> {
        let repository = repository.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let mut actions = list_in(&mut tx, &repository).await?;
        let mut ordered = Vec::with_capacity(actions.len());
        for id in ids {
            if let Some(at) = actions.iter().position(|action| action.id == *id) {
                ordered.push(actions.remove(at));
            }
        }
        ordered.append(&mut actions);
        // `sort_order` is unique per repository and SQLite checks it row by row, so park every row
        // on a free negative value before writing the final ones.
        sqlx::query!(
            "UPDATE project_actions SET sort_order = -sort_order - 1 WHERE repository_id = ?1",
            repository,
        )
        .execute(&mut *tx)
        .await?;
        for (position, action) in (0_i64..).zip(&mut ordered) {
            let key = action.id.to_string();
            let changed = action.sort_order != position;
            sqlx::query!(
                "UPDATE project_actions
                 SET sort_order = ?2, updated_at = CASE WHEN ?3 THEN ?4 ELSE updated_at END
                 WHERE id = ?1",
                key,
                position,
                changed,
                now,
            )
            .execute(&mut *tx)
            .await?;
            if changed {
                action.sort_order = position;
                action.updated_at = UnixMillis(now);
            }
        }
        let moved = ordered.iter().any(|action| action.updated_at.0 == now);
        let event = if moved {
            Some(
                record_change(
                    &mut tx,
                    Change::ProjectActionsChanged(repository.parse().map_err(StoreError::corrupt)?),
                    UnixMillis(now),
                )
                .await?,
            )
        } else {
            None
        };
        tx.commit().await?;
        self.publish_changes(event);
        Ok(ordered)
    }
}
