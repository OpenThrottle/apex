//! Migration 0081 rebuilds `worktree_command_approvals` to take the `worktreeSetup` and
//! `worktreeTeardown` kinds. Every approval made before it survives.

use std::path::Path;
use std::str::FromStr;

use ot_api::domain::{LoopListKind, WorktreeCommandKind};
use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const REPOSITORY: &str = "01a26310-0000-7000-8000-0000000000a1";

#[tokio::test]
async fn existing_approvals_survive_and_the_list_kinds_are_accepted() -> anyhow::Result<()> {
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
    migrator.run_to(80, &pool).await?;
    sqlx::query(
        "INSERT INTO repositories (id, name, created_at, updated_at) VALUES (?1, 'r', 1, 1)",
    )
    .bind(REPOSITORY)
    .execute(&pool)
    .await?;
    for kind in [
        "create",
        "remove",
        "loopSetup",
        "loopValidation",
        "loopFinal",
    ] {
        sqlx::query(
            "INSERT INTO worktree_command_approvals
                 (repository_id, kind, command_hash, command, approved_at)
             VALUES (?1, ?2, 'hash-' || ?2, 'run ' || ?2, 1)",
        )
        .bind(REPOSITORY)
        .bind(kind)
        .execute(&pool)
        .await?;
    }
    migrator.run(&pool).await?;
    pool.close().await;

    let store = Store::open(&path).await?;
    let id = REPOSITORY.parse()?;
    for kind in [WorktreeCommandKind::Create, WorktreeCommandKind::Remove] {
        assert_eq!(
            store.worktree_command_approved_hash(id, kind).await?,
            Some(format!("hash-{kind}"))
        );
    }
    for list in LoopListKind::ALL {
        assert_eq!(
            store.loop_list_approved_hash(id, list).await?,
            Some(format!("hash-{}", list.approval_kind()))
        );
    }
    for kind in [
        WorktreeCommandKind::WorktreeSetup,
        WorktreeCommandKind::WorktreeTeardown,
    ] {
        store
            .approve_worktree_command(id, kind, "h", "make")
            .await?;
    }
    let kinds: Vec<WorktreeCommandKind> = store
        .worktree_command_approvals(id)
        .await?
        .into_iter()
        .map(|approval| approval.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            WorktreeCommandKind::Create,
            WorktreeCommandKind::Remove,
            WorktreeCommandKind::WorktreeSetup,
            WorktreeCommandKind::WorktreeTeardown,
        ]
    );
    Ok(())
}
