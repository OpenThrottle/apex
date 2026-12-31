//! Writing a v1 [`Snapshot`] into the apex SQLite file.
//!
//! Every statement here is an upsert addressed by a v1 id (or, for plan output, the `v1_id`
//! column; for ledger artifacts, their identity), and the only `DELETE` clears the tags of a plan
//! this run imports (`plan_tags`). That is what makes the write rules of the crate docs hold: rows
//! v2 created have other ids, so nothing here can reach them. Runtime `sqlx::query` is used (like `ot-search`) rather than the compile-checked macros:
//! the importer's life ends at cutover, and the tests below run every statement against the real
//! migrated schema.

use std::collections::{HashMap, HashSet};

use anyhow::Context;
use ot_search::{Chunk, DIMS, Entity, Index, plain_text};
use ot_store::Store;
use ot_store::domain::{
    AgentAccountId, AgentAccountRecord, AutomationRunStatus, CHAT_GROUP_NAME_MAX, ChatAccess,
    ChatGroupId, ChatId, ChatTurn, ChatTurnId, SearchSource, TagDimension, TagSource, TurnStatus,
    UnixMillis, check_tag, project_color_for,
};
use sqlx::SqliteConnection;

use crate::automation;
use crate::chat;
use crate::primaries::{self, Checkouts, Unusable};
use crate::rows::{self, Shipped};
use crate::summary::{Summary, TableSummary};
use crate::v1::{self, Snapshot};

/// The only embedding model whose vectors v2's embedder is compatible with (median cosine 0.992).
const MODEL: &str = "nomic-embed-text-v1.5";

/// What the tables written so far make known to the later ones.
#[derive(Debug, Default)]
struct Known {
    /// v1 repository id to the v2 repository id (the same unless v2 already had the remote).
    repositories: HashMap<String, String>,
    /// `owner/name`, lower-cased, to the v2 repository id.
    repository_keys: HashMap<String, String>,
    /// v1 checkout id to the v2 checkout id, for checkouts that are in v2.
    checkouts: HashMap<String, String>,
    /// v1 ids of the projects this run wrote (v2 keeps v1's id for them).
    projects: HashSet<String>,
    plans: HashSet<String>,
    /// Task id to its plan id.
    tasks: HashMap<String, String>,
    runs: HashSet<String>,
    /// v1 agent account id to the v2 account (v1's own id, unless v2 already had that login).
    accounts: HashMap<String, AgentAccountRecord>,
    /// v1 ids of the chat groups this run wrote (v2 keeps v1's id for them).
    chat_groups: HashSet<String>,
}

/// Import `snapshot` into `store`. Phase one (everything but the search index) is one
/// transaction; phase two writes the stored vectors into the search index.
pub async fn import(store: &Store, snapshot: &Snapshot) -> anyhow::Result<Summary> {
    import_with(store, snapshot, Checkouts::Verify).await
}

/// [`import`], with `mode` choosing whether primary checkouts are looked at on disk.
pub async fn import_with(
    store: &Store,
    snapshot: &Snapshot,
    mode: Checkouts,
) -> anyhow::Result<Summary> {
    let unusable = primaries::unusable(snapshot, mode).await?;
    let mut known = Known::default();
    let mut summary = Summary::default();
    let mut tx = store
        .pool()
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("cannot lock the SQLite file for writing")?;
    // Rows may be written before the rows they reference (a task before its parent).
    sqlx::query("PRAGMA defer_foreign_keys = ON")
        .execute(&mut *tx)
        .await?;
    summary
        .tables
        .push(repositories(&mut tx, snapshot, &mut known).await?);
    summary
        .tables
        .push(checkouts(&mut tx, snapshot, &unusable, &mut known).await?);
    summary
        .tables
        .push(projects(&mut tx, snapshot, &mut known).await?);
    summary
        .tables
        .push(plans(&mut tx, snapshot, &mut known).await?);
    summary
        .tables
        .push(project_repositories(&mut tx, snapshot, &known).await?);
    summary
        .tables
        .push(plan_tags(&mut tx, snapshot, &known).await?);
    summary
        .tables
        .push(tasks(&mut tx, snapshot, &mut known).await?);
    summary
        .tables
        .push(runs(&mut tx, snapshot, &mut known).await?);
    summary
        .tables
        .push(sessions(&mut tx, snapshot, &known).await?);
    summary
        .tables
        .push(output(&mut tx, snapshot, &known).await?);
    summary
        .tables
        .push(artifacts(&mut tx, snapshot, &known).await?);
    summary.tables.push(notes(&mut tx, snapshot).await?);
    summary
        .tables
        .push(messages(&mut tx, snapshot, &known).await?);
    summary
        .tables
        .push(agent_accounts(&mut tx, snapshot, &mut known).await?);
    summary
        .tables
        .push(chat_groups(&mut tx, snapshot, &mut known).await?);
    let (conversations, conversation_messages) = chats(&mut tx, snapshot, &known).await?;
    summary.tables.push(conversations);
    summary.tables.push(conversation_messages);
    let (jobs, job_runs) = scheduled_jobs(&mut tx, snapshot, &known).await?;
    summary.tables.push(jobs);
    summary.tables.push(job_runs);
    tx.commit().await.context("committing the import")?;

    let (plan_vectors, task_vectors) = embeddings(store, snapshot, &known).await?;
    summary.tables.push(plan_vectors);
    summary.tables.push(task_vectors);
    Ok(summary)
}

async fn repositories(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &mut Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("repositories", snapshot.repositories.len());
    for repo in &snapshot.repositories {
        if repo.deleted {
            table.skip("deleted in v1");
            continue;
        }
        if let Some(url) = &repo.remote_url {
            let existing: Option<String> =
                sqlx::query_scalar("SELECT id FROM repositories WHERE remote_url = ?1")
                    .bind(url)
                    .fetch_optional(&mut *conn)
                    .await?;
            if let Some(existing) = existing.filter(|id| *id != repo.id) {
                // Registered in v2 by hand: keep that row, point v1's references at it.
                known.repositories.insert(repo.id.clone(), existing.clone());
                index_repository(known, repo, &existing);
                table
                    .skip("remote already registered in v2 (v2 row kept; v1 references follow it)");
                continue;
            }
        }
        sqlx::query(
            "INSERT INTO repositories (id, name, remote_url, default_branch, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, remote_url = excluded.remote_url,
                 default_branch = excluded.default_branch, created_at = excluded.created_at,
                 updated_at = excluded.updated_at",
        )
        .bind(&repo.id)
        .bind(&repo.name)
        .bind(&repo.remote_url)
        .bind(&repo.default_branch)
        .bind(repo.created_at)
        .bind(repo.updated_at)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("repository {}", repo.id))?;
        known.repositories.insert(repo.id.clone(), repo.id.clone());
        index_repository(known, repo, &repo.id);
        table.imported += 1;
    }
    Ok(table)
}

fn index_repository(known: &mut Known, repo: &v1::Repository, v2_id: &str) {
    known
        .repository_keys
        .insert(rows::repo_key(&repo.name), v2_id.to_owned());
    if let Some(key) = repo.remote_url.as_deref().and_then(rows::repo_key_of_url) {
        known.repository_keys.insert(key, v2_id.to_owned());
    }
}

