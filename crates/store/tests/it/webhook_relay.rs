//! The relay client's inbox against a real SQLite file (plan 01a2a1b8, W4 to W6).

use ot_api::domain::{UnixMillis, WEBHOOK_BODY_RETENTION_MILLIS};
use ot_store::{NewInboxDelivery, Store};

/// Tuesday 2026-12-01 12:00 UTC.
const NOW: UnixMillis = UnixMillis(1_796_126_400_000);
const DAY: i64 = 24 * 60 * 60 * 1000;
const RELAY: &str = "https://relay.example";
const ACCOUNT: &str = "account";

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

fn delivery(id: u64) -> NewInboxDelivery {
    NewInboxDelivery {
        relay_delivery_id: id,
        token_hash: "token".to_owned(),
        received_at: NOW,
        status: "accepted".to_owned(),
        size: 2,
        request: b"{}".to_vec(),
    }
}

async fn pull(store: &Store, id: u64, at: UnixMillis) -> anyhow::Result<bool> {
    Ok(store
        .record_pulled_delivery(RELAY, ACCOUNT, &delivery(id), at)
        .await?)
}

async fn handle(store: &Store, id: u64, at: UnixMillis) -> anyhow::Result<()> {
    store
        .mark_webhook_inbox_handled(RELAY, ACCOUNT, id, at)
        .await?;
    Ok(())
}

async fn kept(store: &Store) -> anyhow::Result<Vec<u64>> {
    let mut ids: Vec<u64> = store
        .webhook_inbox_all()
        .await?
        .iter()
        .map(|row| row.relay_delivery_id)
        .collect();
    ids.sort_unstable();
    Ok(ids)
}

#[tokio::test]
async fn pruning_deletes_only_rows_handled_more_than_the_retention_ago() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let long_ago = UnixMillis(NOW.0 - 100 * DAY);
    for id in 1..=5 {
        pull(&store, id, long_ago).await?;
    }
    let cutoff = NOW.0 - WEBHOOK_BODY_RETENTION_MILLIS;
    handle(&store, 1, UnixMillis(cutoff - DAY)).await?;
    handle(&store, 2, UnixMillis(cutoff - 1)).await?;
    handle(&store, 3, UnixMillis(cutoff)).await?;
    handle(&store, 4, UnixMillis(cutoff + DAY)).await?;
    // 5 is never handled.

    assert_eq!(store.prune_webhook_inbox(NOW).await?, 2);
    assert_eq!(kept(&store).await?, [3, 4, 5]);
    assert_eq!(store.webhook_inbox_pending_count().await?, 1);
    assert_eq!(store.prune_webhook_inbox(NOW).await?, 0);
    Ok(())
}

#[tokio::test]
async fn a_delivery_sent_again_a_day_after_it_was_handled_is_still_known() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    assert!(pull(&store, 1, NOW).await?);
    handle(&store, 1, NOW).await?;

    let later = UnixMillis(NOW.0 + DAY);
    assert_eq!(store.prune_webhook_inbox(later).await?, 0);
    assert!(!pull(&store, 1, later).await?);
    assert!(store.webhook_inbox_pending().await?.is_empty());
    Ok(())
}
