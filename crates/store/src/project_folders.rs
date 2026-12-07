//! The `project_folders` and `project_folder_repositories` tables, and the link rules behind them
//! (OT plan a2a61f62, extends ADR-24). A project has at most [`PROJECT_FOLDER_CAP`] folders and
//! [`PROJECT_REPOSITORY_CAP`] linked repositories; both are checked in the transaction that
//! creates the row. A repository is held by a manual link, by folders, or both; removing a
//! folder unlinks only the repositories nothing else holds.

use ot_api::ProjectSummary;
use ot_api::domain::{
    Checkout, CheckoutId, PROJECT_FOLDER_CAP, PROJECT_REPOSITORY_CAP, ProjectFolder,
    ProjectFolderId, ProjectFolderKind, ProjectId, RepositoryId, UnixMillis, normalize_path,
};
use sqlx::SqliteConnection;

use crate::events::{Change, record_change};
use crate::projects::{get_project_in, require_project};
use crate::repositories::list_checkouts_in;
use crate::{Refusal, Store, StoreError};

struct FolderRow {
    id: String,
    project_id: String,
    path: String,
    kind: String,
    created_at: i64,
}

impl TryFrom<FolderRow> for ProjectFolder {
    type Error = StoreError;

    fn try_from(row: FolderRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            project_id: row.project_id.parse().map_err(StoreError::corrupt)?,
            path: row.path,
            kind: row.kind.parse().map_err(StoreError::corrupt)?,
            created_at: UnixMillis(row.created_at),
            missing: false,
        })
    }
}

/// Link a repository to a project, inside the caller's transaction. `manual` is whether the user
/// asked for the link (it then holds the repository whatever the folders do). Returns whether
/// anything changed: linking twice, by the same means, does not. A new link past
/// [`PROJECT_REPOSITORY_CAP`] is [`Refusal::ProjectRepositoryCap`].
pub(crate) async fn insert_repository_link(
    tx: &mut SqliteConnection,
    project: &str,
    repository: &str,
    manual: bool,
    now: UnixMillis,
) -> Result<bool, StoreError> {
    let existing = sqlx::query_scalar!(
        r#"SELECT manual AS "manual!: bool" FROM project_repositories
           WHERE project_id = ?1 AND repository_id = ?2"#,
        project,
        repository,
    )
    .fetch_optional(&mut *tx)
    .await?;
    match existing {
        Some(true) => Ok(false),
        Some(false) if !manual => Ok(false),
        Some(false) => {
            sqlx::query!(
                "UPDATE project_repositories SET manual = 1
                 WHERE project_id = ?1 AND repository_id = ?2",
                project,
                repository,
            )
            .execute(&mut *tx)
            .await?;
            Ok(true)
        }
        None => {
            let linked = sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!: i64" FROM project_repositories WHERE project_id = ?1"#,
                project,
            )
            .fetch_one(&mut *tx)
            .await?;
            if usize::try_from(linked).map_err(StoreError::corrupt)? >= PROJECT_REPOSITORY_CAP {
                return Err(Refusal::ProjectRepositoryCap {
                    max: PROJECT_REPOSITORY_CAP,
                }
                .into());
            }
            sqlx::query!(
                "INSERT INTO project_repositories (project_id, repository_id, created_at, manual)
                 VALUES (?1, ?2, ?3, ?4)",
                project,
                repository,
                now.0,
                manual,
            )
            .execute(&mut *tx)
            .await?;
            Ok(true)
        }
    }
}

async fn touch_project(
    tx: &mut SqliteConnection,
    project_id: ProjectId,
    now: UnixMillis,
) -> Result<crate::events::EntityChanged, StoreError> {
    let project = project_id.to_string();
    sqlx::query!(
        "UPDATE projects SET updated_at = ?2 WHERE id = ?1",
        project,
        now.0
    )
    .execute(&mut *tx)
    .await?;
    record_change(tx, Change::ProjectChanged(project_id), now).await
}

