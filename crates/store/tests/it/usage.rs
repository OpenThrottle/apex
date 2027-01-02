//! Usage entries against a real SQLite file: dedupe, window edges, the provider filter, empty
//! buckets and unpriced calls.

use ot_api::domain::{HOUR_MILLIS, UnixMillis, UsageCursor, UsageEntry, UsageTotals, UsageWindow};
use ot_store::Store;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

fn entry(provider: &str, session: &str, id: &str, at: i64, cost: Option<f64>) -> UsageEntry {
    UsageEntry {
        provider: provider.to_owned(),
        session_id: session.to_owned(),
        message_id: id.to_owned(),
        model: format!("{provider}-model"),
        at: UnixMillis(at),
        input: 10,
        output: 20,
        cache_read: 100,
        cache_write: 5,
        reasoning: 0,
        cost_usd: cost,
        cost_estimated: cost.is_some(),
        cost_approximate: false,
        billing: None,
    }
}

/// Hourly edges from `start` for `hours` buckets.
fn window(start: i64, hours: i64, provider: Option<&str>) -> UsageWindow {
    UsageWindow {
        start: UnixMillis(start),
        end: UnixMillis(start + hours * HOUR_MILLIS),
        provider: provider.map(str::to_owned),
        bucket_edges: (0..=hours)
            .map(|hour| UnixMillis(start + hour * HOUR_MILLIS))
            .collect(),
    }
}

#[tokio::test]
async fn reinserting_the_same_provider_and_message_is_a_no_op() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let first = vec![
        entry("claude", "s1", "m1", 0, Some(1.0)),
        entry("claude", "s1", "m2", 1, Some(1.0)),
    ];
    assert_eq!(store.insert_usage_entries(&first).await?, 2);
    assert_eq!(store.insert_usage_entries(&first).await?, 0);
    // The same message id under another provider is a different call.
    let other = [entry("codex", "s1", "m1", 2, Some(1.0))];
    assert_eq!(store.insert_usage_entries(&other).await?, 1);

    let summary = store.usage_aggregate(&window(0, 1, None)).await?;
    assert_eq!(summary.totals.calls, 3);
    assert_eq!(
        summary.totals.sessions, 2,
        "s1 under two providers is two sessions"
    );
    Ok(())
}

#[tokio::test]
async fn the_window_is_half_open_and_the_provider_filter_applies() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let end = 2 * HOUR_MILLIS;
    store
        .insert_usage_entries(&[
            entry("claude", "s1", "before", -1, Some(1.0)),
            entry("claude", "s1", "first", 0, Some(1.0)),
            entry("codex", "s2", "last", end - 1, Some(2.0)),
            entry("claude", "s1", "after", end, Some(1.0)),
        ])
        .await?;

    let all = store.usage_aggregate(&window(0, 2, None)).await?;
    assert_eq!(all.totals.calls, 2);
    assert_eq!(all.totals.cost_usd, Some(3.0));
    assert_eq!(
        all.providers
            .iter()
            .map(|g| g.key.as_str())
            .collect::<Vec<_>>(),
        ["codex", "claude"],
        "highest cost first"
    );

    let codex = store.usage_aggregate(&window(0, 2, Some("codex"))).await?;
    assert_eq!(codex.totals.calls, 1);
    assert_eq!(codex.providers.len(), 1);
    assert_eq!(codex.models.len(), 1);
    assert_eq!(codex.models[0].key, "codex-model");
    assert_eq!(codex.buckets[0].totals, UsageTotals::default());
    assert_eq!(codex.buckets[1].totals.calls, 1);

    // The same read also lists every provider, for the filter to move to.
    let (filtered, every) = store
        .usage_aggregate_with_providers(&window(0, 2, Some("codex")), |_| None)
        .await?;
    assert_eq!(filtered, codex);
    assert_eq!(
        every.iter().map(|g| g.key.as_str()).collect::<Vec<_>>(),
        ["codex", "claude"]
    );
    assert_eq!(every, all.providers);
    Ok(())
}

