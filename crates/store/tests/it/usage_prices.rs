//! The user's prices and model mappings against a real SQLite file: what each call costs, the merged
//! rows, what is refused, and that no stored call changes.

use ot_api::domain::{HOUR_MILLIS, UnixMillis, UsageEntry, UsageModel, UsagePrice, UsageWindow};
use ot_store::{Store, StoreError};

const AT: UnixMillis = UnixMillis(1);

/// One dollar per million of every kind, times `scale`.
fn flat(scale: f64) -> UsagePrice {
    UsagePrice {
        input: scale,
        output: scale,
        cache_read: scale,
        cache_write: scale,
    }
}

/// A call of a million tokens, a quarter of each kind.
fn call(model: &str, session: &str, id: &str, at: i64, cost: Option<f64>) -> UsageEntry {
    UsageEntry {
        provider: "codex".to_owned(),
        session_id: session.to_owned(),
        message_id: id.to_owned(),
        model: model.to_owned(),
        at: UnixMillis(at),
        input: 250_000,
        output: 250_000,
        cache_read: 250_000,
        cache_write: 250_000,
        reasoning: 0,
        cost_usd: cost,
        cost_estimated: false,
        cost_approximate: false,
        billing: None,
    }
}

fn window() -> UsageWindow {
    UsageWindow {
        start: UnixMillis(0),
        end: UnixMillis(2 * HOUR_MILLIS),
        provider: None,
        bucket_edges: (0..=2).map(|hour| UnixMillis(hour * HOUR_MILLIS)).collect(),
    }
}

/// Stands in for the shipped table: only `listed` has a price, 7 dollars a call.
fn at_list(entry: UsageEntry) -> Option<UsageEntry> {
    (entry.model == "listed").then_some(UsageEntry {
        cost_usd: Some(7.0),
        cost_estimated: true,
        cost_approximate: true,
        ..entry
    })
}

/// `old` has a priced and an unpriced call, `new` one priced call in a session `old` used too, and
/// `other` one unpriced call an hour later.
async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    store
        .insert_usage_entries(&[
            call("old", "shared", "a", 0, Some(3.0)),
            call("old", "shared", "b", 1, None),
            call("new", "shared", "c", 2, Some(0.1)),
            call("other", "apart", "d", HOUR_MILLIS, None),
        ])
        .await?;
    Ok((dir, store))
}

async fn rows(store: &Store) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT id || '|' || model || '|' || ifnull(cost_usd, 'none') || '|' || cost_estimated
             || '|' || cost_approximate || '|' || billing_recorded
         FROM usage_entries ORDER BY id",
    )
    .fetch_all(store.pool())
    .await?)
}

fn model<'m>(models: &'m [UsageModel], key: &str) -> anyhow::Result<&'m UsageModel> {
    models
        .iter()
        .find(|model| model.key == key)
        .ok_or_else(|| anyhow::anyhow!("no row for {key}"))
}

#[tokio::test]
async fn a_price_applies_to_stored_calls_and_removing_it_brings_the_old_figures_back()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let window = window();
    let read = || store.usage_aggregate_with_providers(&window, at_list);
    let (before, stored) = (read().await?, rows(&store).await?);
    assert_eq!(before.0.totals.unpriced_calls, 2);

    store
        .set_usage_model_price("codex", "other", flat(2.0), AT)
        .await?;
    let (priced, providers) = read().await?;
    let other = model(&priced.models, "other")?;
    assert_eq!(other.totals.cost_usd, Some(2.0));
    assert_eq!(other.totals.unpriced_calls, 0);
    assert!(other.custom_price && other.totals.has_estimated_cost);
    assert!(!model(&priced.models, "old")?.custom_price);
    assert_eq!(priced.totals.cost_usd, Some(3.0 + 0.1 + 2.0));
    assert_eq!(priced.buckets[1].totals.cost_usd, Some(2.0));
    assert_eq!(providers[0].totals, priced.totals);

    // It replaces a stored cost too, and another provider's model of that name is not it.
    store
        .set_usage_model_price("codex", "old", flat(1.0), AT)
        .await?;
    store
        .set_usage_model_price("claude", "new", flat(50.0), AT)
        .await?;
    // Mapped as well: every way of pricing at once.
    store
        .set_usage_model_mapping("codex", "old", "new", AT)
        .await?;
    let (all, _) = read().await?;
    assert_eq!(all.totals.cost_usd, Some(2.0 + 0.1 + 2.0));

    for (provider, name) in [("codex", "other"), ("codex", "old"), ("claude", "new")] {
        assert!(store.remove_usage_model_price(provider, name).await?);
        assert!(!store.remove_usage_model_price(provider, name).await?);
    }
    assert!(store.remove_usage_model_mapping("codex", "old").await?);
    assert!(!store.remove_usage_model_mapping("codex", "old").await?);
    assert_eq!(read().await?, before);
    assert_eq!(rows(&store).await?, stored);
    Ok(())
}

