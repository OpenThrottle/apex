//! Migration 0124 rebuilds `attachments` so any file may be attached: the image and text rows
//! there were read back unchanged, and `application/octet-stream` is now accepted.

use std::path::Path;
use std::str::FromStr;

use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

type Row = (String, String, i64, String, String, i64, Option<String>);

async fn rows(pool: &SqlitePool) -> sqlx::Result<Vec<Row>> {
    sqlx::query_as(
        "SELECT id, mime, byte_size, file_name, path, created_at, turn_id
         FROM attachments ORDER BY id",
    )
    .fetch_all(pool)
    .await
}

#[tokio::test]
async fn image_and_text_rows_survive_and_any_file_is_accepted() -> anyhow::Result<()> {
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
    migrator.run_to(123, &pool).await?;
    for sql in [
        "INSERT INTO attachments (id, mime, byte_size, file_name, path, created_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000f1', 'image/png', 4, 'a.png', '/a.png', 1)",
        "INSERT INTO attachments (id, mime, byte_size, file_name, path, created_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000f2', 'text/plain', 2, 'b.md', '/b.txt', 2)",
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }
    let before = rows(&pool).await?;
    let other = "INSERT INTO attachments (id, mime, byte_size, file_name, path, created_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000f3', 'application/octet-stream', 9,
                 'c.zip', '/c.bin', 3)";
    assert!(sqlx::query(other).execute(&pool).await.is_err());

    migrator.run_to(124, &pool).await?;
    assert_eq!(rows(&pool).await?, before);
    sqlx::query(other).execute(&pool).await?;
    Ok(())
}