/// `repository_checkouts`: live v1 checkouts, upserted by v1 id.
///
/// A repository has at most one primary (migration 0046's unique index), so a primary is imported
/// as one only when its folder is a git work tree with the repository's `origin` (`unusable`) and
/// the repository has no other primary yet. One that fails the check is skipped; a valid one that
/// comes second (or finds a primary v2 already has) becomes a worktree, with a warning.
async fn checkouts(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    unusable: &Unusable,
    known: &mut Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("repository_checkouts", snapshot.checkouts.len());
    for checkout in &snapshot.checkouts {
        if checkout.deleted {
            table.skip("deregistered in v1");
            continue;
        }
        let Some(repository) = known.repositories.get(&checkout.repository_id) else {
            table.skip("its repository was not imported");
            continue;
        };
        if !matches!(checkout.kind.as_str(), "primary" | "worktree") {
            table.skip("kind is neither primary nor worktree");
            continue;
        }
        if !checkout.path.starts_with('/') || checkout.path.len() < 2 {
            table.skip("path is not absolute");
            continue;
        }
        let mut kind = checkout.kind.as_str();
        if kind == "primary" {
            if let Some(why) = unusable.reason(&checkout.id) {
                table.skip(format!("primary checkout {} {why}", checkout.path));
                continue;
            }
            let other: Option<String> = sqlx::query_scalar(
                "SELECT path FROM repository_checkouts
                 WHERE repository_id = ?1 AND kind = 'primary' AND id != ?2",
            )
            .bind(repository)
            .bind(&checkout.id)
            .fetch_optional(&mut *conn)
            .await?;
            if let Some(other) = other {
                kind = "worktree";
                table.warnings.push(format!(
                    "{} is imported as a worktree: the repository's primary checkout is already {other}",
                    checkout.path
                ));
            }
        }
        let existing: Option<String> =
            sqlx::query_scalar("SELECT id FROM repository_checkouts WHERE path = ?1")
                .bind(&checkout.path)
                .fetch_optional(&mut *conn)
                .await?;
        if let Some(existing) = existing.filter(|id| *id != checkout.id) {
            known.checkouts.insert(checkout.id.clone(), existing);
            table.skip("path already registered (in v2, or by another v1 checkout); that row is kept and references follow it");
            continue;
        }
        sqlx::query(
            "INSERT INTO repository_checkouts
                 (id, repository_id, kind, path, display_name, foreign_skill_injection_enabled,
                  created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (id) DO UPDATE SET repository_id = excluded.repository_id,
                 kind = excluded.kind, path = excluded.path, display_name = excluded.display_name,
                 foreign_skill_injection_enabled = excluded.foreign_skill_injection_enabled,
                 created_at = excluded.created_at, updated_at = excluded.updated_at",
        )
        .bind(&checkout.id)
        .bind(repository)
        .bind(kind)
        .bind(&checkout.path)
        .bind(&checkout.display_name)
        .bind(i64::from(checkout.foreign_skill_injection))
        .bind(checkout.created_at)
        .bind(checkout.updated_at)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("checkout {}", checkout.id))?;
        known
            .checkouts
            .insert(checkout.id.clone(), checkout.id.clone());
        table.imported += 1;
    }
    Ok(table)
}

/// `projects`: live v1 projects, upserted by v1 id. v1 owns the name, description and timestamps.
/// v1 has no colour or abbreviation, so those are apex's: a new row gets the seeded palette colour
/// ([`project_color_for`] of its id, so a re-run picks the same one) and a null abbreviation (derived
/// from the name), and a conflict leaves the colour, abbreviation and avatar alone, so a choice made
/// in apex survives the next run. v1's `nx_project_name` is deprecated there and not carried.
async fn projects(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &mut Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("projects", snapshot.projects.len());
    for project in &snapshot.projects {
        if project.deleted {
            table.skip("deleted in v1 (an earlier import of it is left as is)");
            continue;
        }
        if project.name.trim().is_empty() {
            table.skip("its name is blank");
            continue;
        }
        sqlx::query(
            "INSERT INTO projects (id, name, description, color, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name,
                 description = excluded.description, created_at = excluded.created_at,
                 updated_at = excluded.updated_at",
        )
        .bind(&project.id)
        .bind(&project.name)
        .bind(&project.description)
        .bind(project_color_for(&project.id).as_str())
        .bind(project.created_at)
        .bind(project.updated_at)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("project {}", project.id))?;
        known.projects.insert(project.id.clone());
        table.imported += 1;
    }
    Ok(table)
}

/// `project_repositories`: for each project this run imported, the links become exactly v1's (an
/// extra link is deleted, a missing one inserted), so v1 wins; links of a project created in apex
/// are never addressed. A link whose project or repository was not imported is skipped.
///
/// A plan's repository has to be one of its project's (ADR-25, kept by the store on every write),
/// but v1 does not enforce that. Where an imported plan breaks it, the link is added and a warning
/// says so, rather than leave a plan apex would refuse to save again. The added links are part of
/// the project's wanted set, so a re-run keeps them and warns the same way.
async fn project_repositories(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("project_repositories", snapshot.project_repositories.len());
    // project id -> repository id -> created_at, in v1's order.
    let mut wanted: HashMap<&str, HashMap<String, i64>> = HashMap::new();
    for link in &snapshot.project_repositories {
        if !known.projects.contains(&link.project_id) {
            table.skip("its project was not imported");
            continue;
        }
        let Some(repository) = known.repositories.get(&link.repository_id) else {
            table.skip("its repository was not imported");
            continue;
        };
        let links = wanted.entry(&link.project_id).or_default();
        if links.contains_key(repository) {
            table.merged += 1;
            continue;
        }
        links.insert(repository.clone(), link.created_at);
        table.imported += 1;
    }
    for plan in snapshot
        .plans
        .iter()
        .filter(|plan| known.plans.contains(&plan.id))
    {
        let (Some(project), Some(repository)) = (
            plan.project_id
                .as_deref()
                .filter(|id| known.projects.contains(*id)),
            plan.repository_id
                .as_ref()
                .and_then(|id| known.repositories.get(id)),
        ) else {
            continue;
        };
        let links = wanted.entry(project).or_default();
        if !links.contains_key(repository) {
            links.insert(repository.clone(), plan.updated_at);
            let message = format!(
                "linked repository {repository} to project {project} for plan {}",
                plan.id
            );
            tracing::warn!("{message}");
            table.warnings.push(message);
        }
    }
    for project in &known.projects {
        let links = wanted.get(project.as_str());
        let existing: Vec<String> = sqlx::query_scalar(
            "SELECT repository_id FROM project_repositories WHERE project_id = ?1",
        )
        .bind(project)
        .fetch_all(&mut *conn)
        .await?;
        for repository in existing {
            if !links.is_some_and(|links| links.contains_key(&repository)) {
                sqlx::query(
                    "DELETE FROM project_repositories WHERE project_id = ?1 AND repository_id = ?2",
                )
                .bind(project)
                .bind(&repository)
                .execute(&mut *conn)
                .await?;
            }
        }
    }
    for (project, links) in &wanted {
        for (repository, created_at) in links {
            sqlx::query(
                "INSERT INTO project_repositories (project_id, repository_id, created_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (project_id, repository_id) DO UPDATE SET created_at = excluded.created_at",
            )
            .bind(project)
            .bind(repository)
            .bind(created_at)
            .execute(&mut *conn)
            .await
            .with_context(|| format!("link of project {project} and repository {repository}"))?;
        }
    }
    table.warnings.sort();
    Ok(table)
}

async fn plans(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &mut Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("plans", snapshot.plans.len());
    for plan in &snapshot.plans {
        if plan.deleted {
            table.skip("deleted in v1 (an earlier import of it is left as is)");
            continue;
        }
        let Some(status) = rows::status(&plan.status) else {
            table.skip(format!("unknown status {}", plan.status));
            continue;
        };
        // A foreign key since migration 0019: follow a repository that was remapped, and drop the
        // link to one this import did not write (deleted in v1), rather than fail the plan.
        let repository_id = plan
            .repository_id
            .as_ref()
            .and_then(|id| known.repositories.get(id).cloned());
        // The same for the project: one v1 deleted (or this run skipped) leaves the plan with none.
        let project_id = plan
            .project_id
            .as_ref()
            .filter(|id| known.projects.contains(*id));
        sqlx::query(
            "INSERT INTO plans (id, title, description, status, author, category, summary,
                 assignee, run_config_json, job_run_hooks_json, repository_id,
                 created_at, updated_at, completed_at, project_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT (id) DO UPDATE SET title = excluded.title,
                 description = excluded.description, status = excluded.status,
                 author = excluded.author, category = excluded.category,
                 summary = excluded.summary, assignee = excluded.assignee,
                 run_config_json = excluded.run_config_json,
                 job_run_hooks_json = excluded.job_run_hooks_json,
                 repository_id = excluded.repository_id, created_at = excluded.created_at,
                 updated_at = excluded.updated_at, completed_at = excluded.completed_at,
                 project_id = excluded.project_id",
        )
        .bind(&plan.id)
        .bind(&plan.title)
        .bind(&plan.description)
        .bind(status)
        .bind(&plan.author)
        .bind(&plan.category)
        .bind(&plan.summary)
        .bind(&plan.assignee)
        .bind(rows::json_text(plan.run_config.as_deref()))
        .bind(rows::json_text(plan.job_run_hooks.as_deref()))
        .bind(repository_id)
        .bind(plan.created_at)
        .bind(plan.updated_at)
        .bind(plan.completed_at)
        .bind(project_id)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("plan {}", plan.id))?;
        known.plans.insert(plan.id.clone());
        table.imported += 1;
    }
    Ok(table)
}

