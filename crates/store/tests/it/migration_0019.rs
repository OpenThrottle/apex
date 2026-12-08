//! Migration 0019 rebuilds `plans` to add foreign keys: nothing that references a plan may be lost,
//! and the foreign keys must work afterwards.

use std::path::Path;
use std::str::FromStr;

use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Row, SqlitePool};

fn id(n: u8) -> String {
    format!("00000000-0000-0000-0000-{n:012}")
}

async fn count(pool: &SqlitePool, table: &str) -> anyhow::Result<i64> {
    Ok(
        sqlx::query(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
            .fetch_one(pool)
            .await?
            .get(0),
    )
}

#[tokio::test]
async fn the_plans_rebuild_keeps_every_dependent_row_index_and_trigger() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let options = SqliteConnectOptions::from_str("sqlite:")?
        .filename(dir.path().join("t.db"))
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await?;
    let migrator = Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../databases/openthrottle/migrations"
    )))
    .await?;
    migrator.run_to(18, &pool).await?;

    // A plan in a real repository, one in a repository that never existed, and one with none; each
    // with the rows that hang off a plan.
    sqlx::query(
        "INSERT INTO repositories (id, name, created_at, updated_at) VALUES (?1, 'r', 1, 1)",
    )
    .bind(id(100))
    .execute(&pool)
    .await?;
    for (n, repo) in [(1, Some(id(100))), (2, Some("ghost".to_owned())), (3, None)] {
        sqlx::query(
            "INSERT INTO plans (id, title, author, category, created_at, updated_at, repository_id)
             VALUES (?1, 'p', 'a', 'c', ?2, ?2, ?3)",
        )
        .bind(id(n))
        .bind(i64::from(n))
        .bind(repo)
        .execute(&pool)
        .await?;
        sqlx::query("INSERT INTO tasks (id, plan_id, title, sort_order, created_at, updated_at) VALUES (?1, ?2, 't', 1, 1, 1)")
            .bind(id(n + 10))
            .bind(id(n))
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO plan_runs (id, plan_id, driver, created_at, updated_at) VALUES (?1, ?2, 'stub', 1, 1)")
            .bind(id(n + 20))
            .bind(id(n))
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO plan_tags (plan_id, tag, dimension, source, created_at) VALUES (?1, 'x', 'domain', 'agent', 1)")
            .bind(id(n))
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO plan_output (plan_id, content, created_at) VALUES (?1, 'c', 1)")
            .bind(id(n))
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO plan_messages (id, plan_id, kind, body, created_at) VALUES (?1, ?2, 'STEER', 'b', 1)")
            .bind(id(n + 30))
            .bind(id(n))
            .execute(&pool)
            .await?;
        sqlx::query(
            "INSERT INTO work_sessions (id, plan_id, task_id, started_at) VALUES (?1, ?2, ?3, 1)",
        )
        .bind(id(n + 40))
        .bind(id(n))
        .bind(id(n + 10))
        .execute(&pool)
        .await?;
    }
    sqlx::query("INSERT INTO work_artifacts (id, kind, repository_id, external_key, sha, created_at) VALUES (?1, 'git_commit', ?2, 'abc', 'abc', 1)")
        .bind(id(50))
        .bind(id(100))
        .execute(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO work_artifact_subjects (artifact_id, plan_id, attached_at) VALUES (?1, ?2, 1)",
    )
    .bind(id(50))
    .bind(id(1))
    .execute(&pool)
    .await?;

    migrator.run(&pool).await?;

    // Nothing was cascaded away.
    for (table, rows) in [
        ("plans", 3),
        ("tasks", 3),
        ("plan_runs", 3),
        ("plan_tags", 3),
        ("plan_output", 3),
        ("plan_messages", 3),
        ("work_sessions", 3),
        ("work_artifact_subjects", 1),
    ] {
        assert_eq!(count(&pool, table).await?, rows, "{table}");
    }
    // The orphaned repository id was cleared, the real one kept.
    let repos: Vec<Option<String>> = sqlx::query("SELECT repository_id FROM plans ORDER BY id")
        .fetch_all(&pool)
        .await?
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(repos, vec![Some(id(100)), None, None]);

    // Foreign keys are back on, and nothing dangles.
    let on: i64 = sqlx::query("PRAGMA foreign_keys")
        .fetch_one(&pool)
        .await?
        .get(0);
    assert_eq!(on, 1);
    assert!(
        sqlx::query("PRAGMA foreign_key_check")
            .fetch_all(&pool)
            .await?
            .is_empty()
    );

    // Every index and trigger the table had is back, and the new ones exist.
    for name in [
        "plans_by_updated",
        "plans_by_created_id",
        "plans_by_status_created_id",
        "search_plans_insert",
        "search_plans_update",
        "search_plans_retitle",
        "search_plans_delete",
        "projects_by_name",
        "project_repositories_by_repository",
    ] {
        let found: i64 = sqlx::query("SELECT count(*) FROM sqlite_schema WHERE name = ?1")
            .bind(name)
            .fetch_one(&pool)
            .await?
            .get(0);
        assert_eq!(found, 1, "{name}");
    }
    // A trigger still fires.
    sqlx::query("DELETE FROM search_dirty")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE plans SET title = 'new' WHERE id = ?1")
        .bind(id(1))
        .execute(&pool)
        .await?;
    assert!(count(&pool, "search_dirty").await? >= 1);

    // The new foreign keys act: a deleted repository or project clears the link, and a plan still
    // takes its tasks with it.
    sqlx::query("INSERT INTO projects (id, name, color, created_at, updated_at) VALUES (?1, 'P', '#C62828', 1, 1)")
        .bind(id(200))
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE plans SET project_id = ?1 WHERE id = ?2")
        .bind(id(200))
        .bind(id(1))
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM projects WHERE id = ?1")
        .bind(id(200))
        .execute(&pool)
        .await?;
    let project: Option<String> = sqlx::query("SELECT project_id FROM plans WHERE id = ?1")
        .bind(id(1))
        .fetch_one(&pool)
        .await?
        .get(0);
    assert_eq!(project, None);
    sqlx::query("DELETE FROM work_artifacts")
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM repositories WHERE id = ?1")
        .bind(id(100))
        .execute(&pool)
        .await?;
    let repo: Option<String> = sqlx::query("SELECT repository_id FROM plans WHERE id = ?1")
        .bind(id(1))
        .fetch_one(&pool)
        .await?
        .get(0);
    assert_eq!(repo, None);
    assert!(
        sqlx::query("INSERT INTO plans (id, title, author, category, created_at, updated_at, repository_id) VALUES (?1, 'p', 'a', 'c', 1, 1, 'ghost')")
            .bind(id(9))
            .execute(&pool)
            .await
            .is_err(),
        "an unknown repository id is now refused"
    );
    sqlx::query("DELETE FROM plans WHERE id = ?1")
        .bind(id(1))
        .execute(&pool)
        .await?;
    assert_eq!(count(&pool, "tasks").await?, 2);
    Ok(())
}
