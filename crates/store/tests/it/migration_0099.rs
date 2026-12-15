//! Migration 0099 rebuilds `worktree_command_approvals` to add the `loopVerify` kind (plan
//! 01a26879). Every approval made before it survives.

use std::path::Path;
use std::str::FromStr;

use ot_api::domain::NewRepository;
use ot_store::Store;
use sqlx::Row as _;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const REPOSITORY: &str = "01a26879-0000-7000-8000-0000000000a1";
const KINDS: [&str; 8] = [
    "browserSites",
    "create",
    "loopFinal",
    "loopSetup",
    "loopValidation",
    "remove",
    "worktreeSetup",
    "worktreeTeardown",
];

#[tokio::test]
async fn existing_approvals_survive_and_loop_verify_is_allowed() -> anyhow::Result<()> {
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
    migrator.run_to(98, &pool).await?;
    sqlx::query(
        "INSERT INTO repositories (id, name, created_at, updated_at) VALUES (?1, 'r', 1, 1)",
    )
    .bind(REPOSITORY)
    .execute(&pool)
    .await?;
    for (at, kind) in (1_i64..).zip(KINDS) {
        sqlx::query(
            "INSERT INTO worktree_command_approvals
                 (repository_id, kind, command_hash, command, approved_at)
             VALUES (?1, ?2, 'hash-' || ?2, 'run ' || ?2, ?3)",
        )
        .bind(REPOSITORY)
        .bind(kind)
        .bind(at)
        .execute(&pool)
        .await?;
    }
    migrator.run(&pool).await?;

    let rows = sqlx::query(
        "SELECT kind, command_hash, command, approved_at FROM worktree_command_approvals
         WHERE repository_id = ?1 ORDER BY kind",
    )
    .bind(REPOSITORY)
    .fetch_all(&pool)
    .await?;
    assert_eq!(rows.len(), KINDS.len());
    for ((at, kind), row) in (1_i64..).zip(KINDS).zip(rows) {
        assert_eq!(row.get::<String, _>("kind"), kind);
        assert_eq!(row.get::<String, _>("command_hash"), format!("hash-{kind}"));
        assert_eq!(row.get::<String, _>("command"), format!("run {kind}"));
        assert_eq!(row.get::<i64, _>("approved_at"), at);
    }
    pool.close().await;

    // The new kind passes the CHECK, one row per repository.
    let store = Store::open(&path).await?;
    let repository = store
        .register_repository(NewRepository {
            name: "other".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    store
        .approve_loop_verify(repository.id, "h1", "make shots")
        .await?;
    store
        .approve_loop_verify(repository.id, "h2", "make shots --all")
        .await?;
    assert_eq!(
        store
            .loop_verify_approved_hash(repository.id)
            .await?
            .as_deref(),
        Some("h2")
    );
    assert_eq!(
        store.loop_verify_approvals().await?,
        vec![(repository.id, "h2".to_owned())]
    );
    // The other kinds are untouched by it.
    assert_eq!(
        store.browser_sites_approved_hash(repository.id).await?,
        None
    );
    store.withdraw_loop_verify(repository.id).await?;
    assert_eq!(store.loop_verify_approved_hash(repository.id).await?, None);
    assert!(store.loop_verify_approvals().await?.is_empty());
    Ok(())
}