/// `plan_tags`: the tags of each imported plan are replaced by v1's, so a tag removed in v1 goes
/// from the copy too. Only plans imported in this run are addressed, so a v2-created plan's tags
/// (and those of a plan v1 has since deleted) are never touched.
async fn plan_tags(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("plan_tags", snapshot.plan_tags.len());
    for plan in &known.plans {
        sqlx::query("DELETE FROM plan_tags WHERE plan_id = ?1")
            .bind(plan)
            .execute(&mut *conn)
            .await
            .with_context(|| format!("clearing the tags of plan {plan}"))?;
    }
    for tag in &snapshot.plan_tags {
        if !known.plans.contains(&tag.plan_id) {
            table.skip("its plan was not imported");
            continue;
        }
        if let Err(err) = check_tag(&tag.tag) {
            table.skip(err.to_string());
            continue;
        }
        let (Ok(dimension), Ok(source)) = (
            tag.dimension.parse::<TagDimension>(),
            tag.source.parse::<TagSource>(),
        ) else {
            table.skip(format!(
                "unknown dimension {} or source {}",
                tag.dimension, tag.source
            ));
            continue;
        };
        sqlx::query(
            "INSERT INTO plan_tags (plan_id, tag, dimension, source, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (plan_id, tag) DO UPDATE SET dimension = excluded.dimension,
                 source = excluded.source, created_at = excluded.created_at",
        )
        .bind(&tag.plan_id)
        .bind(&tag.tag)
        .bind(dimension.as_str())
        .bind(source.as_str())
        .bind(tag.created_at)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("tag {} of plan {}", tag.tag, tag.plan_id))?;
        table.imported += 1;
    }
    Ok(table)
}

async fn tasks(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &mut Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("tasks", snapshot.tasks.len());
    // First decide which tasks come in, so a parent link can be checked against the set.
    let mut accepted = Vec::new();
    for task in &snapshot.tasks {
        if task.deleted {
            table.skip("deleted in v1 (an earlier import of it is left as is)");
        } else if !known.plans.contains(&task.plan_id) {
            table.skip("its plan was not imported");
        } else if let Some(status) = rows::status(&task.status) {
            known.tasks.insert(task.id.clone(), task.plan_id.clone());
            accepted.push((task, status));
        } else {
            table.skip(format!("unknown status {}", task.status));
        }
    }
    for (task, status) in accepted {
        let parent = task
            .parent_task_id
            .as_ref()
            .filter(|parent| **parent != task.id && known.tasks.contains_key(*parent));
        sqlx::query(
            "INSERT INTO tasks (id, plan_id, title, description, category, status, summary,
                 assignee, requirements, wave, parent_task_id, skill_slug, sort_order,
                 created_at, updated_at, completed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
             ON CONFLICT (id) DO UPDATE SET plan_id = excluded.plan_id, title = excluded.title,
                 description = excluded.description, category = excluded.category,
                 status = excluded.status, summary = excluded.summary,
                 assignee = excluded.assignee, requirements = excluded.requirements,
                 wave = excluded.wave, parent_task_id = excluded.parent_task_id,
                 skill_slug = excluded.skill_slug, sort_order = excluded.sort_order,
                 created_at = excluded.created_at, updated_at = excluded.updated_at,
                 completed_at = excluded.completed_at",
        )
        .bind(&task.id)
        .bind(&task.plan_id)
        .bind(&task.title)
        .bind(&task.description)
        .bind(&task.category)
        .bind(status)
        .bind(&task.summary)
        .bind(&task.assignee)
        .bind(rows::requirements(&task.requirements))
        .bind(task.wave.filter(|wave| *wave >= 1))
        .bind(parent)
        .bind(&task.skill_slug)
        .bind(task.sort_order)
        .bind(task.created_at)
        .bind(task.updated_at)
        .bind(task.completed_at)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("task {}", task.id))?;
        table.imported += 1;
    }
    Ok(table)
}

async fn runs(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &mut Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("plan_runs", snapshot.runs.len());
    // A run keeps the path of its folder even when the checkout was deregistered in v1.
    let paths: HashMap<&str, &str> = snapshot
        .checkouts
        .iter()
        .map(|checkout| (checkout.id.as_str(), checkout.path.as_str()))
        .collect();
    for run in &snapshot.runs {
        if !known.plans.contains(&run.plan_id) {
            table.skip("its plan was not imported");
            continue;
        }
        let (status, reason) = rows::run_status(&run.status, run.settled_reason.as_deref());
        let checkout_id = run
            .checkout_id
            .as_ref()
            .and_then(|id| known.checkouts.get(id));
        let path = run
            .checkout_id
            .as_deref()
            .and_then(|id| paths.get(id))
            .copied();
        // v1 has no settled time: a settled run last changed when it settled.
        sqlx::query(
            "INSERT INTO plan_runs (id, plan_id, driver, model, branch, checkout, checkout_id,
                 status, attempts, cancel_requested_at, last_heartbeat_at, created_at, updated_at,
                 settled_at, settled_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9, ?10, ?11, ?12, ?12, ?13)
             ON CONFLICT (id) DO UPDATE SET plan_id = excluded.plan_id, driver = excluded.driver,
                 model = excluded.model, branch = excluded.branch, checkout = excluded.checkout,
                 checkout_id = excluded.checkout_id, status = excluded.status,
                 attempts = excluded.attempts, cancel_requested_at = excluded.cancel_requested_at,
                 last_heartbeat_at = excluded.last_heartbeat_at, created_at = excluded.created_at,
                 updated_at = excluded.updated_at, settled_at = excluded.settled_at,
                 settled_reason = excluded.settled_reason",
        )
        .bind(&run.id)
        .bind(&run.plan_id)
        .bind(&run.driver)
        .bind(&run.model)
        .bind(&run.branch)
        .bind(path)
        .bind(checkout_id)
        .bind(status)
        .bind(run.cancel_requested_at)
        .bind(run.last_heartbeat_at)
        .bind(run.created_at)
        .bind(run.updated_at)
        .bind(reason)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("run {}", run.id))?;
        known.runs.insert(run.id.clone());
        table.imported += 1;
    }
    Ok(table)
}

async fn sessions(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("work_sessions", snapshot.sessions.len());
    let subjects = rows::group_by(&snapshot.subjects, |subject| subject.session_id.clone());
    let mut written = 0;
    for session in &snapshot.sessions {
        let own = subjects.get(&session.id).map_or(&[][..], Vec::as_slice);
        let planned = match rows::session_rows(&session.id, own, &known.tasks) {
            Ok(planned) => planned,
            Err(reason) => {
                table.skip(reason);
                continue;
            }
        };
        // Imported sessions are closed: v2 allows one open session per plan, and a session v1
        // never ended is not work in progress in v2.
        let ended_at = session
            .ended_at
            .unwrap_or(session.started_at)
            .max(session.started_at);
        for row in planned {
            sqlx::query(
                "INSERT INTO work_sessions (id, plan_id, task_id, model, started_at, ended_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (id) DO UPDATE SET plan_id = excluded.plan_id,
                     task_id = excluded.task_id, model = excluded.model,
                     started_at = excluded.started_at, ended_at = excluded.ended_at",
            )
            .bind(&row.id)
            .bind(&row.plan_id)
            .bind(&row.task_id)
            .bind(&session.model)
            .bind(session.started_at)
            .bind(ended_at)
            .execute(&mut *conn)
            .await
            .with_context(|| format!("work session {}", session.id))?;
            written += 1;
        }
        table.imported += 1;
    }
    table.detail = Some(format!(
        "{written} v2 rows written: one per session and task; sessions v1 never ended are closed"
    ));
    Ok(table)
}

