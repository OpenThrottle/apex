//! The next fire of a schedule spec.

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, civil};
use ot_domain::{ScheduleSpec, UnixMillis, Weekday};

use crate::ScheduleError;

/// How many days ahead an `atTime` search looks: any weekday set recurs within a week, and one more
/// day absorbs a time that a spring-forward gap pushed past `after`.
const SEARCH_DAYS: u8 = 8;

pub(crate) fn zone(name: &str) -> Result<TimeZone, ScheduleError> {
    TimeZone::get(name).map_err(|_| ScheduleError::BadTimezone(name.to_owned()))
}

pub(crate) fn timestamp(millis: UnixMillis) -> Result<Timestamp, ScheduleError> {
    Timestamp::from_millisecond(millis.0).map_err(|_| ScheduleError::OutOfRange)
}

/// `HH:MM`, exactly, 24-hour.
pub(crate) fn parse_time(text: &str) -> Result<Time, ScheduleError> {
    let bad = || ScheduleError::BadTime(text.to_owned());
    let well_formed = text.len() == 5
        && text.bytes().enumerate().all(|(i, b)| {
            if i == 2 {
                b == b':'
            } else {
                b.is_ascii_digit()
            }
        });
    if !well_formed {
        return Err(bad());
    }
    text.parse::<Time>().map_err(|_| bad())
}

/// `YYYY-MM-DDTHH:MM`, exactly.
pub(crate) fn parse_date_time(text: &str) -> Result<DateTime, ScheduleError> {
    let bad = || ScheduleError::BadDateTime(text.to_owned());
    let well_formed = text.len() == 16
        && text.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            10 => b == b'T',
            13 => b == b':',
            _ => b.is_ascii_digit(),
        });
    if !well_formed {
        return Err(bad());
    }
    text.parse::<DateTime>().map_err(|_| bad())
}

const fn weekday(day: civil::Weekday) -> Weekday {
    match day {
        civil::Weekday::Monday => Weekday::Mon,
        civil::Weekday::Tuesday => Weekday::Tue,
        civil::Weekday::Wednesday => Weekday::Wed,
        civil::Weekday::Thursday => Weekday::Thu,
        civil::Weekday::Friday => Weekday::Fri,
        civil::Weekday::Saturday => Weekday::Sat,
        civil::Weekday::Sunday => Weekday::Sun,
    }
}

/// The instant a civil time means in `tz`: a time in a spring-forward gap is the first instant
/// after the gap (02:30 becomes 03:30), and one in a fall-back overlap is the earlier of its two.
fn instant(tz: &TimeZone, civil: DateTime) -> Result<Timestamp, ScheduleError> {
    tz.to_ambiguous_timestamp(civil)
        .compatible()
        .map_err(|_| ScheduleError::OutOfRange)
}

fn millis(ts: Timestamp) -> UnixMillis {
    UnixMillis(ts.as_millisecond())
}

/// The first fire strictly after `after`, or `None` when there is none (a `once` that has passed).
///
/// `anchor` is only used by intervals, which fire at `anchor + k * every` for `k >= 1` and ignore
/// daylight saving. `atTime` reads its time of day in `tz`; a spring-forward gap fires just after
/// the gap and a fall-back overlap fires once, at the earlier instant. A bad zone, time or date is
/// an error; run [`validate`](crate::validate) at save so a stored spec never reaches one.
pub fn next_fire(
    spec: &ScheduleSpec,
    tz: &str,
    anchor: UnixMillis,
    after: UnixMillis,
) -> Result<Option<UnixMillis>, ScheduleError> {
    let tz = zone(tz)?;
    match spec {
        ScheduleSpec::AtTime { time, weekdays } => {
            let time = parse_time(time)?;
            if weekdays.is_empty() {
                return Err(ScheduleError::NoWeekdays);
            }
            let mut date: Date = tz.to_datetime(timestamp(after)?).date();
            for _ in 0..SEARCH_DAYS {
                if weekdays.contains(&weekday(date.weekday())) {
                    let fire = instant(&tz, DateTime::from_parts(date, time))?;
                    if millis(fire) > after {
                        return Ok(Some(millis(fire)));
                    }
                }
                date = date.tomorrow().map_err(|_| ScheduleError::OutOfRange)?;
            }
            Ok(None)
        }
        ScheduleSpec::Once { at } => {
            let fire = millis(instant(&tz, parse_date_time(at)?)?);
            Ok((fire > after).then_some(fire))
        }
        ScheduleSpec::Interval { every, unit } => {
            let step = i64::from(*every)
                .checked_mul(unit.millis())
                .filter(|step| *step > 0)
                .ok_or(ScheduleError::OutOfRange)?;
            // The first fire is one step after the anchor; later ones are the next multiple.
            let steps = if after < anchor {
                1
            } else {
                (after.0 - anchor.0) / step + 1
            };
            let fire = steps
                .checked_mul(step)
                .and_then(|offset| anchor.0.checked_add(offset))
                .ok_or(ScheduleError::OutOfRange)?;
            Ok(Some(UnixMillis(fire)))
        }
    }
}

