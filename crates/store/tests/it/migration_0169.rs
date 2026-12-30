//! Migration 0169 gives saved actions their settle and preview options (plan 01a2bf50). One saved
//! before it keeps everything it had, with every option off.

use std::path::Path;
use std::str::FromStr;

use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const REPOSITORY: &str = "01a2bf50-0000-7000-8000-0000000000a1";
const ACTION: &str = "01a2bf50-0000-7000-8000-0000000000b1";

#[tokio::test]
async fn an_existing_action_keeps_its_values_with_the_options_off() -> anyhow::Result<()> {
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
    migrator.run_to(168, &pool).await?;
    sqlx::query(
        "INSERT INTO repositories (id, name, created_at, updated_at) VALUES (?1, 'r', 1, 1)",
    )
    .bind(REPOSITORY)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO project_actions
             (id, repository_id, name, command, shortcut, sort_order, created_at, updated_at)
         VALUES (?1, ?2, 'Test', 'cargo test', 'cmd+alt+t', 3, 5, 6)",
    )
    .bind(ACTION)
    .bind(REPOSITORY)
    .execute(&pool)
    .await?;
    migrator.run(&pool).await?;
    pool.close().await;

    let store = Store::open(&path).await?;
    let actions = store.list_project_actions(REPOSITORY.parse()?).await?;
    let [action] = actions.as_slice() else {
        anyhow::bail!("expected one action, got {actions:?}");
    };
    assert_eq!(action.id, ACTION.parse()?);
    assert_eq!(
        (action.name.as_str(), action.command.as_str()),
        ("Test", "cargo test")
    );
    assert_eq!(action.shortcut, Some("cmd+alt+t".parse()?));
    assert_eq!(
        (action.sort_order, action.created_at.0, action.updated_at.0),
        (3, 5, 6)
    );
    assert!(!action.run_on_settle && !action.stop_on_settle && !action.open_preview);
    assert_eq!((&action.preview_url, &action.shared), (&None, &None));
    Ok(())
}