async fn output(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("plan_output_stream", snapshot.output.len());
    for chunk in &snapshot.output {
        if !known.plans.contains(&chunk.plan_id) {
            table.skip("its plan was not imported");
            continue;
        }
        let task_id = chunk
            .task_id
            .as_ref()
            .filter(|task| known.tasks.contains_key(*task));
        sqlx::query(
            "INSERT INTO plan_output (v1_id, plan_id, task_id, iteration, content, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (v1_id) WHERE v1_id IS NOT NULL DO UPDATE SET
                 plan_id = excluded.plan_id, task_id = excluded.task_id,
                 iteration = excluded.iteration, content = excluded.content,
                 created_at = excluded.created_at",
        )
        .bind(&chunk.id)
        .bind(&chunk.plan_id)
        .bind(task_id)
        .bind(chunk.iteration)
        .bind(&chunk.content)
        .bind(chunk.created_at)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("plan output {}", chunk.id))?;
        table.imported += 1;
    }
    Ok(table)
}

/// One shipped commit or pull request, however many v1 artifacts recorded it.
struct Group<'a> {
    shipped: Shipped,
    members: Vec<&'a v1::Artifact>,
}

async fn artifacts(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("work_artifacts", snapshot.artifacts.len());
    let subjects = rows::group_by(&snapshot.subjects, |subject| subject.session_id.clone());
    let session_runs: HashMap<&str, &str> = snapshot
        .sessions
        .iter()
        .filter_map(|session| Some((session.id.as_str(), session.plan_run_id.as_deref()?)))
        .collect();

    // The same commit or pull request is often recorded by several v1 sessions; v2 has one row
    // per identity and attaches every session's subjects to it. `artifacts` is in produced order,
    // so the first member of a group is the canonical one and keeps its id.
    let mut groups: Vec<Group<'_>> = Vec::new();
    let mut at: HashMap<Shipped, usize> = HashMap::new();
    for artifact in &snapshot.artifacts {
        match rows::shipped(artifact) {
            Err(reason) => table.skip(reason),
            Ok(shipped) => match at.get(&shipped) {
                Some(&index) => groups[index].members.push(artifact),
                None => {
                    at.insert(shipped.clone(), groups.len());
                    groups.push(Group {
                        shipped,
                        members: vec![artifact],
                    });
                }
            },
        }
    }

    for group in groups {
        let size = group.members.len();
        let canonical = group.members[0];
        let Some(repository) = known.repository_keys.get(&group.shipped.repo) else {
            for _ in 0..size {
                table.skip("repository was not imported");
            }
            continue;
        };
        // v2 may already record this commit under an id of its own: leave that row alone.
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT id FROM work_artifacts WHERE kind = ?1 AND repository_id = ?2 AND external_key = ?3",
        )
        .bind(group.shipped.kind)
        .bind(repository)
        .bind(&group.shipped.key)
        .fetch_optional(&mut *conn)
        .await?;
        if existing.as_ref().is_some_and(|id| *id != canonical.id) {
            for _ in 0..size {
                table.skip("already recorded in v2 (v2 row kept)");
            }
            continue;
        }

        let mut attach: Vec<(&str, Option<&str>, i64)> = Vec::new();
        for member in &group.members {
            for subject in subjects.get(&member.session_id).into_iter().flatten() {
                if !known.plans.contains(&subject.plan_id) {
                    continue;
                }
                if let Some(task) = &subject.task_id
                    && known.tasks.get(task) != Some(&subject.plan_id)
                {
                    continue;
                }
                attach.push((
                    &subject.plan_id,
                    subject.task_id.as_deref(),
                    subject.attached_at,
                ));
            }
        }
        if attach.is_empty() {
            for _ in 0..size {
                table.skip("no importable plan or task to attach it to");
            }
            continue;
        }
        let run_id = group
            .members
            .iter()
            .filter_map(|member| session_runs.get(member.session_id.as_str()))
            .find(|run| known.runs.contains(**run))
            .copied();

        sqlx::query(
            "INSERT INTO work_artifacts (id, kind, repository_id, external_key, sha, pr_number,
                 run_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (id) DO UPDATE SET kind = excluded.kind,
                 repository_id = excluded.repository_id, external_key = excluded.external_key,
                 sha = excluded.sha, pr_number = excluded.pr_number, run_id = excluded.run_id,
                 created_at = excluded.created_at",
        )
        .bind(&canonical.id)
        .bind(group.shipped.kind)
        .bind(repository)
        .bind(&group.shipped.key)
        .bind(&group.shipped.sha)
        .bind(group.shipped.pr_number)
        .bind(run_id)
        .bind(canonical.produced_at)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("artifact {}", canonical.id))?;
        for (plan, task, attached_at) in attach {
            sqlx::query(
                "INSERT INTO work_artifact_subjects (artifact_id, plan_id, task_id, attached_at)
                 VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING",
            )
            .bind(&canonical.id)
            .bind(plan)
            .bind(task)
            .bind(attached_at)
            .execute(&mut *conn)
            .await
            .with_context(|| format!("artifact subject of {}", canonical.id))?;
        }
        table.imported += 1;
        table.merged += size - 1;
    }
    Ok(table)
}

async fn notes(conn: &mut SqliteConnection, snapshot: &Snapshot) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("notes", snapshot.notes.len());
    for note in &snapshot.notes {
        if note.deleted {
            table.skip("deleted in v1 (an earlier import of it is left as is)");
            continue;
        }
        sqlx::query(
            "INSERT INTO notes (id, content, author, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (id) DO UPDATE SET content = excluded.content, author = excluded.author,
                 created_at = excluded.created_at, updated_at = excluded.updated_at",
        )
        .bind(&note.id)
        .bind(&note.content)
        .bind(&note.author)
        .bind(note.created_at)
        .bind(note.updated_at)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("note {}", note.id))?;
        table.imported += 1;
    }
    Ok(table)
}

async fn messages(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("plan_messages", snapshot.messages.len());
    for message in &snapshot.messages {
        if !known.plans.contains(&message.plan_id) {
            table.skip("its plan was not imported");
            continue;
        }
        if !matches!(message.kind.as_str(), "STEER" | "QUEUE") {
            table.skip(format!("unknown kind {}", message.kind));
            continue;
        }
        if message.body.trim().is_empty() {
            table.skip("blank body");
            continue;
        }
        let delivered = match message.status.as_str() {
            "PENDING" => None,
            "DELIVERED" => Some(message.delivered_at.unwrap_or(message.updated_at)),
            other => {
                table.skip(format!("unknown status {other}"));
                continue;
            }
        };
        let run = message
            .plan_run_id
            .as_ref()
            .filter(|run| known.runs.contains(*run));
        let task = message
            .delivered_to_task_id
            .as_ref()
            .filter(|task| known.tasks.contains_key(*task));
        sqlx::query(
            "INSERT INTO plan_messages (id, plan_id, kind, body, status, delivered_to_run_id,
                 delivered_to_task_id, created_at, delivered_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (id) DO UPDATE SET plan_id = excluded.plan_id, kind = excluded.kind,
                 body = excluded.body, status = excluded.status,
                 delivered_to_run_id = excluded.delivered_to_run_id,
                 delivered_to_task_id = excluded.delivered_to_task_id,
                 created_at = excluded.created_at, delivered_at = excluded.delivered_at",
        )
        .bind(&message.id)
        .bind(&message.plan_id)
        .bind(&message.kind)
        .bind(&message.body)
        .bind(&message.status)
        .bind(run)
        .bind(task)
        .bind(message.created_at)
        .bind(delivered)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("plan message {}", message.id))?;
        table.imported += 1;
    }
    Ok(table)
}

