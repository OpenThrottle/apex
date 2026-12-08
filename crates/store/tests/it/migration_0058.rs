//! Migration 0058 adds chat settle: archived chats become settled by the user, and `archived_at`
//! is cleared.

use std::path::Path;
use std::str::FromStr;

use ot_api::domain::{ChatListView, ChatSettledBy, UnixMillis};
use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

#[tokio::test]
async fn archived_chats_read_back_settled_by_the_user_and_active_ones_are_untouched()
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
    migrator.run_to(57, &pool).await?;
    let (archived, active) = (
        "01a2c0de-0000-7000-8000-000000000001",
        "01a2c0de-0000-7000-8000-000000000002",
    );
    for (id, archived_at) in [(archived, Some(5_000_i64)), (active, None)] {
        sqlx::query(
            "INSERT INTO chats (id, title, driver, access, targets, created_at, updated_at, archived_at)
             VALUES (?1, 'old', 'claude', 'supervised', '[]', 1, 2_000, ?2)",
        )
        .bind(id)
        .bind(archived_at)
        .execute(&pool)
        .await?;
    }
    pool.close().await;

    let store = Store::open(&path).await?;
    let read = |id: &str| id.parse().map_err(|e| anyhow::anyhow!("{e}"));
    let moved = store
        .get_chat(read(archived)?)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(moved.archived_at, None);
    assert_eq!(moved.settled_at, Some(UnixMillis(5_000)));
    assert_eq!(moved.settled_by, Some(ChatSettledBy::User));
    assert_eq!(moved.updated_at, UnixMillis(2_000));
    assert!(moved.auto_settle);

    let kept = store
        .get_chat(read(active)?)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(
        (kept.settled_at, kept.settled_by, kept.archived_at),
        (None, None, None)
    );

    let settled = store.page_chats(None, 10, ChatListView::Settled).await?;
    assert_eq!(settled.items.len(), 1);
    assert!(
        store
            .page_chats(None, 10, ChatListView::Archived)
            .await?
            .items
            .is_empty()
    );
    Ok(())
}
