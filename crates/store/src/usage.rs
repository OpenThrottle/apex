//! The `usage_entries` and `usage_scan_cursors` tables (plan ed3dae8b): agent usage read from
//! local transcripts, and the aggregates the Usage screen shows. Aggregation happens here, never
//! in a client: one SQL `GROUP BY` pass, rolled up in Rust.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ot_api::domain::{
    UnixMillis, UsageAggregate, UsageBilling, UsageBucket, UsageConsent, UsageConsentKind,
    UsageCursor, UsageEntry, UsageGroup, UsageModel, UsageRatedTokens, UsageTokens, UsageTotals,
    UsageWindow,
};
use sqlx::SqliteConnection;

use crate::usage_prices::ModelPrices;
use crate::{Store, StoreError};

/// Prices a call from the shipped table, or `None` when it cannot. The table is above this crate, in
/// `ot-usage` (`price_at_list`), so the caller hands it in.
pub type PriceAtList = fn(UsageEntry) -> Option<UsageEntry>;

fn to_u64(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(StoreError::corrupt)
}

fn to_i64(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(StoreError::corrupt)
}

/// [`UsageBilling`] as its columns.
#[derive(Default)]
struct BillingColumns<'a> {
    cache_write_5m: Option<i64>,
    cache_write_1h: Option<i64>,
    speed: Option<&'a str>,
    service_tier: Option<&'a str>,
    inference_geo: Option<&'a str>,
}

impl<'a> BillingColumns<'a> {
    fn of(billing: &'a UsageBilling) -> Result<Self, StoreError> {
        Ok(Self {
            cache_write_5m: billing.cache_write_5m.map(to_i64).transpose()?,
            cache_write_1h: billing.cache_write_1h.map(to_i64).transpose()?,
            speed: billing.speed.as_deref(),
            service_tier: billing.service_tier.as_deref(),
            inference_geo: billing.inference_geo.as_deref(),
        })
    }
}

/// Save the billing details `entry` carries on its stored call, if that has no cost and none
/// recorded yet. Returns how many rows changed.
async fn save_billing(conn: &mut SqliteConnection, entry: &UsageEntry) -> Result<u64, StoreError> {
    let Some(billing) = &entry.billing else {
        return Ok(0);
    };
    let billing = BillingColumns::of(billing)?;
    let done = sqlx::query!(
        "UPDATE usage_entries SET cache_write_5m = ?3, cache_write_1h = ?4, speed = ?5,
             service_tier = ?6, inference_geo = ?7, billing_recorded = 1
         WHERE provider = ?1 AND message_id = ?2 AND cost_usd IS NULL AND billing_recorded = 0",
        entry.provider,
        entry.message_id,
        billing.cache_write_5m,
        billing.cache_write_1h,
        billing.speed,
        billing.service_tier,
        billing.inference_geo,
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected())
}

async fn insert_entries(
    conn: &mut SqliteConnection,
    entries: &[UsageEntry],
) -> Result<u64, StoreError> {
    let mut inserted = 0;
    for entry in entries {
        let input = to_i64(entry.input)?;
        let output = to_i64(entry.output)?;
        let cache_read = to_i64(entry.cache_read)?;
        let cache_write = to_i64(entry.cache_write)?;
        let reasoning = to_i64(entry.reasoning)?;
        // A negative or non-finite cost from a transcript is not a cost.
        let cost = entry
            .cost_usd
            .filter(|cost| cost.is_finite() && *cost >= 0.0);
        let estimated = cost.is_some() && entry.cost_estimated;
        let approximate = cost.is_some() && entry.cost_approximate;
        let recorded = entry.billing.is_some();
        let billing = match &entry.billing {
            Some(billing) => BillingColumns::of(billing)?,
            None => BillingColumns::default(),
        };
        let done = sqlx::query!(
            "INSERT INTO usage_entries (provider, session_id, message_id, model, at, input,
                 output, cache_read, cache_write, reasoning, cost_usd, cost_estimated,
                 cost_approximate, billing_recorded, cache_write_5m, cache_write_1h, speed,
                 service_tier, inference_geo)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18, ?19)
             ON CONFLICT (provider, message_id) DO NOTHING",
            entry.provider,
            entry.session_id,
            entry.message_id,
            entry.model,
            entry.at.0,
            input,
            output,
            cache_read,
            cache_write,
            reasoning,
            cost,
            estimated,
            approximate,
            recorded,
            billing.cache_write_5m,
            billing.cache_write_1h,
            billing.speed,
            billing.service_tier,
            billing.inference_geo,
        )
        .execute(&mut *conn)
        .await?;
        inserted += done.rows_affected();
    }
    Ok(inserted)
}