/// v1 `agent_accounts` onto `agent_accounts`, upserted by v1 id (v1 wins for an imported row).
///
/// - v2's table is unique on (provider, external account id), where v1's is unique per user as
///   well. A v1 row whose login v2 already holds under another id (a v2-created row, or another
///   v1 user's row imported just before) is merged into that row, which is kept as it is; the
///   chat turns that name the v1 id follow it.
/// - A credential kind v2 does not know becomes `unknown`.
async fn agent_accounts(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &mut Known,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new("agent_accounts", snapshot.agent_accounts.len());
    for account in &snapshot.agent_accounts {
        let Ok(id) = account.id.parse::<AgentAccountId>() else {
            table.skip("id is not a UUID");
            continue;
        };
        let id = id.to_string();
        let kind = match account.credential_kind.as_str() {
            kind @ ("subscription" | "api_key") => kind,
            _ => "unknown",
        };
        let same_login: Option<String> = sqlx::query_scalar(
            "SELECT id FROM agent_accounts WHERE provider = ?1 AND external_account_id = ?2",
        )
        .bind(&account.provider)
        .bind(&account.external_account_id)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(other) = same_login.filter(|other| *other != id) {
            let kept = sqlx::query(
                "SELECT id, provider, external_account_id, credential_kind, email, org_id,
                        org_name, plan, first_seen_at, last_seen_at
                 FROM agent_accounts WHERE id = ?1",
            )
            .bind(&other)
            .fetch_one(&mut *conn)
            .await?;
            known
                .accounts
                .insert(account.id.clone(), account_record(&kept)?);
            table.merged += 1;
            continue;
        }
        sqlx::query(
            "INSERT INTO agent_accounts (id, provider, external_account_id, credential_kind, email,
                 org_id, org_name, plan, first_seen_at, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (id) DO UPDATE SET provider = excluded.provider,
                 external_account_id = excluded.external_account_id,
                 credential_kind = excluded.credential_kind, email = excluded.email,
                 org_id = excluded.org_id, org_name = excluded.org_name, plan = excluded.plan,
                 first_seen_at = excluded.first_seen_at, last_seen_at = excluded.last_seen_at",
        )
        .bind(&id)
        .bind(&account.provider)
        .bind(&account.external_account_id)
        .bind(kind)
        .bind(&account.email)
        .bind(&account.org_id)
        .bind(&account.org_name)
        .bind(&account.plan)
        .bind(account.first_seen_at)
        .bind(account.last_seen_at.max(account.first_seen_at))
        .execute(&mut *conn)
        .await
        .with_context(|| format!("agent account {}", account.id))?;
        let row = sqlx::query(
            "SELECT id, provider, external_account_id, credential_kind, email, org_id, org_name,
                    plan, first_seen_at, last_seen_at FROM agent_accounts WHERE id = ?1",
        )
        .bind(&id)
        .fetch_one(&mut *conn)
        .await?;
        known
            .accounts
            .insert(account.id.clone(), account_record(&row)?);
        table.imported += 1;
    }
    table.detail = Some(format!(
        "{} chat turns billed to one of them",
        snapshot
            .account_links
            .iter()
            .filter(|link| known.accounts.contains_key(&link.agent_account_id))
            .count()
    ));
    Ok(table)
}

/// A stored `agent_accounts` row as the domain record.
fn account_record(row: &sqlx::sqlite::SqliteRow) -> anyhow::Result<AgentAccountRecord> {
    use sqlx::Row as _;
    let kind: String = row.try_get("credential_kind")?;
    Ok(AgentAccountRecord {
        id: row.try_get::<String, _>("id")?.parse()?,
        provider: row.try_get("provider")?,
        external_account_id: row.try_get("external_account_id")?,
        credential_kind: serde_json::from_value(serde_json::Value::String(kind))?,
        email: row.try_get("email")?,
        org_id: row.try_get("org_id")?,
        org_name: row.try_get("org_name")?,
        plan: row.try_get("plan")?,
        first_seen_at: UnixMillis(row.try_get("first_seen_at")?),
        last_seen_at: UnixMillis(row.try_get("last_seen_at")?),
    })
}

/// v1 chat groups onto `chat_groups`.
///
/// A group keeps its v1 id, name, `sort_order` and times, and a re-run overwrites them. The name is
/// trimmed and cut to apex's 80 characters; a group whose id is not a UUID or whose name is empty
/// is skipped (its chats come in ungrouped). A group deleted in v1 stays (write rule 4).
async fn chat_groups(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &mut Known,
) -> anyhow::Result<TableSummary> {
    let mut groups = TableSummary::new(
        "agent_conversation_groups",
        snapshot.conversation_groups.len(),
    );
    for group in &snapshot.conversation_groups {
        if group.id.parse::<ChatGroupId>().is_err() {
            groups.skip("id is not a UUID");
            continue;
        }
        let name: String = group
            .name
            .trim()
            .chars()
            .take(CHAT_GROUP_NAME_MAX)
            .collect();
        let name = name.trim();
        if name.is_empty() {
            groups.skip("name is empty");
            continue;
        }
        sqlx::query(
            "INSERT INTO chat_groups (id, name, sort_order, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name,
                 sort_order = excluded.sort_order, created_at = excluded.created_at,
                 updated_at = excluded.updated_at",
        )
        .bind(&group.id)
        .bind(name)
        .bind(group.sort_order)
        .bind(group.created_at)
        .bind(group.updated_at)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("chat group {}", group.id))?;
        groups.imported += 1;
        known.chat_groups.insert(group.id.clone());
    }
    Ok(groups)
}

