//! The `repositories` and `repository_checkouts` tables.

use ot_api::domain::{
    Checkout, CheckoutId, CheckoutKind, NewCheckout, NewRepository, Repository, RepositoryId,
    ResolvedCheckout, UnixMillis, normalize_path, normalize_remote_url,
};
use sqlx::SqliteConnection;

use crate::{Store, StoreError};

/// A `repositories` row as SQLite returns it, before the domain types check it.
struct RepositoryRow {
    id: String,
    name: String,
    remote_url: Option<String>,
    default_branch: Option<String>,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<RepositoryRow> for Repository {
    type Error = StoreError;

    fn try_from(row: RepositoryRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            name: row.name,
            remote_url: row.remote_url,
            default_branch: row.default_branch,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

/// A `repository_checkouts` row plus its derived `busy`, before the domain types check it.
pub(crate) struct CheckoutRow {
    id: String,
    repository_id: String,
    kind: String,
    path: String,
    branch: Option<String>,
    display_name: String,
    foreign_skill_injection_enabled: bool,
    busy: bool,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<CheckoutRow> for Checkout {
    type Error = StoreError;

    fn try_from(row: CheckoutRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
            kind: row.kind.parse().map_err(StoreError::corrupt)?,
            path: row.path,
            branch: row.branch,
            display_name: row.display_name,
            foreign_skill_injection_enabled: row.foreign_skill_injection_enabled,
            busy: row.busy,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

fn invalid_path(err: impl std::fmt::Display) -> StoreError {
    StoreError::Invalid(format!("a checkout path: {err}"))
}

fn blank(text: &str) -> bool {
    text.trim().is_empty()
}

fn last_folder(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

async fn get_repository_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<Repository>, StoreError> {
    sqlx::query_as!(
        RepositoryRow,
        "SELECT id, name, remote_url, default_branch, created_at, updated_at
         FROM repositories WHERE id = ?1",
        id,
    )
    .fetch_optional(conn)
    .await?
    .map(Repository::try_from)
    .transpose()
}

/// Checkouts, optionally of one repository and/or at one exact path, by path. `busy` is derived
/// here: an unsettled run points at the checkout by link or by path.
pub(crate) async fn list_checkouts_in(
    conn: &mut SqliteConnection,
    repository_id: Option<&str>,
    path: Option<&str>,
) -> Result<Vec<Checkout>, StoreError> {
    sqlx::query_as!(
        CheckoutRow,
        r#"SELECT c.id, c.repository_id, c.kind, c.path, c.branch, c.display_name,
                  c.foreign_skill_injection_enabled AS "foreign_skill_injection_enabled!: bool",
                  EXISTS (SELECT 1 FROM plan_runs r
                          WHERE r.settled_at IS NULL
                            AND (r.checkout_id = c.id OR r.checkout = c.path)) AS "busy!: bool",
                  c.created_at, c.updated_at
           FROM repository_checkouts c
           WHERE (?1 IS NULL OR c.repository_id = ?1) AND (?2 IS NULL OR c.path = ?2)
           ORDER BY c.path"#,
        repository_id,
        path,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(Checkout::try_from)
    .collect()
}

/// The checkout whose path is `path` or a folder above it; the longest such path wins, so a
/// worktree nested inside its primary checkout resolves to the worktree.
pub(crate) async fn resolve_checkout_in(
    conn: &mut SqliteConnection,
    path: &str,
) -> Result<Option<Checkout>, StoreError> {
    sqlx::query_as!(
        CheckoutRow,
        r#"SELECT c.id, c.repository_id, c.kind, c.path, c.branch, c.display_name,
                  c.foreign_skill_injection_enabled AS "foreign_skill_injection_enabled!: bool",
                  EXISTS (SELECT 1 FROM plan_runs r
                          WHERE r.settled_at IS NULL
                            AND (r.checkout_id = c.id OR r.checkout = c.path)) AS "busy!: bool",
                  c.created_at, c.updated_at
           FROM repository_checkouts c
           WHERE c.path = ?1 OR substr(?1, 1, length(c.path) + 1) = c.path || '/'
           ORDER BY length(c.path) DESC
           LIMIT 1"#,
        path,
    )
    .fetch_optional(conn)
    .await?
    .map(Checkout::try_from)
    .transpose()
}

impl Store {
    /// Register a repository. One with the same normalized remote is the same repository: it is
    /// returned (its default branch filled in if given) rather than duplicated. Without a remote
    /// every call makes a new local-only repository.
    pub async fn register_repository(&self, new: NewRepository) -> Result<Repository, StoreError> {
        if blank(&new.name) {
            return Err(StoreError::Invalid("a repository needs a name".to_owned()));
        }
        let remote =
            match new.remote_url.as_deref().filter(|url| !blank(url)) {
                Some(raw) => Some(normalize_remote_url(raw).ok_or_else(|| {
                    StoreError::Invalid(format!("{raw:?} is not a git remote URL"))
                })?),
                None => None,
            };
        let id = new.id.unwrap_or_else(RepositoryId::new_v7).to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO repositories (id, name, remote_url, default_branch, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT (remote_url) WHERE remote_url IS NOT NULL DO UPDATE SET
                 default_branch = coalesce(excluded.default_branch, default_branch),
                 updated_at = excluded.updated_at",
            id,
            new.name,
            remote,
            new.default_branch,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let row = sqlx::query_as!(
            RepositoryRow,
            "SELECT id, name, remote_url, default_branch, created_at, updated_at
             FROM repositories WHERE id = ?1 OR (?2 IS NOT NULL AND remote_url = ?2)",
            id,
            remote,
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        row.try_into()
    }

    pub async fn get_repository(&self, id: RepositoryId) -> Result<Option<Repository>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        get_repository_in(&mut conn, &id.to_string()).await
    }

    /// Every repository by name.
    pub async fn list_repositories(&self) -> Result<Vec<Repository>, StoreError> {
        sqlx::query_as!(
            RepositoryRow,
            "SELECT id, name, remote_url, default_branch, created_at, updated_at
             FROM repositories ORDER BY name, id",
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(Repository::try_from)
        .collect()
    }

    /// Register a folder as a checkout of a repository. Registering a path again updates it
    /// (branch, kind, skill injection, and the display name when one is given); a path that
    /// belongs to another repository is refused.
    pub async fn register_checkout(&self, new: NewCheckout) -> Result<Checkout, StoreError> {
        let path = normalize_path(&new.path).map_err(invalid_path)?;
        let display_name = new.display_name.filter(|name| !blank(name));
        let default_name = last_folder(&path).to_owned();
        let id = CheckoutId::new_v7().to_string();
        let repository_id = new.repository_id.to_string();
        let kind = new.kind.as_str();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let done = sqlx::query!(
            "INSERT INTO repository_checkouts
                 (id, repository_id, kind, path, branch, display_name,
                  foreign_skill_injection_enabled, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, coalesce(?6, ?7), ?8, ?9, ?9)
             ON CONFLICT (path) DO UPDATE SET
                 kind = excluded.kind,
                 branch = coalesce(excluded.branch, branch),
                 display_name = coalesce(?6, display_name),
                 foreign_skill_injection_enabled = excluded.foreign_skill_injection_enabled,
                 updated_at = excluded.updated_at
             WHERE repository_id = excluded.repository_id",
            id,
            repository_id,
            kind,
            path,
            new.branch,
            display_name,
            default_name,
            new.foreign_skill_injection_enabled,
            now,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| StoreError::or_missing(err, "repository"))?;
        if done.rows_affected() == 0 {
            return Err(StoreError::Invalid(format!(
                "{path} is already registered to another repository"
            )));
        }
        let checkout = list_checkouts_in(&mut tx, None, Some(&path))
            .await?
            .into_iter()
            .next()
            .ok_or(StoreError::NotFound("checkout"))?;
        tx.commit().await?;
        Ok(checkout)
    }

    /// Checkouts by path, optionally only one repository's.
    pub async fn list_checkouts(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> Result<Vec<Checkout>, StoreError> {
        let repository_id = repository_id.map(|id| id.to_string());
        let mut conn = self.pool.acquire().await?;
        list_checkouts_in(&mut conn, repository_id.as_deref(), None).await
    }

    /// A checkout by id.
    pub async fn get_checkout(&self, id: CheckoutId) -> Result<Option<Checkout>, StoreError> {
        let id = id.to_string();
        sqlx::query_as!(
            CheckoutRow,
            r#"SELECT c.id, c.repository_id, c.kind, c.path, c.branch, c.display_name,
                      c.foreign_skill_injection_enabled AS "foreign_skill_injection_enabled!: bool",
                      EXISTS (SELECT 1 FROM plan_runs r
                              WHERE r.settled_at IS NULL
                                AND (r.checkout_id = c.id OR r.checkout = c.path)) AS "busy!: bool",
                      c.created_at, c.updated_at
               FROM repository_checkouts c
               WHERE c.id = ?1"#,
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(Checkout::try_from)
        .transpose()
    }

    /// The checkout (and its repository) a path is inside: the registered checkout whose path is
    /// the path or contains it, the longest such path winning. `None` when no checkout does.
    pub async fn resolve_checkout(
        &self,
        path: &str,
    ) -> Result<Option<ResolvedCheckout>, StoreError> {
        let path = normalize_path(path).map_err(invalid_path)?;
        let mut conn = self.pool.acquire().await?;
        let Some(checkout) = resolve_checkout_in(&mut conn, &path).await? else {
            return Ok(None);
        };
        let repository = get_repository_in(&mut conn, &checkout.repository_id.to_string())
            .await?
            .ok_or(StoreError::NotFound("repository"))?;
        Ok(Some(ResolvedCheckout {
            checkout,
            repository,
        }))
    }

    /// Remove a checkout from the registry (its folder is untouched). A primary checkout is never
    /// removed, and neither is one an unsettled run points at (`SKIPPED_ACTIVE_RUN`, as in v1).
    /// Runs that settled there keep their path and lose the link. Returns what was removed.
    pub async fn deregister_checkout(&self, path: &str) -> Result<Checkout, StoreError> {
        let path = normalize_path(path).map_err(invalid_path)?;
        let mut tx = self.begin().await?;
        let checkout = list_checkouts_in(&mut tx, None, Some(&path))
            .await?
            .into_iter()
            .next()
            .ok_or(StoreError::NotFound("checkout"))?;
        if checkout.kind == CheckoutKind::Primary {
            return Err(StoreError::Invalid(format!(
                "{path} is a primary checkout and cannot be deregistered"
            )));
        }
        if checkout.busy {
            return Err(StoreError::Invalid(format!(
                "SKIPPED_ACTIVE_RUN: a run that has not settled is working in {path}"
            )));
        }
        let id = checkout.id.to_string();
        sqlx::query!("DELETE FROM repository_checkouts WHERE id = ?1", id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(checkout)
    }
}
