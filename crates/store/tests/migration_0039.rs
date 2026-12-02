//! Migration 0039 adds `chat_groups` and `chats.group_id`: a chat from before it has no group,
//! and the database itself clears `group_id` when a group row is deleted.

use std::path::Path;
use std::str::FromStr;

use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

#[tokio::test]
async fn a_chat_from_before_the_migration_has_no_group_and_the_database_ungroups_on_delete()
-> anyhow::Result<()> {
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
    migrator.run_to(38, &pool).await?;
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
    let chat = store.get_chat(id.parse()?).await?.expect("exists");
    assert_eq!(chat.group_id, None);

    // The foreign key does the clearing, not only the store's own delete.
    let group = store.create_chat_group("G").await?;
    store.set_chat_group(chat.id, Some(group.id)).await?;
    let group_id = group.id.to_string();
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::from_str("sqlite:")?
                .filename(&path)
                .foreign_keys(true),
        )
        .await?;
    sqlx::query("DELETE FROM chat_groups WHERE id = ?1")
        .bind(&group_id)
        .execute(&pool)
        .await?;
    pool.close().await;
    assert_eq!(
        store.get_chat(chat.id).await?.expect("exists").group_id,
        None
    );
    assert_eq!(
        store.get_chat(chat.id).await?.expect("exists").updated_at,
        chat.updated_at
    );
    Ok(())
}
