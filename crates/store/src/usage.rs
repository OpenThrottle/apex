//! The `usage_entries` and `usage_scan_cursors` tables (plan ed3dae8b): agent usage read from
//! local transcripts, and the aggregates the Usage screen shows. Aggregation is SQL `GROUP BY`
//! here, never in a client.

use std::collections::BTreeMap;

use ot_api::domain::{
    UnixMillis, UsageAggregate, UsageBucket, UsageCursor, UsageEntry, UsageGroup, UsageTotals,
    UsageWindow,
};
use sqlx::SqliteConnection;

use crate::{Store, StoreError};

/// A per-provider or per-model aggregate row.
struct GroupRow {
    key: String,
    calls: i64,
    sessions: i64,
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    reasoning: i64,
    cost_usd: f64,
    priced: i64,
    estimated: i64,
}

impl TryFrom<GroupRow> for UsageGroup {
    type Error = StoreError;

    fn try_from(row: GroupRow) -> Result<Self, StoreError> {
        Ok(Self {
            key: row.key,
            totals: TotalsRow {
                calls: row.calls,
                sessions: row.sessions,
                input: row.input,
                output: row.output,
                cache_read: row.cache_read,
                cache_write: row.cache_write,
                reasoning: row.reasoning,
                cost_usd: row.cost_usd,
                priced: row.priced,
                estimated: row.estimated,
            }
            .try_into()?,
        })
    }
}

/// One aggregate row as SQLite returns it.
struct TotalsRow {
    calls: i64,
    sessions: i64,
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    reasoning: i64,
    cost_usd: f64,
    priced: i64,
    estimated: i64,
}

impl TryFrom<TotalsRow> for UsageTotals {
    type Error = StoreError;

    fn try_from(row: TotalsRow) -> Result<Self, StoreError> {
        let count = |value: i64| u64::try_from(value).map_err(StoreError::corrupt);
        let calls = count(row.calls)?;
        let priced = count(row.priced)?;
        Ok(Self {
            calls,
            sessions: count(row.sessions)?,
            input: count(row.input)?,
            output: count(row.output)?,
            cache_read: count(row.cache_read)?,
            cache_write: count(row.cache_write)?,
            reasoning: count(row.reasoning)?,
            // `TOTAL` reads 0.0 over no priced rows; only a priced row makes it a cost.
            cost_usd: (priced > 0).then_some(row.cost_usd),
            unpriced_calls: calls.saturating_sub(priced),
            has_estimated_cost: row.estimated > 0,
        })
    }
}

