//! The window a range covers and its bucket edges, in the daemon's local time zone.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, ZonedDateTime as Zoned};
use ot_store::domain::{
    DAY_MILLIS, USAGE_DAYS_MAX, UnixMillis, UsageBucketUnit, UsageRange, UsageWindow,
};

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

/// Whole calendar days asked for by date, one bucket each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatedWindow {
    pub window: UsageWindow,
    /// One `YYYY-MM-DD` per bucket.
    pub dates: Vec<String>,
    /// The zone's IANA name, or its offset now (`-08:00`) when it has none.
    pub time_zone: String,
}

/// `text` as a date: `YYYY-MM-DD` and nothing else jiff would take.
fn civil_date(name: &str, text: &str) -> Result<Date, String> {
    let shaped = text.len() == 10
        && text.bytes().enumerate().all(|(at, byte)| match at {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    shaped
        .then(|| text.parse().ok())
        .flatten()
        .ok_or_else(|| format!("{name} must be a date as YYYY-MM-DD, got {text:?}"))
}

/// The days from `since` to `until` in `tz`, both included. `until` is today when not given, and
/// `since` the day that makes it as many days as the Usage page shows at first. Says why a range
/// cannot be read.
pub fn dated_window(
    since: Option<&str>,
    until: Option<&str>,
    now: Timestamp,
    tz: &TimeZone,
) -> Result<DatedWindow, String> {
    let now = now.to_zoned_datetime(tz.clone());
    let out_of_range = |_| "the dates are outside what a calendar can hold".to_owned();
    let until = match until {
        Some(text) => civil_date("until", text)?,
        None => now.date(),
    };
    let since = match since {
        Some(text) => civil_date("since", text)?,
        None => until
            .checked_sub((i64::from(UsageRange::default().days()) - 1).days())
            .map_err(out_of_range)?,
    };
    if since > until {
        return Err(format!("since ({since}) is after until ({until})"));
    }
    let days = since.until(until).map_err(out_of_range)?.get_days() + 1;
    if i64::from(days) > i64::from(USAGE_DAYS_MAX) {
        return Err(format!(
            "{since} to {until} is {days} days, and the most is {USAGE_DAYS_MAX}"
        ));
    }
    let mut bucket_edges = Vec::new();
    let mut dates = Vec::new();
    for day in 0..=days {
        let date = since.checked_add(day.days()).map_err(out_of_range)?;
        let midnight = date.to_zoned_datetime(tz.clone()).map_err(out_of_range)?;
        bucket_edges.push(millis(&midnight));
        if day < days {
            dates.push(date.to_string());
        }
    }
    let (Some(&start), Some(&end)) = (bucket_edges.first(), bucket_edges.last()) else {
        return Err("the range has no days".to_owned());
    };
    Ok(DatedWindow {
        window: UsageWindow {
            start,
            end,
            provider: None,
            bucket_edges,
        },
        dates,
        time_zone: tz
            .iana_name()
            .map_or_else(|| now.strftime("%:z").to_string(), str::to_owned),
    })
}

/// [`dated_window`] now, in the system's time zone.
pub fn dated_window_here(since: Option<&str>, until: Option<&str>) -> Result<DatedWindow, String> {
    dated_window(since, until, Timestamp::now(), &TimeZone::system())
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

/// The last `days` calendar days in `tz`, today included: from midnight to just after `now`, so a
/// call at `now` counts and [`local_days`] splits it into exactly `days`. A calendar that cannot
/// hold it gives that many times 24 hours.
#[must_use]
pub fn last_local_days(days: u32, now: Timestamp, tz: &TimeZone) -> (UnixMillis, UnixMillis) {
    let end = now.as_millisecond() + 1;
    let back = i64::from(days.max(1)) - 1;
    let start = now
        .to_zoned_datetime(tz.clone())
        .checked_sub(back.days())
        .and_then(|day| day.start_of_day())
        .map_or(UnixMillis(end - i64::from(days) * DAY_MILLIS), |midnight| {
            millis(&midnight)
        });
    (start, UnixMillis(end))
}

/// [`last_local_days`] now, in the system's time zone.
#[must_use]
pub fn last_local_days_here(days: u32) -> (UnixMillis, UnixMillis) {
    last_local_days(days, Timestamp::now(), &TimeZone::system())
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
    fn dated_days_are_inclusive_and_default_to_the_pages_thirty() -> Result<(), String> {
        let now = at("2026-12-01T02:00:00Z");
        let mut zones = vec![TimeZone::UTC, TimeZone::fixed(Offset::constant(-8))];
        zones.extend(TimeZone::get("America/New_York"));
        for tz in &zones {
            let dated = dated_window(None, None, now, tz)?;
            let page = local_window(UsageRange::Month, None, now, tz);
            assert_eq!(dated.window, page.window, "{tz:?}");
            assert_eq!(dated.dates.len(), 30);
        }
        let west = &zones[1];
        let dated = dated_window(Some("2026-11-29"), Some("2026-11-30"), now, west)?;
        assert_eq!(dated.dates, ["2026-11-29", "2026-11-30"]);
        assert_eq!(dated.time_zone, "-08:00");
        assert_eq!(
            (dated.window.start.0, dated.window.end.0),
            (
                at("2026-11-29T08:00:00Z").as_millisecond(),
                at("2026-12-01T08:00:00Z").as_millisecond()
            )
        );
        // Today there, and thirty days ending at `until`.
        let only_since = dated_window(Some("2026-11-30"), None, now, west)?;
        assert_eq!(only_since.dates, ["2026-11-30"]);
        let only_until = dated_window(None, Some("2026-03-01"), now, west)?;
        assert_eq!(only_until.dates.len(), 30);
        assert_eq!(
            only_until.dates.first().map(String::as_str),
            Some("2026-01-31")
        );
        Ok(())
    }

    #[test]
    fn a_range_that_cannot_be_read_says_why() {
        let refused = |since: &str, until: &str| {
            let now = at("2026-12-01T12:00:00Z");
            dated_window(Some(since), Some(until), now, &TimeZone::UTC)
                .err()
                .unwrap_or_default()
        };
        assert_eq!(
            refused("2026-11-30", "2026-11-29"),
            "since (2026-11-30) is after until (2026-11-29)"
        );
        assert_eq!(refused("2026-01-01", "2027-01-01"), "");
        assert_eq!(
            refused("2026-01-01", "2027-01-02"),
            "2026-01-01 to 2027-01-02 is 367 days, and the most is 366"
        );
        for bad in [
            "",
            "yesterday",
            "2026-2-3",
            "20260203",
            "2026-02-30",
            "2026-02-03T00:00",
            "２026-02-0",
        ] {
            assert!(refused(bad, "2026-11-29").starts_with("since must be a date"));
            assert!(refused("2026-11-29", bad).starts_with("until must be a date"));
        }
        assert!(!refused("9999-12-31", "9999-12-31").is_empty());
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
    fn the_last_n_days_are_n_days() {
        let mut zones = vec![TimeZone::UTC, TimeZone::fixed(Offset::constant(-8))];
        // Clocks go back on 2026-11-01 and forward on 2026-03-08; Santiago's go forward at
        // midnight, so 2026-09-06 starts at 01:00.
        for name in ["America/New_York", "America/Santiago"] {
            zones.extend(TimeZone::get(name));
        }
        for tz in &zones {
            for now in [
                "2026-12-01T12:34:56.789Z",
                // Midnight, at UTC-8 and at UTC.
                "2026-12-01T08:00:00Z",
                "2026-12-01T00:00:00Z",
                "2026-11-03T04:30:00Z",
                "2026-03-10T23:59:59Z",
                "2026-09-08T12:00:00Z",
            ] {
                for days in [1, 7, 30, 90] {
                    let (start, end) = last_local_days(days, at(now), tz);
                    let (edges, labels) = local_days(start, end, tz);
                    let expected = usize::try_from(days).unwrap_or(0);
                    assert_eq!(labels.len(), expected, "{days} days to {now} in {tz:?}");
                    assert_eq!(edges.len(), expected + 1);
                    assert!(edges.windows(2).all(|pair| pair[0] < pair[1]));
                    assert!(end.0 > at(now).as_millisecond());
                }
            }
        }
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
