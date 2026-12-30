//! The `usage_entries` and `usage_scan_cursors` tables (plan ed3dae8b): agent usage read from
//! local transcripts, and the aggregates the Usage screen shows. Aggregation happens here, never
//! in a client: one SQL `GROUP BY` pass, rolled up in Rust.

use std::collections::{BTreeMap, HashSet};

use ot_api::domain::{
    UnixMillis, UsageAggregate, UsageBilling, UsageBucket, UsageCursor, UsageEntry, UsageGroup,
    UsageTotals, UsageWindow,
};
use sqlx::SqliteConnection;

use crate::{Store, StoreError};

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

/// Sort groups by cost (unpriced last), then tokens, then key.
fn sort_groups(groups: &mut [UsageGroup]) {
    groups.sort_by(|a, b| {
        b.totals
            .cost_or_zero()
            .total_cmp(&a.totals.cost_or_zero())
            .then_with(|| {
                b.totals
                    .processed_tokens()
                    .cmp(&a.totals.processed_tokens())
            })
            .then_with(|| a.key.cmp(&b.key))
    });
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
        let rows = sqlx::query!(
            r#"SELECT provider, session_id, message_id, model, at, input, output, cache_read,
                 cache_write, reasoning, billing_recorded AS "billing_recorded: bool",
                 cache_write_5m, cache_write_1h, speed, service_tier, inference_geo
             FROM usage_entries WHERE cost_usd IS NULL ORDER BY at, id"#,
        )
        .fetch_all(&self.pool)
        .await?;
        let count = |value: i64| u64::try_from(value).map_err(StoreError::corrupt);
        rows.into_iter()
            .map(|row| {
                let billing = if row.billing_recorded {
                    Some(UsageBilling {
                        cache_write_5m: row.cache_write_5m.map(count).transpose()?,
                        cache_write_1h: row.cache_write_1h.map(count).transpose()?,
                        speed: row.speed,
                        service_tier: row.service_tier,
                        inference_geo: row.inference_geo,
                    })
                } else {
                    None
                };
                Ok(UsageEntry {
                    provider: row.provider,
                    session_id: row.session_id,
                    message_id: row.message_id,
                    model: row.model,
                    at: UnixMillis(row.at),
                    input: count(row.input)?,
                    output: count(row.output)?,
                    cache_read: count(row.cache_read)?,
                    cache_write: count(row.cache_write)?,
                    reasoning: count(row.reasoning)?,
                    cost_usd: None,
                    cost_estimated: false,
                    cost_approximate: false,
                    billing,
                })
            })
            .collect()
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
    /// with zeros where nothing happened. An unpriced call never adds $0 to a cost.
    pub async fn usage_aggregate(
        &self,
        window: &UsageWindow,
    ) -> Result<UsageAggregate, StoreError> {
        Ok(self.usage_aggregate_with_providers(window).await?.0)
    }

    /// [`Self::usage_aggregate`], and every provider's group over the window whatever its
    /// provider filter (the Usage screen lists them all so the filter can move), from one read.
    ///
    /// One query groups the window by bucket, provider, model and session; the totals, groups
    /// and buckets are rolled up from those slices here. Distinct sessions need the session in
    /// the grouping, and one pass over the rows beats a `COUNT(DISTINCT …)` scan per rollup.
    pub async fn usage_aggregate_with_providers(
        &self,
        window: &UsageWindow,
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
                      COALESCE(SUM(u.cost_approximate), 0) AS "approximate!: i64"
               FROM b CROSS JOIN usage_entries u
               WHERE u.at >= b.s AND u.at < b.e
               GROUP BY b.s, u.provider, u.model, u.session_id"#,
            edges,
        )
        .fetch_all(&self.pool)
        .await?;

        let filter = window.provider.as_deref();
        let mut totals = Tally::default();
        let mut every_provider: BTreeMap<&str, Tally> = BTreeMap::new();
        let mut providers: BTreeMap<&str, Tally> = BTreeMap::new();
        let mut models: BTreeMap<&str, Tally> = BTreeMap::new();
        let mut buckets: BTreeMap<i64, (Tally, BTreeMap<&str, Tally>)> = BTreeMap::new();
        for row in &rows {
            every_provider.entry(&row.provider).or_default().add(row)?;
            if filter.is_some_and(|only| only != row.provider) {
                continue;
            }
            totals.add(row)?;
            providers.entry(&row.provider).or_default().add(row)?;
            models.entry(&row.model).or_default().add(row)?;
            if bucketed {
                let (bucket, by_provider) = buckets.entry(row.start).or_default();
                bucket.add(row)?;
                by_provider.entry(&row.provider).or_default().add(row)?;
            }
        }

        let buckets = if bucketed {
            pairs
                .iter()
                .map(|&[start, end]| {
                    let (totals, providers) = buckets.remove(&start).unwrap_or_default();
                    UsageBucket {
                        start: UnixMillis(start),
                        end: UnixMillis(end),
                        totals: totals.totals(),
                        // By key: the map's order.
                        providers: groups(providers),
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut providers = groups(providers);
        sort_groups(&mut providers);
        let mut models = groups(models);
        sort_groups(&mut models);
        let mut every_provider = groups(every_provider);
        sort_groups(&mut every_provider);
        Ok((
            UsageAggregate {
                totals: totals.totals(),
                providers,
                models,
                buckets,
            },
            every_provider,
        ))
    }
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
        let count = |value: i64| u64::try_from(value).map_err(StoreError::corrupt);
        self.calls += count(row.calls)?;
        self.input += count(row.input)?;
        self.output += count(row.output)?;
        self.cache_read += count(row.cache_read)?;
        self.cache_write += count(row.cache_write)?;
        self.reasoning += count(row.reasoning)?;
        self.cost_usd += row.cost_usd;
        self.priced += count(row.priced)?;
        self.estimated |= row.estimated > 0;
        self.approximate += count(row.approximate)?;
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