fn to_i64(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(StoreError::corrupt)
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
        let done = sqlx::query!(
            "INSERT INTO usage_entries (provider, session_id, message_id, model, at, input,
                 output, cache_read, cache_write, reasoning, cost_usd, cost_estimated)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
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
        let start = window.start.0;
        let end = window.end.0;
        let provider = window.provider.as_deref();

        let totals = sqlx::query_as!(
            TotalsRow,
            r#"SELECT COUNT(*) AS "calls!: i64",
                      COUNT(DISTINCT provider || char(31) || session_id) AS "sessions!: i64",
                      COALESCE(SUM(input), 0) AS "input!: i64", COALESCE(SUM(output), 0) AS "output!: i64",
                      COALESCE(SUM(cache_read), 0) AS "cache_read!: i64",
                      COALESCE(SUM(cache_write), 0) AS "cache_write!: i64",
                      COALESCE(SUM(reasoning), 0) AS "reasoning!: i64",
                      TOTAL(cost_usd) AS "cost_usd!: f64",
                      COUNT(cost_usd) AS "priced!: i64",
                      COALESCE(SUM(cost_estimated), 0) AS "estimated!: i64"
               FROM usage_entries
               WHERE at >= ?1 AND at < ?2 AND (?3 IS NULL OR provider = ?3)"#,
            start,
            end,
            provider,
        )
        .fetch_one(&self.pool)
        .await?
        .try_into()?;

        let mut providers = sqlx::query_as!(
            GroupRow,
            r#"SELECT provider AS "key!: String",
                      COUNT(*) AS "calls!: i64",
                      COUNT(DISTINCT session_id) AS "sessions!: i64",
                      COALESCE(SUM(input), 0) AS "input!: i64", COALESCE(SUM(output), 0) AS "output!: i64",
                      COALESCE(SUM(cache_read), 0) AS "cache_read!: i64",
                      COALESCE(SUM(cache_write), 0) AS "cache_write!: i64",
                      COALESCE(SUM(reasoning), 0) AS "reasoning!: i64",
                      TOTAL(cost_usd) AS "cost_usd!: f64",
                      COUNT(cost_usd) AS "priced!: i64",
                      COALESCE(SUM(cost_estimated), 0) AS "estimated!: i64"
               FROM usage_entries
               WHERE at >= ?1 AND at < ?2 AND (?3 IS NULL OR provider = ?3)
               GROUP BY provider"#,
            start,
            end,
            provider,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(UsageGroup::try_from)
        .collect::<Result<Vec<_>, StoreError>>()?;
        sort_groups(&mut providers);

        let mut models = sqlx::query_as!(
            GroupRow,
            r#"SELECT model AS "key!: String",
                      COUNT(*) AS "calls!: i64",
                      COUNT(DISTINCT provider || char(31) || session_id) AS "sessions!: i64",
                      COALESCE(SUM(input), 0) AS "input!: i64", COALESCE(SUM(output), 0) AS "output!: i64",
                      COALESCE(SUM(cache_read), 0) AS "cache_read!: i64",
                      COALESCE(SUM(cache_write), 0) AS "cache_write!: i64",
                      COALESCE(SUM(reasoning), 0) AS "reasoning!: i64",
                      TOTAL(cost_usd) AS "cost_usd!: f64",
                      COUNT(cost_usd) AS "priced!: i64",
                      COALESCE(SUM(cost_estimated), 0) AS "estimated!: i64"
               FROM usage_entries
               WHERE at >= ?1 AND at < ?2 AND (?3 IS NULL OR provider = ?3)
               GROUP BY model"#,
            start,
            end,
            provider,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(UsageGroup::try_from)
        .collect::<Result<Vec<_>, StoreError>>()?;
        sort_groups(&mut models);

        let buckets = self.usage_buckets(window).await?;
        Ok(UsageAggregate {
            totals,
            providers,
            models,
            buckets,
        })
    }

    /// One bucket per pair of adjacent edges, each with its per-provider totals. The edges arrive
    /// as a JSON array, so the buckets are a `LEFT JOIN` and an empty one still comes back.
    async fn usage_buckets(&self, window: &UsageWindow) -> Result<Vec<UsageBucket>, StoreError> {
        let pairs: Vec<[i64; 2]> = window
            .bucket_edges
            .windows(2)
            .map(|edge| [edge[0].0, edge[1].0])
            .collect();
        let edges = serde_json::to_string(&pairs).map_err(StoreError::corrupt)?;
        let provider = window.provider.as_deref();
        let rows = sqlx::query!(
            r#"WITH b AS (
                   SELECT CAST(json_extract(value, '$[0]') AS INTEGER) AS s,
                          CAST(json_extract(value, '$[1]') AS INTEGER) AS e
                   FROM json_each(?1)
               )
               SELECT b.s AS "start!: i64", b.e AS "end!: i64",
                      u.provider AS "provider?: String",
                      COUNT(u.id) AS "calls!: i64",
                      COUNT(DISTINCT u.session_id) AS "sessions!: i64",
                      COALESCE(SUM(u.input), 0) AS "input!: i64", COALESCE(SUM(u.output), 0) AS "output!: i64",
                      COALESCE(SUM(u.cache_read), 0) AS "cache_read!: i64",
                      COALESCE(SUM(u.cache_write), 0) AS "cache_write!: i64",
                      COALESCE(SUM(u.reasoning), 0) AS "reasoning!: i64",
                      TOTAL(u.cost_usd) AS "cost_usd!: f64",
                      COUNT(u.cost_usd) AS "priced!: i64",
                      COALESCE(SUM(u.cost_estimated), 0) AS "estimated!: i64"
               FROM b LEFT JOIN usage_entries u
                   ON u.at >= b.s AND u.at < b.e AND (?2 IS NULL OR u.provider = ?2)
               GROUP BY b.s, b.e, u.provider
               ORDER BY b.s, u.provider"#,
            edges,
            provider,
        )
        .fetch_all(&self.pool)
        .await?;

        let mut buckets: Vec<UsageBucket> = Vec::with_capacity(pairs.len());
        for row in rows {
            let group = row
                .provider
                .map(|key| {
                    UsageGroup::try_from(GroupRow {
                        key,
                        calls: row.calls,
                        sessions: row.sessions,
                        input: row.input,
                        output: row.output,
                        cache_read: row.cache_read,
                        cache_write: row.cache_write,
                        reasoning: row.reasoning,
                        cost_usd: row.cost_usd,
                        priced: row.priced,
                        estimated: row.estimated,
                    })
                })
                .transpose()?;
            let same = buckets.last().is_some_and(|last| last.start.0 == row.start);
            if !same {
                buckets.push(UsageBucket {
                    start: UnixMillis(row.start),
                    end: UnixMillis(row.end),
                    totals: UsageTotals::default(),
                    providers: Vec::new(),
                });
            }
            if let (Some(group), Some(bucket)) = (group, buckets.last_mut()) {
                bucket.totals = add_totals(&bucket.totals, &group.totals);
                bucket.providers.push(group);
            }
        }
        Ok(buckets)
    }
}

/// The sum of two disjoint sets' totals (different providers, so sessions add).
fn add_totals(a: &UsageTotals, b: &UsageTotals) -> UsageTotals {
    UsageTotals {
        calls: a.calls + b.calls,
        sessions: a.sessions + b.sessions,
        input: a.input + b.input,
        output: a.output + b.output,
        cache_read: a.cache_read + b.cache_read,
        cache_write: a.cache_write + b.cache_write,
        reasoning: a.reasoning + b.reasoning,
        cost_usd: match (a.cost_usd, b.cost_usd) {
            (None, None) => None,
            (x, y) => Some(x.unwrap_or(0.0) + y.unwrap_or(0.0)),
        },
        unpriced_calls: a.unpriced_calls + b.unpriced_calls,
        has_estimated_cost: a.has_estimated_cost || b.has_estimated_cost,
    }
}
