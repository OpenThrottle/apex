use ot_client::domain::UsageRange;

use super::*;

fn totals(calls: u64, cost: Option<f64>) -> UsageTotals {
    UsageTotals {
        calls,
        sessions: 1,
        input: calls * 100,
        cost_usd: cost,
        unpriced_calls: if cost.is_some() { 0 } else { calls },
        ..UsageTotals::default()
    }
}

fn model(provider: &str, key: &str, totals: UsageTotals) -> UsageModel {
    UsageModel {
        key: key.to_owned(),
        provider: provider.to_owned(),
        totals,
        ..UsageModel::default()
    }
}

/// A machine whose buckets start at `starts`, one of Claude's calls costing $1 in each.
fn machine(unit: UsageBucketUnit, starts: &[(i64, &str)]) -> UsageSummary {
    let length = match unit {
        UsageBucketUnit::Hour => HOUR_MILLIS,
        UsageBucketUnit::Day => DAY_MILLIS,
    };
    let claude = |calls: u64| UsageGroup {
        key: "claude".to_owned(),
        totals: totals(calls, Some(calls as f64)),
    };
    let calls = starts.len() as u64;
    UsageSummary {
        range: UsageRange::Week,
        provider: None,
        start: UnixMillis(starts.first().map_or(0, |(start, _)| *start)),
        end: UnixMillis(starts.last().map_or(0, |(start, _)| start + length)),
        bucket_unit: unit,
        totals: totals(calls, Some(calls as f64)),
        cache_savings_usd: Some(0.5),
        cost_by_type: Some(UsageCostByType {
            input: 1.0,
            ..UsageCostByType::default()
        }),
        providers: vec![claude(calls)],
        models: vec![model("claude", "large", totals(calls, Some(calls as f64)))],
        buckets: starts
            .iter()
            .map(|(start, _)| UsageBucket {
                start: UnixMillis(*start),
                end: UnixMillis(start + length),
                totals: totals(1, Some(1.0)),
                providers: vec![claude(1)],
            })
            .collect(),
        bucket_labels: starts.iter().map(|(_, l)| (*l).to_owned()).collect(),
        last_scanned_at: Some(UnixMillis(calls as i64)),
    }
}

/// Jan 1 and on, starting at midnight `offset` hours ahead of UTC.
fn days(offset: i64, days: std::ops::Range<i64>) -> UsageSummary {
    let labels: Vec<_> = days.clone().map(|day| format!("Jan {}", day + 1)).collect();
    let starts: Vec<_> = days
        .zip(&labels)
        .map(|(day, label)| (day * DAY_MILLIS - offset * HOUR_MILLIS, label.as_str()))
        .collect();
    machine(UsageBucketUnit::Day, &starts)
}

fn calls(summary: &UsageSummary) -> Vec<(&str, u64)> {
    let buckets = summary.buckets.iter().map(|bucket| bucket.totals.calls);
    let labels = summary.bucket_labels.iter().map(String::as_str);
    labels.zip(buckets).collect()
}

#[test]
fn nothing_is_nothing_and_one_machine_is_left_as_it_is() {
    assert_eq!(merged(&[]), None);
    let alone = days(-8, 0..3);
    assert_eq!(merged(&[&alone]), Some(alone.clone()));
}

#[test]
fn days_match_by_date_in_any_time_zone() {
    let here = days(-8, 0..3);
    // Tokyo, Auckland in summer, and Kiritimati, a day ahead of Hawaii.
    for offset in [-10, 0, 9, 13, 14] {
        let sum = merged(&[&here, &days(offset, 0..3)]).expect("a sum");
        assert_eq!(
            calls(&sum),
            [("Jan 1", 2), ("Jan 2", 2), ("Jan 3", 2)],
            "{offset}"
        );
        assert_eq!(sum.buckets[0].providers[0].totals.cost_usd, Some(2.0));
    }
}

#[test]
fn a_day_one_machine_lacks_is_the_others_alone() {
    // It is already tomorrow there.
    let sum = merged(&[&days(-8, 0..3), &days(13, 1..4)]).expect("a sum");
    assert_eq!(
        calls(&sum),
        [("Jan 1", 1), ("Jan 2", 2), ("Jan 3", 2), ("Jan 4", 1)]
    );
    let in_buckets: u64 = sum.buckets.iter().map(|bucket| bucket.totals.calls).sum();
    assert_eq!(in_buckets, sum.totals.calls);
    let mut starts: Vec<_> = sum.buckets.iter().map(|bucket| bucket.start).collect();
    starts.dedup();
    assert_eq!(starts.len(), 4);
}

