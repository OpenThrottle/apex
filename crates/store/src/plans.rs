//! The `plans` table.

use std::collections::HashMap;

use ot_api::domain::{
    ChainId, LoopId, LoopOrigin, NewPlan, NewPlanTag, Plan, PlanDraft, PlanId, PlanLatestRun,
    PlanListItem, PlanPatch, PlanQueue, PlanQueueKind, PlanSort, PlanTag, ProjectId, RepositoryId,
    RunStatus, TaskId, UnixMillis, WorkStatus, check_tag,
};
use serde_json::Value;
use sqlx::SqliteConnection;

use crate::events::{Change, EntityChanged, record_change};
use crate::{Refusal, Store, StoreError};

/// A `plans` row as SQLite returns it, before the domain types check it.
struct PlanRow {
    id: String,
    title: String,
    description: Option<String>,
    status: String,
    author: String,
    category: String,
    summary: Option<String>,
    created_at: i64,
    updated_at: i64,
    completed_at: Option<i64>,
    assignee: Option<String>,
    run_config_json: Option<String>,
    job_run_hooks_json: Option<String>,
    repository_id: Option<String>,
    project_id: Option<String>,
}

fn parse_json(text: Option<String>) -> Result<Option<Value>, StoreError> {
    text.map(|text| serde_json::from_str(&text).map_err(StoreError::corrupt))
        .transpose()
}

impl TryFrom<PlanRow> for Plan {
    type Error = StoreError;

    fn try_from(row: PlanRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            title: row.title,
            description: row.description,
            status: row.status.parse().map_err(StoreError::corrupt)?,
            author: row.author,
            category: row.category,
            summary: row.summary,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
            completed_at: row.completed_at.map(UnixMillis),
            assignee: row.assignee,
            run_config: parse_json(row.run_config_json)?,
            job_run_hooks: parse_json(row.job_run_hooks_json)?,
            repository_id: row.repository_id,
            project_id: row
                .project_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
        })
    }
}

/// Where a plan page continues from: the last row's sort key and id. Which variant a page
/// returns follows its [`PlanSort`]; passing the other kind back is a bug of the caller's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanKey {
    /// `(created_at, id)` or `(updated_at, id)`, for a time sort.
    At(UnixMillis, PlanId),
    /// `(title, id)`, for a title sort.
    Title(String, PlanId),
}

/// What [`Store::query_plans`] asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanPageQuery {
    /// Start after this row of the sort; `None` starts at the top.
    pub after: Option<PlanKey>,
    /// At most this many plans.
    pub limit: u32,
    /// Only plans in one of these statuses; `None` keeps every status.
    pub statuses: Option<Vec<WorkStatus>>,
    pub project_id: Option<ProjectId>,
    /// Only plans that run in this repository (`plans.repository_id`, as
    /// [`Store::repository_activity`] counts them).
    pub repository_id: Option<RepositoryId>,
    /// Only plans with no project (alongside a `project_id` nothing matches).
    pub no_project: bool,
    /// Only plans whose title contains this, ignoring case; blank keeps every plan.
    pub title: Option<String>,
    pub sort: PlanSort,
}

/// One page of the plans list, from [`Store::page_plans`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanPageRows {
    /// The page's plans in the query's sort, each with its tasks' statuses and titles in run
    /// order and its newest run.
    pub items: Vec<PlanListItem>,
    /// The key to pass as `after` for the next page: the last row's. `None` on the last page.
    pub next: Option<PlanKey>,
    /// Plans per status across the whole table (or the project, repository and title filters), whatever the
    /// status filter; statuses with none are left out. Ordered by status name.
    pub counts: Vec<(WorkStatus, u32)>,
}

/// `needle` as a `LIKE` pattern matching any title that contains it (`\` escapes `%` and `_`);
/// `None` for a blank needle.
pub(crate) fn title_pattern(needle: Option<&str>) -> Option<String> {
    let needle = needle?.trim();
    if needle.is_empty() {
        return None;
    }
    let mut pattern = String::from("%");
    for c in needle.chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    Some(pattern)
}

