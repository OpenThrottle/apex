//! `usage.summary` and `usage.refresh` (plan ed3dae8b).

use std::time::Duration;

use ot_api::domain::{UsageAggregate, UsageGroup, UsageRange, UsageWindow};
use ot_api::{UsageCostByType, UsageSummary};
use ot_jobs::JobStatus;
use ot_store::StoreError;
use ot_usage::{Pricing, local_window_now};

use crate::Service;

/// How long `usage.refresh` waits for its scan before answering `false`.
const REFRESH_WAIT: Duration = Duration::from_secs(10);
/// How often it looks.
const REFRESH_POLL: Duration = Duration::from_millis(100);

/// The cost by token kind over the priced models, or `None` when none is priced.
fn cost_by_type(models: &[UsageGroup]) -> Option<UsageCostByType> {
    let pricing = Pricing::standard();
    #[allow(clippy::cast_precision_loss)] // Token counts are far below 2^52.
    let at = |tokens: u64, rate: f64| tokens as f64 * rate / 1_000_000.0;
    let mut priced = false;
    let mut cost = UsageCostByType::default();
    for model in models {
        let Some(price) = pricing.lookup_model(&model.key) else {
            continue;
        };
        priced = true;
        let rates = price.rates;
        let totals = &model.totals;
        cost.input += at(totals.input, rates.input);
        cost.cache_read += at(totals.cache_read, rates.cache_read);
        // The split between 5-minute and 1-hour writes is not kept per model: the 5-minute rate.
        cost.cache_write += at(totals.cache_write, rates.cache_write_5m);
        cost.output += at(totals.output, rates.output);
    }
    priced.then_some(cost)
}

/// What cache reads saved over the priced models, or `None` when none is priced.
fn cache_savings(models: &[UsageGroup]) -> Option<f64> {
    let pricing = Pricing::standard();
    models
        .iter()
        .filter_map(|model| pricing.model_cache_savings(&model.key, model.totals.cache_read))
        .fold(None, |sum, saved| Some(sum.unwrap_or(0.0) + saved))
}

impl Service {
    pub(crate) async fn usage_summary(
        &self,
        range: UsageRange,
        provider: Option<String>,
    ) -> Result<UsageSummary, StoreError> {
        let local = local_window_now(range, provider.clone());
        let UsageAggregate {
            totals,
            providers,
            models,
            buckets,
        } = self.store.usage_aggregate(&local.window).await?;
        // The list shows every provider so the filter can move to another.
        let providers = if provider.is_some() {
            let every = UsageWindow {
                provider: None,
                bucket_edges: Vec::new(),
                ..local.window.clone()
            };
            self.store.usage_aggregate(&every).await?.providers
        } else {
            providers
        };
        Ok(UsageSummary {
            range,
            provider,
            start: local.window.start,
            end: local.window.end,
            bucket_unit: local.unit,
            cache_savings_usd: cache_savings(&models),
            cost_by_type: cost_by_type(&models),
            totals,
            providers,
            models,
            buckets,
            bucket_labels: local.labels,
            last_scanned_at: self.store.usage_last_scanned_at().await?,
        })
    }

    /// Queue a scan and wait a little for it. `Ok(false)` when it is still going.
    pub(crate) async fn usage_refresh(&self) -> Result<bool, ot_jobs::JobsError> {
        let job = self.usage_queue.enqueue().await?;
        let deadline = tokio::time::Instant::now() + REFRESH_WAIT;
        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(REFRESH_POLL).await;
            match self.jobs.get(job.id).await?.map(|job| job.status) {
                Some(JobStatus::Completed | JobStatus::Failed) | None => return Ok(true),
                Some(JobStatus::Queued | JobStatus::Running) => {}
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use ot_api::domain::UsageTotals;

    use super::*;

    fn model(key: &str, input: u64, cache_read: u64) -> UsageGroup {
        UsageGroup {
            key: key.to_owned(),
            totals: UsageTotals {
                input,
                cache_read,
                ..UsageTotals::default()
            },
        }
    }

    #[test]
    fn savings_and_cost_by_type_cover_only_priced_models() {
        let models = [
            model("claude-sonnet-5-5", 1_000_000, 1_000_000),
            model("gpt-unpriced", 5_000_000, 5_000_000),
        ];
        let saved = cache_savings(&models);
        assert!(saved.is_some_and(|usd| (usd - 1.9).abs() < 1e-9));
        let cost = cost_by_type(&models);
        assert!(cost.is_some_and(
            |cost| (cost.input - 2.0).abs() < 1e-9 && (cost.cache_read - 0.1).abs() < 1e-9
        ));
        assert_eq!(cache_savings(&[model("gpt-unpriced", 1, 1)]), None);
        assert_eq!(cost_by_type(&[]), None);
    }
}