/// A chat title for a scheduled run: `<schedule name> · <local date time>`, read in `tz`
/// (`2026-12-03 09:00`).
pub fn run_title(name: &str, tz: &str, at: UnixMillis) -> Result<String, ScheduleError> {
    let local = zone(tz)?.to_datetime(timestamp(at)?);
    Ok(format!("{name} · {}", local.strftime("%Y-%m-%d %H:%M")))
}

/// The branch a scheduled run's new worktree uses: `schedule/<slug of name, 40>/<YYYYMMDD-HHMM>`
/// in the schedule's zone. The runner adds `-2`, `-3`… when the name is taken.
pub fn worktree_branch(name: &str, tz: &str, at: UnixMillis) -> Result<String, ScheduleError> {
    let local = zone(tz)?.to_datetime(timestamp(at)?);
    Ok(format!(
        "schedule/{}/{}",
        slug(name, 40),
        local.strftime("%Y%m%d-%H%M")
    ))
}

/// Lower-case ASCII words joined by `-`, at most `max` characters; `schedule` when nothing is left.
fn slug(text: &str, max: usize) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(max);
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "schedule".to_owned()
    } else {
        out.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use ot_domain::IntervalUnit;

    use super::*;

    type Test = Result<(), Box<dyn std::error::Error>>;

    /// Unix millis of an RFC 3339 instant.
    fn at(text: &str) -> Result<UnixMillis, jiff::Error> {
        Ok(UnixMillis(text.parse::<Timestamp>()?.as_millisecond()))
    }

    fn daily(time: &str, weekdays: &[Weekday]) -> ScheduleSpec {
        ScheduleSpec::AtTime {
            time: time.to_owned(),
            weekdays: weekdays.to_vec(),
        }
    }

    fn fire(
        spec: &ScheduleSpec,
        tz: &str,
        after: &str,
    ) -> Result<Option<UnixMillis>, Box<dyn std::error::Error>> {
        Ok(next_fire(spec, tz, UnixMillis(0), at(after)?)?)
    }

    #[test]
    fn weekdays_only_skips_the_weekend() -> Test {
        let spec = daily("09:00", &Weekday::WEEKDAYS);
        // Friday 2026-12-04 10:00 UTC, after the day's 09:00: the next is Monday.
        assert_eq!(
            fire(&spec, "UTC", "2026-12-04T10:00:00Z")?,
            Some(at("2026-12-07T09:00:00Z")?)
        );
        // Before the day's time, it is the same day.
        assert_eq!(
            fire(&spec, "UTC", "2026-12-04T08:00:00Z")?,
            Some(at("2026-12-04T09:00:00Z")?)
        );
        // Strictly after: exactly at the fire moves on.
        assert_eq!(
            fire(&spec, "UTC", "2026-12-04T09:00:00Z")?,
            Some(at("2026-12-07T09:00:00Z")?)
        );
        Ok(())
    }

    #[test]
    fn a_time_is_read_in_the_schedules_zone() -> Test {
        let spec = daily("09:00", Weekday::ALL);
        // 09:00 in Los Angeles in December is 17:00 UTC.
        assert_eq!(
            fire(&spec, "America/Los_Angeles", "2026-12-01T00:00:00Z")?,
            Some(at("2026-12-01T17:00:00Z")?)
        );
        Ok(())
    }

    #[test]
    fn a_spring_forward_gap_fires_just_after_the_gap() -> Test {
        // 2026-03-08: New York jumps 02:00 EST to 03:00 EDT, so 02:30 does not exist.
        let spec = daily("02:30", Weekday::ALL);
        assert_eq!(
            fire(&spec, "America/New_York", "2026-03-08T00:00:00Z")?,
            // 03:30 EDT.
            Some(at("2026-03-08T07:30:00Z")?)
        );
        Ok(())
    }

    #[test]
    fn a_fall_back_overlap_fires_once() -> Test {
        // 2026-11-01: New York repeats 01:00-02:00 (EDT, then EST). 01:30 happens twice.
        let spec = daily("01:30", Weekday::ALL);
        let first = fire(&spec, "America/New_York", "2026-11-01T00:00:00Z")?;
        assert_eq!(first, Some(at("2026-11-01T05:30:00Z")?)); // 01:30 EDT, the earlier one
        // After that fire the repeated 01:30 EST (06:30Z) must not fire: the next is tomorrow's.
        assert_eq!(
            fire(&spec, "America/New_York", "2026-11-01T05:30:00Z")?,
            Some(at("2026-11-02T06:30:00Z")?)
        );
        Ok(())
    }

    #[test]
    fn once_fires_only_while_it_is_ahead() -> Test {
        let spec = ScheduleSpec::Once {
            at: "2026-12-03T14:00".to_owned(),
        };
        assert_eq!(
            fire(&spec, "UTC", "2026-12-01T00:00:00Z")?,
            Some(at("2026-12-03T14:00:00Z")?)
        );
        assert_eq!(fire(&spec, "UTC", "2026-12-03T14:00:00Z")?, None);
        assert_eq!(fire(&spec, "UTC", "2026-12-04T00:00:00Z")?, None);
        Ok(())
    }

    #[test]
    fn an_interval_counts_from_its_anchor() -> Test {
        let spec = ScheduleSpec::Interval {
            every: 30,
            unit: IntervalUnit::Minutes,
        };
        let anchor = at("2026-12-01T10:07:00Z")?;
        let next = |after: &str| -> Result<Option<UnixMillis>, Box<dyn std::error::Error>> {
            Ok(next_fire(&spec, "UTC", anchor, at(after)?)?)
        };
        assert_eq!(
            next("2026-12-01T10:00:00Z")?,
            Some(at("2026-12-01T10:37:00Z")?)
        );
        assert_eq!(
            next("2026-12-01T10:07:00Z")?,
            Some(at("2026-12-01T10:37:00Z")?)
        );
        assert_eq!(
            next("2026-12-01T10:37:00Z")?,
            Some(at("2026-12-01T11:07:00Z")?)
        );
        assert_eq!(
            next("2026-12-01T11:00:00Z")?,
            Some(at("2026-12-01T11:07:00Z")?)
        );
        // Days of waiting later, still on the grid.
        assert_eq!(
            next("2026-12-05T10:08:00Z")?,
            Some(at("2026-12-05T10:37:00Z")?)
        );
        Ok(())
    }

    #[test]
    fn a_bad_timezone_is_an_error() -> Test {
        let spec = daily("09:00", Weekday::ALL);
        assert_eq!(
            next_fire(&spec, "Mars/Olympus", UnixMillis(0), UnixMillis(0)),
            Err(ScheduleError::BadTimezone("Mars/Olympus".to_owned()))
        );
        Ok(())
    }

    #[test]
    fn titles_and_branches_use_the_local_time() -> Test {
        let when = at("2026-12-03T17:05:00Z")?;
        assert_eq!(
            run_title("Daily triage", "America/Los_Angeles", when)?,
            "Daily triage · 2026-12-03 09:05"
        );
        assert_eq!(
            worktree_branch("Daily triage!", "America/Los_Angeles", when)?,
            "schedule/daily-triage/20261203-0905"
        );
        assert_eq!(slug("???", 40), "schedule");
        Ok(())
    }
}
