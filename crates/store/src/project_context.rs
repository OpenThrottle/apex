//! The `project_context_items`, `project_context_images` and `plan_context_overrides` tables (plan
//! 3ec070a7, extends ADR-25): a project's context library, and which of it each plan gets.

use ot_api::domain::{
    AvatarMime, ChatId, ContextCreator, ContextCreatorKind, ContextError, ContextItem,
    ContextItemId, ContextItemPatch, ContextKind, ContextOverrideMode, ContextOwner, ContextSource,
    ContextSourceKind, JobId, NewContextItem, NewContextSource, PlanContextOverride, PlanId,
    ProjectId, UnixMillis, check_context_image, check_context_snapshot, check_context_summary,
};
use sqlx::SqliteConnection;

use crate::events::{Change, record_change};
use crate::projects::require_project;
use crate::search::html_title;
use crate::{Store, StoreError};

/// The job kind that summarizes a thread item; its payload is `{"itemId": …}`.
pub const CONTEXT_SUMMARY_JOB: &str = "context_summary";

/// The gap between two items' `sort_order`.
const SORT_GAP: i64 = 1000;

/// A design's image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextImage {
    pub mime: AvatarMime,
    pub bytes: Vec<u8>,
}

/// What a thread's user asked in one turn, and what the agent answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptTurn {
    pub prompt: String,
    /// The answer's text, without thinking or tool calls; empty when it gave none.
    pub reply: String,
}

/// A `project_context_items` row and what is derived for it, before the domain types check it.
struct ContextRow {
    id: String,
    project_id: Option<String>,
    plan_id: Option<String>,
    visual_id: Option<String>,
    kind: String,
    title: String,
    source: String,
    body: Option<String>,
    repository_id: Option<String>,
    path: Option<String>,
    url: Option<String>,
    snapshot: Option<String>,
    fetched_at: Option<i64>,
    chat_id: Option<String>,
    summary: Option<String>,
    summarized_at: Option<i64>,
    feeds_plans: bool,
    created_by: String,
    created_by_plan_id: Option<String>,
    created_by_chat_id: Option<String>,
    sort_order: i64,
    created_at: i64,
    updated_at: i64,
    has_image: bool,
    stale: bool,
    source_deleted: bool,
    summarizing: bool,
    summary_error: Option<String>,
    fetch_error: Option<String>,
}

/// `query_as!` for [`ContextRow`]s, ending in `$tail` (joins, filter and order). A thread is stale
/// when one of its chat's turns was added or ended after the summary.
macro_rules! select_items {
    ($tail:tt, $($arg:expr),+ $(,)?) => {
        sqlx::query_as!(
            ContextRow,
            r#"SELECT i.id AS "id!", i.project_id, i.plan_id, i.visual_id, i.kind AS "kind!",
                      i.title AS "title!", i.source AS "source!", i.body, i.repository_id, i.path,
                      i.url, i.snapshot, i.fetched_at, i.chat_id, i.summary, i.summarized_at,
                      i.feeds_plans AS "feeds_plans!: bool", i.created_by AS "created_by!",
                      i.created_by_plan_id, i.created_by_chat_id, i.sort_order AS "sort_order!",
                      i.created_at AS "created_at!", i.updated_at AS "updated_at!",
                      EXISTS (SELECT 1 FROM project_context_images m WHERE m.item_id = i.id)
                          AS "has_image!: bool",
                      EXISTS (SELECT 1 FROM chat_turns t
                              WHERE t.chat_id = i.chat_id
                                AND max(t.created_at, coalesce(t.finished_at, 0))
                                    > i.summarized_at)
                          AS "stale!: bool",
                      NOT EXISTS (SELECT 1 FROM chats c
                                  WHERE c.id = i.chat_id AND c.deleted_at IS NULL)
                          AS "source_deleted!: bool",
                      EXISTS (SELECT 1 FROM jobs j
                              WHERE j.id = i.summary_job_id
                                AND j.status IN ('QUEUED', 'RUNNING'))
                          AS "summarizing!: bool",
                      i.summary_error, i.fetch_error
               FROM project_context_items i "# + $tail,
            $($arg),+
        )
    };
}

