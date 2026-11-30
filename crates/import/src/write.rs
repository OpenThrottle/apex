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
use ot_search::{Chunk, DIMS, Entity, Index};
use ot_store::Store;
use ot_store::domain::{SearchSource, TagDimension, TagSource, check_tag};
use sqlx::SqliteConnection;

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
    plans: HashSet<String>,
    /// Task id to its plan id.
    tasks: HashMap<String, String>,
    runs: HashSet<String>,
}

/// Import `snapshot` into `store`. Phase one (everything but the search index) is one
/// transaction; phase two writes the stored vectors into the search index.
pub async fn import(store: &Store, snapshot: &Snapshot) -> anyhow::Result<Summary> {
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
        .push(checkouts(&mut tx, snapshot, &mut known).await?);
    summary
        .tables
        .push(plans(&mut tx, snapshot, &mut known).await?);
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

async fn checkouts(
    conn: &mut SqliteConnection,
    snapshot: &Snapshot,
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
        .bind(&checkout.kind)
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
        // Plain text in v2, but follow a repository that was remapped.
        let repository_id = plan
            .repository_id
            .as_ref()
            .map(|id| known.repositories.get(id).unwrap_or(id).clone());
        sqlx::query(
            "INSERT INTO plans (id, title, description, status, author, category, summary,
                 assignee, run_config_json, job_run_hooks_json, repository_id,
                 created_at, updated_at, completed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT (id) DO UPDATE SET title = excluded.title,
                 description = excluded.description, status = excluded.status,
                 author = excluded.author, category = excluded.category,
                 summary = excluded.summary, assignee = excluded.assignee,
                 run_config_json = excluded.run_config_json,
                 job_run_hooks_json = excluded.job_run_hooks_json,
                 repository_id = excluded.repository_id, created_at = excluded.created_at,
                 updated_at = excluded.updated_at, completed_at = excluded.completed_at",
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
            entry.push(Chunk {
                text: row.content.clone(),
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
            source,
            id: id.to_owned(),
            plan_id: text.plan_id,
            task_id: text.task_id,
            title: text.title,
            body: text.body,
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
