//! The `projects`, `project_repositories` and `project_avatars` tables (ADR-25).

use std::collections::HashMap;

use ot_api::domain::{
    AvatarMime, ChatId, MAX_AVATAR_BYTES, MAX_COMMIT_INSTRUCTIONS, MAX_TITLE_STYLE, NewProject,
    Project, ProjectId, ProjectPatch, RepositoryId, UnixMillis, project_color_for,
};
use ot_api::{PlanActivity, ProjectSummary};
use sqlx::SqliteConnection;

use crate::events::{Change, record_change};
use crate::project_folders::insert_repository_link;
use crate::{Refusal, Store, StoreError};

/// A project's avatar image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectAvatar {
    pub mime: AvatarMime,
    pub bytes: Vec<u8>,
    /// The project's `avatar_version` these bytes belong to.
    pub version: u32,
}

/// A `projects` row plus its plan count, before the domain types check it.
struct ProjectRow {
    id: String,
    name: String,
    description: Option<String>,
    abbreviation: Option<String>,
    color: String,
    /// NULL when the project has no avatar row.
    avatar_version: Option<i64>,
    title_style: Option<String>,
    commit_instructions: Option<String>,
    created_at: i64,
    updated_at: i64,
    pinned_at: Option<i64>,
    archived_at: Option<i64>,
    plan_count: i64,
    open_count: i64,
    running_count: i64,
    blocked_count: i64,
    last_activity_at: i64,
}

impl ProjectRow {
    fn into_summary(self, repository_ids: Vec<RepositoryId>) -> Result<ProjectSummary, StoreError> {
        let plan_count = u32::try_from(self.plan_count).map_err(StoreError::corrupt)?;
        let activity = PlanActivity {
            open: u32::try_from(self.open_count).map_err(StoreError::corrupt)?,
            running: u32::try_from(self.running_count).map_err(StoreError::corrupt)?,
            blocked: u32::try_from(self.blocked_count).map_err(StoreError::corrupt)?,
            last_activity_at: Some(UnixMillis(self.last_activity_at)),
        };
        Ok(ProjectSummary {
            project: Project {
                id: self.id.parse().map_err(StoreError::corrupt)?,
                name: self.name,
                description: self.description,
                abbreviation: self
                    .abbreviation
                    .map(|text| text.parse())
                    .transpose()
                    .map_err(StoreError::corrupt)?,
                color: self.color.parse().map_err(StoreError::corrupt)?,
                avatar_version: self
                    .avatar_version
                    .map(u32::try_from)
                    .transpose()
                    .map_err(StoreError::corrupt)?,
                title_style: self.title_style,
                commit_instructions: self.commit_instructions,
                created_at: UnixMillis(self.created_at),
                updated_at: UnixMillis(self.updated_at),
                pinned_at: self.pinned_at.map(UnixMillis),
                archived_at: self.archived_at.map(UnixMillis),
            },
            repository_ids,
            plan_count,
            activity,
        })
    }
}

/// A title style trimmed; `None` when it is blank, so a blank one clears the style.
fn clean_title_style(style: &str) -> Result<Option<String>, StoreError> {
    let style = style.trim();
    if style.chars().count() > MAX_TITLE_STYLE {
        return Err(StoreError::Invalid(format!(
            "a title style is at most {MAX_TITLE_STYLE} characters"
        )));
    }
    Ok((!style.is_empty()).then(|| style.to_owned()))
}

