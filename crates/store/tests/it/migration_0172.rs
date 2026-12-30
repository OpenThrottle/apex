//! Migration 0172 adds billing details to `usage_entries` (OT plan 40072653): calls from before it
//! keep their tokens and cost, and have no details.

use std::path::Path;
use std::str::FromStr;

use ot_store::Store;
use ot_store::domain::UsageBilling;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

type Tokens = (String, i64, i64, i64, i64, i64, Option<f64>, i64);
type Details = (
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i64,
);

#[tokio::test]
async fn existing_calls_keep_their_values_and_have_no_details() -> anyhow::Result<()> {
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
    migrator.run_to(171, &pool).await?;
    sqlx::query(
        "INSERT INTO usage_entries (provider, session_id, message_id, model, at, input, output,
             cache_read, cache_write, reasoning, cost_usd, cost_estimated)
         VALUES ('claude', 's', 'priced', 'm', 1, 10, 20, 30, 40, 5, 1.25, 1),
                ('claude', 's', 'unpriced', 'm', 2, 11, 21, 31, 41, 6, NULL, 0)",
    )
    .execute(&pool)
    .await?;
    migrator.run(&pool).await?;

    let tokens: Vec<Tokens> = sqlx::query_as(
        "SELECT message_id, input, output, cache_read, cache_write, reasoning, cost_usd,
             cost_estimated
         FROM usage_entries ORDER BY id",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        tokens,
        [
            ("priced".to_owned(), 10, 20, 30, 40, 5, Some(1.25), 1),
            ("unpriced".to_owned(), 11, 21, 31, 41, 6, None, 0),
        ]
    );
    let details: Vec<Details> = sqlx::query_as(
        "SELECT cache_write_5m, cache_write_1h, speed, service_tier, inference_geo,
             billing_recorded, cost_approximate
         FROM usage_entries ORDER BY id",
    )
    .fetch_all(&pool)
    .await?;
    let none: Details = (None, None, None, None, None, 0, 0);
    assert_eq!(details, [none.clone(), none]);
    pool.close().await;

    // The store reads such a call as one with no details, and can save them.
    let store = Store::open(&path).await?;
    let mut unpriced = store.unpriced_usage_entries().await?;
    assert_eq!(unpriced.len(), 1);
    assert_eq!(unpriced[0].billing, None);
    unpriced[0].billing = Some(UsageBilling {
        speed: Some("fast".to_owned()),
        ..UsageBilling::default()
    });
    assert_eq!(store.save_usage_billing(&unpriced).await?, 1);
    assert_eq!(store.unpriced_usage_entries().await?, unpriced);
    // Details are recorded once.
    assert_eq!(store.save_usage_billing(&unpriced).await?, 0);
    Ok(())
}
