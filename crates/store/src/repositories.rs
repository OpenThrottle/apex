//! The `repositories` and `repository_checkouts` tables.

use std::path::Path;

use ot_api::domain::{
    Checkout, CheckoutId, CheckoutKind, NewCheckout, NewRepository, Repository, RepositoryId,
    RepositoryPatch, ResolvedCheckout, UnixMillis, normalize_path, normalize_remote_url,
};
use ot_api::{PlanActivity, RepositoryActivity};
use sqlx::SqliteConnection;

use crate::events::{Change, EntityChanged, record_change};
use crate::{Refusal, Store, StoreError};

/// A `repositories` row as SQLite returns it, before the domain types check it.
struct RepositoryRow {
    id: String,
    name: String,
    remote_url: Option<String>,
    default_branch: Option<String>,
    created_at: i64,
    updated_at: i64,
    archived_at: Option<i64>,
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
            archived_at: row.archived_at.map(UnixMillis),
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
    managed: bool,
    busy: bool,
    missing_since: Option<i64>,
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
            managed: row.managed,
            busy: row.busy,
            missing_since: row.missing_since.map(UnixMillis),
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
        "SELECT id, name, remote_url, default_branch, created_at, updated_at, archived_at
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
                  c.managed AS "managed!: bool",
                  EXISTS (SELECT 1 FROM plan_runs r
                          WHERE r.settled_at IS NULL
                            AND (r.checkout_id = c.id OR r.checkout = c.path)) AS "busy!: bool",
                  c.missing_since, c.created_at, c.updated_at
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

/// A checkout by id, with its derived `busy` as in [`list_checkouts_in`].
async fn get_checkout_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<Checkout>, StoreError> {
    sqlx::query_as!(
        CheckoutRow,
        r#"SELECT c.id, c.repository_id, c.kind, c.path, c.branch, c.display_name,
                      c.foreign_skill_injection_enabled AS "foreign_skill_injection_enabled!: bool",
                  c.managed AS "managed!: bool",
                      EXISTS (SELECT 1 FROM plan_runs r
                              WHERE r.settled_at IS NULL
                                AND (r.checkout_id = c.id OR r.checkout = c.path)) AS "busy!: bool",
                      c.missing_since, c.created_at, c.updated_at
               FROM repository_checkouts c
               WHERE c.id = ?1"#,
        id,
    )
    .fetch_optional(conn)
    .await?
    .map(Checkout::try_from)
    .transpose()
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
                  c.managed AS "managed!: bool",
                  EXISTS (SELECT 1 FROM plan_runs r
                          WHERE r.settled_at IS NULL
                            AND (r.checkout_id = c.id OR r.checkout = c.path)) AS "busy!: bool",
                  c.missing_since, c.created_at, c.updated_at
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

/// The upsert behind [`Store::register_repository`], inside the caller's transaction.
async fn upsert_repository_in(
    tx: &mut SqliteConnection,
    new: NewRepository,
    now_at: UnixMillis,
) -> Result<Repository, StoreError> {
    if blank(&new.name) {
        return Err(StoreError::Invalid("a repository needs a name".to_owned()));
    }
    let remote = match new.remote_url.as_deref().filter(|url| !blank(url)) {
        Some(raw) => Some(
            normalize_remote_url(raw)
                .ok_or_else(|| StoreError::Invalid(format!("{raw:?} is not a git remote URL")))?,
        ),
        None => None,
    };
    let id = new.id.unwrap_or_else(RepositoryId::new_v7).to_string();
    let now = now_at.0;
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
        "SELECT id, name, remote_url, default_branch, created_at, updated_at, archived_at
         FROM repositories WHERE id = ?1 OR (?2 IS NOT NULL AND remote_url = ?2)",
        id,
        remote,
    )
    .fetch_one(&mut *tx)
    .await?;
    Repository::try_from(row)
}

/// Why `path` cannot be a second primary checkout of `repository_id`: naming the one it has.
async fn second_primary_in(
    tx: &mut SqliteConnection,
    repository_id: &str,
    path: &str,
) -> StoreError {
    let primary = match list_checkouts_in(tx, Some(repository_id), None).await {
        Ok(checkouts) => checkouts
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary),
        Err(err) => return err,
    };
    StoreError::Invalid(match primary {
        Some(primary) => format!(
            "{path} cannot be a primary checkout: its repository's primary checkout is {}",
            primary.path
        ),
        None => format!("{path} cannot be a second primary checkout of its repository"),
    })
}

