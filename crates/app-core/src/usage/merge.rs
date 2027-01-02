//! One summary out of several machines' (plan 01a2d21c): a pure function over `usage.summary`s of one
//! range and provider.
//!
//! What a machine cannot say stays unsaid: a cost is missing only when every machine's is, and the
//! unpriced, approximate and estimated marks add up. A transcript folder synced between two machines
//! is counted on both.

use std::collections::BTreeMap;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan as _};
use ot_client::domain::{
    DAY_MILLIS, HOUR_MILLIS, UnixMillis, UsageBucket, UsageBucketUnit, UsageGroup, UsageModel,
    UsageTotals,
};
use ot_client::{UsageCostByType, UsageSummary};

/// `summaries` added up; one alone stays as it is. The hours are told in the first one's time zone.
pub(super) fn merged(summaries: &[&UsageSummary]) -> Option<UsageSummary> {
    let (first, rest) = summaries.split_first()?;
    let mut sum = (*first).clone();
    if rest.is_empty() {
        return Some(sum);
    }
    for other in rest {
        add(&mut sum.totals, &other.totals);
        sum.start = sum.start.min(other.start);
        sum.end = sum.end.max(other.end);
        sum.cache_savings_usd = plus(sum.cache_savings_usd, other.cache_savings_usd);
        sum.cost_by_type = match (sum.cost_by_type, other.cost_by_type) {
            (Some(a), Some(b)) => Some(UsageCostByType {
                input: a.input + b.input,
                cache_read: a.cache_read + b.cache_read,
                cache_write: a.cache_write + b.cache_write,
                output: a.output + b.output,
            }),
            (a, b) => a.or(b),
        };
        // The sum is as old as its oldest part.
        sum.last_scanned_at = match (sum.last_scanned_at, other.last_scanned_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        add_groups(&mut sum.providers, &other.providers);
    }
    sum.providers
        .sort_by(|a, b| by_cost(&a.totals, &b.totals).then_with(|| a.key.cmp(&b.key)));
    sum.models = models(summaries);
    let days = buckets(summaries, first);
    (sum.bucket_labels, sum.buckets) = days.into_iter().unzip();
    Some(sum)
}

fn plus(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    }
}

/// Highest cost first, as `otd` lists them.
fn by_cost(a: &UsageTotals, b: &UsageTotals) -> std::cmp::Ordering {
    b.cost_or_zero()
        .total_cmp(&a.cost_or_zero())
        .then_with(|| b.processed_tokens().cmp(&a.processed_tokens()))
}

fn add(sum: &mut UsageTotals, other: &UsageTotals) {
    // By field, so one that is added to the type is not left out here.
    let UsageTotals {
        calls,
        sessions,
        input,
        output,
        cache_read,
        cache_write,
        reasoning,
        cost_usd,
        unpriced_calls,
        approximate_calls,
        has_estimated_cost,
    } = other;
    for (sum, more) in [
        (&mut sum.calls, calls),
        (&mut sum.sessions, sessions),
        (&mut sum.input, input),
        (&mut sum.output, output),
        (&mut sum.cache_read, cache_read),
        (&mut sum.cache_write, cache_write),
        (&mut sum.reasoning, reasoning),
        (&mut sum.unpriced_calls, unpriced_calls),
        (&mut sum.approximate_calls, approximate_calls),
    ] {
        *sum = sum.saturating_add(*more);
    }
    sum.cost_usd = plus(sum.cost_usd, *cost_usd);
    sum.has_estimated_cost |= has_estimated_cost;
}

fn add_groups(sum: &mut Vec<UsageGroup>, other: &[UsageGroup]) {
    for group in other {
        match sum.iter_mut().find(|known| known.key == group.key) {
            Some(known) => add(&mut known.totals, &group.totals),
            None => sum.push(group.clone()),
        }
    }
}

