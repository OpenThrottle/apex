//! Latency and failure rates per span name.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{Outcome, SpanRecord};

/// The spans of one name.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpanSummary {
    pub name: String,
    /// Every span, cancelled ones included.
    pub count: u64,
    pub failed: u64,
    /// Stopped before they were done, which is not a failure.
    pub cancelled: u64,
    /// `failed` over `count`, from 0 to 1.
    pub failure_rate: f64,
    /// Durations are over every span, each the nearest rank, in microseconds.
    pub p50_us: u64,
    pub p95_us: u64,
    pub max_us: u64,
}

#[derive(Default)]
struct Tally {
    failed: u64,
    cancelled: u64,
    durations_us: Vec<u64>,
}

/// One summary per span name, the most frequent first, names with the same count in order.
#[must_use]
pub fn summarize(spans: impl IntoIterator<Item = SpanRecord>) -> Vec<SpanSummary> {
    let mut names: BTreeMap<String, Tally> = BTreeMap::new();
    for span in spans {
        let tally = names.entry(span.name).or_default();
        match span.outcome {
            Outcome::Ok => {}
            Outcome::Error => tally.failed += 1,
            Outcome::Cancelled => tally.cancelled += 1,
        }
        tally.durations_us.push(span.duration_us);
    }
    let mut rows: Vec<SpanSummary> = names
        .into_iter()
        .map(|(name, mut tally)| {
            tally.durations_us.sort_unstable();
            let count = tally.durations_us.len() as u64;
            SpanSummary {
                name,
                count,
                failed: tally.failed,
                cancelled: tally.cancelled,
                failure_rate: tally.failed as f64 / count as f64,
                p50_us: nearest_rank(&tally.durations_us, 50),
                p95_us: nearest_rank(&tally.durations_us, 95),
                max_us: nearest_rank(&tally.durations_us, 100),
            }
        })
        .collect();
    // Stable, so equal counts stay in name order.
    rows.sort_by_key(|row| std::cmp::Reverse(row.count));
    rows
}

/// The smallest of the `sorted` values that `percent` of them do not exceed.
fn nearest_rank(sorted: &[u64], percent: usize) -> u64 {
    let rank = (sorted.len() * percent).div_ceil(100);
    sorted.get(rank.saturating_sub(1)).copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(name: &str, duration_us: u64, outcome: Outcome) -> SpanRecord {
        SpanRecord {
            trace_id: String::new(),
            span_id: String::new(),
            parent_id: None,
            name: name.to_owned(),
            start_ms: 0,
            duration_us,
            outcome,
            error_code: None,
            attributes: BTreeMap::new(),
        }
    }

    #[test]
    fn each_name_gets_its_rates_and_durations_the_busiest_first() {
        let mut spans: Vec<SpanRecord> = (1..=20)
            .rev()
            .map(|n| {
                let outcome = match n {
                    1 => Outcome::Error,
                    2 | 3 => Outcome::Cancelled,
                    _ => Outcome::Ok,
                };
                span("rpc", n * 10, outcome)
            })
            .collect();
        spans.push(span("turn", 7, Outcome::Cancelled));
        spans.push(span("git", 5, Outcome::Ok));
        let rows = summarize(spans);
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["rpc", "git", "turn"]);
        assert_eq!(
            rows[0],
            SpanSummary {
                name: "rpc".to_owned(),
                count: 20,
                failed: 1,
                cancelled: 2,
                failure_rate: 0.05,
                p50_us: 100,
                p95_us: 190,
                max_us: 200,
            }
        );
        // A cancelled span is no failure, and one span is every percentile.
        assert_eq!((rows[2].failed, rows[2].failure_rate), (0, 0.0));
        assert_eq!((rows[2].p50_us, rows[2].p95_us, rows[2].max_us), (7, 7, 7));
    }

    #[test]
    fn no_spans_are_no_rows() {
        assert!(summarize([]).is_empty());
    }
}
