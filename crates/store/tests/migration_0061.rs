//! Migration 0061 rebuilds `repository_checkouts` to allow kind 'clone': every checkout survives
//! unchanged, with its indexes, and runs keep their link to the checkout they ran in.

use std::path::Path;
use std::str::FromStr;

use ot_api::domain::CheckoutKind;
use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const REPO: &str = "01a24680-0000-7000-8000-000000000001";
const PRIMARY: &str = "01a24680-0000-7000-8000-00000000000a";
const WORKTREE: &str = "01a24680-0000-7000-8000-00000000000b";
const PLAN: &str = "01a24680-0000-7000-8000-0000000000f1";
const RUN: &str = "01a24680-0000-7000-8000-0000000000e1";

#[tokio::test]
async fn the_rebuild_keeps_checkouts_their_indexes_and_run_links() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("t.db");
    let options = SqliteConnectOptions::from_str("sqlite:")?
        .filename(&path)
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
    migrator.run_to(60, &pool).await?;
    sqlx::query(
        "INSERT INTO repositories (id, name, created_at, updated_at) VALUES (?1, 'app', 1, 1)",
    )
    .bind(REPO)
    .execute(&pool)
    .await?;
    for (id, kind, folder, managed, missing) in [
        (PRIMARY, "primary", "/w/app", 0, None),
        (WORKTREE, "worktree", "/w/app/.wt/x", 1, Some(42)),
    ] {
        sqlx::query(
            "INSERT INTO repository_checkouts
                 (id, repository_id, kind, path, branch, display_name, created_at, updated_at,
                  managed, missing_since)
             VALUES (?1, ?2, ?3, ?4, 'main', 'x', 3, 4, ?5, ?6)",
        )
        .bind(id)
        .bind(REPO)
        .bind(kind)
        .bind(folder)
        .bind(managed)
        .bind(missing)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO plans (id, title, author, category, created_at, updated_at)
         VALUES (?1, 'p', 'me', 'feature', 1, 1)",
    )
    .bind(PLAN)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO plan_runs (id, plan_id, driver, created_at, updated_at, checkout_id)
         VALUES (?1, ?2, 'stub', 1, 1, ?3)",
    )
    .bind(RUN)
    .bind(PLAN)
    .bind(WORKTREE)
    .execute(&pool)
    .await?;
    pool.close().await;

    let store = Store::open(&path).await?;
    let mut left: Vec<_> = store
        .list_checkouts(None)
        .await?
        .into_iter()
        .map(|c| (c.path, c.kind, c.managed, c.missing_since.map(|at| at.0)))
        .collect();
    left.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        left,
        [
            ("/w/app".to_owned(), CheckoutKind::Primary, false, None),
            (
                "/w/app/.wt/x".to_owned(),
                CheckoutKind::Worktree,
                true,
                Some(42)
            ),
        ]
    );
    drop(store);

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    let link: Option<String> =
        sqlx::query_scalar("SELECT checkout_id FROM plan_runs WHERE id = ?1")
            .bind(RUN)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        link.as_deref(),
        Some(WORKTREE),
        "the run keeps its checkout"
    );

    // 'clone' is now a valid kind, and the one-primary index survived the rebuild.
    let insert = "INSERT INTO repository_checkouts
                      (id, repository_id, kind, path, display_name, created_at, updated_at)
                  VALUES (?1, ?2, ?3, ?4, 'x', 5, 5)";
    sqlx::query(insert)
        .bind("01a24680-0000-7000-8000-00000000000c")
        .bind(REPO)
        .bind("clone")
        .bind("/w/app-scratch")
        .execute(&pool)
        .await?;
    let second_primary = sqlx::query(insert)
        .bind("01a24680-0000-7000-8000-00000000000d")
        .bind(REPO)
        .bind("primary")
        .bind("/w/app-two")
        .execute(&pool)
        .await;
    assert!(second_primary.is_err(), "still one primary per repository");
    let fk_on: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(&pool)
        .await?;
    assert_eq!(fk_on, 1);
    Ok(())
}
