//! Migration 0040 lets `search_dirty` hold chats: marks that existed survive the table's rebuild,
//! and every chat that existed before it is marked (the index has none of them).

use std::path::Path;
use std::str::FromStr;

use ot_api::domain::SearchSource;
use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

#[tokio::test]
async fn existing_chats_are_marked_and_existing_marks_survive() -> anyhow::Result<()> {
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
    migrator.run_to(39, &pool).await?;
    let (old, other) = (
        "01a23586-0000-7000-8000-000000000001",
        "01a23586-0000-7000-8000-000000000002",
    );
    for id in [old, other] {
        sqlx::query(
            "INSERT INTO chats (id, title, driver, access, targets, created_at, updated_at)
             VALUES (?1, 'old', 'claude', 'supervised', '[]', 1, 1)",
        )
        .bind(id)
        .execute(&pool)
        .await?;
    }
    sqlx::query("INSERT INTO search_dirty (kind, id, version) VALUES ('note', 'n1', 7)")
        .execute(&pool)
        .await?;
    pool.close().await;

    let store = Store::open(&path).await?;
    let mut marks: Vec<_> = store
        .search_dirty_batch(100)
        .await?
        .into_iter()
        .map(|m| (m.source, m.id, m.version))
        .collect();
    marks.sort();
    let mut expected = vec![
        (SearchSource::Note, "n1".to_owned(), 7),
        (SearchSource::Chat, old.to_owned(), 1),
        (SearchSource::Chat, other.to_owned(), 1),
    ];
    expected.sort();
    assert_eq!(marks, expected);
    Ok(())
}
