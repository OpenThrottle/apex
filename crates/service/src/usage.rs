//! `usage.summary` and `usage.refresh` (plan ed3dae8b), `usage.consent.*` (plan 01a2d21c), and the skill usage methods
//! (plans 01a25698 and 01a256a6), and `usage.taskOutcomes` (plan 01a28f12).

use std::time::Duration;

use ot_api::domain::{
    DAY_MILLIS, RepositoryId, SkillCallEntry, SkillUsageDay, SkillUsageFilter, SkillUsageWindow,
    TaskOutcomeSummary, UnixMillis, UsageAggregate, UsageConsent, UsageConsentKind, UsageListPrice,
    UsageModelPricing, UsagePrice, UsageRange, UsageRatedTokens, usd_at,
};
use ot_api::{
    Cursor, Page, SKILL_USAGE_DEFAULT_DAYS, SKILL_USAGE_MAX_DAYS, SkillUsageDetail,
    SkillUsageSummary, UsageCostByType, UsageDay, UsageDays, UsageSummary,
};
use ot_jobs::JobStatus;
use ot_store::StoreError;
use ot_usage::{
    DatedWindow, Pricing, last_local_days_here, local_days_here, local_window_now, price_at_list,
};

use crate::Service;

/// How long `usage.refresh` waits for its scan before answering `false`.
const REFRESH_WAIT: Duration = Duration::from_secs(10);
/// How often it looks.
const REFRESH_POLL: Duration = Duration::from_millis(100);

/// What `rated` is priced at: the user's price, else the shipped base rates, else nothing. The
/// stored split between 5-minute and 1-hour writes is not summed per model, so shipped cache writes
/// are at the 5-minute rate.
fn rates(rated: &UsageRatedTokens) -> Option<UsagePrice> {
    rated.custom.or_else(|| {
        let shipped = Pricing::standard()
            .lookup(&rated.provider, &rated.model)?
            .rates;
        Some(UsagePrice {
            input: shipped.input,
            output: shipped.output,
            cache_read: shipped.cache_read,
            cache_write: shipped.cache_write_5m,
        })
    })
}

/// The cost by token kind over the priced models, or `None` when none is priced.
fn cost_by_type(rated: &[UsageRatedTokens]) -> Option<UsageCostByType> {
    let mut priced = false;
    let mut cost = UsageCostByType::default();
    for model in rated {
        let Some(rates) = rates(model) else {
            continue;
        };
        priced = true;
        cost.input += usd_at(model.tokens.input, rates.input);
        cost.cache_read += usd_at(model.tokens.cache_read, rates.cache_read);
        cost.cache_write += usd_at(model.tokens.cache_write, rates.cache_write);
        cost.output += usd_at(model.tokens.output, rates.output);
    }
    priced.then_some(cost)
}

/// What cache reads saved over the priced models, or `None` when none is priced.
fn cache_savings(rated: &[UsageRatedTokens]) -> Option<f64> {
    rated
        .iter()
        .filter_map(|model| {
            let rates = rates(model)?;
            Some(usd_at(
                model.tokens.cache_read,
                rates.input - rates.cache_read,
            ))
        })
        .fold(None, |sum, saved| Some(sum.unwrap_or(0.0) + saved))
}

/// The window the last `days` calendar days make, or why there is none.
pub(crate) fn skill_days(
    days: u32,
    start: Option<UnixMillis>,
    end: Option<UnixMillis>,
) -> Result<(UnixMillis, UnixMillis), String> {
    if start.is_some() || end.is_some() {
        return Err("days goes without start and end".to_owned());
    }
    if !(1..=SKILL_USAGE_MAX_DAYS).contains(&days) {
        return Err(format!("days must be 1 to {SKILL_USAGE_MAX_DAYS}"));
    }
    Ok(last_local_days_here(days))
}