/// Check the project and repository a plan is about to have (ADR-25): each must exist, and when
/// both are set the repository must be one of the project's. Runs on the write's own connection,
/// so the check and the write are one transaction.
async fn check_plan_target(
    conn: &mut SqliteConnection,
    project: Option<&str>,
    repository: Option<&str>,
) -> Result<(), StoreError> {
    if let Some(project) = project {
        let found = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM projects WHERE id = ?1"#,
            project,
        )
        .fetch_one(&mut *conn)
        .await?;
        if found == 0 {
            return Err(StoreError::NotFound("project"));
        }
    }
    if let Some(repository) = repository {
        let found = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM repositories WHERE id = ?1"#,
            repository,
        )
        .fetch_one(&mut *conn)
        .await?;
        if found == 0 {
            return Err(StoreError::NotFound("repository"));
        }
    }
    if let (Some(project), Some(repository)) = (project, repository) {
        let linked = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM project_repositories
               WHERE project_id = ?1 AND repository_id = ?2"#,
            project,
            repository,
        )
        .fetch_one(&mut *conn)
        .await?;
        if linked == 0 {
            return Err(Refusal::RepositoryNotInProject {
                project_id: project.parse().map_err(StoreError::corrupt)?,
                repository_id: repository.parse().map_err(StoreError::corrupt)?,
            }
            .into());
        }
    }
    Ok(())
}

/// Insert one plan row on `conn`. The caller owns the transaction (or accepts a lone statement).
async fn insert_plan(
    conn: &mut SqliteConnection,
    draft: PlanDraft,
    now: i64,
) -> Result<PlanRow, StoreError> {
    let mut new = draft.plan;
    let tags = std::mem::take(&mut new.tags);
    for tag in &tags {
        check_tag(&tag.tag).map_err(|err| StoreError::Invalid(err.to_string()))?;
    }
    let id = new.id.unwrap_or_else(PlanId::new_v7).to_string();
    let status = draft.status.unwrap_or(WorkStatus::Pending);
    let completed_at = (status == WorkStatus::Completed).then_some(now);
    let status = status.as_str();
    let run_config = new.run_config.map(|v| v.to_string());
    let job_run_hooks = new.job_run_hooks.map(|v| v.to_string());
    let project_id = new.project_id.map(|id| id.to_string());
    check_plan_target(conn, project_id.as_deref(), new.repository_id.as_deref()).await?;
    let row = sqlx::query_as!(
        PlanRow,
        r#"INSERT INTO plans (id, title, description, status, author, category, summary,
                              created_at, updated_at, completed_at, assignee, run_config_json,
                              job_run_hooks_json, repository_id, project_id)
           VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
           RETURNING id AS "id!", title AS "title!", description, status AS "status!",
                     author AS "author!", category AS "category!", summary,
                     created_at AS "created_at!", updated_at AS "updated_at!", completed_at,
                     assignee, run_config_json AS "run_config_json?", job_run_hooks_json AS "job_run_hooks_json?", repository_id AS "repository_id?", project_id AS "project_id?""#,
        id,
        new.title,
        new.description,
        status,
        new.author,
        new.category,
        draft.summary,
        now,
        completed_at,
        new.assignee,
        run_config,
        job_run_hooks,
        new.repository_id,
        project_id,
    )
    .fetch_one(&mut *conn)
    .await?;
    insert_tags(conn, &row.id, &tags, now).await?;
    Ok(row)
}

/// Attach `tags` to the plan `plan_id`; a tag named twice is kept once, as its first mention has it.
async fn insert_tags(
    conn: &mut SqliteConnection,
    plan_id: &str,
    tags: &[NewPlanTag],
    now: i64,
) -> Result<(), StoreError> {
    for tag in tags {
        let dimension = tag.dimension.as_str();
        let source = tag.source.as_str();
        sqlx::query!(
            "INSERT INTO plan_tags (plan_id, tag, dimension, source, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (plan_id, tag) DO NOTHING",
            plan_id,
            tag.tag,
            dimension,
            source,
            now,
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn plan_exists(conn: &mut SqliteConnection, id: &str) -> Result<bool, StoreError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!: i64" FROM plans WHERE id = ?1"#,
        id
    )
    .fetch_one(conn)
    .await?
        > 0)
}