#[test]
fn hours_match_by_when_they_start_and_read_in_the_first_machines_time() {
    let hour = |n: i64| n * HOUR_MILLIS;
    let here = machine(
        UsageBucketUnit::Hour,
        &[(hour(30), "22:00"), (hour(31), "23:00")],
    );
    let there = machine(
        UsageBucketUnit::Hour,
        &[(hour(31), "08:00"), (hour(32), "09:00")],
    );
    let sum = merged(&[&here, &there]).expect("a sum");
    assert_eq!(calls(&sum), [("22:00", 1), ("23:00", 2), ("00:00", 1)]);

    // Half an hour off: in the hour it starts in, so no two buckets overlap.
    let half = HOUR_MILLIS / 2;
    let india = machine(
        UsageBucketUnit::Hour,
        &[(hour(30) + half, "12:00"), (hour(31) + half, "13:00")],
    );
    let sum = merged(&[&here, &india]).expect("a sum");
    assert_eq!(calls(&sum), [("22:00", 2), ("23:00", 2)]);
}

#[test]
fn a_model_priced_on_one_machine_only_keeps_its_cost_and_its_unpriced_calls() {
    let mut here = days(0, 0..1);
    here.models = vec![model("codex", "luna", totals(3, None))];
    here.totals = totals(3, None);
    here.cost_by_type = None;
    here.cache_savings_usd = None;
    let mut there = days(0, 0..1);
    let priced = UsageTotals {
        has_estimated_cost: true,
        approximate_calls: 1,
        ..totals(2, Some(4.0))
    };
    there.totals = priced.clone();
    there.models = vec![UsageModel {
        custom_price: true,
        merged: vec!["luna-old".to_owned()],
        ..model("codex", "luna", priced)
    }];
    for both in [[&here, &there], [&there, &here]] {
        let sum = merged(&both).expect("a sum");
        for totals in [&sum.totals, &sum.models[0].totals] {
            assert_eq!(totals.cost_usd, Some(4.0));
            assert_eq!((totals.calls, totals.unpriced_calls), (5, 3));
            assert_eq!(totals.approximate_calls, 1);
            assert!(totals.has_estimated_cost);
        }
        assert_eq!(sum.models.len(), 1);
        assert!(sum.models[0].custom_price);
        assert_eq!(sum.models[0].merged, ["luna-old"]);
        assert_eq!(sum.cost_by_type.map(|cost| cost.input), Some(1.0));
        assert_eq!(sum.cache_savings_usd, Some(0.5));
    }

    // Priced nowhere: missing, and not zero.
    let sum = merged(&[&here, &here]).expect("a sum");
    assert_eq!((sum.totals.cost_usd, sum.cost_by_type), (None, None));
    assert_eq!(sum.cache_savings_usd, None);
}

#[test]
fn a_machine_with_no_usage_changes_nothing() {
    let here = days(-8, 0..3);
    let mut empty = days(2, 0..3);
    empty.totals = UsageTotals::default();
    empty.providers.clear();
    empty.models.clear();
    empty.cost_by_type = None;
    empty.cache_savings_usd = None;
    empty.last_scanned_at = None;
    for bucket in &mut empty.buckets {
        bucket.totals = UsageTotals::default();
        bucket.providers.clear();
    }
    for both in [[&here, &empty], [&empty, &here]] {
        let sum = merged(&both).expect("a sum");
        assert_eq!(sum.totals, here.totals);
        assert_eq!(sum.providers, here.providers);
        assert_eq!(sum.models, here.models);
        assert_eq!(calls(&sum), calls(&here));
        assert_eq!(sum.cost_by_type, here.cost_by_type);
        assert_eq!(sum.last_scanned_at, here.last_scanned_at);
    }
}

#[test]
fn an_older_otds_model_joins_the_one_whose_provider_is_known() {
    let mut here = days(0, 0..1);
    let mut old = days(0, 0..1);
    old.models = vec![model("", "large", totals(2, Some(2.0)))];
    let sum = merged(&[&old, &here]).expect("a sum");
    assert_eq!(sum.models.len(), 1);
    assert_eq!(
        (sum.models[0].provider.as_str(), sum.models[0].totals.calls),
        ("claude", 3)
    );
    // Two providers have one of that name: it stays apart.
    here.models
        .push(model("codex", "large", totals(1, Some(1.0))));
    let sum = merged(&[&old, &here]).expect("a sum");
    assert_eq!(sum.models.len(), 3);
}
