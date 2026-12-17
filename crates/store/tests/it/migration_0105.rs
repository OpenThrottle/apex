//! Migration 0105 rebuilds `project_context_items` for plan-owned items and the `visual` source:
//! what was there stays (with its image and overrides), an item has exactly one owner, and a
//! visual is a design that names a kept visual.

use std::path::Path;
use std::str::FromStr;

use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const PROJECT: &str = "01a2785b-0000-7000-8000-0000000000a1";
const PLAN: &str = "01a2785b-0000-7000-8000-0000000000b1";
const OLD: &str = "01a2785b-0000-7000-8000-0000000000e1";
const OWNED: &str = "01a2785b-0000-7000-8000-0000000000e2";
const VISUAL: &str = "01a2785b-0000-7000-8000-0000000000e3";
const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

async fn pool_at(version: i64) -> anyhow::Result<(tempfile::TempDir, Migrator, SqlitePool)> {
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
    migrator.run_to(version, &pool).await?;
    Ok((dir, migrator, pool))
}

async fn ok(pool: &SqlitePool, sql: &'static str, binds: &[&str]) -> bool {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind((*bind).to_owned());
    }
    query.execute(pool).await.is_ok()
}

#[tokio::test]
async fn the_rebuild_keeps_items_images_and_overrides() -> anyhow::Result<()> {
    let (_dir, migrator, pool) = pool_at(104).await?;
    for sql in [
        "INSERT INTO projects (id, name, color, created_at, updated_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000a1', 'p', '#000000', 1, 1)",
        "INSERT INTO plans (id, title, author, category, project_id, created_at, updated_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000b1', 't', 'a', 'feature',
                 '01a2785b-0000-7000-8000-0000000000a1', 1, 1)",
        "INSERT INTO project_context_items
             (id, project_id, kind, title, source, body, sort_order, created_at, updated_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000e1',
                 '01a2785b-0000-7000-8000-0000000000a1', 'design', 'Old', 'authored', 'b',
                 1000, 1, 1)",
        "INSERT INTO project_context_images (item_id, mime, bytes, updated_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000e1', 'image/png', x'89504e47', 1)",
        "INSERT INTO plan_context_overrides (plan_id, item_id, mode)
         VALUES ('01a2785b-0000-7000-8000-0000000000b1',
                 '01a2785b-0000-7000-8000-0000000000e1', 'include')",
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }
    migrator.run_to(105, &pool).await?;

    let (owner, plan, feeds): (Option<String>, Option<String>, i64) = sqlx::query_as(
        "SELECT project_id, plan_id, feeds_plans FROM project_context_items WHERE id = ?1",
    )
    .bind(OLD)
    .fetch_one(&pool)
    .await?;
    assert_eq!((owner.as_deref(), plan, feeds), (Some(PROJECT), None, 1));
    let images: i64 = sqlx::query_scalar("SELECT count(*) FROM project_context_images")
        .fetch_one(&pool)
        .await?;
    let overrides: i64 = sqlx::query_scalar("SELECT count(*) FROM plan_context_overrides")
        .fetch_one(&pool)
        .await?;
    assert_eq!((images, overrides), (1, 1), "the rebuild cascaded nothing");
    let dirty: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'search_context_%'")
        .fetch_one(&pool)
        .await?;
    assert_eq!(dirty, 3, "the search triggers are back");
    Ok(())
}

#[tokio::test]
async fn an_item_has_one_owner_and_a_visual_is_a_design_naming_a_kept_visual() -> anyhow::Result<()>
{
    let (_dir, _migrator, pool) = pool_at(105).await?;
    for sql in [
        "INSERT INTO projects (id, name, color, created_at, updated_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000a1', 'p', '#000000', 1, 1)",
        "INSERT INTO plans (id, title, author, category, created_at, updated_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000b1', 't', 'a', 'feature', 1, 1)",
        "INSERT INTO visuals (id, html, created_at)
         VALUES ('0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef', '<p>x</p>', 1)",
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }
    // (project, plan, kind, source, body, visual, feeds_plans)
    let insert = "INSERT INTO project_context_items
                      (id, project_id, plan_id, kind, title, source, body, visual_id, feeds_plans,
                       sort_order, created_at, updated_at)
                  VALUES (?1, nullif(?2, ''), nullif(?3, ''), ?4, 'T', ?5, nullif(?6, ''),
                          nullif(?7, ''), ?8, 1000, 1, 1)";
    let add = |id: &'static str, project, plan, kind, source, body, visual, feeds| {
        let pool = pool.clone();
        async move {
            sqlx::query(insert)
                .bind(id)
                .bind(project)
                .bind(plan)
                .bind(kind)
                .bind(source)
                .bind(body)
                .bind(visual)
                .bind(feeds)
                .execute(&pool)
                .await
                .is_ok()
        }
    };
    assert!(
        !add(OLD, "", "", "design", "authored", "b", "", 0).await,
        "no owner"
    );
    assert!(
        !add(OLD, PROJECT, PLAN, "design", "authored", "b", "", 0).await,
        "two owners"
    );
    assert!(
        !add(OLD, "", PLAN, "design", "authored", "b", "", 1).await,
        "a plan's own item never feeds plans"
    );
    assert!(add(OWNED, "", PLAN, "design", "authored", "b", "", 0).await);
    assert!(add(OLD, PROJECT, "", "spec", "authored", "b", "", 1).await);
    // A visual: a design, with a visual id that exists, and no body.
    assert!(
        !add(VISUAL, PROJECT, "", "spec", "visual", "", HASH, 0).await,
        "a spec"
    );
    assert!(
        !add(VISUAL, PROJECT, "", "thread", "visual", "", HASH, 0).await,
        "a thread"
    );
    assert!(
        !add(VISUAL, PROJECT, "", "design", "visual", "", "", 0).await,
        "no visual id"
    );
    let unknown = "f".repeat(64);
    assert!(
        !add(VISUAL, PROJECT, "", "design", "visual", "", &unknown, 0).await,
        "an unknown visual"
    );
    assert!(
        !add(VISUAL, PROJECT, "", "design", "visual", "b", HASH, 0).await,
        "a visual with a body"
    );
    assert!(
        !add(VISUAL, PROJECT, "", "design", "authored", "b", HASH, 0).await,
        "a visual id on another source"
    );
    assert!(add(VISUAL, PROJECT, "", "design", "visual", "", HASH, 1).await);

    // An override names no plan-owned item.
    assert!(
        !ok(
            &pool,
            "INSERT INTO plan_context_overrides (plan_id, item_id, mode) VALUES (?1, ?2, 'include')",
            &[PLAN, OWNED]
        )
        .await
    );
    assert!(
        ok(
            &pool,
            "INSERT INTO plan_context_overrides (plan_id, item_id, mode) VALUES (?1, ?2, 'include')",
            &[PLAN, VISUAL]
        )
        .await
    );

    // Deleting the plan deletes its own item and nothing else.
    sqlx::query("DELETE FROM plans WHERE id = ?1")
        .bind(PLAN)
        .execute(&pool)
        .await?;
    let left: Vec<String> = sqlx::query_scalar("SELECT id FROM project_context_items ORDER BY id")
        .fetch_all(&pool)
        .await?;
    assert_eq!(left, [OLD, VISUAL]);
    Ok(())
}