/// A completed plan has work again: it is `PENDING`, as part of the caller's transaction, which
/// publishes the returned change once it has committed. `None` when the plan was not completed
/// (still open, or dropped by hand), which is left as it is.
pub(crate) async fn reopen_plan_in(
    conn: &mut SqliteConnection,
    id: PlanId,
    now: i64,
) -> Result<Option<EntityChanged>, StoreError> {
    let id_text = id.to_string();
    let reopened = sqlx::query!(
        "UPDATE plans SET status = 'PENDING', completed_at = NULL, updated_at = ?2
         WHERE id = ?1 AND status = 'COMPLETED'",
        id_text,
        now,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if reopened == 0 {
        return Ok(None);
    }
    let change = Change::PlanStatusChanged(id);
    Ok(Some(record_change(conn, change, UnixMillis(now)).await?))
}

/// The queue place of each of `ids` (a JSON array of plan ids) that waits to start: its loop
/// `WAITING` for a slot, at its place in the claim order (user loops before agent ones, then
/// oldest first); else its `QUEUED` chain entry, at its place among that chain's queued entries
/// in chain order. A paused, running or finished loop is no place in a queue.
async fn queue_places(
    conn: &mut SqliteConnection,
    ids: &str,
) -> Result<HashMap<PlanId, PlanQueue>, StoreError> {
    let mut places = HashMap::new();
    // Every waiting loop, not only the page's: a position counts the loops ahead of it.
    let mut waiting = Vec::new();
    // A loop is `RUNNING` from the moment its attempt is queued, but waits for a slot until a
    // worker claims the attempt (as `loop_items` reads it), so that counts as waiting too.
    for row in sqlx::query!(
        r#"WITH newest AS (
               SELECT l.id AS loop_id,
                      (SELECT r.status FROM plan_runs r WHERE r.loop_id = l.id
                        ORDER BY r.created_at DESC, r.id DESC LIMIT 1) AS run_status,
                      (SELECT r.created_at FROM plan_runs r WHERE r.loop_id = l.id
                        ORDER BY r.created_at DESC, r.id DESC LIMIT 1) AS run_at
               FROM loops l WHERE l.state IN ('WAITING', 'RUNNING')
           )
           SELECT l.id AS "id!", l.plan_id AS "plan_id!", l.origin AS "origin!",
                  COALESCE(n.run_at, l.created_at) AS "queued_at!: i64"
           FROM loops l JOIN newest n ON n.loop_id = l.id
           WHERE l.state = 'WAITING' OR n.run_status = 'QUEUED'"#,
    )
    .fetch_all(&mut *conn)
    .await?
    {
        let origin: LoopOrigin = row.origin.parse().map_err(StoreError::corrupt)?;
        waiting.push((origin.slot_rank(), row.queued_at, row.id, row.plan_id));
    }
    waiting.sort();
    let wanted: std::collections::HashSet<String> =
        serde_json::from_str(ids).map_err(StoreError::corrupt)?;
    for (index, (_, _, id, plan_id)) in waiting.into_iter().enumerate() {
        if !wanted.contains(&plan_id) {
            continue;
        }
        places.insert(
            plan_id.parse().map_err(StoreError::corrupt)?,
            PlanQueue {
                kind: PlanQueueKind::Slot,
                loop_id: Some(id.parse::<LoopId>().map_err(StoreError::corrupt)?),
                chain_id: None,
                loop_name: None,
                position: u32::try_from(index + 1).map_err(StoreError::corrupt)?,
            },
        );
    }

    let mut ahead: HashMap<String, u32> = HashMap::new();
    for row in sqlx::query!(
        r#"SELECT e.chain_id AS "chain_id!", e.plan_id AS "plan_id!", e.loop_id,
                  c.name AS "name!"
           FROM chain_entries e JOIN chains c ON c.id = e.chain_id
           WHERE e.state = 'QUEUED' AND c.state <> 'STOPPED'
           ORDER BY e.chain_id, e.position, e.created_at, e.plan_id"#,
    )
    .fetch_all(&mut *conn)
    .await?
    {
        let place = ahead.entry(row.chain_id.clone()).or_default();
        *place += 1;
        let position = *place;
        if !wanted.contains(&row.plan_id) {
            continue;
        }
        let plan_id: PlanId = row.plan_id.parse().map_err(StoreError::corrupt)?;
        places.entry(plan_id).or_insert(PlanQueue {
            kind: PlanQueueKind::Chain,
            loop_id: row
                .loop_id
                .map(|id| id.parse::<LoopId>().map_err(StoreError::corrupt))
                .transpose()?,
            chain_id: Some(
                row.chain_id
                    .parse::<ChainId>()
                    .map_err(StoreError::corrupt)?,
            ),
            loop_name: Some(row.name),
            position,
        });
    }
    Ok(places)
}