impl TryFrom<ContextRow> for ContextItem {
    type Error = StoreError;

    fn try_from(row: ContextRow) -> Result<Self, StoreError> {
        let missing = || StoreError::corrupt("a context item has no value for its source");
        let source = match row.source.parse().map_err(StoreError::corrupt)? {
            ContextSourceKind::Authored => ContextSource::Authored {
                body: row.body.ok_or_else(missing)?,
                has_image: row.has_image,
            },
            ContextSourceKind::RepoFile => ContextSource::RepoFile {
                repository_id: row
                    .repository_id
                    .map(|id| id.parse())
                    .transpose()
                    .map_err(StoreError::corrupt)?,
                path: row.path.ok_or_else(missing)?,
            },
            ContextSourceKind::Url => ContextSource::Url {
                url: row.url.ok_or_else(missing)?,
                snapshot: row.snapshot,
                fetched_at: row.fetched_at.map(UnixMillis),
                fetch_error: row.fetch_error,
            },
            ContextSourceKind::Visual => ContextSource::Visual {
                visual_id: row.visual_id.ok_or_else(missing)?,
            },
            ContextSourceKind::Thread => ContextSource::Thread {
                chat_id: row
                    .chat_id
                    .ok_or_else(missing)?
                    .parse()
                    .map_err(StoreError::corrupt)?,
                summary: row.summary,
                summarized_at: row.summarized_at.map(UnixMillis),
                stale: row.stale,
                source_deleted: row.source_deleted,
                summarizing: row.summarizing,
                summary_error: row.summary_error,
            },
        };
        let created_by = match row.created_by.parse().map_err(StoreError::corrupt)? {
            ContextCreatorKind::User => ContextCreator::User,
            ContextCreatorKind::Agent => ContextCreator::Agent {
                plan_id: row
                    .created_by_plan_id
                    .map(|id| id.parse())
                    .transpose()
                    .map_err(StoreError::corrupt)?,
                chat_id: row
                    .created_by_chat_id
                    .map(|id| id.parse())
                    .transpose()
                    .map_err(StoreError::corrupt)?,
            },
        };
        let owner = match (row.project_id, row.plan_id) {
            (Some(project_id), None) => ContextOwner::Project {
                project_id: project_id.parse().map_err(StoreError::corrupt)?,
            },
            (None, Some(plan_id)) => ContextOwner::Plan {
                plan_id: plan_id.parse().map_err(StoreError::corrupt)?,
            },
            _ => return Err(StoreError::corrupt("a context item has no single owner")),
        };
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            owner,
            kind: row.kind.parse().map_err(StoreError::corrupt)?,
            title: row.title,
            source,
            feeds_plans: row.feeds_plans,
            created_by,
            sort_order: row.sort_order,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

/// The most characters of a failed fetch's reason an item keeps.
const FETCH_ERROR_MAX: usize = 500;

/// The change an item's edit announces: its project's context, or its plan's.
fn changed(item: &ContextItem) -> Change {
    match item.owner {
        ContextOwner::Project { project_id } => Change::ProjectContextChanged(project_id),
        ContextOwner::Plan { plan_id } => Change::PlanContextChanged(plan_id),
    }
}

/// A broken limit, as the caller's mistake; the message names the field.
fn invalid(err: ContextError) -> StoreError {
    StoreError::Invalid(err.to_string())
}

async fn find_item(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<ContextItem>, StoreError> {
    select_items!("WHERE i.id = ?1", id)
        .fetch_optional(conn)
        .await?
        .map(ContextItem::try_from)
        .transpose()
}

async fn require_item(conn: &mut SqliteConnection, id: &str) -> Result<ContextItem, StoreError> {
    find_item(conn, id)
        .await?
        .ok_or(StoreError::NotFound("context item"))
}

async fn list_items_in(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<Vec<ContextItem>, StoreError> {
    select_items!(
        "WHERE i.project_id = ?1 ORDER BY i.sort_order, i.id",
        project
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(ContextItem::try_from)
    .collect()
}

/// The plan's project id, if it has one. An unknown plan is `NotFound`.
async fn plan_project(
    conn: &mut SqliteConnection,
    plan: &str,
) -> Result<Option<String>, StoreError> {
    sqlx::query_scalar!("SELECT project_id FROM plans WHERE id = ?1", plan)
        .fetch_optional(conn)
        .await?
        .ok_or(StoreError::NotFound("plan"))
}

impl Store {
    /// Add the user's item after the project's last one. A thread's chat must exist.
    pub async fn create_context_item(
        &self,
        new: NewContextItem,
    ) -> Result<ContextItem, StoreError> {
        self.create_context_item_by(new, ContextCreator::User).await
    }

    /// Add an item `creator` made, after the project's last one. A thread's chat must exist.
    pub async fn create_context_item_by(
        &self,
        new: NewContextItem,
        creator: ContextCreator,
    ) -> Result<ContextItem, StoreError> {
        new.validate().map_err(invalid)?;
        // A plan's own item reaches its plan whatever this says, so it never feeds plans.
        let feeds_plans = new.feeds_plans && new.owner.project_id().is_some();
        let created_by = creator.kind().as_str();
        let (created_by_plan, created_by_chat) = match creator {
            ContextCreator::User => (None, None),
            ContextCreator::Agent { plan_id, chat_id } => (
                plan_id.map(|id| id.to_string()),
                chat_id.map(|id| id.to_string()),
            ),
        };
        let id = ContextItemId::new_v7().to_string();
        let project = new.owner.project_id().map(|id| id.to_string());
        let plan = new.owner.plan_id().map(|id| id.to_string());
        let kind = new.kind.as_str();
        let mut title = new.title.trim().to_owned();
        let source = new.source.kind().as_str();
        let (mut body, mut repository, mut path, mut url, mut chat, mut visual) =
            (None, None, None, None, None, None);
        match new.source {
            NewContextSource::Authored { body: text } => body = Some(text),
            NewContextSource::RepoFile {
                repository_id,
                path: file,
            } => {
                repository = Some(repository_id.to_string());
                path = Some(file);
            }
            NewContextSource::Url { url: address } => url = Some(address),
            NewContextSource::Thread { chat_id } => chat = Some(chat_id.to_string()),
            NewContextSource::Visual { visual_id } => visual = Some(visual_id),
        }
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        if let Some(project) = &project {
            require_project(&mut tx, project).await?;
        }
        if let Some(plan) = &plan {
            plan_project(&mut tx, plan).await?;
        }
        if let Some(visual) = &visual {
            let html = sqlx::query_scalar!("SELECT html FROM visuals WHERE id = ?1", visual)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(StoreError::NotFound("visual"))?;
            // A visual item without a title of its own takes the visual's.
            if title.is_empty() {
                title = html_title(&html);
            }
        }
        if let Some(chat) = &chat {
            // No foreign key guards this one: a deleted chat keeps its items.
            sqlx::query_scalar!(
                r#"SELECT id AS "id!" FROM chats WHERE id = ?1 AND deleted_at IS NULL"#,
                chat
            )
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(StoreError::NotFound("chat"))?;
        }
        sqlx::query!(
            "INSERT INTO project_context_items
                 (id, project_id, plan_id, kind, title, source, body, repository_id, path, url,
                  chat_id, visual_id, feeds_plans, sort_order, created_at, updated_at, created_by,
                  created_by_plan_id, created_by_chat_id)
             VALUES (?1, ?2, ?17, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?18, ?11,
                     (SELECT coalesce(max(sort_order), 0) + ?12
                      FROM project_context_items WHERE project_id IS ?2 AND plan_id IS ?17),
                     ?13, ?13, ?14, ?15, ?16)",
            id,
            project,
            kind,
            title,
            source,
            body,
            repository,
            path,
            url,
            chat,
            feeds_plans,
            SORT_GAP,
            now.0,
            created_by,
            created_by_plan,
            created_by_chat,
            plan,
            visual,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| StoreError::or_missing(err, "repository"))?;
        let item = require_item(&mut tx, &id).await?;
        let change = changed(&item);
        let event = record_change(&mut tx, change, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        self.wake_search();
        Ok(item)
    }

    pub async fn get_context_item(
        &self,
        id: ContextItemId,
    ) -> Result<Option<ContextItem>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        find_item(&mut conn, &id.to_string()).await
    }

    /// A project's items, in order. An unknown project is `NotFound`.
    pub async fn list_context_items(
        &self,
        project_id: ProjectId,
    ) -> Result<Vec<ContextItem>, StoreError> {
        let project = project_id.to_string();
        let mut tx = self.pool.begin().await?;
        require_project(&mut tx, &project).await?;
        list_items_in(&mut tx, &project).await
    }

    /// Apply a patch. A new URL drops the old one's snapshot. A summary edited by hand keeps the
    /// time it was made at, so editing a stale one does not make it look current, and stops a job
    /// that is writing one.
    pub async fn update_context_item(
        &self,
        id: ContextItemId,
        patch: ContextItemPatch,
    ) -> Result<ContextItem, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let current = require_item(&mut tx, &id).await?;
        patch.validate(current.source.kind()).map_err(invalid)?;
        if patch.feeds_plans == Some(true) && current.owner.plan_id().is_some() {
            return Err(StoreError::Invalid(
                "feedsPlans: a plan's own context item reaches its plan; it feeds no other"
                    .to_owned(),
            ));
        }
        let title = patch.title.as_deref().map(str::trim);
        let (set_body, body) = patch.body.into_parts();
        // An authored item always has a body; a cleared one is empty.
        let body = set_body.then(|| body.unwrap_or_default());
        let repository = patch.repository_id.map(|id| id.to_string());
        let (set_summary, summary) = patch.summary.into_parts();
        sqlx::query!(
            "UPDATE project_context_items SET
                 title = coalesce(?2, title),
                 feeds_plans = coalesce(?3, feeds_plans),
                 body = coalesce(?4, body),
                 repository_id = coalesce(?5, repository_id),
                 path = coalesce(?6, path),
                 snapshot = CASE WHEN coalesce(?7, url) IS url THEN snapshot END,
                 fetched_at = CASE WHEN coalesce(?7, url) IS url THEN fetched_at END,
                 fetch_error = CASE WHEN coalesce(?7, url) IS url THEN fetch_error END,
                 url = coalesce(?7, url),
                 summary = CASE WHEN ?8 THEN ?9 ELSE summary END,
                 summarized_at = CASE WHEN NOT ?8 THEN summarized_at
                                      WHEN ?9 IS NOT NULL THEN coalesce(summarized_at, ?10) END,
                 summary_job_id = CASE WHEN NOT ?8 THEN summary_job_id END,
                 summary_error = CASE WHEN NOT ?8 THEN summary_error END,
                 updated_at = ?10
             WHERE id = ?1",
            id,
            title,
            patch.feeds_plans,
            body,
            repository,
            patch.path,
            patch.url,
            set_summary,
            summary,
            now.0,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| StoreError::or_missing(err, "repository"))?;
        let item = require_item(&mut tx, &id).await?;
        let change = changed(&item);
        let event = record_change(&mut tx, change, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        self.wake_search();
        Ok(item)
    }

    /// Store the text just fetched from `url` as a URL item's snapshot, and return the item. If
    /// the item's URL changed during the fetch the text is dropped, as it is another page's.
    pub async fn set_context_snapshot(
        &self,
        id: ContextItemId,
        url: &str,
        snapshot: &str,
    ) -> Result<ContextItem, StoreError> {
        check_context_snapshot(snapshot).map_err(invalid)?;
        let id = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let updated = sqlx::query!(
            "UPDATE project_context_items
             SET snapshot = ?3, fetched_at = ?4, fetch_error = NULL, updated_at = ?4
             WHERE id = ?1 AND url = ?2",
            id,
            url,
            snapshot,
            now.0,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let item = require_item(&mut tx, &id).await?;
        if updated == 0 {
            return Ok(item);
        }
        let change = changed(&item);
        let event = record_change(&mut tx, change, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        self.wake_search();
        Ok(item)
    }

    /// Record why a fetch of `url` for a URL item failed, keeping any snapshot it has, and return
    /// the item. Dropped, like a snapshot, when the item's URL changed during the fetch. The
    /// message is cut to [`FETCH_ERROR_MAX`] characters.
    pub async fn set_context_fetch_error(
        &self,
        id: ContextItemId,
        url: &str,
        message: &str,
    ) -> Result<ContextItem, StoreError> {
        let message: String = message.trim().chars().take(FETCH_ERROR_MAX).collect();
        let id = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let updated = sqlx::query!(
            "UPDATE project_context_items SET fetch_error = ?3
             WHERE id = ?1 AND url = ?2 AND fetch_error IS NOT ?3",
            id,
            url,
            message,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let item = require_item(&mut tx, &id).await?;
        if updated == 0 {
            return Ok(item);
        }
        let change = changed(&item);
        let event = record_change(&mut tx, change, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(item)
    }

    /// Queue the job that summarizes a thread item, unless one is at it already.
    pub async fn queue_context_summary(
        &self,
        id: ContextItemId,
    ) -> Result<ContextItem, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let item = require_item(&mut tx, &id).await?;
        match item.source {
            ContextSource::Thread {
                summarizing: false, ..
            } => {}
            ContextSource::Thread { .. } => return Ok(item),
            _ => {
                return Err(StoreError::Invalid(
                    "id: only a thread is summarized".to_owned(),
                ));
            }
        }
        let job = JobId::new_v7().to_string();
        let payload = serde_json::json!({ "itemId": id }).to_string();
        sqlx::query!(
            "INSERT INTO jobs (id, kind, payload, run_after, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4, ?4)",
            job,
            CONTEXT_SUMMARY_JOB,
            payload,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE project_context_items SET summary_job_id = ?2, summary_error = NULL
             WHERE id = ?1",
            id,
            job,
        )
        .execute(&mut *tx)
        .await?;
        let item = require_item(&mut tx, &id).await?;
        let change = changed(&item);
        let event = record_change(&mut tx, change, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        self.wake_jobs();
        Ok(item)
    }

    /// Give up the job that summarizes an item (none is a no-op). The job notices
    /// ([`Self::wants_context_summary`]) and stops.
    pub async fn cancel_context_summary(
        &self,
        id: ContextItemId,
    ) -> Result<ContextItem, StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let cancelled = sqlx::query!(
            "UPDATE project_context_items SET summary_job_id = NULL
             WHERE id = ?1 AND summary_job_id IS NOT NULL",
            id,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let item = require_item(&mut tx, &id).await?;
        if cancelled == 0 {
            return Ok(item);
        }
        let change = changed(&item);
        let event = record_change(&mut tx, change, UnixMillis::now()).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(item)
    }

    /// Whether an item still waits for what `job` writes: it was not cancelled, overtaken by an
    /// edit, or deleted.
    pub async fn wants_context_summary(
        &self,
        id: ContextItemId,
        job: JobId,
    ) -> Result<bool, StoreError> {
        let (id, job) = (id.to_string(), job.to_string());
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM project_context_items
                              WHERE id = ?1 AND summary_job_id = ?2) AS "wanted!: bool""#,
            id,
            job,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Store what `job` wrote, made from the chat as it was at `read_at`; or, on an `Err`, why it
    /// wrote nothing, which keeps the summary there is. `false`, with nothing changed, when the
    /// item no longer waits for the job.
    pub async fn finish_context_summary(
        &self,
        id: ContextItemId,
        job: JobId,
        read_at: UnixMillis,
        result: Result<&str, &str>,
    ) -> Result<bool, StoreError> {
        if let Ok(summary) = result {
            check_context_summary(summary).map_err(invalid)?;
        }
        let (summary, error) = (result.ok(), result.err());
        let id = id.to_string();
        let job = job.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let updated = sqlx::query!(
            "UPDATE project_context_items SET
                 summary = coalesce(?3, summary),
                 summarized_at = CASE WHEN ?3 IS NULL THEN summarized_at ELSE ?4 END,
                 updated_at = CASE WHEN ?3 IS NULL THEN updated_at ELSE ?5 END,
                 summary_error = ?6,
                 summary_job_id = NULL
             WHERE id = ?1 AND summary_job_id = ?2",
            id,
            job,
            summary,
            read_at.0,
            now.0,
            error,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if updated == 0 {
            return Ok(false);
        }
        let item = require_item(&mut tx, &id).await?;
        let change = changed(&item);
        let event = record_change(&mut tx, change, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        self.wake_search();
        Ok(true)
    }

    /// What was said in a chat, oldest first: the turns that started, without what only the
    /// agent saw (its thinking and tools).
    pub async fn chat_transcript(
        &self,
        chat_id: ChatId,
    ) -> Result<Vec<TranscriptTurn>, StoreError> {
        let chat = chat_id.to_string();
        let rows = sqlx::query!(
            r#"SELECT t.prompt AS "prompt!",
                      (SELECT group_concat(json_extract(e.payload, '$.text'), char(10, 10)
                                           ORDER BY e.id)
                       FROM chat_events e
                       WHERE e.chat_id = t.chat_id AND e.turn_id = t.id AND e.kind = 'text')
                          AS "reply: String"
               FROM chat_turns t
               WHERE t.chat_id = ?1 AND t.kind = 'prompt' AND t.started_at IS NOT NULL
               ORDER BY t.seq"#,
            chat,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| TranscriptTurn {
                prompt: row.prompt,
                reply: row.reply.unwrap_or_default(),
            })
            .collect())
    }

    /// Delete an item; its image and the plans' overrides of it go with it.
    pub async fn delete_context_item(&self, id: ContextItemId) -> Result<(), StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let item = require_item(&mut tx, &id).await?;
        sqlx::query!("DELETE FROM project_context_items WHERE id = ?1", id)
            .execute(&mut *tx)
            .await?;
        let change = changed(&item);
        let event = record_change(&mut tx, change, UnixMillis::now()).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        self.wake_search();
        Ok(())
    }

    /// Put a project's items in `order`, rewriting `sort_order` 1000 apart (1000, 2000, ...), and
    /// return them in the new order. `order` must name every item of the project exactly once, or
    /// nothing changes.
    pub async fn reorder_context_items(
        &self,
        project_id: ProjectId,
        order: &[ContextItemId],
    ) -> Result<Vec<ContextItem>, StoreError> {
        let project = project_id.to_string();
        let mut tx = self.begin().await?;
        require_project(&mut tx, &project).await?;
        let mut existing = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM project_context_items WHERE project_id = ?1"#,
            project,
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut wanted: Vec<String> = order.iter().map(ToString::to_string).collect();
        existing.sort();
        wanted.sort();
        if wanted != existing {
            return Err(StoreError::Invalid(
                "the order must list every context item of the project once, and only those"
                    .to_owned(),
            ));
        }
        let mut sort_order = 0;
        for id in order {
            sort_order += SORT_GAP;
            let id = id.to_string();
            sqlx::query!(
                "UPDATE project_context_items SET sort_order = ?2 WHERE id = ?1",
                id,
                sort_order,
            )
            .execute(&mut *tx)
            .await?;
        }
        let items = list_items_in(&mut tx, &project).await?;
        let change = Change::ProjectContextChanged(project_id);
        let event = record_change(&mut tx, change, UnixMillis::now()).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(items)
    }

    /// Set an authored design's image: PNG, JPEG or WebP (told from the bytes), at most
    /// `CONTEXT_IMAGE_MAX_BYTES`.
    pub async fn set_context_image(
        &self,
        id: ContextItemId,
        bytes: &[u8],
    ) -> Result<ContextItem, StoreError> {
        let mime = check_context_image(bytes).map_err(invalid)?.as_str();
        let id = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let item = require_item(&mut tx, &id).await?;
        if item.kind != ContextKind::Design {
            return Err(invalid(ContextError::ImageNeedsDesign));
        }
        if item.source.kind() != ContextSourceKind::Authored {
            return Err(StoreError::Invalid(
                "image: a design that is a reference has none".to_owned(),
            ));
        }
        sqlx::query!(
            "INSERT INTO project_context_images (item_id, mime, bytes, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (item_id) DO UPDATE SET
                 mime = excluded.mime, bytes = excluded.bytes, updated_at = excluded.updated_at",
            id,
            mime,
            bytes,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE project_context_items SET updated_at = ?2 WHERE id = ?1",
            id,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        let item = require_item(&mut tx, &id).await?;
        let change = changed(&item);
        let event = record_change(&mut tx, change, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(item)
    }

    /// Remove a design's image (none set is a no-op).
    pub async fn clear_context_image(&self, id: ContextItemId) -> Result<ContextItem, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let item = require_item(&mut tx, &id).await?;
        let removed = sqlx::query!("DELETE FROM project_context_images WHERE item_id = ?1", id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if removed == 0 {
            return Ok(item);
        }
        sqlx::query!(
            "UPDATE project_context_items SET updated_at = ?2 WHERE id = ?1",
            id,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        let item = require_item(&mut tx, &id).await?;
        let change = changed(&item);
        let event = record_change(&mut tx, change, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(item)
    }

    /// A design's image, or `None` when it has none. An unknown item is `NotFound`.
    pub async fn get_context_image(
        &self,
        id: ContextItemId,
    ) -> Result<Option<ContextImage>, StoreError> {
        let id = id.to_string();
        let row = sqlx::query!(
            r#"SELECT m.mime AS "mime?", m.bytes AS "bytes?"
               FROM project_context_items i
               LEFT JOIN project_context_images m ON m.item_id = i.id
               WHERE i.id = ?1"#,
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound("context item"))?;
        let (Some(mime), Some(bytes)) = (row.mime, row.bytes) else {
            return Ok(None);
        };
        Ok(Some(ContextImage {
            mime: mime.parse().map_err(StoreError::corrupt)?,
            bytes,
        }))
    }

    /// Make a plan depart from its project's default for an item, which must be one of that
    /// project's.
    pub async fn set_plan_context_override(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
        mode: ContextOverrideMode,
    ) -> Result<(), StoreError> {
        let plan = plan_id.to_string();
        let item = item_id.to_string();
        let mode = mode.as_str();
        let mut tx = self.begin().await?;
        let project = plan_project(&mut tx, &plan).await?;
        let owner = require_item(&mut tx, &item).await?.owner;
        if owner.plan_id().is_some() {
            return Err(StoreError::Invalid(
                "itemId: a plan's own context item has no override".to_owned(),
            ));
        }
        if project != owner.project_id().map(|id| id.to_string()) {
            return Err(StoreError::Invalid(
                "itemId: the context item is not in the plan's project".to_owned(),
            ));
        }
        sqlx::query!(
            "INSERT INTO plan_context_overrides (plan_id, item_id, mode) VALUES (?1, ?2, ?3)
             ON CONFLICT (plan_id, item_id) DO UPDATE SET mode = excluded.mode",
            plan,
            item,
            mode,
        )
        .execute(&mut *tx)
        .await?;
        let change = Change::PlanContextChanged(plan_id);
        let event = record_change(&mut tx, change, UnixMillis::now()).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(())
    }

    /// Return a plan to its project's default for an item (no override is a no-op).
    pub async fn clear_plan_context_override(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
    ) -> Result<(), StoreError> {
        let plan = plan_id.to_string();
        let item = item_id.to_string();
        let mut tx = self.begin().await?;
        plan_project(&mut tx, &plan).await?;
        let removed = sqlx::query!(
            "DELETE FROM plan_context_overrides WHERE plan_id = ?1 AND item_id = ?2",
            plan,
            item,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if removed == 0 {
            return Ok(());
        }
        let change = Change::PlanContextChanged(plan_id);
        let event = record_change(&mut tx, change, UnixMillis::now()).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(())
    }

    /// A plan's overrides of its project's items, in the project's order. Those it has for a
    /// project it was moved out of are left out; they count again if it moves back.
    pub async fn plan_context_overrides(
        &self,
        plan_id: PlanId,
    ) -> Result<Vec<PlanContextOverride>, StoreError> {
        let plan = plan_id.to_string();
        let mut tx = self.pool.begin().await?;
        plan_project(&mut tx, &plan).await?;
        sqlx::query!(
            r#"SELECT o.item_id AS "item_id!", o.mode AS "mode!"
               FROM plan_context_overrides o
               JOIN plans p ON p.id = o.plan_id
               JOIN project_context_items i ON i.id = o.item_id AND i.project_id = p.project_id
               WHERE o.plan_id = ?1
               ORDER BY i.sort_order, i.id"#,
            plan,
        )
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|row| {
            Ok(PlanContextOverride {
                item_id: row.item_id.parse().map_err(StoreError::corrupt)?,
                mode: row.mode.parse().map_err(StoreError::corrupt)?,
            })
        })
        .collect()
    }

    /// The items a plan's prompts get: its project's `feeds_plans` items, minus those the plan
    /// excludes, plus those it includes, in the project's order. Empty for a plan with no project.
    pub async fn effective_context(&self, plan_id: PlanId) -> Result<Vec<ContextItem>, StoreError> {
        let plan = plan_id.to_string();
        let mut tx = self.pool.begin().await?;
        plan_project(&mut tx, &plan).await?;
        let mut items = select_items!("WHERE i.plan_id = ?1 ORDER BY i.sort_order, i.id", plan)
            .fetch_all(&mut *tx)
            .await?;
        items.extend(
            select_items!(
                "JOIN plans p ON p.project_id = i.project_id
             LEFT JOIN plan_context_overrides o ON o.plan_id = p.id AND o.item_id = i.id
             WHERE p.id = ?1
               AND CASE o.mode WHEN 'exclude' THEN 0 WHEN 'include' THEN 1 ELSE i.feeds_plans END
             ORDER BY i.sort_order, i.id",
                plan,
            )
            .fetch_all(&mut *tx)
            .await?,
        );
        items.into_iter().map(ContextItem::try_from).collect()
    }

    /// Move a plan's own item to the plan's project, so that other plans can include it. The plan
    /// keeps it: `feeds_plans` stays off and the plan gets an `include` override. Refused when the
    /// plan has no project, or the item is not the plan's own.
    pub async fn promote_context_item(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
    ) -> Result<ContextItem, StoreError> {
        let plan = plan_id.to_string();
        let id = item_id.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let project = plan_project(&mut tx, &plan).await?.ok_or_else(|| {
            StoreError::Invalid("planId: the plan has no project to promote to".to_owned())
        })?;
        let item = require_item(&mut tx, &id).await?;
        if item.owner.plan_id() != Some(plan_id) {
            return Err(StoreError::Invalid(
                "itemId: the context item is not one of the plan's own".to_owned(),
            ));
        }
        sqlx::query!(
            "UPDATE project_context_items SET
                 project_id = ?2, plan_id = NULL, feeds_plans = 0, updated_at = ?3,
                 sort_order = (SELECT coalesce(max(sort_order), 0) + ?4
                               FROM project_context_items WHERE project_id = ?2)
             WHERE id = ?1",
            id,
            project,
            now.0,
            SORT_GAP,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO plan_context_overrides (plan_id, item_id, mode)
             VALUES (?1, ?2, 'include')",
            plan,
            id,
        )
        .execute(&mut *tx)
        .await?;
        let item = require_item(&mut tx, &id).await?;
        let events = [
            record_change(&mut tx, changed(&item), now).await?,
            record_change(&mut tx, Change::PlanContextChanged(plan_id), now).await?,
        ];
        tx.commit().await?;
        self.publish_changes(events);
        self.wake_search();
        Ok(item)
    }
}