impl Store {
    /// Add a folder to a project. `kind` is the caller's decision (otd stores `external` for a
    /// folder that is itself a git repository, `root` otherwise). `path` is absolute and is
    /// normalized. The same path again returns the existing folder unchanged. The project's
    /// [`PROJECT_FOLDER_CAP`]th folder is the last: past it, [`Refusal::ProjectFolderCap`].
    pub async fn add_project_folder(
        &self,
        project_id: ProjectId,
        path: &str,
        kind: ProjectFolderKind,
    ) -> Result<ProjectFolder, StoreError> {
        let path = normalize_path(path)
            .map_err(|err| StoreError::Invalid(format!("a folder path: {err}")))?;
        let project = project_id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        require_project(&mut tx, &project).await?;
        let existing = sqlx::query_as!(
            FolderRow,
            "SELECT id, project_id, path, kind, created_at FROM project_folders
             WHERE project_id = ?1 AND path = ?2",
            project,
            path,
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(row) = existing {
            return row.try_into();
        }
        let held = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM project_folders WHERE project_id = ?1"#,
            project,
        )
        .fetch_one(&mut *tx)
        .await?;
        if usize::try_from(held).map_err(StoreError::corrupt)? >= PROJECT_FOLDER_CAP {
            return Err(Refusal::ProjectFolderCap {
                max: PROJECT_FOLDER_CAP,
            }
            .into());
        }
        let id = ProjectFolderId::new_v7();
        let id_text = id.to_string();
        let kind_text = kind.as_str();
        sqlx::query!(
            "INSERT INTO project_folders (id, project_id, path, kind, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            id_text,
            project,
            path,
            kind_text,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        let event = touch_project(&mut tx, project_id, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(ProjectFolder {
            id,
            project_id,
            path,
            kind,
            created_at: now,
            missing: false,
        })
    }

    /// A project's folders, oldest first. An unknown project is `NotFound`.
    pub async fn list_project_folders(
        &self,
        project_id: ProjectId,
    ) -> Result<Vec<ProjectFolder>, StoreError> {
        let project = project_id.to_string();
        let mut tx = self.pool.begin().await?;
        require_project(&mut tx, &project).await?;
        sqlx::query_as!(
            FolderRow,
            "SELECT id, project_id, path, kind, created_at FROM project_folders
             WHERE project_id = ?1 ORDER BY created_at, id",
            project,
        )
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(ProjectFolder::try_from)
        .collect()
    }

    /// Every folder of every project, oldest first: what otd scans and watches at start.
    pub async fn list_all_project_folders(&self) -> Result<Vec<ProjectFolder>, StoreError> {
        sqlx::query_as!(
            FolderRow,
            "SELECT id, project_id, path, kind, created_at FROM project_folders
             ORDER BY created_at, id",
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(ProjectFolder::try_from)
        .collect()
    }

    /// The checkouts that live in a folder and were linked to its project through it: those of the
    /// repositories linked through the folder whose path is the folder itself (an external
    /// folder) or inside it (a root's repositories and their submodules). A worktree made
    /// elsewhere is not one. By path.
    pub async fn list_folder_checkouts(
        &self,
        folder_id: ProjectFolderId,
    ) -> Result<Vec<Checkout>, StoreError> {
        let folder = folder_id.to_string();
        let mut tx = self.pool.begin().await?;
        let path = sqlx::query_scalar!("SELECT path FROM project_folders WHERE id = ?1", folder)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(StoreError::NotFound("project folder"))?;
        let repositories = sqlx::query_scalar!(
            "SELECT repository_id FROM project_folder_repositories WHERE folder_id = ?1",
            folder,
        )
        .fetch_all(&mut *tx)
        .await?;
        let inside = format!("{}/", path.trim_end_matches('/'));
        let mut found = Vec::new();
        for repository in &repositories {
            found.extend(
                list_checkouts_in(&mut tx, Some(repository), None)
                    .await?
                    .into_iter()
                    .filter(|checkout| checkout.path == path || checkout.path.starts_with(&inside)),
            );
        }
        found.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(found)
    }

    /// Link a repository to the folder's project on the folder's behalf (a repository found in a
    /// root, or an external folder's own). The repository joins the project's list if it is not
    /// there, past [`PROJECT_REPOSITORY_CAP`] refused with [`Refusal::ProjectRepositoryCap`]
    /// (nothing is linked then). Linking twice changes nothing; a manual link stays manual.
    pub async fn link_repository_via_folder(
        &self,
        folder_id: ProjectFolderId,
        repository_id: RepositoryId,
    ) -> Result<ProjectSummary, StoreError> {
        let folder = folder_id.to_string();
        let repository = repository_id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let project = sqlx::query_scalar!(
            "SELECT project_id FROM project_folders WHERE id = ?1",
            folder,
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("project folder"))?;
        let project_id: ProjectId = project.parse().map_err(StoreError::corrupt)?;
        let exists = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM repositories WHERE id = ?1"#,
            repository,
        )
        .fetch_one(&mut *tx)
        .await?;
        if exists == 0 {
            return Err(StoreError::NotFound("repository"));
        }
        let mut changed =
            insert_repository_link(&mut tx, &project, &repository, false, now).await?;
        changed |= sqlx::query!(
            "INSERT INTO project_folder_repositories (folder_id, repository_id)
             VALUES (?1, ?2) ON CONFLICT (folder_id, repository_id) DO NOTHING",
            folder,
            repository,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        let mut events = Vec::new();
        if changed {
            events.push(touch_project(&mut tx, project_id, now).await?);
        }
        let summary = get_project_in(&mut tx, &project)
            .await?
            .ok_or(StoreError::NotFound("project"))?;
        tx.commit().await?;
        self.publish_changes(events);
        Ok(summary)
    }

    /// Remove a folder from its project, and unlink the repositories nothing else holds: those
    /// not linked by hand and not linked through another folder of the project. Refused
    /// ([`Refusal::RepositoryInUse`]) while one of the project's plans runs in a repository that
    /// would be unlinked; nothing is removed then. `project_id` must own the folder, else
    /// `NotFound`. The folder on disk is untouched.
    pub async fn remove_project_folder(
        &self,
        project_id: ProjectId,
        folder_id: ProjectFolderId,
    ) -> Result<ProjectSummary, StoreError> {
        let project = project_id.to_string();
        let folder = folder_id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        require_project(&mut tx, &project).await?;
        let owned = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM project_folders WHERE id = ?1 AND project_id = ?2"#,
            folder,
            project,
        )
        .fetch_one(&mut *tx)
        .await?;
        if owned == 0 {
            return Err(StoreError::NotFound("project folder"));
        }
        let orphaned = sqlx::query_scalar!(
            r#"SELECT fr.repository_id AS "repository_id!"
               FROM project_folder_repositories fr
               JOIN project_repositories pr
                 ON pr.project_id = ?1 AND pr.repository_id = fr.repository_id
               WHERE fr.folder_id = ?2 AND pr.manual = 0
                 AND NOT EXISTS (
                     SELECT 1 FROM project_folder_repositories other
                     JOIN project_folders f ON f.id = other.folder_id
                     WHERE f.project_id = ?1 AND other.repository_id = fr.repository_id
                       AND other.folder_id <> ?2)"#,
            project,
            folder,
        )
        .fetch_all(&mut *tx)
        .await?;
        for repository in &orphaned {
            let plans = sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!: i64" FROM plans
                   WHERE project_id = ?1 AND repository_id = ?2"#,
                project,
                repository,
            )
            .fetch_one(&mut *tx)
            .await?;
            if plans > 0 {
                return Err(Refusal::RepositoryInUse {
                    project_id,
                    repository_id: repository.parse().map_err(StoreError::corrupt)?,
                    plans: u32::try_from(plans).map_err(StoreError::corrupt)?,
                }
                .into());
            }
        }
        for repository in &orphaned {
            sqlx::query!(
                "DELETE FROM project_repositories WHERE project_id = ?1 AND repository_id = ?2",
                project,
                repository,
            )
            .execute(&mut *tx)
            .await?;
        }
        // Its project_folder_repositories rows go with it (ON DELETE CASCADE).
        sqlx::query!("DELETE FROM project_folders WHERE id = ?1", folder)
            .execute(&mut *tx)
            .await?;
        let event = touch_project(&mut tx, project_id, now).await?;
        let summary = get_project_in(&mut tx, &project)
            .await?
            .ok_or(StoreError::NotFound("project"))?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(summary)
    }

    /// Mark a checkout's folder missing (`Some(since)`) or back (`None`). Marking one that is
    /// already missing keeps its first `since`. Missing is a flag for pickers to hide the
    /// checkout by; nothing is deregistered. Returns the checkout as it now is.
    pub async fn set_checkout_missing_since(
        &self,
        id: CheckoutId,
        since: Option<UnixMillis>,
    ) -> Result<Checkout, StoreError> {
        let id_text = id.to_string();
        let mut tx = self.begin().await?;
        let before = sqlx::query_scalar!(
            "SELECT missing_since FROM repository_checkouts WHERE id = ?1",
            id_text,
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("checkout"))?;
        let after = match (before, since) {
            (Some(first), Some(_)) => Some(first),
            (_, since) => since.map(|at| at.0),
        };
        let mut events = Vec::new();
        if after != before {
            sqlx::query!(
                "UPDATE repository_checkouts SET missing_since = ?2 WHERE id = ?1",
                id_text,
                after,
            )
            .execute(&mut *tx)
            .await?;
        }
        let checkout = list_checkouts_in(&mut tx, None, None)
            .await?
            .into_iter()
            .find(|checkout| checkout.id == id)
            .ok_or(StoreError::NotFound("checkout"))?;
        if after != before {
            events.push(
                record_change(
                    &mut tx,
                    Change::RepositoryChanged(checkout.repository_id),
                    UnixMillis::now(),
                )
                .await?,
            );
        }
        tx.commit().await?;
        self.publish_changes(events);
        Ok(checkout)
    }
}