/// Each model of each provider once. An older `otd` does not say whose a model is: its calls join the
/// one model of that name another machine knows the provider of.
fn models(summaries: &[&UsageSummary]) -> Vec<UsageModel> {
    let all = || summaries.iter().flat_map(|summary| &summary.models);
    let mut sum: Vec<UsageModel> = Vec::new();
    let (named, unnamed): (Vec<_>, Vec<_>) = all().partition(|model| !model.provider.is_empty());
    for model in named.into_iter().chain(unnamed) {
        let same: Vec<usize> = (sum.iter().enumerate())
            .filter(|(_, known)| {
                known.key == model.key
                    && (known.provider == model.provider || model.provider.is_empty())
            })
            .map(|(at, _)| at)
            .collect();
        let known = match same.as_slice() {
            [at] => sum.get_mut(*at),
            _ => None,
        };
        let Some(known) = known else {
            sum.push(model.clone());
            continue;
        };
        add(&mut known.totals, &model.totals);
        known.custom_price |= model.custom_price;
        known.merged.extend(model.merged.iter().cloned());
        known.merged.sort();
        known.merged.dedup();
    }
    sum.sort_by(|a, b| by_cost(&a.totals, &b.totals).then_with(|| a.key.cmp(&b.key)));
    sum
}

/// The buckets of every machine with their labels, oldest first. A day is matched by its date, since
/// machines in two time zones start it at two times, and an hour by when it starts. Where a time zone is
/// half an hour off, its hours count in the hour of `first` they start in.
fn buckets(summaries: &[&UsageSummary], first: &UsageSummary) -> Vec<(String, UsageBucket)> {
    let phase = (first.buckets.first()).map_or(0, |bucket| bucket.start.0.rem_euclid(HOUR_MILLIS));
    let mut sum: BTreeMap<i64, (String, UsageBucket)> = BTreeMap::new();
    for summary in summaries {
        for (index, bucket) in summary.buckets.iter().enumerate() {
            let label = summary.bucket_labels.get(index).map_or("", String::as_str);
            let (at, length) = match first.bucket_unit {
                UsageBucketUnit::Day => (day_of(bucket, label), DAY_MILLIS),
                UsageBucketUnit::Hour => (
                    (bucket.start.0 - phase).div_euclid(HOUR_MILLIS),
                    HOUR_MILLIS,
                ),
            };
            let (_, known) = sum.entry(at).or_insert_with(|| {
                let label = match first.bucket_unit {
                    UsageBucketUnit::Day => label.to_owned(),
                    UsageBucketUnit::Hour => {
                        hour_label(first, at * HOUR_MILLIS + phase).unwrap_or(label.to_owned())
                    }
                };
                // A day of no one time zone: its date, in UTC.
                let start = match first.bucket_unit {
                    UsageBucketUnit::Day => at * DAY_MILLIS,
                    UsageBucketUnit::Hour => at * HOUR_MILLIS + phase,
                };
                let empty = UsageBucket {
                    start: UnixMillis(start),
                    end: UnixMillis(start + length),
                    totals: UsageTotals::default(),
                    providers: Vec::new(),
                };
                (label, empty)
            });
            add(&mut known.totals, &bucket.totals);
            add_groups(&mut known.providers, &bucket.providers);
            known.providers.sort_by(|a, b| a.key.cmp(&b.key));
        }
    }
    sum.into_values().collect()
}

/// The date of a daily bucket, in days since 1970-01-01. Its middle is on that date in UTC too, but for
/// zones over twelve hours ahead: there the label tells the day before from the day after.
fn day_of(bucket: &UsageBucket, label: &str) -> i64 {
    let middle = bucket.start.0 + (bucket.end.0 - bucket.start.0) / 2;
    let day = middle.div_euclid(DAY_MILLIS);
    [day, day + 1, day - 1]
        .into_iter()
        .find(|day| date(*day).is_some_and(|date| date.strftime("%b %-d").to_string() == label))
        .unwrap_or(day)
}

fn date(day: i64) -> Option<Date> {
    let at = Timestamp::from_millisecond(day.checked_mul(DAY_MILLIS)?).ok()?;
    Some(at.to_zoned_datetime(TimeZone::UTC).date())
}

/// What the clock says at `start` where `summary` is from, told from its nearest hour.
fn hour_label(summary: &UsageSummary, start: i64) -> Option<String> {
    let (bucket, label) = summary
        .buckets
        .iter()
        .zip(&summary.bucket_labels)
        .min_by_key(|(bucket, _)| (bucket.start.0 - start).abs())?;
    if bucket.start.0 == start {
        return Some(label.clone());
    }
    let hours = (start - bucket.start.0).div_euclid(HOUR_MILLIS);
    let time = jiff::civil::Time::strptime("%H:%M", label).ok()?;
    Some(
        time.wrapping_add(hours.hours())
            .strftime("%H:%M")
            .to_string(),
    )
}

#[cfg(test)]
mod tests;