/// v1 conversations and their messages onto `chats`, `chat_turns` and `chat_events`.
///
/// - A conversation keeps its v1 id. Title, pin, model and times are copied; `status = deleted`
///   becomes `deleted_at` (v1's `deleted_at`, else its `updated_at`), `archived` is imported as an
///   active chat (v2 has no archive). The title is final (`title_set_by_user`), a missing one is
///   derived from the first prompt. Access is `supervised`, effort is unset, and `targets` is
///   empty: v1's repository links do not name a checkout reliably.
/// - The driver is the backend whose `<name>SessionId` the metadata holds, else v1's provider,
///   else `claude`, never relabelled. `claudeSessionId`, `codexSessionId` (Codex's `thread_id`),
///   `antigravitySessionId` (the agy conversation id), `cursorSessionId` (the cursor-agent chat id)
///   `grokSessionId` and `opencodeSessionId` become the chat's one agent session (`chat_sessions`)
///   for their own driver; a chat from a driver apex lacks keeps its driver id with no resume id,
///   and the app shows it read-only.
/// - Each `user` message and the `assistant` messages after it make one turn, whose id is the user
///   message's v1 id, `seq` its order, status `COMPLETED` (`FAILED` when a reply records an error,
///   `INTERRUPTED` when no reply was recorded). Its events are `turnAdded`, the reply's events
///   (see [`chat`]), `turnUpdated`.
/// - A re-run replaces the chat's turns and events outright: they are deleted and rewritten, so a
///   chat continued in v2 loses those turns, as every imported row loses v2 edits (write rule 1).
///
/// - A conversation's group is kept when the group was imported; a `group_id` that names no
///   imported group (dangling, or a skipped group) imports the chat ungrouped. A chat is pinned or
///   grouped, never both (v1 keeps that too): if v1 holds both, the group stays and the pin is
///   dropped.
///
/// Attachments are not imported.
async fn chats(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &Known,
) -> anyhow::Result<(TableSummary, TableSummary)> {
    // The account a v1 assistant message was billed to (the newest link wins).
    let billed: HashMap<&str, &str> = snapshot
        .account_links
        .iter()
        .map(|link| (link.message_id.as_str(), link.agent_account_id.as_str()))
        .collect();
    let mut chats = TableSummary::new("agent_conversations", snapshot.conversations.len());
    let mut messages = TableSummary::new(
        "agent_conversation_messages",
        snapshot.conversation_messages.len(),
    );
    let by_chat = rows::group_by(&snapshot.conversation_messages, |m| {
        m.conversation_id.clone()
    });
    let mut imported: HashSet<&str> = HashSet::new();
    let (mut turn_count, mut event_count) = (0usize, 0usize);

    for conversation in &snapshot.conversations {
        let Ok(chat_id) = conversation.id.parse::<ChatId>() else {
            chats.skip("id is not a UUID");
            continue;
        };
        let metadata = conversation
            .metadata
            .as_deref()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
            .unwrap_or(serde_json::Value::Null);
        let driver = chat::driver(conversation.model_provider.as_deref(), &metadata);
        let resume = chat::resume_session(&driver, &metadata);
        let model = conversation
            .model_name
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty());
        let mut in_order: Vec<&v1::ConversationMessage> = by_chat
            .get(&conversation.id)
            .map(|rows| rows.to_vec())
            .unwrap_or_default();
        in_order.sort_by(|a, b| (a.sort_order, &a.id).cmp(&(b.sort_order, &b.id)));
        let (turns, left) = chat::pair(&in_order);

        let title = conversation
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                turns
                    .first()
                    .map(|turn| ot_store::domain::derive_title(&turn.user.content))
                    .filter(|title| !title.is_empty())
            })
            .unwrap_or_else(|| "Untitled chat".to_owned());
        let deleted_at = (conversation.status == "deleted")
            .then(|| conversation.deleted_at.unwrap_or(conversation.updated_at));

        let group_id = conversation
            .group_id
            .as_deref()
            .filter(|id| known.chat_groups.contains(*id));
        sqlx::query(
            "INSERT INTO chats (id, title, title_set_by_user, pinned, group_id, driver, model, effort,
                 access, targets, deleted_at, created_at, updated_at)
             VALUES (?1, ?2, 1, ?3, ?9, ?4, ?5, NULL, 'supervised', '[]', ?6, ?7, ?8)
             ON CONFLICT (id) DO UPDATE SET title = excluded.title,
                 title_set_by_user = excluded.title_set_by_user, pinned = excluded.pinned,
                 group_id = excluded.group_id,
                 driver = excluded.driver, model = excluded.model, effort = excluded.effort,
                 access = excluded.access, targets = excluded.targets,
                 deleted_at = excluded.deleted_at, created_at = excluded.created_at,
                 updated_at = excluded.updated_at",
        )
        .bind(&conversation.id)
        .bind(&title)
        .bind(i64::from(conversation.pinned && group_id.is_none()))
        .bind(&driver)
        .bind(model)
        .bind(deleted_at)
        .bind(conversation.created_at)
        .bind(conversation.updated_at)
        .bind(group_id)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("chat {}", conversation.id))?;
        // The v1 session is the chat's one agent session; a re-run replaces it.
        sqlx::query("DELETE FROM chat_sessions WHERE chat_id = ?1")
            .bind(&conversation.id)
            .execute(&mut *conn)
            .await?;
        if let Some(resume) = &resume {
            sqlx::query(
                "INSERT INTO chat_sessions (chat_id, seq, session_id, after_turn_seq, started_at,
                                            driver)
                 VALUES (?1, 1, ?2, 0, ?3, ?4)",
            )
            .bind(&conversation.id)
            .bind(resume)
            .bind(conversation.created_at)
            .bind(&driver)
            .execute(&mut *conn)
            .await
            .with_context(|| format!("chat {} session", conversation.id))?;
        }
        chats.imported += 1;
        imported.insert(&conversation.id);

        sqlx::query("DELETE FROM chat_events WHERE chat_id = ?1")
            .bind(&conversation.id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM chat_turns WHERE chat_id = ?1")
            .bind(&conversation.id)
            .execute(&mut *conn)
            .await?;

        for (message, reason) in left {
            let _ = message;
            messages.skip(reason);
        }
        for (index, rows) in turns.iter().enumerate() {
            let Ok(turn_id) = rows.user.id.parse::<ChatTurnId>() else {
                messages.skip("id is not a UUID");
                for _ in &rows.replies {
                    messages.skip("its prompt was not imported");
                }
                continue;
            };
            let mut failure = None;
            let mut cost = None;
            let mut replies = Vec::new();
            for message in &rows.replies {
                let mapped = chat::reply(&message.content, message.tool_metadata.as_deref());
                failure = failure.or(mapped.error.clone());
                if let Some(c) = mapped.cost_usd {
                    *cost.get_or_insert(0.0) += c;
                }
                replies.push((message.created_at, mapped.events));
            }
            // The turn bills the account of its first reply that v1 stamped one on.
            let account = rows
                .replies
                .iter()
                .find_map(|message| billed.get(message.id.as_str()))
                .and_then(|v1_id| known.accounts.get(*v1_id));
            let finished = rows.replies.last().map(|message| message.created_at);
            let status = match (&failure, finished) {
                (Some(_), _) => TurnStatus::Failed,
                (None, Some(_)) => TurnStatus::Completed,
                (None, None) => TurnStatus::Interrupted,
            };
            let turn = ChatTurn {
                subject: None,
                id: turn_id,
                chat_id,
                seq: i64::try_from(index)? + 1,
                prompt: rows.user.content.clone(),
                model: model.map(str::to_owned),
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
                status,
                job_id: None,
                outcome: failure.or_else(|| {
                    finished
                        .is_none()
                        .then(|| "no reply was recorded in v1".to_owned())
                }),
                cost_usd: cost,
                created_at: UnixMillis(rows.user.created_at),
                started_at: Some(UnixMillis(rows.user.created_at)),
                finished_at: finished.map(UnixMillis),
                cancel_requested_at: None,
                agent_account: account.cloned(),
                kind: Default::default(),
                attachments: Vec::new(),
                app_sent: false,
                goal_step: None,
                steering: false,
            };
            let at = rows.user.created_at;
            let finished_at = finished.unwrap_or(at);
            sqlx::query(
                "INSERT INTO chat_turns (id, chat_id, seq, prompt, model, effort, access, targets,
                     status, job_id, outcome, cost_usd, created_at, started_at, finished_at,
                     agent_account_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, 'supervised', '[]', ?6, NULL, ?7, ?8, ?9, ?10, ?11,
                     ?12)",
            )
            .bind(turn.id.to_string())
            .bind(&conversation.id)
            .bind(turn.seq)
            .bind(&turn.prompt)
            .bind(&turn.model)
            .bind(turn.status.as_str())
            .bind(&turn.outcome)
            .bind(turn.cost_usd)
            .bind(at)
            .bind(at)
            .bind(finished)
            .bind(account.map(|account| account.id.to_string()))
            .execute(&mut *conn)
            .await
            .with_context(|| format!("chat turn {}", rows.user.id))?;
            turn_count += 1;
            messages.imported += 1 + rows.replies.len();

            // The turn as it was added: queued and unrun, as the daemon writes it.
            let added = ChatTurn {
                status: TurnStatus::Queued,
                outcome: None,
                cost_usd: None,
                started_at: None,
                finished_at: None,
                agent_account: None,
                ..turn.clone()
            };
            let turn_key = turn.id.to_string();
            event_count += insert_event(
                conn,
                &conversation.id,
                &turn_key,
                "turnAdded",
                &serde_json::json!({ "turn": added }),
                at,
            )
            .await?;
            for (reply_at, events) in &replies {
                for event in events {
                    event_count += insert_event(
                        conn,
                        &conversation.id,
                        &turn_key,
                        event.kind(),
                        &serde_json::to_value(event)?,
                        *reply_at,
                    )
                    .await?;
                }
            }
            event_count += insert_event(
                conn,
                &conversation.id,
                &turn_key,
                "turnUpdated",
                &serde_json::json!({ "turn": turn }),
                finished_at,
            )
            .await?;
        }
    }
    for message in &snapshot.conversation_messages {
        if !imported.contains(message.conversation_id.as_str()) {
            messages.skip("its conversation was not imported");
        }
    }
    chats.detail = Some(format!("{turn_count} turns, {event_count} events written"));
    Ok((chats, messages))
}