impl Store {
    /// The queue place of each of `plan_ids` that waits to start (a loop waiting for a slot, or a
    /// queued chain entry), as `plan.page` fills [`PlanListItem::queued`].
    pub async fn plan_queue_places(
        &self,
        plan_ids: &[PlanId],
    ) -> Result<HashMap<PlanId, PlanQueue>, StoreError> {
        let ids = serde_json::to_string(
            &plan_ids
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<String>>(),
        )
        .map_err(StoreError::corrupt)?;
        let mut tx = self.begin().await?;
        let places = queue_places(&mut tx, &ids).await?;
        tx.commit().await?;
        Ok(places)
    }

    pub async fn create_plan(&self, new: NewPlan) -> Result<Plan, StoreError> {
        let draft = PlanDraft {
            plan: new,
            status: None,
            summary: None,
        };
        let mut tx = self.begin().await?;
        let row = insert_plan(&mut tx, draft, UnixMillis::now().0).await?;
        tx.commit().await?;
        self.wake_search();
        row.try_into()
    }

    /// Create plans in one transaction, in order: if any fails, none is created. Each starts at
    /// its draft's status and summary, as a create followed by an update would leave it.
    pub async fn create_plans(&self, drafts: Vec<PlanDraft>) -> Result<Vec<Plan>, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let mut plans = Vec::with_capacity(drafts.len());
        for draft in drafts {
            plans.push(Plan::try_from(insert_plan(&mut tx, draft, now).await?)?);
        }
        tx.commit().await?;
        self.wake_search();
        Ok(plans)
    }

    pub async fn get_plan(&self, id: PlanId) -> Result<Option<Plan>, StoreError> {
        let id = id.to_string();
        sqlx::query_as!(
            PlanRow,
            "SELECT id, title, description, status, author, category, summary,
                    created_at, updated_at, completed_at, assignee, run_config_json,
                    job_run_hooks_json, repository_id, project_id
             FROM plans WHERE id = ?1",
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(Plan::try_from)
        .transpose()
    }

    /// The tags of a plan, oldest first, then alphabetical (a plan's tags are written together, so usually alphabetical).
    pub async fn plan_tags(&self, id: PlanId) -> Result<Vec<PlanTag>, StoreError> {
        let id = id.to_string();
        sqlx::query!(
            "SELECT tag, dimension, source FROM plan_tags WHERE plan_id = ?1
             ORDER BY created_at, tag",
            id,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(PlanTag {
                tag: row.tag,
                dimension: row.dimension.parse().map_err(StoreError::corrupt)?,
                source: row.source.parse().map_err(StoreError::corrupt)?,
            })
        })
        .collect()
    }

    /// Every plan, newest first.
    pub async fn list_plans(&self) -> Result<Vec<Plan>, StoreError> {
        sqlx::query_as!(
            PlanRow,
            "SELECT id, title, description, status, author, category, summary,
                    created_at, updated_at, completed_at, assignee, run_config_json,
                    job_run_hooks_json, repository_id, project_id
             FROM plans ORDER BY created_at DESC, id DESC",
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(Plan::try_from)
        .collect()
    }

    /// Every plan in a project, newest first (see [`Store::page_plans`] to page them).
    pub async fn list_plans_in_project(
        &self,
        project_id: ProjectId,
    ) -> Result<Vec<Plan>, StoreError> {
        let project_id = project_id.to_string();
        sqlx::query_as!(
            PlanRow,
            "SELECT id, title, description, status, author, category, summary,
                    created_at, updated_at, completed_at, assignee, run_config_json,
                    job_run_hooks_json, repository_id, project_id
             FROM plans WHERE project_id = ?1 ORDER BY created_at DESC, id DESC",
            project_id,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(Plan::try_from)
        .collect()
    }

    /// One page of plans, newest created first (`created_at DESC, id DESC`, as
    /// [`Store::list_plans`]): [`Store::query_plans`] with that sort and no title filter.
    pub async fn page_plans(
        &self,
        after: Option<PlanKey>,
        limit: u32,
        statuses: Option<&[WorkStatus]>,
        project_id: Option<ProjectId>,
    ) -> Result<PlanPageRows, StoreError> {
        self.query_plans(PlanPageQuery {
            after,
            limit,
            statuses: statuses.map(<[WorkStatus]>::to_vec),
            project_id,
            repository_id: None,
            no_project: false,
            title: None,
            sort: PlanSort::Created,
        })
        .await
    }

    /// One page of plans in `query.sort`, starting after the key `query.after` and at most
    /// `query.limit` long. Keyset paging: under a created sort a plan created between two page
    /// loads sorts before the first page, so it neither repeats a row nor opens a gap in the
    /// pages after it. (Under an updated or title sort a plan that changes meanwhile can move
    /// across the boundary.) Filtering and sorting happen here, not over loaded rows, because the
    /// list pages: a client holding one page cannot know what the next ones hold.
    ///
    /// The page's tasks and latest runs come from one query each, not one per plan, and the
    /// counts from one `GROUP BY`. All of them read one snapshot.
    pub async fn query_plans(&self, query: PlanPageQuery) -> Result<PlanPageRows, StoreError> {
        let PlanPageQuery {
            after,
            limit,
            statuses,
            project_id,
            repository_id,
            no_project,
            title,
            sort,
        } = query;
        let statuses = statuses.map(|statuses| {
            serde_json::Value::from(
                statuses
                    .iter()
                    .map(|status| status.as_str())
                    .collect::<Vec<_>>(),
            )
            .to_string()
        });
        let project_id = project_id.map(|id| id.to_string());
        let repository_id = repository_id.map(|id| id.to_string());
        let title = title_pattern(title.as_deref());
        // One row more than asked for says whether there is a next page.
        let fetch = i64::from(limit) + 1;
        let limit = usize::try_from(limit).map_err(StoreError::corrupt)?;

        // The key columns of the sort's first row: no key starts before every row (no id sorts
        // above "~": ids are lower-case hex).
        let (after_at, after_title, after_id) = match (&after, sort) {
            (Some(PlanKey::At(at, id)), PlanSort::Created | PlanSort::Updated) => {
                (at.0, None, id.to_string())
            }
            (Some(PlanKey::Title(title, id)), PlanSort::Title) => {
                (i64::MAX, Some(title.clone()), id.to_string())
            }
            (Some(_), _) => {
                return Err(StoreError::Invalid(
                    "the page key is of another sort".to_owned(),
                ));
            }
            (None, _) => (i64::MAX, None, "~".to_owned()),
        };

        // A deferred transaction: the reads below share one snapshot and take no write lock.
        let mut tx = self.pool.begin().await?;
        let mut plans = match sort {
            PlanSort::Created => {
                sqlx::query_as!(
                    PlanRow,
                    r#"SELECT id AS "id!", title AS "title!", description, status AS "status!",
                              author AS "author!", category AS "category!", summary,
                              created_at AS "created_at!", updated_at AS "updated_at!",
                              completed_at, assignee, run_config_json, job_run_hooks_json,
                              repository_id, project_id
                       FROM plans
                       WHERE (created_at, id) < (?1, ?2)
                         AND (?3 IS NULL OR status IN (SELECT value FROM json_each(?3)))
                         AND (?5 IS NULL OR project_id = ?5)
                         AND (NOT ?7 OR project_id IS NULL)
                         AND (?6 IS NULL OR title LIKE ?6 ESCAPE '\')
                         AND (?8 IS NULL OR repository_id = ?8)
                       ORDER BY created_at DESC, id DESC
                       LIMIT ?4"#,
                    after_at,
                    after_id,
                    statuses,
                    fetch,
                    project_id,
                    title,
                    no_project,
                    repository_id,
                )
                .fetch_all(&mut *tx)
                .await?
            }
            PlanSort::Updated => {
                sqlx::query_as!(
                    PlanRow,
                    r#"SELECT id AS "id!", title AS "title!", description, status AS "status!",
                              author AS "author!", category AS "category!", summary,
                              created_at AS "created_at!", updated_at AS "updated_at!",
                              completed_at, assignee, run_config_json, job_run_hooks_json,
                              repository_id, project_id
                       FROM plans
                       WHERE (updated_at, id) < (?1, ?2)
                         AND (?3 IS NULL OR status IN (SELECT value FROM json_each(?3)))
                         AND (?5 IS NULL OR project_id = ?5)
                         AND (NOT ?7 OR project_id IS NULL)
                         AND (?6 IS NULL OR title LIKE ?6 ESCAPE '\')
                         AND (?8 IS NULL OR repository_id = ?8)
                       ORDER BY updated_at DESC, id DESC
                       LIMIT ?4"#,
                    after_at,
                    after_id,
                    statuses,
                    fetch,
                    project_id,
                    title,
                    no_project,
                    repository_id,
                )
                .fetch_all(&mut *tx)
                .await?
            }
            PlanSort::Title => {
                sqlx::query_as!(
                    PlanRow,
                    r#"SELECT id AS "id!", title AS "title!", description, status AS "status!",
                              author AS "author!", category AS "category!", summary,
                              created_at AS "created_at!", updated_at AS "updated_at!",
                              completed_at, assignee, run_config_json, job_run_hooks_json,
                              repository_id, project_id
                       FROM plans
                       WHERE (?1 IS NULL OR (lower(title), id) > (lower(?1), ?2))
                         AND (?3 IS NULL OR status IN (SELECT value FROM json_each(?3)))
                         AND (?5 IS NULL OR project_id = ?5)
                         AND (NOT ?7 OR project_id IS NULL)
                         AND (?6 IS NULL OR title LIKE ?6 ESCAPE '\')
                         AND (?8 IS NULL OR repository_id = ?8)
                       ORDER BY lower(title) ASC, id ASC
                       LIMIT ?4"#,
                    after_title,
                    after_id,
                    statuses,
                    fetch,
                    project_id,
                    title,
                    no_project,
                    repository_id,
                )
                .fetch_all(&mut *tx)
                .await?
            }
        }
        .into_iter()
        .map(Plan::try_from)
        .collect::<Result<Vec<_>, _>>()?;
        let next = if plans.len() > limit {
            plans.truncate(limit);
            plans.last().map(|plan| match sort {
                PlanSort::Created => PlanKey::At(plan.created_at, plan.id),
                PlanSort::Updated => PlanKey::At(plan.updated_at, plan.id),
                PlanSort::Title => PlanKey::Title(plan.title.clone(), plan.id),
            })
        } else {
            None
        };

        let ids = serde_json::Value::from(
            plans
                .iter()
                .map(|plan| plan.id.to_string())
                .collect::<Vec<_>>(),
        )
        .to_string();
        let mut tasks: HashMap<PlanId, Vec<(TaskId, WorkStatus, String, bool)>> = HashMap::new();
        for row in sqlx::query!(
            r#"SELECT plan_id AS "plan_id!", id AS "id!", status AS "status!", title AS "title!",
                      EXISTS (SELECT 1 FROM task_reviews r
                              WHERE r.task_id = tasks.id AND r.state = 'AWAITING')
                          AS "in_review!: bool"
               FROM tasks
               WHERE plan_id IN (SELECT value FROM json_each(?1))
               ORDER BY plan_id, sort_order, created_at, id"#,
            ids,
        )
        .fetch_all(&mut *tx)
        .await?
        {
            let plan_id: PlanId = row.plan_id.parse().map_err(StoreError::corrupt)?;
            let id: TaskId = row.id.parse().map_err(StoreError::corrupt)?;
            let status: WorkStatus = row.status.parse().map_err(StoreError::corrupt)?;
            tasks
                .entry(plan_id)
                .or_default()
                .push((id, status, row.title, row.in_review));
        }

        // Oldest first, so the newest run of a plan is the one left in the map.
        let mut runs: HashMap<PlanId, PlanLatestRun> = HashMap::new();
        for row in sqlx::query!(
            r#"SELECT plan_id AS "plan_id!", status AS "status!", branch FROM plan_runs
               WHERE plan_id IN (SELECT value FROM json_each(?1))
               ORDER BY created_at, id"#,
            ids,
        )
        .fetch_all(&mut *tx)
        .await?
        {
            let plan_id: PlanId = row.plan_id.parse().map_err(StoreError::corrupt)?;
            let status: RunStatus = row.status.parse().map_err(StoreError::corrupt)?;
            runs.insert(
                plan_id,
                PlanLatestRun {
                    status,
                    branch: row.branch,
                },
            );
        }

        let mut queued = queue_places(&mut tx, &ids).await?;

        let counts = sqlx::query!(
            r#"SELECT status AS "status!", count(*) AS "n!: i64" FROM plans
               WHERE (?1 IS NULL OR project_id = ?1)
                 AND (NOT ?3 OR project_id IS NULL)
                 AND (?2 IS NULL OR title LIKE ?2 ESCAPE '\')
                 AND (?4 IS NULL OR repository_id = ?4)
               GROUP BY status ORDER BY status"#,
            project_id,
            title,
            no_project,
            repository_id,
        )
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|row| {
            Ok((
                row.status.parse().map_err(StoreError::corrupt)?,
                u32::try_from(row.n).map_err(StoreError::corrupt)?,
            ))
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
        tx.commit().await?;

        let items = plans
            .into_iter()
            .map(|plan| {
                let rows = tasks.remove(&plan.id).unwrap_or_default();
                PlanListItem {
                    tasks: rows.iter().map(|(id, status, ..)| (*id, *status)).collect(),
                    in_review: rows
                        .iter()
                        .filter(|(.., in_review)| *in_review)
                        .map(|(id, ..)| *id)
                        .collect(),
                    task_titles: rows.into_iter().map(|(_, _, title, _)| title).collect(),
                    latest_run: runs.remove(&plan.id),
                    queued: queued.remove(&plan.id),
                    plan,
                }
            })
            .collect();
        Ok(PlanPageRows {
            items,
            next,
            counts,
        })
    }

    /// Apply a patch. A plan is refused `COMPLETED` (an [`StoreError::Invalid`]) while any of its
    /// tasks is unresolved: BLOCKED, IN_PROGRESS, PENDING or QUEUED. The check and the write are
    /// one statement, so a task cannot slip in between them.
    pub async fn update_plan(&self, id: PlanId, patch: PlanPatch) -> Result<Plan, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let status = patch.status.map(WorkStatus::as_str);
        let text_changed =
            patch.title.is_some() || !patch.description.is_keep() || !patch.summary.is_keep();
        let (set_description, description) = patch.description.into_parts();
        let (set_summary, summary) = patch.summary.into_parts();
        let (set_assignee, assignee) = patch.assignee.into_parts();
        let (set_run_config, run_config) = patch.run_config.into_parts();
        let run_config = run_config.map(|v| v.to_string());
        let (set_hooks, hooks) = patch.job_run_hooks.into_parts();
        let hooks = hooks.map(|v| v.to_string());
        let (set_repository, repository) = patch.repository_id.into_parts();
        let (set_project, project) = patch.project_id.into_parts();
        let project = project.map(|id| id.to_string());
        let retargets = set_repository || set_project;
        let mut tx = self.begin().await?;
        if retargets {
            // Validate the pair the plan will have: the stored values with the patch merged in.
            let current = sqlx::query!(
                "SELECT repository_id, project_id FROM plans WHERE id = ?1",
                id,
            )
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(StoreError::NotFound("plan"))?;
            let merged_repository = if set_repository {
                repository.clone()
            } else {
                current.repository_id
            };
            let merged_project = if set_project {
                project.clone()
            } else {
                current.project_id
            };
            check_plan_target(
                &mut tx,
                merged_project.as_deref(),
                merged_repository.as_deref(),
            )
            .await?;
        }
        let row = sqlx::query_as!(
            PlanRow,
            r#"UPDATE plans SET
                   title = coalesce(?2, title),
                   description = CASE WHEN ?3 THEN ?4 ELSE description END,
                   status = coalesce(?5, status),
                   summary = CASE WHEN ?6 THEN ?7 ELSE summary END,
                   assignee = CASE WHEN ?9 THEN ?10 ELSE assignee END,
                   run_config_json = CASE WHEN ?11 THEN ?12 ELSE run_config_json END,
                   job_run_hooks_json = CASE WHEN ?13 THEN ?14 ELSE job_run_hooks_json END,
                   repository_id = CASE WHEN ?15 THEN ?16 ELSE repository_id END,
                   author = coalesce(?17, author),
                   category = coalesce(?18, category),
                   project_id = CASE WHEN ?19 THEN ?20 ELSE project_id END,
                   updated_at = ?8,
                   completed_at = CASE
                       WHEN ?5 = 'COMPLETED' THEN coalesce(completed_at, ?8)
                       WHEN ?5 IS NOT NULL THEN NULL
                       ELSE completed_at END
               WHERE id = ?1
                 AND NOT (coalesce(?5, '') = 'COMPLETED' AND EXISTS (
                     SELECT 1 FROM tasks
                     WHERE plan_id = ?1
                       AND status IN ('BLOCKED', 'IN_PROGRESS', 'PENDING', 'QUEUED')))
               RETURNING id AS "id!", title AS "title!", description, status AS "status!",
                         author AS "author!", category AS "category!", summary,
                         created_at AS "created_at!", updated_at AS "updated_at!", completed_at,
                         assignee, run_config_json AS "run_config_json?", job_run_hooks_json AS "job_run_hooks_json?", repository_id AS "repository_id?", project_id AS "project_id?""#,
            id,
            patch.title,
            set_description,
            description,
            status,
            set_summary,
            summary,
            now,
            set_assignee,
            assignee,
            set_run_config,
            run_config,
            set_hooks,
            hooks,
            set_repository,
            repository,
            patch.author,
            patch.category,
            set_project,
            project,
        )
        .fetch_optional(&mut *tx)
        .await?;
        match row {
            Some(row) => {
                tx.commit().await?;
                if text_changed {
                    self.wake_search();
                }
                row.try_into()
            }
            None => {
                // Not updated: either there is no such plan, or the guard refused it.
                let unresolved = sqlx::query_scalar!(
                    r#"SELECT count(*) AS "n!: i64" FROM tasks
                       WHERE plan_id = ?1
                         AND status IN ('BLOCKED', 'IN_PROGRESS', 'PENDING', 'QUEUED')"#,
                    id,
                )
                .fetch_one(&mut *tx)
                .await?;
                if plan_exists(&mut tx, &id).await? {
                    Err(StoreError::Invalid(format!(
                        "a plan cannot be COMPLETED while {unresolved} of its tasks are unresolved \
                         (BLOCKED, IN_PROGRESS, PENDING or QUEUED)"
                    )))
                } else {
                    Err(StoreError::NotFound("plan"))
                }
            }
        }
    }

    /// Delete a plan; its tasks, runs, sessions, output and messages go with it.
    pub async fn delete_plan(&self, id: PlanId) -> Result<(), StoreError> {
        let id = id.to_string();
        let done = sqlx::query!("DELETE FROM plans WHERE id = ?1", id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("plan"));
        }
        self.wake_search();
        Ok(())
    }
}
