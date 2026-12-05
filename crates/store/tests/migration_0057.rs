//! Migration 0057 adds the merged state of a chat's and a plan run's pull request (OT plan
//! 700f39eb): a pull request from before it reads back as not merged.

use std::path::Path;
use std::str::FromStr;

use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const REPOSITORY: &str = "01a700f3-0000-7000-8000-000000000001";
const CHECKOUT: &str = "01a700f3-0000-7000-8000-0000000000c1";
const CHAT: &str = "01a700f3-0000-7000-8000-0000000000a1";

#[tokio::test]
async fn a_pull_request_from_before_the_migration_is_not_merged() -> anyhow::Result<()> {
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
    migrator.run_to(56, &pool).await?;
    sqlx::query(
        "INSERT INTO repositories (id, name, created_at, updated_at) VALUES (?1, 'app', 1, 1)",
    )
    .bind(REPOSITORY)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO repository_checkouts (id, repository_id, kind, path, display_name, created_at, updated_at)
         VALUES (?1, ?2, 'primary', '/w/app', 'app', 1, 1)",
    )
    .bind(CHECKOUT)
    .bind(REPOSITORY)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO chats (id, title, driver, access, targets, created_at, updated_at)
         VALUES (?1, 'old', 'claude', 'supervised', json_array(?2), 1, 1)",
    )
    .bind(CHAT)
    .bind(CHECKOUT)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO chat_pull_requests (chat_id, repository_id, url, number, created_at, updated_at)
         VALUES (?1, ?2, 'https://github.com/acme/app/pull/1', 1, 1, 1)",
    )
    .bind(CHAT)
    .bind(REPOSITORY)
    .execute(&pool)
    .await?;
    pool.close().await;

    let store = Store::open(&path).await?;
    let chat = store
        .get_chat(CHAT.parse()?)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(chat.pull_requests.len(), 1);
    assert_eq!(chat.pull_requests[0].merged_at, None);
    Ok(())
}