/// By cost, highest first (unpriced last), then by tokens.
fn by_cost(a: &UsageTotals, b: &UsageTotals) -> std::cmp::Ordering {
    b.cost_or_zero()
        .total_cmp(&a.cost_or_zero())
        .then_with(|| b.processed_tokens().cmp(&a.processed_tokens()))
}

/// Sort groups by cost (unpriced last), then tokens, then key.
fn sort_groups(groups: &mut [UsageGroup]) {
    groups.sort_by(|a, b| by_cost(&a.totals, &b.totals).then_with(|| a.key.cmp(&b.key)));
}

impl Store {
    /// Insert usage entries, skipping any whose `(provider, message_id)` is already stored.
    /// Returns how many were new.
    pub async fn insert_usage_entries(&self, entries: &[UsageEntry]) -> Result<u64, StoreError> {
        let mut tx = self.begin().await?;
        let inserted = insert_entries(&mut tx, entries).await?;
        tx.commit().await?;
        Ok(inserted)
    }

    /// Insert one file's new entries and advance its cursor in the same transaction, so a crash
    /// between the two can never skip or double-read a line. Returns how many entries were new.
    pub async fn record_usage_scan(
        &self,
        entries: &[UsageEntry],
        cursor: &UsageCursor,
    ) -> Result<u64, StoreError> {
        let size = to_i64(cursor.size)?;
        let offset = to_i64(cursor.offset)?;
        let mut tx = self.begin().await?;
        let inserted = insert_entries(&mut tx, entries).await?;
        sqlx::query!(
            "INSERT INTO usage_scan_cursors (path, provider, size, mtime, read_offset, context,
                 scanned_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (path) DO UPDATE SET provider = excluded.provider,
                 size = excluded.size, mtime = excluded.mtime,
                 read_offset = excluded.read_offset, context = excluded.context,
                 scanned_at = excluded.scanned_at",
            cursor.path,
            cursor.provider,
            size,
            cursor.mtime.0,
            offset,
            cursor.context,
            cursor.scanned_at.0,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(inserted)
    }

    /// What the user said about reading `agent`'s usage; unanswered where nothing is stored.
    pub async fn usage_consent(&self, agent: &str) -> Result<UsageConsent, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT kind, allowed AS "allowed: bool" FROM usage_consent WHERE agent = ?1"#,
            agent,
        )
        .fetch_all(&self.pool)
        .await?;
        let answer = |kind: UsageConsentKind| {
            rows.iter()
                .find(|row| row.kind == kind.as_str())
                .map(|row| row.allowed.into())
                .unwrap_or_default()
        };
        Ok(UsageConsent {
            agent: agent.to_owned(),
            history: answer(UsageConsentKind::History),
            limits: answer(UsageConsentKind::Limits),
        })
    }

    /// Record the user's answer about one kind of `agent`'s usage. Deletes nothing read before.
    pub async fn set_usage_consent(
        &self,
        agent: &str,
        kind: UsageConsentKind,
        allowed: bool,
        at: UnixMillis,
    ) -> Result<(), StoreError> {
        let kind = kind.as_str();
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO usage_consent (agent, kind, allowed, decided_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (agent, kind) DO UPDATE SET allowed = excluded.allowed,
                 decided_at = excluded.decided_at",
            agent,
            kind,
            allowed,
            at.0,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The fingerprint of the price table the stored calls were last checked against, or `None`
    /// before the first check.
    pub async fn usage_pricing_fingerprint(&self) -> Result<Option<String>, StoreError> {
        Ok(
            sqlx::query_scalar!("SELECT fingerprint FROM usage_pricing WHERE id = 1")
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Record that every stored call was checked against the price table `fingerprint` names.
    pub async fn set_usage_pricing_fingerprint(
        &self,
        fingerprint: &str,
        at: UnixMillis,
    ) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO usage_pricing (id, fingerprint, checked_at) VALUES (1, ?1, ?2)
             ON CONFLICT (id) DO UPDATE SET fingerprint = excluded.fingerprint,
                 checked_at = excluded.checked_at",
            fingerprint,
            at.0,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Every stored call with no cost, oldest first.
    pub async fn unpriced_usage_entries(&self) -> Result<Vec<UsageEntry>, StoreError> {
        let rows = sqlx::query_as!(
            UnpricedRow,
            r#"SELECT provider, session_id, message_id, model, at, input, output, cache_read,
                 cache_write, reasoning, billing_recorded AS "billing_recorded: bool",
                 cache_write_5m, cache_write_1h, speed, service_tier, inference_geo
             FROM usage_entries WHERE cost_usd IS NULL ORDER BY at, id"#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(UnpricedRow::entry).collect()
    }

    /// Give stored calls the cost `entries` carry, matched on `(provider, message_id)`, and the
    /// billing details behind it where none were recorded. Only a call with no cost is changed, and
    /// nothing else on it; an entry that is not stored is skipped. Returns how many were priced.
    pub async fn price_usage_entries(&self, entries: &[UsageEntry]) -> Result<u64, StoreError> {
        let mut tx = self.begin().await?;
        let mut priced = 0;
        for entry in entries {
            let Some(cost) = entry
                .cost_usd
                .filter(|cost| cost.is_finite() && *cost >= 0.0)
            else {
                continue;
            };
            save_billing(&mut tx, entry).await?;
            let done = sqlx::query!(
                "UPDATE usage_entries SET cost_usd = ?3, cost_estimated = ?4, cost_approximate = ?5
                 WHERE provider = ?1 AND message_id = ?2 AND cost_usd IS NULL",
                entry.provider,
                entry.message_id,
                cost,
                entry.cost_estimated,
                entry.cost_approximate,
            )
            .execute(&mut *tx)
            .await?;
            priced += done.rows_affected();
        }
        tx.commit().await?;
        Ok(priced)
    }

    /// Save the billing details `entries` carry on stored calls that stay unpriced, matched on
    /// `(provider, message_id)`. A call that has a cost, or details already, is left alone. Returns
    /// how many were saved.
    pub async fn save_usage_billing(&self, entries: &[UsageEntry]) -> Result<u64, StoreError> {
        let mut tx = self.begin().await?;
        let mut saved = 0;
        for entry in entries {
            saved += save_billing(&mut tx, entry).await?;
        }
        tx.commit().await?;
        Ok(saved)
    }

    /// Every cursor for `provider`, keyed by path.
    pub async fn usage_cursors(
        &self,
        provider: &str,
    ) -> Result<BTreeMap<String, UsageCursor>, StoreError> {
        let rows = sqlx::query!(
            "SELECT path, provider, size, mtime, read_offset, context, scanned_at
             FROM usage_scan_cursors WHERE provider = ?1",
            provider,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok((
                    row.path.clone(),
                    UsageCursor {
                        path: row.path,
                        provider: row.provider,
                        size: u64::try_from(row.size).map_err(StoreError::corrupt)?,
                        mtime: UnixMillis(row.mtime),
                        offset: u64::try_from(row.read_offset).map_err(StoreError::corrupt)?,
                        context: row.context,
                        scanned_at: UnixMillis(row.scanned_at),
                    },
                ))
            })
            .collect()
    }

    /// When any transcript was last scanned, or `None` before the first scan.
    pub async fn usage_last_scanned_at(&self) -> Result<Option<UnixMillis>, StoreError> {
        let at =
            sqlx::query_scalar!(r#"SELECT MAX(scanned_at) AS "at: i64" FROM usage_scan_cursors"#)
                .fetch_one(&self.pool)
                .await?;
        Ok(at.map(UnixMillis))
    }

    /// Totals, per provider, per model and per bucket over `window`. Every bucket is present,
    /// with zeros where nothing happened. An unpriced call never adds $0 to a cost. The user's prices
    /// and mappings apply, but no shipped price does: a mapped model's unpriced calls stay so unless
    /// the target has the user's price.
    pub async fn usage_aggregate(
        &self,
        window: &UsageWindow,
    ) -> Result<UsageAggregate, StoreError> {
        Ok(self
            .usage_aggregate_with_providers(window, |_| None)
            .await?
            .0)
    }

    /// [`Self::usage_aggregate`], and every provider's group over the window whatever its
    /// provider filter (the Usage screen lists them all so the filter can move), from one read.
    ///
    /// One query groups the window by bucket, provider, model and session; the totals, groups
    /// and buckets are rolled up from those slices here. Distinct sessions need the session in
    /// the grouping, and one pass over the rows beats a `COUNT(DISTINCT …)` scan per rollup.
    ///
    /// The user's prices and mappings (plan 01a2d21c) are applied to the slices, and nothing is
    /// written. A call costs the first of: its model's custom price, its stored cost, the custom
    /// price of the model it is mapped to, that model's shipped price (`at_list`). A custom price has
    /// no tiers, so it prices a slice's sums; a shipped one is asked for call by call.
    pub async fn usage_aggregate_with_providers(
        &self,
        window: &UsageWindow,
        at_list: PriceAtList,
    ) -> Result<(UsageAggregate, Vec<UsageGroup>), StoreError> {
        let mut pairs: Vec<[i64; 2]> = window
            .bucket_edges
            .windows(2)
            .map(|edge| [edge[0].0, edge[1].0])
            .collect();
        // The edges run from the window's start to its end, so they alone bound the read. The
        // `CROSS JOIN` keeps the edges outside: one index range per bucket, never a scan of the
        // edges per row.
        let bucketed = !pairs.is_empty();
        if !bucketed {
            pairs.push([window.start.0, window.end.0]);
        }
        let edges = serde_json::to_string(&pairs).map_err(StoreError::corrupt)?;
        // One snapshot for the prices, the mappings and the calls.
        let mut tx = self.pool.begin().await?;
        let prices = ModelPrices::read(&mut tx).await?;
        let rows = sqlx::query_as!(
            SliceRow,
            r#"WITH b AS (
                   SELECT CAST(json_extract(value, '$[0]') AS INTEGER) AS s,
                          CAST(json_extract(value, '$[1]') AS INTEGER) AS e
                   FROM json_each(?1)
               )
               SELECT b.s AS "start!: i64", u.provider AS "provider!: String",
                      u.model AS "model!: String", u.session_id AS "session_id!: String",
                      COUNT(*) AS "calls!: i64",
                      COALESCE(SUM(u.input), 0) AS "input!: i64", COALESCE(SUM(u.output), 0) AS "output!: i64",
                      COALESCE(SUM(u.cache_read), 0) AS "cache_read!: i64",
                      COALESCE(SUM(u.cache_write), 0) AS "cache_write!: i64",
                      COALESCE(SUM(u.reasoning), 0) AS "reasoning!: i64",
                      TOTAL(u.cost_usd) AS "cost_usd!: f64",
                      COUNT(u.cost_usd) AS "priced!: i64",
                      COALESCE(SUM(u.cost_estimated), 0) AS "estimated!: i64",
                      COALESCE(SUM(u.cost_approximate), 0) AS "approximate!: i64",
                      COALESCE(SUM(u.input) FILTER (WHERE u.cost_usd IS NULL), 0) AS "unpriced_input!: i64",
                      COALESCE(SUM(u.output) FILTER (WHERE u.cost_usd IS NULL), 0) AS "unpriced_output!: i64",
                      COALESCE(SUM(u.cache_read) FILTER (WHERE u.cost_usd IS NULL), 0) AS "unpriced_cache_read!: i64",
                      COALESCE(SUM(u.cache_write) FILTER (WHERE u.cost_usd IS NULL), 0) AS "unpriced_cache_write!: i64"
               FROM b CROSS JOIN usage_entries u
               WHERE u.at >= b.s AND u.at < b.e
               GROUP BY b.s, u.provider, u.model, u.session_id"#,
            edges,
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut listed = if prices.has_mappings() {
            listed_calls(&mut tx, &pairs, &prices, at_list).await?
        } else {
            HashMap::new()
        };
        tx.commit().await?;
        let slices = rows
            .into_iter()
            .map(|row| Slice::price(row, &prices, &mut listed))
            .collect::<Result<Vec<_>, _>>()?;

        let filter = window.provider.as_deref();
        let mut totals = Tally::default();
        let mut every_provider: BTreeMap<&str, Tally> = BTreeMap::new();
        let mut providers: BTreeMap<&str, Tally> = BTreeMap::new();
        let mut models: BTreeMap<(&str, &str), ModelTally> = BTreeMap::new();
        let mut rated: BTreeMap<(&str, &str), UsageTokens> = BTreeMap::new();
        let mut buckets: BTreeMap<i64, BucketTally> = BTreeMap::new();
        for slice in &slices {
            let row = &slice.row;
            every_provider.entry(&row.provider).or_default().add(row)?;
            if filter.is_some_and(|only| only != row.provider) {
                continue;
            }
            totals.add(row)?;
            providers.entry(&row.provider).or_default().add(row)?;
            let counted_as = slice.target.unwrap_or(&row.model);
            let key = (row.provider.as_str(), counted_as);
            models.entry(key).or_default().add(slice)?;
            for (name, part) in [
                (row.model.as_str(), slice.own),
                (counted_as, slice.at_target),
            ] {
                if part.calls > 0 {
                    add_tokens(rated.entry((&row.provider, name)).or_default(), part.tokens);
                }
            }
            if bucketed {
                let bucket = buckets.entry(row.start).or_default();
                bucket.tally.add(row)?;
                let provider = bucket.providers.entry(&row.provider).or_default();
                provider.add(row)?;
                bucket.models.entry(key).or_default().add(slice)?;
            }
        }

        let (buckets, bucket_models) = if bucketed {
            pairs
                .iter()
                .map(|&[start, end]| {
                    let bucket = buckets.remove(&start).unwrap_or_default();
                    let totals = UsageBucket {
                        start: UnixMillis(start),
                        end: UnixMillis(end),
                        totals: bucket.tally.totals(),
                        // By key: the map's order.
                        providers: groups(bucket.providers),
                    };
                    (totals, model_rows(bucket.models))
                })
                .unzip()
        } else {
            (Vec::new(), Vec::new())
        };
        let mut providers = groups(providers);
        sort_groups(&mut providers);
        let mut every_provider = groups(every_provider);
        sort_groups(&mut every_provider);
        let rated = rated
            .into_iter()
            .map(|((provider, model), tokens)| UsageRatedTokens {
                provider: provider.to_owned(),
                model: model.to_owned(),
                custom: prices.custom(provider, model),
                tokens,
            })
            .collect();
        Ok((
            UsageAggregate {
                totals: totals.totals(),
                providers,
                models: model_rows(models),
                buckets,
                bucket_models,
                rated,
            },
            every_provider,
        ))
    }
}

/// A stored call with no cost.
struct UnpricedRow {
    provider: String,
    session_id: String,
    message_id: String,
    model: String,
    at: i64,
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    reasoning: i64,
    billing_recorded: bool,
    cache_write_5m: Option<i64>,
    cache_write_1h: Option<i64>,
    speed: Option<String>,
    service_tier: Option<String>,
    inference_geo: Option<String>,
}

impl UnpricedRow {
    fn entry(self) -> Result<UsageEntry, StoreError> {
        let billing = if self.billing_recorded {
            Some(UsageBilling {
                cache_write_5m: self.cache_write_5m.map(to_u64).transpose()?,
                cache_write_1h: self.cache_write_1h.map(to_u64).transpose()?,
                speed: self.speed,
                service_tier: self.service_tier,
                inference_geo: self.inference_geo,
            })
        } else {
            None
        };
        Ok(UsageEntry {
            provider: self.provider,
            session_id: self.session_id,
            message_id: self.message_id,
            model: self.model,
            at: UnixMillis(self.at),
            input: to_u64(self.input)?,
            output: to_u64(self.output)?,
            cache_read: to_u64(self.cache_read)?,
            cache_write: to_u64(self.cache_write)?,
            reasoning: to_u64(self.reasoning)?,
            cost_usd: None,
            cost_estimated: false,
            cost_approximate: false,
            billing,
        })
    }
}

fn add_tokens(sum: &mut UsageTokens, more: UsageTokens) {
    sum.input += more.input;
    sum.output += more.output;
    sum.cache_read += more.cache_read;
    sum.cache_write += more.cache_write;
}

/// The calls of one slice that are under one price.
#[derive(Clone, Copy, Default)]
struct Part {
    calls: u64,
    tokens: UsageTokens,
}

impl Part {
    /// These calls without `taken`, which are some of them.
    const fn without(self, taken: Self) -> Self {
        let (all, less) = (self.tokens, taken.tokens);
        Self {
            calls: self.calls.saturating_sub(taken.calls),
            tokens: UsageTokens {
                input: all.input.saturating_sub(less.input),
                output: all.output.saturating_sub(less.output),
                cache_read: all.cache_read.saturating_sub(less.cache_read),
                cache_write: all.cache_write.saturating_sub(less.cache_write),
            },
        }
    }
}

/// A slice's calls that take the shipped price of the model they are mapped to.
#[derive(Clone, Copy, Default)]
struct Listed {
    part: Part,
    cost_usd: f64,
    approximate: i64,
}

/// A slice's identity: its bucket's start, provider, model and session.
type SliceKey = (i64, String, String, String);

/// The window's calls that have no cost and no custom price to take, and whose model is mapped to
/// one that `at_list` can price them as. `pairs` are the window's buckets, ascending.
async fn listed_calls(
    conn: &mut SqliteConnection,
    pairs: &[[i64; 2]],
    prices: &ModelPrices,
    at_list: PriceAtList,
) -> Result<HashMap<SliceKey, Listed>, StoreError> {
    let (Some(&[start, _]), Some(&[_, end])) = (pairs.first(), pairs.last()) else {
        return Ok(HashMap::new());
    };
    let rows = sqlx::query_as!(
        UnpricedRow,
        r#"SELECT u.provider, u.session_id, u.message_id, u.model, u.at, u.input, u.output,
             u.cache_read, u.cache_write, u.reasoning,
             u.billing_recorded AS "billing_recorded: bool", u.cache_write_5m, u.cache_write_1h,
             u.speed, u.service_tier, u.inference_geo
         FROM usage_entries u
         WHERE u.at >= ?1 AND u.at < ?2 AND u.cost_usd IS NULL
           AND EXISTS (
               SELECT 1 FROM usage_model_mappings m
               WHERE m.provider = u.provider AND m.model = u.model
                 AND NOT EXISTS (
                     SELECT 1 FROM usage_model_prices p
                     WHERE p.provider = u.provider AND p.model IN (u.model, m.target)))
         ORDER BY u.at, u.id"#,
        start,
        end,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut listed: HashMap<SliceKey, Listed> = HashMap::new();
    for row in rows {
        let mut call = row.entry()?;
        let Some(target) = prices.target(&call.provider, &call.model) else {
            continue;
        };
        let model = std::mem::replace(&mut call.model, target.to_owned());
        let Some(call) = at_list(call) else {
            continue;
        };
        let Some(cost) = call.cost_usd else {
            continue;
        };
        let bucket = pairs.partition_point(|&[start, _]| start <= call.at.0);
        let Some(&[start, _]) = bucket.checked_sub(1).and_then(|index| pairs.get(index)) else {
            continue;
        };
        let sum = listed
            .entry((start, call.provider, model, call.session_id))
            .or_default();
        sum.cost_usd += cost;
        sum.approximate += i64::from(call.cost_approximate);
        sum.part.calls += 1;
        add_tokens(
            &mut sum.part.tokens,
            UsageTokens {
                input: call.input,
                output: call.output,
                cache_read: call.cache_read,
                cache_write: call.cache_write,
            },
        );
    }
    Ok(listed)
}

/// The calls of one session with one model in one bucket.
struct SliceRow {
    start: i64,
    provider: String,
    model: String,
    session_id: String,
    calls: i64,
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    reasoning: i64,
    cost_usd: f64,
    priced: i64,
    estimated: i64,
    approximate: i64,
    unpriced_input: i64,
    unpriced_output: i64,
    unpriced_cache_read: i64,
    unpriced_cache_write: i64,
}

impl SliceRow {
    fn all(&self) -> Result<Part, StoreError> {
        Ok(Part {
            calls: to_u64(self.calls)?,
            tokens: UsageTokens {
                input: to_u64(self.input)?,
                output: to_u64(self.output)?,
                cache_read: to_u64(self.cache_read)?,
                cache_write: to_u64(self.cache_write)?,
            },
        })
    }

    /// The calls with no stored cost.
    fn unpriced(&self) -> Result<Part, StoreError> {
        Ok(Part {
            calls: to_u64(self.calls.saturating_sub(self.priced))?,
            tokens: UsageTokens {
                input: to_u64(self.unpriced_input)?,
                output: to_u64(self.unpriced_output)?,
                cache_read: to_u64(self.unpriced_cache_read)?,
                cache_write: to_u64(self.unpriced_cache_write)?,
            },
        })
    }
}

/// A [`SliceRow`] with the user's prices and mappings in its cost.
struct Slice<'p> {
    row: SliceRow,
    /// The model it counts as, when its own is mapped.
    target: Option<&'p str>,
    /// Whether any of its cost is at a custom price.
    custom: bool,
    /// The calls under its own model's price, and those under the target's.
    own: Part,
    at_target: Part,
}

impl<'p> Slice<'p> {
    fn price(
        mut row: SliceRow,
        prices: &'p ModelPrices,
        listed: &mut HashMap<SliceKey, Listed>,
    ) -> Result<Self, StoreError> {
        let all = row.all()?;
        let target = prices.target(&row.provider, &row.model);
        if let Some(price) = prices.custom(&row.provider, &row.model) {
            row.cost_usd = price.cost(all.tokens);
            row.priced = row.calls;
            row.estimated = row.calls;
            // It assumes nothing about how the call was billed.
            row.approximate = 0;
            return Ok(Self {
                row,
                target,
                custom: true,
                own: all,
                at_target: Part::default(),
            });
        }
        let unpriced = row.unpriced()?;
        let mut custom = false;
        let mut at_target = Part::default();
        if let Some(target) = target
            && unpriced.calls > 0
        {
            if let Some(price) = prices.custom(&row.provider, target) {
                row.cost_usd += price.cost(unpriced.tokens);
                row.estimated += row.calls - row.priced;
                row.priced = row.calls;
                custom = true;
                at_target = unpriced;
            } else if let Some(at_list) = listed.remove(&(
                row.start,
                row.provider.clone(),
                row.model.clone(),
                row.session_id.clone(),
            )) {
                let calls = to_i64(at_list.part.calls)?;
                row.cost_usd += at_list.cost_usd;
                row.estimated += calls;
                row.priced += calls;
                row.approximate += at_list.approximate;
                at_target = at_list.part;
            }
        }
        Ok(Self {
            row,
            target,
            custom,
            own: all.without(at_target),
            at_target,
        })
    }
}

/// One row of the model list.
#[derive(Default)]
struct ModelTally<'a> {
    tally: Tally<'a>,
    custom: bool,
    /// The models mapped to it that had calls.
    merged: BTreeSet<&'a str>,
}

impl<'a> ModelTally<'a> {
    fn add(&mut self, slice: &'a Slice<'_>) -> Result<(), StoreError> {
        self.tally.add(&slice.row)?;
        self.custom |= slice.custom;
        if slice.target.is_some() {
            self.merged.insert(&slice.row.model);
        }
        Ok(())
    }
}

/// One row per provider and model, by cost, then by key.
fn model_rows(tallies: BTreeMap<(&str, &str), ModelTally<'_>>) -> Vec<UsageModel> {
    let mut models: Vec<UsageModel> = tallies
        .into_iter()
        .map(|((provider, model), tally)| UsageModel {
            key: model.to_owned(),
            provider: provider.to_owned(),
            totals: tally.tally.totals(),
            custom_price: tally.custom,
            merged: tally.merged.into_iter().map(str::to_owned).collect(),
        })
        .collect();
    // Stable, so one id under two providers stays in the providers' order.
    models.sort_by(|a, b| by_cost(&a.totals, &b.totals).then_with(|| a.key.cmp(&b.key)));
    models
}

/// One bucket's calls, and the same by provider and by model.
#[derive(Default)]
struct BucketTally<'a> {
    tally: Tally<'a>,
    providers: BTreeMap<&'a str, Tally<'a>>,
    models: BTreeMap<(&'a str, &'a str), ModelTally<'a>>,
}

/// Slices summed into one set's totals; sessions are distinct per provider.
#[derive(Default)]
struct Tally<'a> {
    calls: u64,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    reasoning: u64,
    cost_usd: f64,
    priced: u64,
    estimated: bool,
    approximate: u64,
    sessions: HashSet<(&'a str, &'a str)>,
}

impl<'a> Tally<'a> {
    fn add(&mut self, row: &'a SliceRow) -> Result<(), StoreError> {
        self.calls += to_u64(row.calls)?;
        self.input += to_u64(row.input)?;
        self.output += to_u64(row.output)?;
        self.cache_read += to_u64(row.cache_read)?;
        self.cache_write += to_u64(row.cache_write)?;
        self.reasoning += to_u64(row.reasoning)?;
        self.cost_usd += row.cost_usd;
        self.priced += to_u64(row.priced)?;
        self.estimated |= row.estimated > 0;
        self.approximate += to_u64(row.approximate)?;
        self.sessions.insert((&row.provider, &row.session_id));
        Ok(())
    }

    fn totals(&self) -> UsageTotals {
        UsageTotals {
            calls: self.calls,
            sessions: self.sessions.len() as u64,
            input: self.input,
            output: self.output,
            cache_read: self.cache_read,
            cache_write: self.cache_write,
            reasoning: self.reasoning,
            // Only a priced call makes it a cost.
            cost_usd: (self.priced > 0).then_some(self.cost_usd),
            unpriced_calls: self.calls.saturating_sub(self.priced),
            approximate_calls: self.approximate,
            has_estimated_cost: self.estimated,
        }
    }
}

/// One group per key, in the map's key order.
fn groups(tallies: BTreeMap<&str, Tally<'_>>) -> Vec<UsageGroup> {
    tallies
        .into_iter()
        .map(|(key, tally)| UsageGroup {
            key: key.to_owned(),
            totals: tally.totals(),
        })
        .collect()
}