/// Commit and pull request instructions trimmed; `None` when blank, so a blank one clears them.
fn clean_commit_instructions(text: &str) -> Result<Option<String>, StoreError> {
    let text = text.trim();
    if text.chars().count() > MAX_COMMIT_INSTRUCTIONS {
        return Err(StoreError::Invalid(format!(
            "commit instructions are at most {MAX_COMMIT_INSTRUCTIONS} characters"
        )));
    }
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

fn clean_name(name: &str) -> Result<&str, StoreError> {
    let name = name.trim();
    if name.is_empty() {
        Err(StoreError::Invalid("a project needs a name".to_owned()))
    } else {
        Ok(name)
    }
}

async fn repository_ids_in(
    conn: &mut SqliteConnection,
    project_id: &str,
) -> Result<Vec<RepositoryId>, StoreError> {
    sqlx::query_scalar!(
        r#"SELECT pr.repository_id AS "repository_id!"
           FROM project_repositories pr JOIN repositories r ON r.id = pr.repository_id
           WHERE pr.project_id = ?1
           ORDER BY r.name COLLATE NOCASE, r.id"#,
        project_id,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|id| id.parse().map_err(StoreError::corrupt))
    .collect()
}

pub(crate) async fn get_project_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<ProjectSummary>, StoreError> {
    let Some(row) = sqlx::query_as!(
        ProjectRow,
        r#"SELECT p.id AS "id!", p.name AS "name!", p.description, p.abbreviation, p.title_style, p.commit_instructions,
                  p.color AS "color!", CASE WHEN EXISTS (SELECT 1 FROM project_avatars WHERE project_id = p.id)
                       THEN p.avatar_version END AS "avatar_version?: i64",
                  p.created_at AS "created_at!", p.updated_at AS "updated_at!",
                  p.pinned_at, p.archived_at,
                  (SELECT count(*) FROM plans WHERE project_id = p.id) AS "plan_count!: i64",
                  (SELECT count(*) FROM plans WHERE project_id = p.id
                     AND status IN ('PENDING', 'QUEUED', 'IN_PROGRESS', 'BLOCKED')) AS "open_count!: i64",
                  (SELECT count(*) FROM plans WHERE project_id = p.id
                     AND status = 'IN_PROGRESS') AS "running_count!: i64",
                  (SELECT count(*) FROM plans WHERE project_id = p.id
                     AND status = 'BLOCKED') AS "blocked_count!: i64",
                  max(p.updated_at, coalesce((SELECT max(updated_at) FROM plans WHERE project_id = p.id), 0))
                     AS "last_activity_at!: i64"
           FROM projects p WHERE p.id = ?1"#,
        id,
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let repository_ids = repository_ids_in(conn, id).await?;
    row.into_summary(repository_ids).map(Some)
}

pub(crate) async fn require_project(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<(), StoreError> {
    let found = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!: i64" FROM projects WHERE id = ?1"#,
        id
    )
    .fetch_one(conn)
    .await?;
    if found == 0 {
        Err(StoreError::NotFound("project"))
    } else {
        Ok(())
    }
}

/// The project a repository follows for everything set per project (its settings, title style and
/// commit instructions): the first by name that holds it, `None` when no project does. The one
/// place this rule lives (OT plan 01a2bf4f).
pub(crate) async fn project_followed_by(
    conn: &mut SqliteConnection,
    repository_id: &str,
) -> Result<Option<String>, StoreError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT p.id AS "id!"
           FROM project_repositories pr JOIN projects p ON p.id = pr.project_id
           WHERE pr.repository_id = ?1
           ORDER BY p.name COLLATE NOCASE, p.id LIMIT 1"#,
        repository_id,
    )
    .fetch_optional(conn)
    .await?)
}

/// The repository a chat follows for its settings: that of its first checkout.
pub(crate) async fn repository_of_chat(
    conn: &mut SqliteConnection,
    chat_id: ChatId,
) -> Result<Option<String>, StoreError> {
    let chat = chat_id.to_string();
    Ok(sqlx::query_scalar!(
        r#"SELECT k.repository_id AS "repository_id!"
           FROM chats c JOIN repository_checkouts k ON k.id = json_extract(c.targets, '$[0]')
           WHERE c.id = ?1"#,
        chat,
    )
    .fetch_optional(conn)
    .await?)
}

