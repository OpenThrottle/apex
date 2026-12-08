//! Migration 0046 allows one primary checkout per repository: a repository that had two keeps its
//! oldest, and the others leave the registry.

use std::path::Path;
use std::str::FromStr;

use ot_api::domain::CheckoutKind;
use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

#[tokio::test]
async fn a_repository_with_two_primaries_keeps_its_oldest() -> anyhow::Result<()> {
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
    migrator.run_to(45, &pool).await?;
    let (repo, other) = (
        "01a242b0-0000-7000-8000-000000000001",
        "01a242b0-0000-7000-8000-000000000002",
    );
    for id in [repo, other] {
        sqlx::query(
            "INSERT INTO repositories (id, name, created_at, updated_at) VALUES (?1, 'app', 1, 1)",
        )
        .bind(id)
        .execute(&pool)
        .await?;
    }
    // Two primaries made at the same moment (the id breaks the tie), one later, a worktree, and
    // another repository's lone primary.
    let checkouts = [
        (
            "01a242b0-0000-7000-8000-00000000000b",
            repo,
            "primary",
            "/w/b",
            5,
        ),
        (
            "01a242b0-0000-7000-8000-00000000000a",
            repo,
            "primary",
            "/w/a",
            5,
        ),
        (
            "01a242b0-0000-7000-8000-00000000000c",
            repo,
            "primary",
            "/w/c",
            9,
        ),
        (
            "01a242b0-0000-7000-8000-00000000000d",
            repo,
            "worktree",
            "/w/a/.wt/x",
            1,
        ),
        (
            "01a242b0-0000-7000-8000-00000000000e",
            other,
            "primary",
            "/w/other",
            7,
        ),
    ];
    for (id, repository, kind, folder, at) in checkouts {
        sqlx::query(
            "INSERT INTO repository_checkouts
                 (id, repository_id, kind, path, display_name, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'x', ?5, ?5)",
        )
        .bind(id)
        .bind(repository)
        .bind(kind)
        .bind(folder)
        .bind(at)
        .execute(&pool)
        .await?;
    }
    pool.close().await;

    let store = Store::open(&path).await?;
    let mut left: Vec<_> = store
        .list_checkouts(None)
        .await?
        .into_iter()
        .map(|c| (c.path, c.kind == CheckoutKind::Primary))
        .collect();
    left.sort();
    assert_eq!(
        left,
        [
            ("/w/a".to_owned(), true),
            ("/w/a/.wt/x".to_owned(), false),
            ("/w/other".to_owned(), true),
        ]
    );
    Ok(())
}
