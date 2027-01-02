//! Migration 0185 adds `usage_consent` (plan 01a2d21c): an agent with stored usage keeps being read,
//! and everything else waits for an answer.

use std::path::Path;
use std::str::FromStr;

use ot_store::Store;
use ot_store::domain::{UnixMillis, UsageConsent, UsageConsentAnswer, UsageConsentKind};
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

#[tokio::test]
async fn only_the_history_of_an_agent_with_usage_is_allowed() -> anyhow::Result<()> {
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
    migrator.run_to(184, &pool).await?;
    sqlx::query(
        "INSERT INTO usage_entries (provider, session_id, message_id, model, at, input, output,
             cache_read, cache_write)
         VALUES ('claude', 's', 'a', 'm', 1, 1, 1, 0, 0), ('claude', 's', 'b', 'm', 2, 1, 1, 0, 0)",
    )
    .execute(&pool)
    .await?;
    migrator.run(&pool).await?;
    pool.close().await;

    let store = Store::open(&path).await?;
    let claude = UsageConsent {
        agent: "claude".to_owned(),
        history: UsageConsentAnswer::Allowed,
        limits: UsageConsentAnswer::Unanswered,
    };
    assert_eq!(store.usage_consent("claude").await?, claude);
    let codex = UsageConsent {
        agent: "codex".to_owned(),
        ..UsageConsent::default()
    };
    assert_eq!(store.usage_consent("codex").await?, codex);

    // An answer changes its own switch only, and can be changed.
    for (allowed, answer) in [
        (true, UsageConsentAnswer::Allowed),
        (false, UsageConsentAnswer::Refused),
    ] {
        store
            .set_usage_consent("codex", UsageConsentKind::Limits, allowed, UnixMillis(5))
            .await?;
        let codex = store.usage_consent("codex").await?;
        assert_eq!(codex.limits, answer);
        assert_eq!(codex.history, UsageConsentAnswer::Unanswered);
    }
    assert_eq!(store.usage_consent("claude").await?, claude);
    Ok(())
}
