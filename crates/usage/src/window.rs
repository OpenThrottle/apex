//! The window a range covers and its bucket edges, in the daemon's local time zone.

use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, ZonedDateTime as Zoned};
use ot_store::domain::{UnixMillis, UsageBucketUnit, UsageRange, UsageWindow};

/// A range's window, ending with the current bucket, and a label per bucket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalWindow {
    pub window: UsageWindow,
    pub unit: UsageBucketUnit,
    /// One per bucket: `14:00` for an hour, `Nov 30` for a day.
    pub labels: Vec<String>,
}

fn millis(zoned: &Zoned) -> UnixMillis {
    UnixMillis(zoned.timestamp().as_millisecond())
}

/// The window for `range` at `now` in `tz`: for a day, the 24 hours up to the end of the current
/// hour; otherwise the `range.days()` calendar days up to the end of today. Days are calendar days,
/// so one across a daylight-saving change is 23 or 25 hours long.
#[must_use]
pub fn local_window(
    range: UsageRange,
    provider: Option<String>,
    now: Timestamp,
    tz: &TimeZone,
) -> LocalWindow {
    let now = now.to_zoned_datetime(tz.clone());
    let unit = range.bucket_unit();
    let (end, step, count) = match unit {
        UsageBucketUnit::Hour => {
            let hour_start = now
                .start_of_day()
                .ok()
                .and_then(|day| day.checked_add(i64::from(now.hour()).hours()).ok())
                .unwrap_or_else(|| now.clone());
            let end = hour_start
                .checked_add(1.hour())
                .unwrap_or_else(|_| now.clone());
            (end, 1.hour(), 24)
        }
        UsageBucketUnit::Day => {
            let tomorrow = now
                .start_of_day()
                .ok()
                .and_then(|day| day.checked_add(1.day()).ok())
                .unwrap_or_else(|| now.clone());
            (tomorrow, 1.day(), i64::from(range.days()))
        }
    };
    let mut edges: Vec<Zoned> = (0..=count)
        .rev()
        .filter_map(|back| end.checked_sub(step * back).ok())
        .collect();
    edges.dedup();
    let labels = edges
        .iter()
        .take(edges.len().saturating_sub(1))
        .map(|edge| match unit {
            UsageBucketUnit::Hour => edge.strftime("%H:%M").to_string(),
            UsageBucketUnit::Day => edge.strftime("%b %-d").to_string(),
        })
        .collect();
    let start = edges.first().map_or_else(|| millis(&now), millis);
    LocalWindow {
        window: UsageWindow {
            start,
            end: millis(&end),
            provider,
            bucket_edges: edges.iter().map(millis).collect(),
        },
        unit,
        labels,
    }
}

/// [`local_window`] now, in the system's time zone.
#[must_use]
pub fn local_window_now(range: UsageRange, provider: Option<String>) -> LocalWindow {
    local_window(range, provider, Timestamp::now(), &TimeZone::system())
}

/// The calendar days covering `[start, end)` in `tz`: their edges, cut to the window, and a label
/// (`Nov 30`) per day. A window outside what a calendar can hold is one unlabelled day.
#[must_use]
pub fn local_days(
    start: UnixMillis,
    end: UnixMillis,
    tz: &TimeZone,
) -> (Vec<UnixMillis>, Vec<String>) {
    let mut edges = vec![start];
    let mut labels = Vec::new();
    let mut day = Timestamp::from_millisecond(start.0)
        .ok()
        .map(|at| at.to_zoned_datetime(tz.clone()));
    while let Some(current) = day {
        labels.push(current.strftime("%b %-d").to_string());
        let next = current
            .start_of_day()
            .and_then(|midnight| midnight.checked_add(1.day()))
            .and_then(|tomorrow| tomorrow.start_of_day())
            .ok();
        day = next.filter(|next| millis(next) < end);
        edges.extend(day.as_ref().map(millis));
    }
    if labels.is_empty() {
        labels.push(String::new());
    }
    edges.push(end);
    (edges, labels)
}

/// [`local_days`] in the system's time zone.
#[must_use]
pub fn local_days_here(start: UnixMillis, end: UnixMillis) -> (Vec<UnixMillis>, Vec<String>) {
    local_days(start, end, &TimeZone::system())
}