#[tokio::test]
async fn a_mapped_model_is_only_in_its_targets_row() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let window = window();
    let read = || store.usage_aggregate_with_providers(&window, at_list);
    let (before, _) = read().await?;
    store
        .set_usage_model_mapping("codex", "old", "new", AT)
        .await?;
    let (merged, _) = read().await?;
    let keys: Vec<&str> = merged.models.iter().map(|m| m.key.as_str()).collect();
    assert_eq!(keys, ["new", "other"]);
    let new = model(&merged.models, "new")?;
    assert_eq!(new.merged, ["old"]);
    assert_eq!((new.totals.calls, new.totals.sessions), (3, 1));
    assert_eq!(new.totals.input, 750_000);
    // Nothing prices `new`, so the unpriced call stays so and no total moves.
    assert_eq!(new.totals.unpriced_calls, 1);
    assert_eq!(
        (&merged.totals, &merged.buckets, &merged.providers),
        (&before.totals, &before.buckets, &before.providers)
    );
    assert!(!new.custom_price);
    Ok(())
}

#[tokio::test]
async fn an_unpriced_mapped_call_takes_the_targets_price_custom_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let window = window();
    let read = || store.usage_aggregate_with_providers(&window, at_list);
    store
        .set_usage_model_mapping("codex", "old", "listed", AT)
        .await?;
    store
        .set_usage_model_mapping("codex", "other", "listed", AT)
        .await?;
    // One call keeps its stored 3 dollars; the two unpriced ones are 7 each.
    let (shipped, _) = read().await?;
    let listed = model(&shipped.models, "listed")?;
    assert_eq!(listed.totals.cost_usd, Some(17.0));
    assert_eq!(listed.totals.approximate_calls, 2);
    assert_eq!(listed.merged, ["old", "other"]);
    assert!(!listed.custom_price);
    // Each in the bucket it was made in.
    assert_eq!(shipped.buckets[0].totals.cost_usd, Some(3.0 + 0.1 + 7.0));
    assert_eq!(shipped.buckets[1].totals.cost_usd, Some(7.0));
    let rated: Vec<(&str, u64)> = shipped
        .rated
        .iter()
        .map(|rated| (rated.model.as_str(), rated.tokens.input))
        .collect();
    assert_eq!(
        rated,
        [("listed", 500_000), ("new", 250_000), ("old", 250_000)]
    );
    // A reading without the shipped table leaves them unpriced.
    let bare = store.usage_aggregate(&window).await?;
    assert_eq!(model(&bare.models, "listed")?.totals.unpriced_calls, 2);

    store
        .set_usage_model_price("codex", "listed", flat(2.0), AT)
        .await?;
    let (custom, _) = read().await?;
    let listed = model(&custom.models, "listed")?;
    assert_eq!(listed.totals.cost_usd, Some(3.0 + 2.0 + 2.0));
    assert_eq!(listed.totals.approximate_calls, 0);
    assert!(listed.custom_price);
    let at_target = custom.rated.iter().find(|rated| rated.model == "listed");
    assert_eq!(at_target.and_then(|rated| rated.custom), Some(flat(2.0)));

    // The source's own price beats its stored cost and the target's price.
    store
        .set_usage_model_price("codex", "old", flat(0.5), AT)
        .await?;
    let (own, _) = read().await?;
    let listed = model(&own.models, "listed")?;
    assert_eq!(listed.totals.cost_usd, Some(0.5 + 0.5 + 2.0));
    Ok(())
}

#[tokio::test]
async fn bad_prices_and_mappings_are_refused_with_a_reason() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let reason = |result: Result<(), StoreError>| match result {
        Err(StoreError::Invalid(why)) => why,
        other => format!("{other:?}"),
    };
    for (rate, why) in [
        (-1.0, "zero or more"),
        (f64::INFINITY, "finite"),
        (f64::NAN, "finite"),
    ] {
        let price = UsagePrice {
            cache_write: rate,
            ..flat(1.0)
        };
        let got = reason(store.set_usage_model_price("codex", "old", price, AT).await);
        assert!(got.contains(why) && got.contains("cache write"), "{got}");
    }
    store
        .set_usage_model_price("codex", "free", flat(0.0), AT)
        .await?;

    let map = async |model: &str, target: &str| {
        reason(
            store
                .set_usage_model_mapping("codex", model, target, AT)
                .await,
        )
    };
    assert!(map("old", "old").await.contains("itself"));
    assert!(map("old", " ").await.contains("name the model"));
    assert_eq!(map("old", "new").await, "Ok(())");
    assert!(map("other", "old").await.contains("map other to new"));
    assert!(map("new", "other").await.contains("old is mapped to new"));
    // A mapping can be changed, and another provider's are apart.
    assert_eq!(map("old", "other").await, "Ok(())");
    store
        .set_usage_model_mapping("claude", "other", "old", AT)
        .await?;

    let known: Vec<_> = store
        .usage_model_pricing()
        .await?
        .into_iter()
        .map(|m| {
            (
                m.provider,
                m.model,
                m.calls,
                m.custom.is_some(),
                m.mapped_to,
            )
        })
        .collect();
    let row = |provider: &str, model: &str, calls, custom, to: Option<&str>| {
        (
            provider.to_owned(),
            model.to_owned(),
            calls,
            custom,
            to.map(str::to_owned),
        )
    };
    assert_eq!(
        known,
        [
            row("claude", "old", 0, false, None),
            row("claude", "other", 0, false, Some("old")),
            row("codex", "old", 2, false, Some("other")),
            row("codex", "new", 1, false, None),
            row("codex", "other", 1, false, None),
            row("codex", "free", 0, true, None),
        ]
    );
    Ok(())
}