#[tokio::test]
async fn buckets_cover_the_whole_window_with_zeros_for_gaps() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    store
        .insert_usage_entries(&[
            entry("claude", "s1", "a", HOUR_MILLIS + 5, Some(1.0)),
            entry("codex", "s2", "b", HOUR_MILLIS + 6, Some(0.5)),
        ])
        .await?;
    let summary = store.usage_aggregate(&window(0, 4, None)).await?;
    assert_eq!(summary.buckets.len(), 4);
    for (index, bucket) in summary.buckets.iter().enumerate() {
        let index = i64::try_from(index)?;
        assert_eq!(bucket.start, UnixMillis(index * HOUR_MILLIS));
        assert_eq!(bucket.end, UnixMillis((index + 1) * HOUR_MILLIS));
    }
    assert_eq!(summary.buckets[0].totals, UsageTotals::default());
    assert!(summary.buckets[0].providers.is_empty());
    let busy = &summary.buckets[1];
    assert_eq!(busy.totals.calls, 2);
    assert_eq!(busy.totals.cost_usd, Some(1.5));
    assert_eq!(busy.providers.len(), 2);
    assert_eq!(summary.buckets[3].totals.calls, 0);
    Ok(())
}

#[tokio::test]
async fn an_unknown_cost_is_never_summed_as_zero() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    store
        .insert_usage_entries(&[entry("codex", "s1", "a", 0, None)])
        .await?;
    let summary = store.usage_aggregate(&window(0, 1, None)).await?;
    assert_eq!(summary.totals.cost_usd, None);
    assert_eq!(summary.totals.unpriced_calls, 1);
    assert!(!summary.totals.has_estimated_cost);
    assert_eq!(summary.buckets[0].totals.cost_usd, None);

    store
        .insert_usage_entries(&[entry("claude", "s2", "b", 1, Some(0.25))])
        .await?;
    let summary = store.usage_aggregate(&window(0, 1, None)).await?;
    assert_eq!(summary.totals.cost_usd, Some(0.25));
    assert_eq!(summary.totals.unpriced_calls, 1);
    assert!(summary.totals.has_estimated_cost);
    let codex = summary.providers.iter().find(|g| g.key == "codex");
    assert_eq!(codex.and_then(|g| g.totals.cost_usd), None);
    Ok(())
}

#[tokio::test]
async fn approximate_costs_are_counted_per_window_and_provider() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let approximate = |provider: &str, id: &str, at: i64| UsageEntry {
        cost_approximate: true,
        ..entry(provider, "s1", id, at, Some(1.0))
    };
    store
        .insert_usage_entries(&[
            entry("claude", "s1", "exact", 0, Some(1.0)),
            entry("claude", "s1", "unpriced", 1, None),
            approximate("codex", "one", HOUR_MILLIS),
            approximate("claude", "two", 2 * HOUR_MILLIS),
            approximate("claude", "three", 2 * HOUR_MILLIS + 1),
        ])
        .await?;

    let none = store.usage_aggregate(&window(0, 1, None)).await?;
    assert_eq!(none.totals.approximate_calls, 0);
    let one = store.usage_aggregate(&window(0, 2, None)).await?;
    assert_eq!(one.totals.approximate_calls, 1);

    let all = store.usage_aggregate(&window(0, 3, None)).await?;
    assert_eq!(all.totals.approximate_calls, 3);
    assert_eq!(all.totals.unpriced_calls, 1);
    assert_eq!(all.totals.cost_usd, Some(4.0));
    let per_bucket: Vec<_> = all
        .buckets
        .iter()
        .map(|bucket| bucket.totals.approximate_calls)
        .collect();
    assert_eq!(per_bucket, [0, 1, 2]);

    let claude = store.usage_aggregate(&window(0, 3, Some("claude"))).await?;
    assert_eq!(claude.totals.approximate_calls, 2);
    Ok(())
}

#[tokio::test]
async fn a_scan_advances_its_cursor_with_its_entries() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    assert_eq!(store.usage_last_scanned_at().await?, None);
    let cursor = UsageCursor {
        path: "/t/a.jsonl".to_owned(),
        provider: "claude".to_owned(),
        size: 120,
        mtime: UnixMillis(7),
        offset: 100,
        context: r#"{"model":"m"}"#.to_owned(),
        scanned_at: UnixMillis(42),
    };
    let entries = [entry("claude", "s1", "a", 0, Some(1.0))];
    assert_eq!(store.record_usage_scan(&entries, &cursor).await?, 1);
    assert_eq!(store.record_usage_scan(&entries, &cursor).await?, 0);
    let cursors = store.usage_cursors("claude").await?;
    assert_eq!(cursors.get("/t/a.jsonl"), Some(&cursor));
    assert!(store.usage_cursors("codex").await?.is_empty());
    assert_eq!(store.usage_last_scanned_at().await?, Some(UnixMillis(42)));
    Ok(())
}