/// The upsert behind [`Store::register_checkout`], inside the caller's transaction.
async fn upsert_checkout_in(
    tx: &mut SqliteConnection,
    new: NewCheckout,
    now_at: UnixMillis,
) -> Result<Checkout, StoreError> {
    let path = normalize_path(&new.path).map_err(invalid_path)?;
    let display_name = new.display_name.filter(|name| !blank(name));
    let default_name = last_folder(&path).to_owned();
    let id = CheckoutId::new_v7().to_string();
    let repository_id = new.repository_id.to_string();
    let kind = new.kind.as_str();
    let now = now_at.0;
    let done = sqlx::query!(
        "INSERT INTO repository_checkouts
             (id, repository_id, kind, path, branch, display_name,
              foreign_skill_injection_enabled, managed, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, coalesce(?6, ?7), ?8, ?9, ?10, ?10)
         ON CONFLICT (path) DO UPDATE SET
             kind = excluded.kind,
             branch = coalesce(excluded.branch, branch),
             display_name = coalesce(?6, display_name),
             foreign_skill_injection_enabled = excluded.foreign_skill_injection_enabled,
             managed = max(managed, excluded.managed),
             missing_since = NULL,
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
        new.managed,
        now,
    )
    .execute(&mut *tx)
    .await;
    let done = match done {
        // `path` is the upsert's own conflict, so a unique violation here is the one-primary
        // index (migration 0046): the repository has a primary checkout elsewhere.
        Err(sqlx::Error::Database(db)) if db.is_unique_violation() => {
            return Err(second_primary_in(tx, &repository_id, &path).await);
        }
        done => done.map_err(|err| StoreError::or_missing(err, "repository"))?,
    };
    if done.rows_affected() == 0 {
        return Err(StoreError::Invalid(format!(
            "{path} is already registered to another repository"
        )));
    }
    list_checkouts_in(tx, None, Some(&path))
        .await?
        .into_iter()
        .next()
        .ok_or(StoreError::NotFound("checkout"))
}

/// What [`Store::set_repository_remote`] left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSet {
    /// The repository that has the remote.
    pub repository: Repository,
    /// The repository that was folded into it and archived, when another already had the remote.
    pub merged_from: Option<Repository>,
    /// The primary checkout the merge demoted to [`CheckoutKind::Clone`] (still registered, its
    /// folder untouched), when both repositories had one: a repository keeps exactly one primary.
    pub demoted_checkout: Option<Checkout>,
}

/// Before `merged`'s checkouts move to `survivor`, when both repositories have a primary
/// checkout, demote one of them to [`CheckoutKind::Clone`] so the survivor keeps exactly one.
/// The survivor's own wins, unless its folder is gone from disk and the merged one's is not. The
/// loser stays registered with its id, so runs (even an unsettled one) keep their checkout and
/// the one-primary index holds once the rows move. Returns the loser's id.
async fn demote_extra_primary_in(
    tx: &mut SqliteConnection,
    survivor: &str,
    merged: &str,
    now: i64,
) -> Result<Option<String>, StoreError> {
    let primary = |checkouts: Vec<Checkout>| {
        checkouts
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
    };
    let survivors = primary(list_checkouts_in(tx, Some(survivor), None).await?);
    let moved = primary(list_checkouts_in(tx, Some(merged), None).await?);
    let (Some(survivors), Some(moved)) = (survivors, moved) else {
        return Ok(None);
    };
    let on_disk = |checkout: &Checkout| Path::new(&checkout.path).exists();
    let demoted = if !on_disk(&survivors) && on_disk(&moved) {
        survivors
    } else {
        moved
    };
    let id = demoted.id.to_string();
    let kind = CheckoutKind::Clone.as_str();
    sqlx::query!(
        "UPDATE repository_checkouts SET kind = ?2, updated_at = ?3 WHERE id = ?1",
        id,
        kind,
        now,
    )
    .execute(&mut *tx)
    .await?;
    Ok(Some(id))
}

