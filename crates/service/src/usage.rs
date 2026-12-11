//! `usage.summary` and `usage.refresh` (plan ed3dae8b), and the skill usage methods
//! (plans 01a25698 and 01a256a6).

use std::time::Duration;

use ot_api::domain::{
    DAY_MILLIS, SkillCallEntry, SkillUsageDay, SkillUsageWindow, UnixMillis, UsageAggregate,
    UsageGroup, UsageRange,
};
use ot_api::{
    Cursor, Page, SKILL_USAGE_DEFAULT_DAYS, SkillUsageDetail, SkillUsageSummary, UsageCostByType,
    UsageSummary,
};
use ot_jobs::JobStatus;
use ot_store::StoreError;
use ot_usage::{Pricing, local_days_here, local_window_now};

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

/// The window `usage.skills` reads: `end` defaulting to now, `start` to the default days before.
pub(crate) fn skill_window(
    start: Option<UnixMillis>,
    end: Option<UnixMillis>,
    agent: Option<String>,
) -> SkillUsageWindow {
    let end = end.unwrap_or_else(UnixMillis::now);
    let start = start.unwrap_or(UnixMillis(
        end.0
            .saturating_sub(i64::from(SKILL_USAGE_DEFAULT_DAYS) * DAY_MILLIS),
    ));
    SkillUsageWindow { start, end, agent }
}

impl Service {
    pub(crate) async fn usage_summary(
        &self,
        range: UsageRange,
        provider: Option<String>,
    ) -> Result<UsageSummary, StoreError> {
        let local = local_window_now(range, provider.clone());
        let (
            UsageAggregate {
                totals,
                providers: _,
                models,
                buckets,
            },
            // The list shows every provider so the filter can move to another.
            providers,
        ) = self
            .store
            .usage_aggregate_with_providers(&local.window)
            .await?;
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

    /// Skill calls per skill over `window` (see [`skill_window`]).
    pub(crate) async fn usage_skills(
        &self,
        window: SkillUsageWindow,
    ) -> Result<SkillUsageSummary, StoreError> {
        let skills = self.store.skill_usage(&window).await?;
        Ok(SkillUsageSummary {
            start: window.start,
            end: window.end,
            calls: skills.iter().map(|skill| skill.calls).sum(),
            agent: window.agent,
            skills,
            last_scanned_at: self.store.usage_last_scanned_at().await?,
        })
    }

    /// One skill's calls over `window`, per day.
    pub(crate) async fn usage_skill(
        &self,
        skill: String,
        window: SkillUsageWindow,
    ) -> Result<SkillUsageDetail, StoreError> {
        let (edges, labels) = local_days_here(window.start, window.end);
        let (stats, days) = self.store.skill_usage_of(&skill, &window, &edges).await?;
        let daily = edges
            .into_iter()
            .zip(labels)
            .zip(days)
            .map(|((start, label), outcomes)| SkillUsageDay {
                start,
                label,
                calls: outcomes.total(),
                outcomes,
            })
            .collect();
        Ok(SkillUsageDetail {
            skill,
            start: window.start,
            end: window.end,
            agent: window.agent,
            stats,
            daily,
            last_scanned_at: self.store.usage_last_scanned_at().await?,
        })
    }

    /// One page of a skill's calls in `window`, newest first.
    pub(crate) async fn usage_skill_calls(
        &self,
        skill: &str,
        window: &SkillUsageWindow,
        after: Option<(UnixMillis, i64)>,
        limit: u32,
    ) -> Result<Page<SkillCallEntry>, StoreError> {
        let page = self
            .store
            .page_skill_calls(skill, window, after, limit)
            .await?;
        Ok(Page {
            items: page.items,
            next: page.next.map(|(at, id)| Cursor::new(at, id)),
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
