//! Migration 0031 adds `chats.pr_url`: a chat from before it reads back with no pull request.

use std::path::Path;
use std::str::FromStr;

use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

#[tokio::test]
async fn a_chat_from_before_the_migration_has_no_pull_request() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("t.db");
    let options = SqliteConnectOptions::from_str("sqlite:")?
        .filename(&path)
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
    migrator.run_to(30, &pool).await?;
    let id = "01a23586-0000-7000-8000-000000000001";
    sqlx::query(
        "INSERT INTO chats (id, title, driver, access, targets, created_at, updated_at)
         VALUES (?1, 'old', 'claude', 'supervised', '[]', 1, 1)",
    )
    .bind(id)
    .execute(&pool)
    .await?;
    pool.close().await;

    let store = Store::open(&path).await?;
    let chat = store
        .get_chat(id.parse()?)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(chat.title, "old");
    assert!(chat.pull_requests.is_empty());
    Ok(())
}
