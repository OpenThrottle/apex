//! Migration 0181 lets a folder, a checkout and a screenshot have a Windows path (plan 01a291c5)
//! by editing the stored CHECKs. What was saved before it stays, the schema stays whole, and a path
//! that is neither is still refused.

use std::path::Path;
use std::str::FromStr;

use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const REPOSITORY: &str = "01a291c5-0000-7000-8000-0000000000a1";

async fn add_checkout(pool: &SqlitePool, n: u8, path: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO repository_checkouts
             (id, repository_id, kind, path, display_name, created_at, updated_at)
         VALUES (?1, ?2, 'clone', ?3, 'c', 1, 1)",
    )
    .bind(format!("01a291c5-0000-7000-8000-0000000000c{n}"))
    .bind(REPOSITORY)
    .bind(path)
    .execute(pool)
    .await
    .map(drop)
}

async fn add_screenshot(pool: &SqlitePool, n: u8, path: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO work_artifacts (id, kind, repository_id, external_key, path, created_at)
         VALUES (?1, 'screenshot', ?2, ?3, ?3, 1)",
    )
    .bind(format!("01a291c5-0000-7000-8000-0000000000d{n}"))
    .bind(REPOSITORY)
    .bind(path)
    .execute(pool)
    .await
    .map(drop)
}

#[tokio::test]
async fn windows_paths_are_taken_and_nothing_saved_is_lost() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let options = SqliteConnectOptions::from_str("sqlite:")?
        .filename(dir.path().join("t.db"))
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await?;
    let migrator = Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../databases/openthrottle/migrations"
    )))
    .await?;
    migrator.run_to(180, &pool).await?;
    sqlx::query(
        "INSERT INTO repositories (id, name, created_at, updated_at) VALUES (?1, 'r', 1, 1)",
    )
    .bind(REPOSITORY)
    .execute(&pool)
    .await?;
    add_checkout(&pool, 1, "/code/apex").await?;
    assert!(add_checkout(&pool, 2, "C:/code/apex").await.is_err());
    let objects = "SELECT type || name FROM sqlite_schema ORDER BY 1";
    let before: Vec<String> = sqlx::query_scalar(objects).fetch_all(&pool).await?;

    migrator.run(&pool).await?;
    let after: Vec<String> = sqlx::query_scalar(objects).fetch_all(&pool).await?;
    assert_eq!(before, after);

    // The connection that ran it, and one that reads the schema from the file.
    add_checkout(&pool, 2, "C:/code/apex").await?;
    pool.close().await;
    let pool = SqlitePoolOptions::new().connect_with(options).await?;
    let whole: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&pool)
        .await?;
    assert_eq!(whole, "ok");
    let paths: Vec<String> =
        sqlx::query_scalar("SELECT path FROM repository_checkouts ORDER BY path")
            .fetch_all(&pool)
            .await?;
    assert_eq!(paths, ["/code/apex", "C:/code/apex"]);
    for path in ["code/apex", r"C:\code\apex", "C:/", "/", "c:/code"] {
        assert!(add_checkout(&pool, 3, path).await.is_err(), "{path}");
    }
    for (n, path) in [
        "/runs/a.png",
        r"C:\runs\a.png",
        "C:/runs/b.png",
        r"\\pc\a.png",
    ]
    .into_iter()
    .enumerate()
    {
        add_screenshot(&pool, u8::try_from(n)?, path).await?;
    }
    assert!(add_screenshot(&pool, 9, "a.png").await.is_err());
    Ok(())
}
