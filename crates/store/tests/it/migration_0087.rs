//! Migration 0087 adds project context. Marks in `search_dirty` survive its rebuild, items mark
//! themselves as 'context', the CHECKs hold the domain's limits, and deletes cascade as planned.

use std::path::Path;
use std::str::FromStr;

use ot_api::domain::{CONTEXT_IMAGE_MAX_BYTES, CONTEXT_SUMMARY_MAX_BYTES, CONTEXT_TEXT_MAX_BYTES};
use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const PROJECT: &str = "01a23590-0000-7000-8000-0000000000a1";
const REPOSITORY: &str = "01a23590-0000-7000-8000-0000000000b1";
const PLAN: &str = "01a23590-0000-7000-8000-0000000000c1";
const CHAT: &str = "01a23590-0000-7000-8000-0000000000d1";
const SPEC: &str = "01a23590-0000-7000-8000-0000000000e1";
const FILE: &str = "01a23590-0000-7000-8000-0000000000e2";
const THREAD: &str = "01a23590-0000-7000-8000-0000000000e3";

/// Insert an item whose source columns are `columns` = `values`, both SQL text.
async fn add(
    pool: &SqlitePool,
    id: &str,
    (kind, source): (&str, &str),
    columns: &str,
    values: &str,
) -> sqlx::Result<()> {
    let sql = format!(
        "INSERT INTO project_context_items
             (id, project_id, kind, title, source, sort_order, created_at, updated_at, {columns})
         VALUES ('{id}', '{PROJECT}', '{kind}', 'T', '{source}', 1000, 1, 1, {values})"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

async fn marks(pool: &SqlitePool) -> sqlx::Result<Vec<(String, String, i64)>> {
    sqlx::query_as("SELECT kind, id, version FROM search_dirty ORDER BY kind, id")
        .fetch_all(pool)
        .await
}

async fn count(pool: &SqlitePool, sql: &'static str) -> sqlx::Result<i64> {
    sqlx::query_scalar(sql).fetch_one(pool).await
}

#[tokio::test]
async fn project_context_is_added_and_kept_within_its_limits() -> anyhow::Result<()> {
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
    migrator.run_to(86, &pool).await?;
    for sql in [
        "INSERT INTO projects (id, name, color, created_at, updated_at)
         VALUES (?1, 'p', '#000000', 1, 1)",
        "INSERT INTO repositories (id, name, created_at, updated_at) VALUES (?2, 'r', 1, 1)",
        "INSERT INTO plans (id, title, author, category, project_id, created_at, updated_at)
         VALUES (?3, 'p', 'me', 'feature', ?1, 1, 1)",
        "DELETE FROM search_dirty",
        "INSERT INTO search_dirty (kind, id, version) VALUES ('note', 'n1', 7)",
    ] {
        sqlx::query(sql)
            .bind(PROJECT)
            .bind(REPOSITORY)
            .bind(PLAN)
            .execute(&pool)
            .await?;
    }
    migrator.run_to(87, &pool).await?;
    let note = ("note".to_owned(), "n1".to_owned(), 7);
    assert_eq!(
        marks(&pool).await?,
        std::slice::from_ref(&note),
        "old marks survive"
    );

    // One of each kind, with the longest text each allows.
    let body = format!("printf('%.*c', {CONTEXT_TEXT_MAX_BYTES}, 'x')");
    let summary = format!("printf('%.*c', {CONTEXT_SUMMARY_MAX_BYTES}, 'x')");
    let file = format!("'{REPOSITORY}', 'docs/a..b.md'");
    let chat = format!("'{CHAT}', {summary}");
    add(&pool, SPEC, ("spec", "authored"), "body", &body).await?;
    add(
        &pool,
        FILE,
        ("design", "repoFile"),
        "repository_id, path",
        &file,
    )
    .await?;
    add(
        &pool,
        THREAD,
        ("thread", "thread"),
        "chat_id, summary",
        &chat,
    )
    .await?;

    // Only a change to indexed text marks an item again.
    for sql in [
        "UPDATE project_context_items SET sort_order = 2, feeds_plans = 0 WHERE id = ?1",
        "UPDATE project_context_items SET title = 'New' WHERE id = ?1",
    ] {
        sqlx::query(sql).bind(SPEC).execute(&pool).await?;
    }
    let context = |id: &str, version| ("context".to_owned(), id.to_owned(), version);
    assert_eq!(
        marks(&pool).await?,
        [context(SPEC, 2), context(FILE, 1), context(THREAD, 1), note]
    );

    // Everything past a limit, or that mixes sources, is refused by a CHECK.
    let long_body = format!("'é' || {body}");
    let long_summary = format!("'{CHAT}', 'x' || {summary}");
    let authored_with_chat = format!("'', '{CHAT}'");
    for (kind, columns, values) in [
        (("spec", "authored"), "body", long_body.as_str()),
        (("spec", "authored"), "body", "NULL"),
        (("spec", "authored"), "body, chat_id", &authored_with_chat),
        (("thread", "authored"), "body", "''"),
        (("thread", "repoFile"), "path", "'a.md'"),
        (("spec", "repoFile"), "path", "'/etc/passwd'"),
        (("spec", "repoFile"), "path", "'a/../b'"),
        (("spec", "url"), "url", "'ftp://a.b'"),
        (("spec", "thread"), "chat_id", "lower(hex(randomblob(18)))"),
        (("thread", "thread"), "chat_id, summary", &long_summary),
    ] {
        let refused = add(
            &pool,
            "01a23590-0000-7000-8000-0000000000ff",
            kind,
            columns,
            values,
        )
        .await;
        let error = refused.err().map(|err| err.to_string()).unwrap_or_default();
        assert!(
            error.contains("CHECK"),
            "{kind:?} {columns} = {values:.40}: {error:?}"
        );
    }

    // Images: the type and the size.
    let image = "INSERT OR REPLACE INTO project_context_images (item_id, mime, bytes, updated_at)
                 VALUES (?1, ?2, zeroblob(?3), 1)";
    let most = i64::try_from(CONTEXT_IMAGE_MAX_BYTES)?;
    for (mime, size, allowed) in [
        ("image/webp", most, true),
        ("image/webp", most + 1, false),
        ("image/png", 0, false),
        ("image/gif", 1, false),
    ] {
        let result = sqlx::query(image)
            .bind(FILE)
            .bind(mime)
            .bind(size)
            .execute(&pool)
            .await;
        assert_eq!(result.is_ok(), allowed, "{mime} of {size}");
    }

    let set = "INSERT INTO plan_context_overrides (plan_id, item_id, mode) VALUES (?1, ?2, ?3)";
    for (mode, allowed) in [("pin", false), ("exclude", true), ("include", false)] {
        let result = sqlx::query(set)
            .bind(PLAN)
            .bind(FILE)
            .bind(mode)
            .execute(&pool)
            .await;
        assert_eq!(result.is_ok(), allowed, "{mode}");
    }

    // A deleted repository leaves the item; a deleted project takes everything, and marks it.
    sqlx::query("DELETE FROM repositories")
        .execute(&pool)
        .await?;
    let orphans = "SELECT count(*) FROM project_context_items
                   WHERE source = 'repoFile' AND repository_id IS NULL";
    assert_eq!(count(&pool, orphans).await?, 1);
    sqlx::query("DELETE FROM search_dirty")
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM projects").execute(&pool).await?;
    for sql in [
        "SELECT count(*) FROM project_context_items",
        "SELECT count(*) FROM project_context_images",
        "SELECT count(*) FROM plan_context_overrides",
    ] {
        assert_eq!(count(&pool, sql).await?, 0, "{sql}");
    }
    assert_eq!(
        marks(&pool).await?,
        [context(SPEC, 1), context(FILE, 1), context(THREAD, 1)]
    );
    Ok(())
}