/// The window `usage.skills` reads: the last `days` calendar days, or `end` defaulting to now and
/// `start` to the default days before it, or with none of them the default days.
pub(crate) fn skill_window(
    start: Option<UnixMillis>,
    end: Option<UnixMillis>,
    days: Option<u32>,
    agent: Option<String>,
) -> Result<SkillUsageWindow, String> {
    let unset = start.is_none() && end.is_none();
    if let Some(days) = days.or_else(|| unset.then_some(SKILL_USAGE_DEFAULT_DAYS)) {
        let (start, end) = skill_days(days, start, end)?;
        return Ok(SkillUsageWindow { start, end, agent });
    }
    let end = end.unwrap_or_else(UnixMillis::now);
    let start = start.unwrap_or(UnixMillis(
        end.0
            .saturating_sub(i64::from(SKILL_USAGE_DEFAULT_DAYS) * DAY_MILLIS),
    ));
    if start >= end {
        return Err("start must be before end".to_owned());
    }
    Ok(SkillUsageWindow { start, end, agent })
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
                bucket_models: _,
                rated,
            },
            // The list shows every provider so the filter can move to another.
            providers,
        ) = self
            .store
            .usage_aggregate_with_providers(&local.window, price_at_list)
            .await?;
        Ok(UsageSummary {
            range,
            provider,
            start: local.window.start,
            end: local.window.end,
            bucket_unit: local.unit,
            cache_savings_usd: cache_savings(&rated),
            cost_by_type: cost_by_type(&rated),
            totals,
            providers,
            models,
            buckets,
            bucket_labels: local.labels,
            last_scanned_at: self.store.usage_last_scanned_at().await?,
        })
    }

    /// The same by calendar day and model, over the days of `dated`.
    pub(crate) async fn usage_by_day(&self, dated: DatedWindow) -> Result<UsageDays, StoreError> {
        let (usage, _) = self
            .store
            .usage_aggregate_with_providers(&dated.window, price_at_list)
            .await?;
        let days: Vec<UsageDay> = dated
            .dates
            .into_iter()
            .zip(usage.buckets)
            .zip(usage.bucket_models)
            .map(|((date, bucket), models)| UsageDay {
                date,
                totals: bucket.totals,
                models,
            })
            .collect();
        let date = |day: Option<&UsageDay>| day.map(|day| day.date.clone()).unwrap_or_default();
        Ok(UsageDays {
            since: date(days.first()),
            until: date(days.last()),
            time_zone: dated.time_zone,
            totals: usage.totals,
            days,
            last_scanned_at: self.store.usage_last_scanned_at().await?,
        })
    }

    /// Finished loop tasks over `window`, overall, per model and per category (plan 01a28f12).
    pub(crate) async fn usage_task_outcomes(
        &self,
        window: &SkillUsageWindow,
        repository: Option<RepositoryId>,
    ) -> Result<TaskOutcomeSummary, StoreError> {
        let rows = self
            .store
            .task_outcomes(window.start, window.end, repository)
            .await?;
        Ok(TaskOutcomeSummary::from_rows(
            window.start,
            window.end,
            repository,
            &rows,
        ))
    }

    /// The calls `filter` keeps, per skill over `window` (see [`skill_window`]).
    pub(crate) async fn usage_skills(
        &self,
        window: SkillUsageWindow,
        filter: SkillUsageFilter,
    ) -> Result<SkillUsageSummary, StoreError> {
        let (skills, sessions) = self.store.skill_usage(&window, &filter).await?;
        Ok(SkillUsageSummary {
            start: window.start,
            end: window.end,
            calls: skills.iter().map(|skill| skill.calls).sum(),
            sessions,
            agent: window.agent,
            repository: filter.repository,
            path: filter.path,
            skills,
            last_scanned_at: self.store.usage_last_scanned_at().await?,
        })
    }

    /// One skill's calls over `window`, per day and per repository, and the window before's.
    pub(crate) async fn usage_skill(
        &self,
        skill: String,
        window: SkillUsageWindow,
    ) -> Result<SkillUsageDetail, StoreError> {
        let (edges, labels) = local_days_here(window.start, window.end);
        let usage = self.store.skill_usage_of(&skill, &window, &edges).await?;
        let daily = edges
            .into_iter()
            .zip(labels)
            .zip(usage.buckets)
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
            stats: usage.stats,
            previous_calls: usage.previous_calls,
            repositories: usage.repositories,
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

    /// What the user said about each agent whose usage can be read.
    pub(crate) async fn usage_consents(&self) -> Result<Vec<UsageConsent>, StoreError> {
        let mut consents = Vec::new();
        for agent in self.usage.agents() {
            consents.push(self.store.usage_consent(agent).await?);
        }
        Ok(consents)
    }

    /// Store an answer. Allowing history queues a scan, which a running one may be too far along
    /// to stand in for.
    pub(crate) async fn set_usage_consent(
        &self,
        agent: &str,
        kind: UsageConsentKind,
        allowed: bool,
    ) -> Result<Vec<UsageConsent>, StoreError> {
        self.store
            .set_usage_consent(agent, kind, allowed, UnixMillis::now())
            .await?;
        if allowed
            && kind == UsageConsentKind::History
            && let Err(err) = self.usage_queue.enqueue_if_idle().await
        {
            // The answer is stored: the next tick scans.
            tracing::warn!(%err, "could not queue a usage scan");
        }
        self.usage_consents().await
    }

    /// Every model with its shipped price, the user's and its mapping: those the store knows, and the
    /// rest of the shipped table.
    pub(crate) async fn usage_model_pricing(&self) -> Result<Vec<UsageModelPricing>, StoreError> {
        let pricing = Pricing::standard();
        let mut models = self.store.usage_model_pricing().await?;
        for model in &mut models {
            model.shipped = pricing
                .lookup(&model.provider, &model.model)
                .map(UsageListPrice::from);
        }
        for price in pricing.models() {
            if !models
                .iter()
                .any(|known| known.provider == price.provider && known.model == price.id)
            {
                models.push(UsageModelPricing {
                    provider: price.provider.clone(),
                    model: price.id.clone(),
                    calls: 0,
                    shipped: Some(price.into()),
                    custom: None,
                    mapped_to: None,
                });
            }
        }
        models.sort_by(|a, b| {
            (a.provider.cmp(&b.provider))
                .then_with(|| b.calls.cmp(&a.calls))
                .then_with(|| a.model.cmp(&b.model))
        });
        Ok(models)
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
    use ot_api::domain::UsageTokens;

    use super::*;

    fn claude(model: &str, custom: Option<UsagePrice>) -> UsageRatedTokens {
        UsageRatedTokens {
            provider: "claude".to_owned(),
            model: model.to_owned(),
            custom,
            tokens: UsageTokens {
                input: 1_000_000,
                cache_read: 1_000_000,
                ..UsageTokens::default()
            },
        }
    }

    #[test]
    fn savings_and_cost_by_type_cover_only_priced_models() {
        let close = |got: Option<f64>, want: f64| got.is_some_and(|got| (got - want).abs() < 1e-9);
        let input = |rated: &[UsageRatedTokens]| cost_by_type(rated).map(|cost| cost.input);
        let cache_read = |rated: &[UsageRatedTokens]| cost_by_type(rated).map(|c| c.cache_read);
        let shipped = [
            claude("claude-sonnet-5-5", None),
            claude("claude-unpriced", None),
        ];
        assert!(close(cache_savings(&shipped), 1.9));
        assert!(close(input(&shipped), 2.0) && close(cache_read(&shipped), 0.1));
        let price = UsagePrice {
            input: 5.0,
            cache_read: 1.0,
            ..UsagePrice::default()
        };
        let custom = [
            claude("claude-sonnet-5-5", Some(price)),
            claude("claude-unpriced", Some(price)),
        ];
        assert!(close(cache_savings(&custom), 8.0));
        assert!(close(input(&custom), 10.0) && close(cache_read(&custom), 2.0));
        assert_eq!(cache_savings(&shipped[1..]), None);
        assert_eq!(cost_by_type(&[]), None);
    }
}