impl Store {
    /// Register a repository. One with the same normalized remote is the same repository: it is
    /// returned (its default branch filled in if given) rather than duplicated. Without a remote
    /// every call makes a new local-only repository.
    pub async fn register_repository(&self, new: NewRepository) -> Result<Repository, StoreError> {
        let now_at = UnixMillis::now();
        let mut tx = self.begin().await?;
        let repository = upsert_repository_in(&mut tx, new, now_at).await?;
        let event =
            record_change(&mut tx, Change::RepositoryChanged(repository.id), now_at).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(repository)
    }

    /// Register a folder as a checkout of its repository in one transaction. A folder that is
    /// already a checkout returns its rows unchanged, unless both sides know a remote and the
    /// remotes differ (the path then belongs to another repository: refused). Otherwise the
    /// repository is upserted on its normalized remote and the folder registered as its
    /// [`CheckoutKind::Primary`] checkout; a folder with no remote is its own local-only
    /// repository, deduplicated by the checkout path. A repository has one primary checkout, so a
    /// second clone of a registered remote joins as a [`CheckoutKind::Clone`] (plan 450b05c3).
    pub async fn register_folder(
        &self,
        repository: NewRepository,
        path: &str,
        branch: Option<String>,
    ) -> Result<(Repository, Checkout), StoreError> {
        let path = normalize_path(path).map_err(invalid_path)?;
        let wanted = repository
            .remote_url
            .as_deref()
            .filter(|url| !blank(url))
            .map(|raw| {
                normalize_remote_url(raw)
                    .ok_or_else(|| StoreError::Invalid(format!("{raw:?} is not a git remote URL")))
            })
            .transpose()?;
        let now_at = UnixMillis::now();
        let mut tx = self.begin().await?;
        if let Some(checkout) = list_checkouts_in(&mut tx, None, Some(&path))
            .await?
            .into_iter()
            .next()
        {
            let owner = get_repository_in(&mut tx, &checkout.repository_id.to_string())
                .await?
                .ok_or(StoreError::NotFound("repository"))?;
            if let (Some(wanted), Some(have)) = (&wanted, &owner.remote_url)
                && wanted != have
            {
                return Err(StoreError::Invalid(format!(
                    "{path} is already registered to another repository"
                )));
            }
            return Ok((owner, checkout));
        }
        let repository = upsert_repository_in(&mut tx, repository, now_at).await?;
        let has_primary = list_checkouts_in(&mut tx, Some(&repository.id.to_string()), None)
            .await?
            .iter()
            .any(|checkout| checkout.kind == CheckoutKind::Primary);
        let checkout = upsert_checkout_in(
            &mut tx,
            NewCheckout {
                repository_id: repository.id,
                kind: if has_primary {
                    CheckoutKind::Clone
                } else {
                    CheckoutKind::Primary
                },
                path,
                branch,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            },
            now_at,
        )
        .await?;
        let event =
            record_change(&mut tx, Change::RepositoryChanged(repository.id), now_at).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok((repository, checkout))
    }