/// v1 scheduled agent jobs and their runs onto `automations` and `automation_runs` (plan 9be2c046, D14).
///
/// - A job keeps its v1 id. Name, prompt, driver, model, timestamps and the timezone (UTC when v1
///   has none or v2 cannot read it) are copied; `misfire_policy` `skip` stays `skip` and
///   `catch_up_once` becomes `runOnce`; `timeout_ms` becomes minutes, rounded up into 1 to 240
///   (15 when unset). The cron pattern is mapped by [`automation`]: to a structured kind when one
///   fits, else to a `cron` spec; only what apex refuses (every minute, seconds, a bad field)
///   gets a placeholder spec and the original pattern in `imported_cron`.
/// - **Every automation imports disabled** (`enabled = 0`, `next_fire_at` NULL) so v1's server and
///   `otd` never both fire a job, and the anchor is the job's v1 creation time. The destination is
///   `newChat` and access is `supervised` (v1 has no access setting), which D4 allows anywhere.
/// - The workspace is v1's `repository_checkout_id`, as the v2 checkout it became and that
///   checkout's repository. A job with no checkout (only the deprecated `cwd`, or nothing), or
///   whose checkout was not imported, is skipped and says why: an automation needs a repository.
/// - Jobs soft-deleted in v1 are skipped. A job with a webhook trigger imports as a `webhook`
///   automation, disabled, its settings kept in `automation_webhook_imports` (never v1's token or
///   secret); enabling it issues a new URL and secret.
/// - Runs are history only: no chat or turn is invented (`chat_id` and `turn_id` are NULL). The
///   status maps as in [`automation::run_status`]; a run still `queued` or `running` in v1 becomes
///   `INTERRUPTED`. `resume` and `webhook` triggers become `schedule`.
/// - A re-run upserts every v1-owned column, `enabled = 0` included, so it never leaves a v1
///   automation armed; `deleted_at` is left alone, so a copy deleted in apex stays deleted.
async fn scheduled_jobs(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
    known: &Known,
) -> anyhow::Result<(TableSummary, TableSummary)> {
    let mut jobs = TableSummary::new("scheduled_agent_jobs", snapshot.scheduled_jobs.len());
    let mut runs = TableSummary::new(
        "scheduled_agent_job_runs",
        snapshot.scheduled_job_runs.len(),
    );
    let mut imported: HashSet<&str> = HashSet::new();
    let (mut created, mut updated, mut unmapped, mut webhooks) = (0usize, 0usize, 0usize, 0usize);
    let (mut dropped_filters, mut custom_presets) = (0usize, 0usize);
    let mut bad_zones = 0usize;
    let mut was_enabled = 0usize;

    for job in &snapshot.scheduled_jobs {
        if job.deleted {
            jobs.skip("deleted in v1");
            continue;
        }
        if job.id.parse::<ot_store::domain::AutomationId>().is_err() {
            jobs.skip("id is not a UUID");
            continue;
        }
        let Some(v1_checkout) = job.repository_checkout_id.as_deref() else {
            jobs.skip(if job.cwd.as_deref().is_some_and(|cwd| !cwd.is_empty()) {
                "targets only a working directory, no repository checkout (apex needs a repository)"
            } else {
                "targets no repository checkout (apex needs a repository)"
            });
            continue;
        };
        let Some(checkout) = known.checkouts.get(v1_checkout) else {
            jobs.skip("its checkout was not imported");
            continue;
        };
        let repository: Option<String> =
            sqlx::query_scalar("SELECT repository_id FROM repository_checkouts WHERE id = ?1")
                .bind(checkout)
                .fetch_optional(&mut *conn)
                .await?;
        let Some(repository) = repository else {
            jobs.skip("its checkout was not imported");
            continue;
        };

        let webhook = job.webhook.as_ref().map(automation::map_webhook);
        let mapped = match &webhook {
            // A webhook trigger replaces the clock: the automation is a webhook automation.
            Some(_) => automation::Mapped {
                spec: ot_store::domain::AutomationSpec::Webhook,
                imported: None,
            },
            None => automation::map_job(job),
        };
        if mapped.imported.is_some() {
            unmapped += 1;
        }
        if let Some(webhook) = &webhook {
            webhooks += 1;
            dropped_filters += webhook.dropped_filters;
            custom_presets += usize::from(webhook.custom_preset);
        }
        let mut timezone = job
            .timezone
            .as_deref()
            .map(str::trim)
            .filter(|zone| !zone.is_empty())
            .unwrap_or("UTC")
            .to_owned();
        if ot_automation::next_fire(&mapped.spec, &timezone, UnixMillis(0), UnixMillis(1)).is_err()
        {
            bad_zones += 1;
            "UTC".clone_into(&mut timezone);
        }
        let timeout = job
            .timeout_ms
            .map_or(15, |ms| ((ms.max(1) + 59_999) / 60_000).clamp(1, 240));
        let misfire = if job.misfire_policy == "catch_up_once" {
            "runOnce"
        } else {
            "skip"
        };
        let spec = serde_json::to_string(&mapped.spec).context("serialising an automation spec")?;
        if job.enabled {
            was_enabled += 1;
        }

        let existed: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM automations WHERE id = ?1)")
                .bind(&job.id)
                .fetch_one(&mut *conn)
                .await?;
        sqlx::query(
            "INSERT INTO automations (id, name, prompt, driver, model, effort, access, destination,
                 chat_id, repository_id, checkout_id, new_worktree, base_branch, spec, timezone,
                 anchor_at, misfire, timeout_minutes, enabled, next_fire_at, last_fired_at,
                 imported_cron, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, 'supervised', 'newChat', NULL, ?6, ?7, 0, NULL, ?8,
                 ?9, ?10, ?11, ?12, 0, NULL, ?13, ?14, ?10, ?15)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, prompt = excluded.prompt,
                 driver = excluded.driver, model = excluded.model, effort = excluded.effort,
                 access = excluded.access, destination = excluded.destination,
                 chat_id = excluded.chat_id, repository_id = excluded.repository_id,
                 checkout_id = excluded.checkout_id, new_worktree = excluded.new_worktree,
                 base_branch = excluded.base_branch, spec = excluded.spec,
                 timezone = excluded.timezone, anchor_at = excluded.anchor_at,
                 misfire = excluded.misfire, timeout_minutes = excluded.timeout_minutes,
                 enabled = 0, next_fire_at = NULL, last_fired_at = excluded.last_fired_at,
                 imported_cron = excluded.imported_cron, created_at = excluded.created_at,
                 updated_at = excluded.updated_at",
        )
        .bind(&job.id)
        .bind(&job.name)
        .bind(&job.prompt)
        .bind(job.driver_id.trim().to_lowercase())
        .bind(
            job.model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty()),
        )
        .bind(&repository)
        .bind(checkout)
        .bind(&spec)
        .bind(&timezone)
        .bind(job.created_at)
        .bind(misfire)
        .bind(timeout)
        .bind(job.last_run_at)
        .bind(&mapped.imported)
        .bind(job.updated_at)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("automation {}", job.id))?;
        if let Some(webhook) = &webhook {
            // Settings only: v1's token and secret are never imported. Enabling the automation
            // issues a new relay URL and secret.
            let automation_id = job.id.parse::<ot_store::domain::AutomationId>()?;
            sqlx::query(
                "INSERT INTO automation_webhook_imports (automation_id, config) VALUES (?1, ?2)
                 ON CONFLICT (automation_id) DO UPDATE SET config = excluded.config
                 WHERE NOT EXISTS (SELECT 1 FROM automation_webhooks WHERE automation_id = ?1)",
            )
            .bind(automation_id.to_string())
            .bind(serde_json::to_string(&webhook.config).context("serialising a webhook config")?)
            .execute(&mut *conn)
            .await
            .with_context(|| format!("webhook settings of automation {}", job.id))?;
        }
        jobs.imported += 1;
        if existed {
            updated += 1;
        } else {
            created += 1;
        }
        imported.insert(&job.id);
    }

    let (mut interrupted, mut folded) = (0usize, 0usize);
    for run in &snapshot.scheduled_job_runs {
        if !imported.contains(run.job_id.as_str()) {
            runs.skip("its automation was not imported");
            continue;
        }
        if run.id.parse::<ot_store::domain::AutomationRunId>().is_err() {
            runs.skip("id is not a UUID");
            continue;
        }
        let status = automation::run_status(&run.status);
        if matches!(run.status.as_str(), "queued" | "running" | "stalled") {
            interrupted += 1;
        }
        if matches!(run.trigger.as_str(), "resume" | "webhook") {
            folded += 1;
        }
        let trigger = automation::run_trigger(&run.trigger);
        let outcome = run
            .error_message
            .as_deref()
            .map(str::trim)
            .filter(|message| !message.is_empty())
            .map(str::to_owned)
            .or_else(|| match (status, run.exit_code) {
                (AutomationRunStatus::Failed, Some(code)) => {
                    Some(format!("the agent exited with code {code}"))
                }
                (AutomationRunStatus::Interrupted, _) => {
                    Some(format!("still {} in v1 when it was imported", run.status))
                }
                (AutomationRunStatus::Skipped, _) => {
                    Some("missed while v1 was not running".to_owned())
                }
                _ => None,
            });
        let checkout = run
            .repository_checkout_id
            .as_deref()
            .and_then(|id| known.checkouts.get(id));
        sqlx::query(
            "INSERT INTO automation_runs (id, automation_id, trigger, status, chat_id, turn_id,
                 checkout_id, checkout_path, scheduled_for, outcome, usage_limit_window,
                 usage_limit_resets_at, created_at, started_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT (id) DO UPDATE SET automation_id = excluded.automation_id,
                 trigger = excluded.trigger, status = excluded.status, chat_id = NULL,
                 turn_id = NULL, checkout_id = excluded.checkout_id,
                 checkout_path = excluded.checkout_path, scheduled_for = excluded.scheduled_for,
                 outcome = excluded.outcome, usage_limit_window = excluded.usage_limit_window,
                 usage_limit_resets_at = excluded.usage_limit_resets_at,
                 created_at = excluded.created_at, started_at = excluded.started_at,
                 finished_at = excluded.finished_at",
        )
        .bind(&run.id)
        .bind(&run.job_id)
        .bind(trigger.as_str())
        .bind(status.as_str())
        .bind(checkout)
        .bind(&run.resolved_cwd)
        .bind(run.scheduled_for.unwrap_or(run.created_at))
        .bind(outcome)
        .bind(&run.usage_limit_type)
        .bind(run.usage_limit_resets_at.map(|ms| ms.div_euclid(1000)))
        .bind(run.created_at)
        .bind(run.started_at)
        .bind(run.finished_at)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("automation run {}", run.id))?;
        runs.imported += 1;
    }

    jobs.detail = Some(format!(
        "imported {} automations ({created} new, {updated} updated), all disabled; \
         enable them in apex once v1's copies are off",
        jobs.imported
    ));
    if was_enabled > 0 {
        jobs.warnings.push(format!(
            "{was_enabled} of them were enabled in v1; turn those off there before enabling them in apex, or both will fire"
        ));
    }
    if unmapped > 0 {
        jobs.warnings.push(format!(
            "{unmapped} automations have a schedule apex cannot express (a once job, an odd interval, or a cron it refuses: every minute, seconds, malformed); they imported with a placeholder spec and the original pattern as imported_cron"
        ));
    }
    if webhooks > 0 {
        jobs.warnings.push(format!(
            "{webhooks} jobs have a webhook trigger in v1; they imported as webhook automations, disabled, with their preset, filters, dedupe, coalescing and rate cap. v1's URL token and secret are never imported: enabling an automation in apex issues a new relay URL and secret to paste into its sender"
        ));
    }
    if dropped_filters > 0 {
        jobs.warnings.push(format!(
            "{dropped_filters} webhook filters use an operator apex has no counterpart for (not equals, prefix, several values, not exists) and were left out; review each webhook automation's filters before enabling it"
        ));
    }
    if custom_presets > 0 {
        jobs.warnings.push(format!(
            "{custom_presets} webhook triggers used v1's custom signature preset; they imported as generic (HMAC-SHA256 over timestamp.body)"
        ));
    }
    if bad_zones > 0 {
        jobs.warnings.push(format!(
            "{bad_zones} automations had a time zone apex cannot read; they use UTC"
        ));
    }
    if interrupted > 0 {
        runs.warnings.push(format!(
            "{interrupted} runs were still queued or running in v1; they imported as INTERRUPTED"
        ));
    }
    if folded > 0 {
        runs.warnings.push(format!(
            "{folded} runs were triggered by a usage-limit resume or a webhook; they imported with trigger schedule"
        ));
    }
    Ok((jobs, runs))
}

