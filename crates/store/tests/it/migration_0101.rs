//! Migration 0101 adds browser profiles (plan 01a27bad-f70c). An existing install ends with one
//! profile, **Default**, the default and the original one: its folder stays the `browser.location`
//! setting, so nothing moves. Existing threads pick no profile, so they use it.

use std::path::Path;
use std::str::FromStr;

use ot_api::domain::{SettingKey, SettingsScope};
use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const CHAT: &str = "01a27baf-0000-7000-8000-0000000000c1";

async fn migrator() -> anyhow::Result<Migrator> {
    Ok(Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../databases/openthrottle/migrations"
    )))
    .await?)
}

#[tokio::test]
async fn an_existing_install_ends_with_one_default_profile_on_its_current_folder()
-> anyhow::Result<()> {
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
    let migrator = migrator().await?;
    migrator.run_to(100, &pool).await?;
    // The user had moved the profile, and has a thread with the browser on.
    sqlx::query(
        "INSERT INTO settings (scope, key, value_json, updated_at)
         VALUES ('global', 'browser.location', '\"~/Browsers/agents\"', 1)",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO chats (id, title, driver, browser, created_at, updated_at)
         VALUES (?1, 'c', 'claude', 1, 1, 1)",
    )
    .bind(CHAT)
    .execute(&pool)
    .await?;
    migrator.run(&pool).await?;
    pool.close().await;

    let store = Store::open(&path).await?;
    let profiles = store.browser_profiles().await?;
    assert_eq!(profiles.len(), 1);
    let profile = &profiles[0];
    assert_eq!(profile.name, "Default");
    assert!(profile.is_default);
    assert!(profile.original);
    // Its folder is still `browser.location`'s, unmoved: the row keeps no copy of it.
    assert_eq!(profile.folder, None);
    assert_eq!(profile.default_folder(), "~/.openthrottle/browser");
    assert_eq!(
        store
            .get_setting(SettingsScope::Global, SettingKey::BrowserLocation)
            .await?
            .as_ref()
            .and_then(|value| value.as_str()),
        Some("~/Browsers/agents")
    );
    assert_eq!(store.default_browser_profile().await?, *profile);
    let chat = store
        .get_chat(CHAT.parse()?)
        .await?
        .ok_or_else(|| anyhow::anyhow!("the chat is gone"))?;
    assert!(chat.browser);
    assert_eq!(chat.browser_profile_id, None);
    Ok(())
}

#[tokio::test]
async fn a_fresh_install_starts_with_the_default_profile_too() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let profiles = store.browser_profiles().await?;
    assert_eq!(profiles.len(), 1);
    assert!(profiles[0].is_default && profiles[0].original);
    assert_eq!(profiles[0].name, "Default");
    Ok(())
}