/// The project a chat follows: that of the repository of its first checkout.
async fn project_followed_by_chat(
    conn: &mut SqliteConnection,
    chat_id: ChatId,
) -> Result<Option<String>, StoreError> {
    match repository_of_chat(conn, chat_id).await? {
        Some(repository) => project_followed_by(conn, &repository).await,
        None => Ok(None),
    }
}

async fn commit_instructions_in(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<Option<String>, StoreError> {
    Ok(sqlx::query_scalar!(
        "SELECT commit_instructions FROM projects WHERE id = ?1",
        project
    )
    .fetch_optional(conn)
    .await?
    .flatten())
}

impl Store {
    /// The repositories that follow `project_id` ([`Self::project_of_repository`]), by name:
    /// those its settings reach. One it holds that follows another project is left out.
    pub async fn repositories_following(
        &self,
        project_id: ProjectId,
    ) -> Result<Vec<RepositoryId>, StoreError> {
        let project = project_id.to_string();
        let mut conn = self.pool.acquire().await?;
        require_project(&mut conn, &project).await?;
        let mut following = Vec::new();
        for id in repository_ids_in(&mut conn, &project).await? {
            if project_followed_by(&mut conn, &id.to_string())
                .await?
                .as_ref()
                == Some(&project)
            {
                following.push(id);
            }
        }
        Ok(following)
    }

    /// The project whose settings, title style and commit instructions a repository follows: the
    /// first by name (ignoring case, then by id) that holds it.
    pub async fn project_of_repository(
        &self,
        repository_id: RepositoryId,
    ) -> Result<Option<ProjectId>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        project_followed_by(&mut conn, &repository_id.to_string())
            .await?
            .map(|id| id.parse().map_err(StoreError::corrupt))
            .transpose()
    }

    /// Create a project. Without a colour it gets [`project_color_for`] its id, so the same id
    /// always has the same colour (the v1 importer relies on it).
    pub async fn create_project(&self, new: NewProject) -> Result<ProjectSummary, StoreError> {
        let name = clean_name(&new.name)?.to_owned();
        let id = new.id.unwrap_or_else(ProjectId::new_v7);
        let id_text = id.to_string();
        let color = new
            .color
            .unwrap_or_else(|| project_color_for(&id_text))
            .to_string();
        let abbreviation = new.abbreviation.map(|a| a.to_string());
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO projects (id, name, description, abbreviation, color, created_at,
                                   updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            id_text,
            name,
            new.description,
            abbreviation,
            color,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        let event = record_change(&mut tx, Change::ProjectChanged(id), now).await?;
        let summary = get_project_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("project"))?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(summary)
    }

    pub async fn get_project(&self, id: ProjectId) -> Result<Option<ProjectSummary>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        get_project_in(&mut conn, &id.to_string()).await
    }

    /// Every project with its repositories and plan count: pinned ones first, each part by name
    /// (case-insensitive). Archived ones only when `include_archived`.
    pub async fn list_projects(
        &self,
        include_archived: bool,
    ) -> Result<Vec<ProjectSummary>, StoreError> {
        // One snapshot for the three reads.
        let mut tx = self.pool.begin().await?;
        let rows = sqlx::query_as!(
            ProjectRow,
            r#"SELECT p.id AS "id!", p.name AS "name!", p.description, p.abbreviation, p.title_style, p.commit_instructions,
                      p.color AS "color!", CASE WHEN EXISTS (SELECT 1 FROM project_avatars WHERE project_id = p.id)
                       THEN p.avatar_version END AS "avatar_version?: i64",
                      p.created_at AS "created_at!", p.updated_at AS "updated_at!",
                  p.pinned_at, p.archived_at,
                      (SELECT count(*) FROM plans WHERE project_id = p.id) AS "plan_count!: i64",
                  (SELECT count(*) FROM plans WHERE project_id = p.id
                     AND status IN ('PENDING', 'QUEUED', 'IN_PROGRESS', 'BLOCKED')) AS "open_count!: i64",
                  (SELECT count(*) FROM plans WHERE project_id = p.id
                     AND status = 'IN_PROGRESS') AS "running_count!: i64",
                  (SELECT count(*) FROM plans WHERE project_id = p.id
                     AND status = 'BLOCKED') AS "blocked_count!: i64",
                  max(p.updated_at, coalesce((SELECT max(updated_at) FROM plans WHERE project_id = p.id), 0))
                     AS "last_activity_at!: i64"
               FROM projects p
               WHERE ?1 OR p.archived_at IS NULL
               ORDER BY p.pinned_at IS NULL, p.name COLLATE NOCASE, p.id"#,
            include_archived,
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut links: HashMap<String, Vec<RepositoryId>> = HashMap::new();
        for link in sqlx::query!(
            r#"SELECT pr.project_id AS "project_id!", pr.repository_id AS "repository_id!"
               FROM project_repositories pr JOIN repositories r ON r.id = pr.repository_id
               ORDER BY r.name COLLATE NOCASE, r.id"#,
        )
        .fetch_all(&mut *tx)
        .await?
        {
            let repository_id = link.repository_id.parse().map_err(StoreError::corrupt)?;
            links
                .entry(link.project_id)
                .or_default()
                .push(repository_id);
        }
        tx.commit().await?;
        rows.into_iter()
            .map(|row| {
                let ids = links.remove(&row.id).unwrap_or_default();
                row.into_summary(ids)
            })
            .collect()
    }

    /// Put a project first wherever one is picked. Pinning a pinned one changes nothing (it keeps
    /// its first `pinned_at`).
    pub async fn pin_project(&self, id: ProjectId) -> Result<ProjectSummary, StoreError> {
        self.set_pinned(id, true).await
    }

    /// Unpin a project. Unpinning one that is not pinned changes nothing.
    pub async fn unpin_project(&self, id: ProjectId) -> Result<ProjectSummary, StoreError> {
        self.set_pinned(id, false).await
    }

    /// Hide a project from lists and pickers, keeping everything it holds: its plans, settings,
    /// context, folders and repositories, and its automations keep firing. Archiving an archived
    /// one changes nothing (it keeps its first `archived_at`).
    pub async fn archive_project(&self, id: ProjectId) -> Result<ProjectSummary, StoreError> {
        self.set_project_archived(id, true).await
    }

    /// Bring an archived project back, pinned if it was. Unarchiving an active one changes nothing.
    pub async fn unarchive_project(&self, id: ProjectId) -> Result<ProjectSummary, StoreError> {
        self.set_project_archived(id, false).await
    }

    /// `updated_at` stays: a pin says nothing about when the project last changed.
    async fn set_pinned(&self, id: ProjectId, pinned: bool) -> Result<ProjectSummary, StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let mut current = get_project_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("project"))?;
        if current.project.pinned_at.is_some() == pinned {
            return Ok(current);
        }
        current.project.pinned_at = pinned.then_some(now);
        let pinned_at = pinned.then_some(now.0);
        sqlx::query!(
            "UPDATE projects SET pinned_at = ?2 WHERE id = ?1",
            id_text,
            pinned_at,
        )
        .execute(&mut *tx)
        .await?;
        let event = record_change(&mut tx, Change::ProjectChanged(id), now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(current)
    }

    async fn set_project_archived(
        &self,
        id: ProjectId,
        archived: bool,
    ) -> Result<ProjectSummary, StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let current = get_project_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("project"))?;
        if current.project.archived_at.is_some() == archived {
            return Ok(current);
        }
        let archived_at = archived.then_some(now.0);
        sqlx::query!(
            "UPDATE projects SET archived_at = ?2, updated_at = ?3 WHERE id = ?1",
            id_text,
            archived_at,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        let summary = get_project_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("project"))?;
        let event = record_change(&mut tx, Change::ProjectChanged(id), now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(summary)
    }

    /// Apply a patch. Clearing the abbreviation un-pins it, so it is derived from the name again.
    pub async fn update_project(
        &self,
        id: ProjectId,
        patch: ProjectPatch,
    ) -> Result<ProjectSummary, StoreError> {
        let name = patch
            .name
            .as_deref()
            .map(clean_name)
            .transpose()?
            .map(str::to_owned);
        let (set_description, description) = patch.description.into_parts();
        let (set_abbreviation, abbreviation) = patch.abbreviation.into_parts();
        let abbreviation = abbreviation.map(|a| a.to_string());
        let color = patch.color.map(|c| c.to_string());
        let (set_title_style, title_style) = patch.title_style.into_parts();
        let title_style = title_style
            .map(|style| clean_title_style(&style))
            .transpose()?
            .flatten();
        let (set_commit_instructions, commit_instructions) = patch.commit_instructions.into_parts();
        let commit_instructions = commit_instructions
            .map(|text| clean_commit_instructions(&text))
            .transpose()?
            .flatten();
        let id_text = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let done = sqlx::query!(
            "UPDATE projects SET
                 name = coalesce(?2, name),
                 description = CASE WHEN ?3 THEN ?4 ELSE description END,
                 abbreviation = CASE WHEN ?5 THEN ?6 ELSE abbreviation END,
                 color = coalesce(?7, color),
                 title_style = CASE WHEN ?9 THEN ?10 ELSE title_style END,
                 commit_instructions = CASE WHEN ?11 THEN ?12 ELSE commit_instructions END,
                 updated_at = ?8
             WHERE id = ?1",
            id_text,
            name,
            set_description,
            description,
            set_abbreviation,
            abbreviation,
            color,
            now.0,
            set_title_style,
            title_style,
            set_commit_instructions,
            commit_instructions,
        )
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("project"));
        }
        let event = record_change(&mut tx, Change::ProjectChanged(id), now).await?;
        let summary = get_project_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("project"))?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(summary)
    }

    /// The title style that applies to a chat's generated titles: the style of the project
    /// the repository of the chat's first checkout follows, if it has one. `None` when
    /// the chat is in no project, or its project has no style of its own.
    pub async fn chat_title_style(&self, chat_id: ChatId) -> Result<Option<String>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let Some(project) = project_followed_by_chat(&mut conn, chat_id).await? else {
            return Ok(None);
        };
        Ok(
            sqlx::query_scalar!("SELECT title_style FROM projects WHERE id = ?1", project)
                .fetch_optional(&mut *conn)
                .await?
                .flatten(),
        )
    }

    /// The commit and pull request instructions of the project a repository follows; `None` when it
    /// is in no project, or its project has none of its own.
    pub async fn repository_commit_instructions(
        &self,
        repository_id: RepositoryId,
    ) -> Result<Option<String>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        match project_followed_by(&mut conn, &repository_id.to_string()).await? {
            Some(project) => commit_instructions_in(&mut conn, &project).await,
            None => Ok(None),
        }
    }

    /// The commit and pull request instructions of the project the repository of the chat's first
    /// checkout follows. `None` when the chat is in no project, or its
    /// project has none of its own.
    pub async fn chat_commit_instructions(
        &self,
        chat_id: ChatId,
    ) -> Result<Option<String>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        match project_followed_by_chat(&mut conn, chat_id).await? {
            Some(project) => commit_instructions_in(&mut conn, &project).await,
            None => Ok(None),
        }
    }

    /// Delete a project. Its plans keep everything but the link to it (`SET NULL`); its
    /// repository links, avatar and context items go with it. The repositories themselves are untouched.
    pub async fn delete_project(&self, id: ProjectId) -> Result<(), StoreError> {
        let id_text = id.to_string();
        let mut tx = self.begin().await?;
        let done = sqlx::query!("DELETE FROM projects WHERE id = ?1", id_text)
            .execute(&mut *tx)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("project"));
        }
        let event = record_change(&mut tx, Change::ProjectDeleted(id), UnixMillis::now()).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        // Its context items leave the search index.
        self.wake_search();
        Ok(())
    }

    /// Add a repository to a project. Linking twice is a no-op.
    pub async fn link_repository(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> Result<ProjectSummary, StoreError> {
        let project = project_id.to_string();
        let repository = repository_id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        require_project(&mut tx, &project).await?;
        let exists = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM repositories WHERE id = ?1"#,
            repository,
        )
        .fetch_one(&mut *tx)
        .await?;
        if exists == 0 {
            return Err(StoreError::NotFound("repository"));
        }
        let changed = insert_repository_link(&mut tx, &project, &repository, true, now).await?;
        let mut events = Vec::new();
        if changed {
            sqlx::query!(
                "UPDATE projects SET updated_at = ?2 WHERE id = ?1",
                project,
                now.0
            )
            .execute(&mut *tx)
            .await?;
            events.push(record_change(&mut tx, Change::ProjectChanged(project_id), now).await?);
        }
        let summary = get_project_in(&mut tx, &project)
            .await?
            .ok_or(StoreError::NotFound("project"))?;
        tx.commit().await?;
        self.publish_changes(events);
        Ok(summary)
    }

    /// Remove a repository from a project. Not being linked is a no-op. Refused
    /// ([`Refusal::RepositoryInUse`]) while one of the project's plans has the repository as its
    /// `repository_id`, because the plan's repository must stay one of its project's, or has an
    /// active loop running in it ([`plans_in_repository_in`]).
    pub async fn unlink_repository(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> Result<ProjectSummary, StoreError> {
        let project = project_id.to_string();
        let repository = repository_id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        require_project(&mut tx, &project).await?;
        let linked = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM project_repositories
               WHERE project_id = ?1 AND repository_id = ?2"#,
            project,
            repository,
        )
        .fetch_one(&mut *tx)
        .await?;
        let mut events = Vec::new();
        if linked > 0 {
            let plans = plans_in_repository_in(&mut tx, &project, &repository).await?;
            if plans > 0 {
                return Err(Refusal::RepositoryInUse {
                    project_id,
                    repository_id,
                    plans: u32::try_from(plans).map_err(StoreError::corrupt)?,
                }
                .into());
            }
            sqlx::query!(
                "DELETE FROM project_repositories WHERE project_id = ?1 AND repository_id = ?2",
                project,
                repository,
            )
            .execute(&mut *tx)
            .await?;
            // A folder no longer holds what the user took out of the project.
            sqlx::query!(
                "DELETE FROM project_folder_repositories
                 WHERE repository_id = ?2
                   AND folder_id IN (SELECT id FROM project_folders WHERE project_id = ?1)",
                project,
                repository,
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query!(
                "UPDATE projects SET updated_at = ?2 WHERE id = ?1",
                project,
                now.0
            )
            .execute(&mut *tx)
            .await?;
            events.push(record_change(&mut tx, Change::ProjectChanged(project_id), now).await?);
        }
        let summary = get_project_in(&mut tx, &project)
            .await?
            .ok_or(StoreError::NotFound("project"))?;
        tx.commit().await?;
        self.publish_changes(events);
        Ok(summary)
    }

    /// Set a project's avatar and bump its `avatar_version`; returns the new version. `mime` must
    /// be `image/png`, `image/jpeg` or `image/webp`, and the image 1 byte to 512 KB. The daemon
    /// only validates; clients downscale first.
    pub async fn set_avatar(
        &self,
        id: ProjectId,
        mime: &str,
        bytes: &[u8],
    ) -> Result<u32, StoreError> {
        let mime: AvatarMime = mime
            .parse()
            .map_err(|_| Refusal::AvatarType(mime.to_owned()))?;
        if bytes.is_empty() {
            return Err(Refusal::AvatarEmpty.into());
        }
        if bytes.len() > MAX_AVATAR_BYTES {
            return Err(Refusal::AvatarTooLarge {
                len: bytes.len(),
                max: MAX_AVATAR_BYTES,
            }
            .into());
        }
        let id_text = id.to_string();
        let mime = mime.as_str();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let version = sqlx::query_scalar!(
            r#"UPDATE projects SET avatar_version = avatar_version + 1, updated_at = ?2
               WHERE id = ?1 RETURNING avatar_version AS "avatar_version!""#,
            id_text,
            now.0,
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("project"))?;
        sqlx::query!(
            "INSERT INTO project_avatars (project_id, mime, bytes, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (project_id) DO UPDATE SET
                 mime = excluded.mime, bytes = excluded.bytes, updated_at = excluded.updated_at",
            id_text,
            mime,
            bytes,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        let event = record_change(&mut tx, Change::ProjectAvatarChanged(id), now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        u32::try_from(version).map_err(StoreError::corrupt)
    }

    /// Remove a project's avatar (none set is a no-op). The stored counter still moves, so a
    /// later image gets a version no client has cached.
    pub async fn clear_avatar(&self, id: ProjectId) -> Result<(), StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        require_project(&mut tx, &id_text).await?;
        let removed = sqlx::query!("DELETE FROM project_avatars WHERE project_id = ?1", id_text)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let mut events = Vec::new();
        if removed > 0 {
            sqlx::query!(
                "UPDATE projects SET avatar_version = avatar_version + 1, updated_at = ?2
                 WHERE id = ?1",
                id_text,
                now.0,
            )
            .execute(&mut *tx)
            .await?;
            events.push(record_change(&mut tx, Change::ProjectAvatarChanged(id), now).await?);
        }
        tx.commit().await?;
        self.publish_changes(events);
        Ok(())
    }

    /// A project's avatar, or `None` when it has none. An unknown project is `NotFound`.
    pub async fn get_avatar(&self, id: ProjectId) -> Result<Option<ProjectAvatar>, StoreError> {
        let id_text = id.to_string();
        let row = sqlx::query!(
            r#"SELECT p.avatar_version AS "avatar_version!", a.mime AS "mime?", a.bytes AS "bytes?"
               FROM projects p LEFT JOIN project_avatars a ON a.project_id = p.id
               WHERE p.id = ?1"#,
            id_text,
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound("project"))?;
        let (Some(mime), Some(bytes)) = (row.mime, row.bytes) else {
            return Ok(None);
        };
        Ok(Some(ProjectAvatar {
            mime: mime.parse().map_err(StoreError::corrupt)?,
            bytes,
            version: u32::try_from(row.avatar_version).map_err(StoreError::corrupt)?,
        }))
    }
}

/// How many of the project's plans run in the repository, which keeps it from being unlinked
/// (ADR-25, extended by plan 01a25266): those whose own `repository_id` it is, and those without
/// one that have an active loop (running or waiting for a slot) in it, through an attempt's
/// checkout of it or because it is the project's only non-archived repository (their run target).
pub(crate) async fn plans_in_repository_in(
    conn: &mut SqliteConnection,
    project: &str,
    repository: &str,
) -> Result<i64, StoreError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!: i64" FROM plans p
           WHERE p.project_id = ?1
             AND (p.repository_id = ?2
                  OR (p.repository_id IS NULL
                      AND EXISTS (
                          SELECT 1 FROM loops l
                          WHERE l.plan_id = p.id AND l.state IN ('WAITING', 'RUNNING')
                            AND (EXISTS (SELECT 1 FROM plan_runs r
                                         JOIN repository_checkouts c ON c.id = r.checkout_id
                                         WHERE r.loop_id = l.id AND c.repository_id = ?2)
                                 OR (EXISTS (SELECT 1 FROM repositories
                                             WHERE id = ?2 AND archived_at IS NULL)
                                     AND (SELECT count(*) FROM project_repositories pr
                                          JOIN repositories rp ON rp.id = pr.repository_id
                                          WHERE pr.project_id = ?1
                                            AND rp.archived_at IS NULL) = 1)))))"#,
        project,
        repository,
    )
    .fetch_one(conn)
    .await?)
}