    pub async fn get_repository(&self, id: RepositoryId) -> Result<Option<Repository>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        get_repository_in(&mut conn, &id.to_string()).await
    }

    /// Every repository by name; archived ones only when `include_archived`.
    pub async fn list_repositories(
        &self,
        include_archived: bool,
    ) -> Result<Vec<Repository>, StoreError> {
        sqlx::query_as!(
            RepositoryRow,
            "SELECT id, name, remote_url, default_branch, created_at, updated_at, archived_at
             FROM repositories
             WHERE ?1 OR archived_at IS NULL
             ORDER BY name, id",
            include_archived,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(Repository::try_from)
        .collect()
    }

    /// Per repository, archived ones included and by name: checkout counts and where the plans
    /// that run in it stand. One query, so the list never asks per row.
    pub async fn repository_activity(&self) -> Result<Vec<RepositoryActivity>, StoreError> {
        sqlx::query!(
            r#"SELECT r.id AS "id!",
                      (SELECT count(*) FROM repository_checkouts WHERE repository_id = r.id) AS "checkouts!: i64",
                      (SELECT count(*) FROM repository_checkouts WHERE repository_id = r.id
                         AND missing_since IS NOT NULL) AS "missing!: i64",
                      (SELECT count(*) FROM plans WHERE repository_id = r.id
                         AND status IN ('PENDING', 'QUEUED', 'IN_PROGRESS', 'BLOCKED')) AS "open!: i64",
                      (SELECT count(*) FROM plans WHERE repository_id = r.id
                         AND status = 'IN_PROGRESS') AS "running!: i64",
                      (SELECT count(*) FROM plans WHERE repository_id = r.id
                         AND status = 'BLOCKED') AS "blocked!: i64",
                      max(r.updated_at, coalesce((SELECT max(updated_at) FROM plans WHERE repository_id = r.id), 0))
                         AS "last_activity_at!: i64"
               FROM repositories r
               ORDER BY r.name, r.id"#,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            let count = |n: i64| u32::try_from(n).map_err(StoreError::corrupt);
            Ok(RepositoryActivity {
                repository_id: row.id.parse().map_err(StoreError::corrupt)?,
                checkout_count: count(row.checkouts)?,
                missing_checkout_count: count(row.missing)?,
                plans: PlanActivity {
                    open: count(row.open)?,
                    running: count(row.running)?,
                    blocked: count(row.blocked)?,
                    last_activity_at: Some(UnixMillis(row.last_activity_at)),
                },
            })
        })
        .collect()
    }

    /// Rename a repository and/or set its default branch.
    pub async fn update_repository(
        &self,
        id: RepositoryId,
        patch: RepositoryPatch,
    ) -> Result<Repository, StoreError> {
        let name = patch.name.as_deref().map(str::trim).map(str::to_owned);
        if name.as_deref().is_some_and(str::is_empty) {
            return Err(StoreError::Invalid("a repository needs a name".to_owned()));
        }
        let (set_branch, branch) = patch.default_branch.into_parts();
        let id_text = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let done = sqlx::query!(
            "UPDATE repositories SET
                 name = coalesce(?2, name),
                 default_branch = CASE WHEN ?3 THEN ?4 ELSE default_branch END,
                 updated_at = ?5
             WHERE id = ?1",
            id_text,
            name,
            set_branch,
            branch,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("repository"));
        }
        let repository = get_repository_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("repository"))?;
        let event = record_change(&mut tx, Change::RepositoryChanged(id), now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(repository)
    }

    /// Hide a repository from lists and pickers, keeping its checkouts, ledger and links.
    /// Archiving an archived repository changes nothing (it keeps its first `archived_at`).
    pub async fn archive_repository(&self, id: RepositoryId) -> Result<Repository, StoreError> {
        self.set_archived(id, true).await
    }

    /// Bring an archived repository back. Unarchiving an active one changes nothing.
    pub async fn unarchive_repository(&self, id: RepositoryId) -> Result<Repository, StoreError> {
        self.set_archived(id, false).await
    }

    async fn set_archived(
        &self,
        id: RepositoryId,
        archived: bool,
    ) -> Result<Repository, StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let current = get_repository_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("repository"))?;
        if current.archived_at.is_some() == archived {
            return Ok(current);
        }
        let archived_at = archived.then_some(now.0);
        sqlx::query!(
            "UPDATE repositories SET archived_at = ?2, updated_at = ?3 WHERE id = ?1",
            id_text,
            archived_at,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        let repository = get_repository_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("repository"))?;
        let event = record_change(&mut tx, Change::RepositoryChanged(id), now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(repository)
    }

    /// Delete a repository. Refused ([`Refusal::RepositoryHasHistory`]) while it has any checkout
    /// or work-ledger row (`work_artifacts`): those make it history, and it is archived instead.
    /// Its project links and ledger harvest cursor go with it (a cursor is bookkeeping, not
    /// history), and plans whose `repository_id` it was lose that link (`SET NULL`).
    pub async fn delete_repository(&self, id: RepositoryId) -> Result<(), StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let counts = sqlx::query!(
            r#"SELECT
                   (SELECT count(*) FROM repository_checkouts WHERE repository_id = ?1)
                       AS "checkouts!: i64",
                   (SELECT count(*) FROM work_artifacts WHERE repository_id = ?1)
                       AS "artifacts!: i64",
                   EXISTS (SELECT 1 FROM repositories WHERE id = ?1) AS "found!: bool""#,
            id_text,
        )
        .fetch_one(&mut *tx)
        .await?;
        if !counts.found {
            return Err(StoreError::NotFound("repository"));
        }
        if counts.checkouts > 0 || counts.artifacts > 0 {
            return Err(Refusal::RepositoryHasHistory {
                repository_id: id,
                checkouts: u32::try_from(counts.checkouts).map_err(StoreError::corrupt)?,
                artifacts: u32::try_from(counts.artifacts).map_err(StoreError::corrupt)?,
            }
            .into());
        }
        let projects = sqlx::query_scalar!(
            r#"SELECT project_id AS "project_id!" FROM project_repositories
               WHERE repository_id = ?1 ORDER BY project_id"#,
            id_text,
        )
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query!("DELETE FROM repositories WHERE id = ?1", id_text)
            .execute(&mut *tx)
            .await?;
        let mut events: Vec<EntityChanged> =
            vec![record_change(&mut tx, Change::RepositoryDeleted(id), now).await?];
        // The projects it was linked to have one repository fewer.
        for project in projects {
            let project = project.parse().map_err(StoreError::corrupt)?;
            events.push(record_change(&mut tx, Change::ProjectChanged(project), now).await?);
        }
        tx.commit().await?;
        self.publish_changes(events);
        Ok(())
    }

    /// Register a folder as a checkout of a repository. Registering a path again updates it
    /// (branch, kind, skill injection, and the display name when one is given); a path that
    /// belongs to another repository is refused.
    pub async fn register_checkout(&self, new: NewCheckout) -> Result<Checkout, StoreError> {
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let checkout = upsert_checkout_in(&mut tx, new, now).await?;
        let event = record_change(
            &mut tx,
            Change::RepositoryChanged(checkout.repository_id),
            now,
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([event]);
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
        let mut conn = self.pool.acquire().await?;
        get_checkout_in(&mut conn, &id.to_string()).await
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

    /// Make the clone `id` its repository's primary checkout, in one transaction: the old primary
    /// becomes a [`CheckoutKind::Clone`] and `id` becomes [`CheckoutKind::Primary`]. Only a clone
    /// can be promoted (a worktree belongs to a primary, and the primary already is one). Refused
    /// with `SKIPPED_ACTIVE_RUN` while an unsettled run works in either checkout. The old primary
    /// is demoted before the clone is promoted, so the one-primary index (migrations 0046 and
    /// 0061) never sees two. A repository with no primary just gets `id`. Returns the new primary.
    pub async fn make_primary_checkout(&self, id: CheckoutId) -> Result<Checkout, StoreError> {
        let now_at = UnixMillis::now();
        let now = now_at.0;
        let key = id.to_string();
        let mut tx = self.begin().await?;
        let clone = get_checkout_in(&mut tx, &key)
            .await?
            .ok_or(StoreError::NotFound("checkout"))?;
        if clone.kind != CheckoutKind::Clone {
            return Err(StoreError::Invalid(format!(
                "{} is a {} checkout: only a clone can become the primary checkout",
                clone.path,
                clone.kind.as_str()
            )));
        }
        let repository_id = clone.repository_id.to_string();
        let primary = list_checkouts_in(&mut tx, Some(&repository_id), None)
            .await?
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary);
        for checkout in std::iter::once(&clone).chain(primary.as_ref()) {
            if checkout.busy {
                return Err(StoreError::Invalid(format!(
                    "SKIPPED_ACTIVE_RUN: a run that has not settled is working in {}",
                    checkout.path
                )));
            }
        }
        let primary_kind = CheckoutKind::Primary.as_str();
        let clone_kind = CheckoutKind::Clone.as_str();
        if let Some(primary) = &primary {
            let old = primary.id.to_string();
            sqlx::query!(
                "UPDATE repository_checkouts SET kind = ?2, updated_at = ?3 WHERE id = ?1",
                old,
                clone_kind,
                now,
            )
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query!(
            "UPDATE repository_checkouts SET kind = ?2, updated_at = ?3 WHERE id = ?1",
            key,
            primary_kind,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let promoted = get_checkout_in(&mut tx, &key)
            .await?
            .ok_or(StoreError::NotFound("checkout"))?;
        let event = record_change(
            &mut tx,
            Change::RepositoryChanged(clone.repository_id),
            now_at,
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(promoted)
    }

    /// Point a checkout at another folder, keeping its id (so its repository, runs and settings
    /// stay with it): for a primary checkout whose folder is gone and was cloned again
    /// somewhere else. The display name follows the folder when it was the old folder's name.
    /// A path another checkout holds is refused.
    pub async fn repoint_checkout(
        &self,
        id: CheckoutId,
        path: &str,
        branch: Option<String>,
    ) -> Result<Checkout, StoreError> {
        let path = normalize_path(path).map_err(invalid_path)?;
        let now_at = UnixMillis::now();
        let mut tx = self.begin().await?;
        let key = id.to_string();
        let old = list_checkouts_in(&mut tx, None, None)
            .await?
            .into_iter()
            .find(|checkout| checkout.id == id)
            .ok_or(StoreError::NotFound("checkout"))?;
        let display_name = if old.display_name == last_folder(&old.path) {
            last_folder(&path).to_owned()
        } else {
            old.display_name.clone()
        };
        let now = now_at.0;
        sqlx::query!(
            "UPDATE repository_checkouts
             SET path = ?2, branch = coalesce(?3, branch), display_name = ?4, updated_at = ?5
             WHERE id = ?1",
            key,
            path,
            branch,
            display_name,
            now,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| match &err {
            sqlx::Error::Database(db) if db.is_unique_violation() => {
                StoreError::Invalid(format!("{path} is already registered as a checkout"))
            }
            _ => StoreError::Database(err),
        })?;
        let checkout = list_checkouts_in(&mut tx, None, Some(&path))
            .await?
            .into_iter()
            .next()
            .ok_or(StoreError::NotFound("checkout"))?;
        let event = record_change(
            &mut tx,
            Change::RepositoryChanged(checkout.repository_id),
            now_at,
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(checkout)
    }

    /// Record that the local-only repository `id` now has `remote` (published to a forge).
    ///
    /// When no other repository has that normalized remote, `id` gets it. When one does (the same
    /// remote was registered another way, say a clone of it), that repository is the one remote
    /// the unique index and the register upsert allow: it survives, `id`'s checkouts move to it
    /// (keeping their kinds and ids, so runs and settings stay attached), and `id` is archived,
    /// keeping its plans, ledger and links. When both had a primary checkout one is demoted to a
    /// clone first (`demoted_checkout` on the answer; see `demote_extra_primary_in`). The survivor is unarchived and keeps its own default
    /// branch, taking `default_branch` only when it has none. A repository that already has
    /// exactly `remote` is returned unchanged apart from a missing default branch (a retry); one
    /// with a different remote is refused.
    pub async fn set_repository_remote(
        &self,
        id: RepositoryId,
        remote: &str,
        default_branch: Option<String>,
    ) -> Result<RemoteSet, StoreError> {
        let remote = normalize_remote_url(remote)
            .ok_or_else(|| StoreError::Invalid(format!("{remote:?} is not a git remote URL")))?;
        let id_text = id.to_string();
        let now_at = UnixMillis::now();
        let now = now_at.0;
        let mut tx = self.begin().await?;
        let current = get_repository_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("repository"))?;
        if let Some(have) = &current.remote_url
            && *have != remote
        {
            return Err(StoreError::Invalid(format!(
                "repository {id} already has the remote {have}"
            )));
        }
        let other = sqlx::query_scalar!(
            "SELECT id FROM repositories WHERE remote_url = ?1 AND id <> ?2",
            remote,
            id_text,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let mut events = Vec::new();
        let (survivor, merged_from, demoted_checkout) = if let Some(other) = other {
            let demoted = demote_extra_primary_in(&mut tx, &other, &id_text, now).await?;
            sqlx::query!(
                "UPDATE repository_checkouts SET repository_id = ?1, updated_at = ?3
                 WHERE repository_id = ?2",
                other,
                id_text,
                now,
            )
            .execute(&mut *tx)
            .await?;
            let demoted = match demoted {
                Some(id) => Some(
                    get_checkout_in(&mut tx, &id)
                        .await?
                        .ok_or(StoreError::NotFound("checkout"))?,
                ),
                None => None,
            };
            sqlx::query!(
                "UPDATE repositories SET archived_at = coalesce(archived_at, ?2), updated_at = ?2
                 WHERE id = ?1",
                id_text,
                now,
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query!(
                "UPDATE repositories SET
                     archived_at = NULL,
                     default_branch = coalesce(default_branch, ?2),
                     updated_at = ?3
                 WHERE id = ?1",
                other,
                default_branch,
                now,
            )
            .execute(&mut *tx)
            .await?;
            let survivor = get_repository_in(&mut tx, &other)
                .await?
                .ok_or(StoreError::NotFound("repository"))?;
            let merged = get_repository_in(&mut tx, &id_text)
                .await?
                .ok_or(StoreError::NotFound("repository"))?;
            events
                .push(record_change(&mut tx, Change::RepositoryChanged(merged.id), now_at).await?);
            (survivor, Some(merged), demoted)
        } else {
            sqlx::query!(
                "UPDATE repositories SET
                     remote_url = ?2,
                     default_branch = coalesce(default_branch, ?3),
                     updated_at = ?4
                 WHERE id = ?1",
                id_text,
                remote,
                default_branch,
                now,
            )
            .execute(&mut *tx)
            .await?;
            let survivor = get_repository_in(&mut tx, &id_text)
                .await?
                .ok_or(StoreError::NotFound("repository"))?;
            (survivor, None, None)
        };
        events.push(record_change(&mut tx, Change::RepositoryChanged(survivor.id), now_at).await?);
        tx.commit().await?;
        self.publish_changes(events);
        Ok(RemoteSet {
            repository: survivor,
            merged_from,
            demoted_checkout,
        })
    }

    /// The repository whose normalized remote is `remote` (archived ones included).
    pub async fn repository_by_remote(
        &self,
        remote: &str,
    ) -> Result<Option<Repository>, StoreError> {
        Ok(self
            .list_repositories(true)
            .await?
            .into_iter()
            .find(|repository| repository.remote_url.as_deref() == Some(remote)))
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
        let event = record_change(
            &mut tx,
            Change::RepositoryChanged(checkout.repository_id),
            UnixMillis::now(),
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(checkout)
    }
}