async fn insert_event(
    conn: &mut SqliteConnection,
    chat_id: &str,
    turn_id: &str,
    kind: &str,
    payload: &serde_json::Value,
    at: i64,
) -> anyhow::Result<usize> {
    sqlx::query(
        "INSERT INTO chat_events (chat_id, turn_id, kind, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(chat_id)
    .bind(turn_id)
    .bind(kind)
    .bind(payload.to_string())
    .bind(at)
    .execute(conn)
    .await
    .context("chat event")?;
    Ok(1)
}

/// Phase two: copy v1's stored vectors into the search index, for the plans and tasks that came
/// in. The text is what [`Store::search_text`] gives for the imported row, the same text the
/// daemon's `search_index` job would embed; the vectors are v1's own, not recomputed. The dirty
/// mark the insert left is then cleared, or that job would embed the entity again.
///
/// Entities without a usable stored vector (and notes, which v1 never embedded) keep their mark,
/// so the daemon indexes them the normal way.
async fn embeddings(
    store: &Store,
    snapshot: &Snapshot,
    known: &Known,
) -> anyhow::Result<(TableSummary, TableSummary)> {
    let index = Index::open(store.pool().clone()).await?;
    let mut indexed: HashSet<(SearchSource, String)> = HashSet::new();
    let plans = embed(
        store,
        &index,
        "plan_embeddings",
        SearchSource::Plan,
        &snapshot.plan_embeddings,
        |id| known.plans.contains(id),
        &mut indexed,
    )
    .await?;
    let tasks = embed(
        store,
        &index,
        "task_embeddings",
        SearchSource::Task,
        &snapshot.task_embeddings,
        |id| known.tasks.contains_key(id),
        &mut indexed,
    )
    .await?;

    for entity in store.search_dirty_batch(i64::MAX).await? {
        if indexed.contains(&(entity.source, entity.id.clone())) {
            store.clear_search_dirty(&entity).await?;
        }
    }
    Ok((plans, tasks))
}

async fn embed(
    store: &Store,
    index: &Index,
    name: &'static str,
    source: SearchSource,
    stored: &[v1::Embedding],
    imported: impl Fn(&str) -> bool,
    indexed: &mut HashSet<(SearchSource, String)>,
) -> anyhow::Result<TableSummary> {
    let mut table = TableSummary::new(name, stored.len());
    let mut chunks: HashMap<&str, Vec<Chunk>> = HashMap::new();
    let mut order: Vec<&str> = Vec::new();
    for row in stored {
        if !imported(&row.entity_id) {
            table.skip("its plan or task was not imported");
        } else if row.model.as_deref() != Some(MODEL) {
            table.skip(format!(
                "embedded by {}, not {MODEL}",
                row.model.as_deref().unwrap_or("an unknown model")
            ));
        } else if let Some(vector) = row.vector.as_ref().filter(|v| v.len() == DIMS) {
            let entry = chunks.entry(&row.entity_id).or_default();
            if entry.is_empty() {
                order.push(&row.entity_id);
            }
            // v1 embedded its raw Markdown; keep the vector but store the text the way the daemon
            // would, so a snippet cut from this chunk is plain.
            entry.push(Chunk {
                text: plain_text(&row.content),
                vector: vector.clone(),
            });
        } else if row.vector.is_some() {
            table.skip(format!("vector is not {DIMS}-dimensional"));
        } else {
            table.skip("no vector stored");
        }
    }
    let mut entities = 0;
    for id in order {
        let Some(text) = store.search_text(source, id).await? else {
            continue;
        };
        let entity = Entity {
            archived: text.archived,
            ..Entity::from_markdown(
                source,
                id.to_owned(),
                text.plan_id,
                text.task_id,
                text.project_id,
                text.title,
                &text.body,
            )
        };
        let chunks = &chunks[id];
        index
            .upsert(&entity, Some(chunks))
            .await
            .with_context(|| format!("indexing {} {id}", source.as_str()))?;
        indexed.insert((source, id.to_owned()));
        table.imported += chunks.len();
        entities += 1;
    }
    table.detail = Some(format!(
        "{entities} entities indexed with v1's vectors (not recomputed)"
    ));
    Ok(table)
}
