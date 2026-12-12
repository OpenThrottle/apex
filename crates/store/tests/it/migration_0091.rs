//! Migration 0091 records who created a context item: existing items become the user's, and only
//! an agent's item may name the plan or chat it came from.

use std::path::Path;
use std::str::FromStr;

use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const PROJECT: &str = "01a26736-0000-7000-8000-0000000000a1";
const OLD: &str = "01a26736-0000-7000-8000-0000000000e1";
const NEW: &str = "01a26736-0000-7000-8000-0000000000e2";
const PLAN: &str = "01a26736-0000-7000-8000-0000000000c1";

#[tokio::test]
async fn existing_items_become_the_users_and_only_an_agent_names_its_work() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let options = SqliteConnectOptions::from_str("sqlite:")?
        .filename(dir.path().join("t.db"))
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    let migrator = Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../databases/openthrottle/migrations"
    )))
    .await?;
    migrator.run_to(90, &pool).await?;
    let insert = "INSERT INTO project_context_items
                      (id, project_id, kind, title, source, body, sort_order, created_at, updated_at)
                  VALUES (?1, ?2, 'spec', 'T', 'authored', '', 1000, 1, 1)";
    sqlx::query(
        "INSERT INTO projects (id, name, color, created_at, updated_at)
         VALUES (?1, 'p', '#000000', 1, 1)",
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(insert)
        .bind(OLD)
        .bind(PROJECT)
        .execute(&pool)
        .await?;
    migrator.run_to(91, &pool).await?;

    let (by, plan, chat): (String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT created_by, created_by_plan_id, created_by_chat_id
         FROM project_context_items WHERE id = ?1",
    )
    .bind(OLD)
    .fetch_one(&pool)
    .await?;
    assert_eq!((by.as_str(), plan, chat), ("user", None, None));

    sqlx::query(insert)
        .bind(NEW)
        .bind(PROJECT)
        .execute(&pool)
        .await?;
    let set = |sql: &'static str| sqlx::query(sql).bind(NEW).bind(PLAN).execute(&pool);
    assert!(
        set("UPDATE project_context_items SET created_by_plan_id = ?2 WHERE id = ?1")
            .await
            .is_err(),
        "a user's item names no plan"
    );
    assert!(
        set("UPDATE project_context_items SET created_by = 'bot' WHERE id = ?1 AND ?2 IS NOT NULL")
            .await
            .is_err(),
        "only user or agent"
    );
    set(
        "UPDATE project_context_items SET created_by = 'agent', created_by_plan_id = ?2
         WHERE id = ?1",
    )
    .await?;
    assert!(
        set("UPDATE project_context_items SET created_by_chat_id = 'short' WHERE id = ?1 AND ?2 IS NOT NULL")
            .await
            .is_err(),
        "a chat id is a uuid"
    );
    Ok(())
}
