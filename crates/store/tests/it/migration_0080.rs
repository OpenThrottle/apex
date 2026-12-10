//! Migration 0080 records whether a chain's `on_failure` was picked (OT plan 01a25777). A chain
//! made before it keeps its policy as it was: it counts as picked, so switching `stack` does not
//! move it to the new default.

use std::path::Path;
use std::str::FromStr;

use ot_api::ChainSettingsPatch;
use ot_api::domain::OnFailure;
use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const UNSTACKED_STOP: &str = "01a25777-0000-7000-8000-0000000000c1";

#[tokio::test]
async fn an_existing_chain_keeps_its_policy_as_picked() -> anyhow::Result<()> {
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
    migrator.run_to(79, &pool).await?;
    // Unstacked with STOP: the old default, which a new chain would no longer get.
    sqlx::query(
        "INSERT INTO chains (id, name, stack, on_failure, created_at, updated_at)
         VALUES (?1, 'c', 0, 'STOP', 1, 1)",
    )
    .bind(UNSTACKED_STOP)
    .execute(&pool)
    .await?;
    migrator.run(&pool).await?;
    pool.close().await;

    let store = Store::open(&path).await?;
    let id = UNSTACKED_STOP.parse()?;
    let settings = store.chain(id).await?.chain.settings;
    assert!(!settings.stack);
    assert_eq!(settings.on_failure, OnFailure::Stop);
    assert!(settings.on_failure_chosen);
    for stack in [true, false] {
        let detail = store
            .update_chain_settings(
                id,
                ChainSettingsPatch {
                    stack: Some(stack),
                    ..ChainSettingsPatch::default()
                },
            )
            .await?;
        assert_eq!(detail.chain.settings.on_failure, OnFailure::Stop);
    }
    Ok(())
}