#[cfg(test)]
mod tests {
    use jiff::tz::Offset;

    use super::*;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap_or_default()
    }

    #[test]
    fn a_day_is_the_twenty_four_hours_up_to_the_current_hour() {
        let window = local_window(
            UsageRange::Day,
            None,
            at("2026-12-01T12:34:56Z"),
            &TimeZone::UTC,
        );
        assert_eq!(window.unit, UsageBucketUnit::Hour);
        assert_eq!(window.window.bucket_edges.len(), 25);
        assert_eq!(window.labels.len(), 24);
        assert_eq!(window.labels.first().map(String::as_str), Some("13:00"));
        assert_eq!(window.labels.last().map(String::as_str), Some("12:00"));
        assert_eq!(
            window.window.end,
            UnixMillis(at("2026-12-01T13:00:00Z").as_millisecond())
        );
        assert_eq!(
            window.window.end.0 - window.window.start.0,
            24 * 60 * 60 * 1000
        );
    }

    #[test]
    fn days_end_at_local_midnight_in_the_daemons_zone() {
        let tz = TimeZone::fixed(Offset::constant(-8));
        // 02:00 UTC on Dec 1 is 18:00 on Nov 30 at UTC-8.
        let window = local_window(
            UsageRange::Week,
            Some("claude".to_owned()),
            at("2026-12-01T02:00:00Z"),
            &tz,
        );
        assert_eq!(window.labels.len(), 7);
        assert_eq!(window.labels.last().map(String::as_str), Some("Nov 30"));
        assert_eq!(window.labels.first().map(String::as_str), Some("Nov 24"));
        assert_eq!(
            window.window.end,
            UnixMillis(at("2026-12-01T08:00:00Z").as_millisecond())
        );
        assert_eq!(window.window.provider.as_deref(), Some("claude"));
    }

    #[test]
    fn every_range_has_one_bucket_per_day() {
        for range in UsageRange::ALL {
            let window = local_window(range, None, at("2026-12-01T12:00:00Z"), &TimeZone::UTC);
            let expected = if range == UsageRange::Day {
                24
            } else {
                range.days()
            };
            assert_eq!(window.labels.len(), usize::try_from(expected).unwrap_or(0));
            assert!(
                window
                    .window
                    .bucket_edges
                    .windows(2)
                    .all(|pair| pair[0] < pair[1])
            );
        }
    }

    #[test]
    fn a_daylight_saving_day_is_still_one_bucket() {
        let Ok(tz) = TimeZone::get("America/New_York") else {
            return; // No time zone database on this machine.
        };
        // DST ended on 2026-11-01 in New York: that day is 25 hours long.
        let window = local_window(UsageRange::Week, None, at("2026-11-03T12:00:00Z"), &tz);
        let lengths: Vec<i64> = window
            .window
            .bucket_edges
            .windows(2)
            .map(|pair| (pair[1].0 - pair[0].0) / (60 * 60 * 1000))
            .collect();
        assert!(lengths.contains(&25));
        assert_eq!(window.labels.len(), 7);
    }

    #[test]
    fn days_cover_a_window_cut_to_its_ends() {
        let ms = |text: &str| UnixMillis(at(text).as_millisecond());
        let tz = TimeZone::fixed(Offset::constant(-8));
        let (edges, labels) =
            local_days(ms("2026-11-29T20:00:00Z"), ms("2026-12-01T09:00:00Z"), &tz);
        assert_eq!(labels, ["Nov 29", "Nov 30", "Dec 1"]);
        assert_eq!(
            edges,
            [
                ms("2026-11-29T20:00:00Z"),
                ms("2026-11-30T08:00:00Z"),
                ms("2026-12-01T08:00:00Z"),
                ms("2026-12-01T09:00:00Z"),
            ]
        );
        // Ending at midnight adds no empty day.
        let (edges, labels) =
            local_days(ms("2026-11-30T08:00:00Z"), ms("2026-12-01T08:00:00Z"), &tz);
        assert_eq!((edges.len(), labels.len()), (2, 1));
    }
}
