//! The next fire of an automation spec.

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, civil};
use ot_domain::{AutomationSpec, CronFields, UnixMillis, Weekday};

use crate::AutomationError;

/// How many days ahead an `atTime` search looks: any weekday set recurs within a week, and one more
/// day absorbs a time that a spring-forward gap pushed past `after`.
const SEARCH_DAYS: u8 = 8;

pub(crate) fn zone(name: &str) -> Result<TimeZone, AutomationError> {
    TimeZone::get(name).map_err(|_| AutomationError::BadTimezone(name.to_owned()))
}

pub(crate) fn timestamp(millis: UnixMillis) -> Result<Timestamp, AutomationError> {
    Timestamp::from_millisecond(millis.0).map_err(|_| AutomationError::OutOfRange)
}

/// `HH:MM`, exactly, 24-hour.
pub(crate) fn parse_time(text: &str) -> Result<Time, AutomationError> {
    let bad = || AutomationError::BadTime(text.to_owned());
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
pub(crate) fn parse_date_time(text: &str) -> Result<DateTime, AutomationError> {
    let bad = || AutomationError::BadDateTime(text.to_owned());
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
fn instant(tz: &TimeZone, civil: DateTime) -> Result<Timestamp, AutomationError> {
    tz.to_ambiguous_timestamp(civil)
        .compatible()
        .map_err(|_| AutomationError::OutOfRange)
}

fn millis(ts: Timestamp) -> UnixMillis {
    UnixMillis(ts.as_millisecond())
}

/// How many days ahead a cron search looks: eight years, enough for a leap-day-only pattern
/// (`0 0 29 2 *`) and bounded for one that names a date that never exists (`0 0 30 2 *`).
const CRON_SEARCH_DAYS: u32 = 8 * 366;

/// The first fire of `expression` strictly after `after`, read in `tz`, or `None` if it never fires.
///
/// The expression is matched against civil (wall-clock) times, day by day, and each match is
/// placed in time as [`instant`] does, so the daylight-saving rules are `atTime`'s: a match in a
/// spring-forward gap fires just after the gap, and one in a fall-back overlap fires once, at the
/// earlier instant (the repeated hour does not fire again).
fn cron_next(
    tz: &TimeZone,
    expression: &str,
    after: UnixMillis,
) -> Result<Option<UnixMillis>, AutomationError> {
    let fields = CronFields::parse(expression).map_err(AutomationError::BadCron)?;
    let minutes = fields.minute_list();
    let hours = fields.hour_list();
    // Start a day back: a match in a gap is pushed forward, so one from the day before can still
    // be ahead of `after`.
    let mut date: Date = tz
        .to_datetime(timestamp(after)?)
        .date()
        .yesterday()
        .map_err(|_| AutomationError::OutOfRange)?;
    let narrow = |n: i8| u8::try_from(n).map_err(|_| AutomationError::OutOfRange);
    let mut best: Option<UnixMillis> = None;
    for _ in 0..CRON_SEARCH_DAYS {
        if fields.allows_day(
            narrow(date.month())?,
            narrow(date.day())?,
            narrow(date.weekday().to_sunday_zero_offset())?,
        ) {
            for hour in &hours {
                for minute in &minutes {
                    let time = Time::new(
                        i8::try_from(*hour).map_err(|_| AutomationError::OutOfRange)?,
                        i8::try_from(*minute).map_err(|_| AutomationError::OutOfRange)?,
                        0,
                        0,
                    )
                    .map_err(|_| AutomationError::OutOfRange)?;
                    let fire = millis(instant(tz, DateTime::from_parts(date, time))?);
                    if fire > after && best.is_none_or(|b| fire < b) {
                        best = Some(fire);
                    }
                }
            }
        }
        date = date.tomorrow().map_err(|_| AutomationError::OutOfRange)?;
        // A gap pushes a match later, never earlier, so once a day has a fire the next day's
        // matches (a day after it at the earliest) cannot beat it, except by a gap spilling over
        // midnight. One more day settles that.
        if let Some(found) = best {
            let local_day = tz.to_datetime(timestamp(found)?).date();
            if date
                > local_day
                    .tomorrow()
                    .map_err(|_| AutomationError::OutOfRange)?
            {
                return Ok(best);
            }
        }
    }
    Ok(best)
}

/// The first fire strictly after `after`, or `None` when there is none (a `once` that has passed,
/// or a webhook, which no clock fires).
///
/// `anchor` is only used by intervals, which fire at `anchor + k * every` for `k >= 1` and ignore
/// daylight saving. `atTime` reads its time of day in `tz`; a spring-forward gap fires just after
/// the gap and a fall-back overlap fires once, at the earlier instant. A bad zone, time or date is
/// an error; run [`validate`](crate::validate) at save so a stored spec never reaches one.
pub fn next_fire(
    spec: &AutomationSpec,
    tz: &str,
    anchor: UnixMillis,
    after: UnixMillis,
) -> Result<Option<UnixMillis>, AutomationError> {
    let tz = zone(tz)?;
    match spec {
        AutomationSpec::AtTime { time, weekdays } => {
            let time = parse_time(time)?;
            if weekdays.is_empty() {
                return Err(AutomationError::NoWeekdays);
            }
            let mut date: Date = tz.to_datetime(timestamp(after)?).date();
            for _ in 0..SEARCH_DAYS {
                if weekdays.contains(&weekday(date.weekday())) {
                    let fire = instant(&tz, DateTime::from_parts(date, time))?;
                    if millis(fire) > after {
                        return Ok(Some(millis(fire)));
                    }
                }
                date = date.tomorrow().map_err(|_| AutomationError::OutOfRange)?;
            }
            Ok(None)
        }
        AutomationSpec::Once { at } => {
            let fire = millis(instant(&tz, parse_date_time(at)?)?);
            Ok((fire > after).then_some(fire))
        }
        AutomationSpec::Interval { every, unit } => {
            let step = i64::from(*every)
                .checked_mul(unit.millis())
                .filter(|step| *step > 0)
                .ok_or(AutomationError::OutOfRange)?;
            // The first fire is one step after the anchor; later ones are the next multiple.
            let steps = if after < anchor {
                1
            } else {
                (after.0 - anchor.0) / step + 1
            };
            let fire = steps
                .checked_mul(step)
                .and_then(|offset| anchor.0.checked_add(offset))
                .ok_or(AutomationError::OutOfRange)?;
            Ok(Some(UnixMillis(fire)))
        }
        AutomationSpec::Cron { expression } => cron_next(&tz, expression, after),
        // No clock: a delivery, an issue or a pull request starts it, so it never has a next fire.
        AutomationSpec::Webhook
        | AutomationSpec::IssueOpened { .. }
        | AutomationSpec::PullRequestOpened { .. } => Ok(None),
    }
}

/// A chat title for an automation run: `<automation name> · <local date time>`, read in `tz`
/// (`2026-12-03 09:00`).
pub fn run_title(name: &str, tz: &str, at: UnixMillis) -> Result<String, AutomationError> {
    let local = zone(tz)?.to_datetime(timestamp(at)?);
    Ok(format!("{name} · {}", local.strftime("%Y-%m-%d %H:%M")))
}

/// The prefix of every automation run's worktree branch.
pub const WORKTREE_BRANCH_PREFIX: &str = "automation/";

/// Every prefix such a branch may have: the one new ones get, and `schedule/` from before
/// automations had their name (plan 73054dd5). `ot-store`'s `checkout_usage` spells them out in SQL.
pub const WORKTREE_BRANCH_PREFIXES: [&str; 2] = [WORKTREE_BRANCH_PREFIX, "schedule/"];

/// Whether `branch` is one an automation run's worktree was made on, under either name.
#[must_use]
pub fn is_worktree_branch(branch: &str) -> bool {
    WORKTREE_BRANCH_PREFIXES
        .iter()
        .any(|prefix| branch.starts_with(prefix))
}

/// The branch an automation run's new worktree uses: `automation/<slug of name, 40>/<YYYYMMDD-HHMM>`
/// in the automation's zone. The runner adds `-2`, `-3`… when the name is taken.
pub fn worktree_branch(name: &str, tz: &str, at: UnixMillis) -> Result<String, AutomationError> {
    let local = zone(tz)?.to_datetime(timestamp(at)?);
    Ok(format!(
        "{WORKTREE_BRANCH_PREFIX}{}/{}",
        slug(name, 40),
        local.strftime("%Y%m%d-%H%M")
    ))
}

/// Lower-case ASCII words joined by `-`, at most `max` characters; `automation` when nothing is left.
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
        "automation".to_owned()
    } else {
        out.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use ot_domain::IntervalUnit;

    use super::*;

    type Test = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_webhook_never_has_a_next_fire() -> Test {
        let now = at("2026-12-01T12:00:00Z")?;
        assert_eq!(next_fire(&AutomationSpec::Webhook, "UTC", now, now)?, None);
        crate::validate(&AutomationSpec::Webhook, "UTC", now)?;
        Ok(())
    }

    /// Unix millis of an RFC 3339 instant.
    fn at(text: &str) -> Result<UnixMillis, jiff::Error> {
        Ok(UnixMillis(text.parse::<Timestamp>()?.as_millisecond()))
    }

    fn daily(time: &str, weekdays: &[Weekday]) -> AutomationSpec {
        AutomationSpec::AtTime {
            time: time.to_owned(),
            weekdays: weekdays.to_vec(),
        }
    }

    fn fire(
        spec: &AutomationSpec,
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
    fn a_time_is_read_in_the_automations_zone() -> Test {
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
        let spec = AutomationSpec::Once {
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
        let spec = AutomationSpec::Interval {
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

    fn cron(expression: &str) -> AutomationSpec {
        AutomationSpec::Cron {
            expression: expression.to_owned(),
        }
    }

    /// Every fire from `after` on, as RFC 3339 instants, `count` of them.
    fn fires(
        expression: &str,
        tz: &str,
        after: &str,
        count: usize,
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let spec = cron(expression);
        let mut out = Vec::new();
        let mut after = at(after)?;
        while out.len() < count {
            let Some(next) = next_fire(&spec, tz, UnixMillis(0), after)? else {
                break;
            };
            out.push(Timestamp::from_millisecond(next.0)?.to_string());
            after = next;
        }
        Ok(out)
    }

    #[test]
    fn cron_fires_on_its_calendar_in_the_zone() -> Test {
        // Weekdays 09:30 in London (GMT in winter, BST from 2026-03-29).
        assert_eq!(
            fires("30 9 * * 1-5", "Europe/London", "2026-03-26T12:00:00Z", 4)?,
            [
                "2026-03-27T09:30:00Z", // Friday, GMT
                "2026-03-30T08:30:00Z", // Monday, BST
                "2026-03-31T08:30:00Z",
                "2026-04-01T08:30:00Z",
            ]
        );
        // Strictly after: exactly at a fire moves on.
        assert_eq!(
            fires("0 9 * * *", "UTC", "2026-12-02T09:00:00Z", 1)?,
            ["2026-12-03T09:00:00Z"]
        );
        // A step and a list.
        assert_eq!(
            fires("*/20 8,9 * * *", "UTC", "2026-12-02T08:30:00Z", 4)?,
            [
                "2026-12-02T08:40:00Z",
                "2026-12-02T09:00:00Z",
                "2026-12-02T09:20:00Z",
                "2026-12-02T09:40:00Z",
            ]
        );
        // Day of month OR day of week when both are named: the 13th, or a Friday.
        assert_eq!(
            fires("0 0 13 * fri", "UTC", "2026-12-01T00:00:00Z", 3)?,
            [
                "2026-12-04T00:00:00Z",
                "2026-12-11T00:00:00Z",
                "2026-12-13T00:00:00Z",
            ]
        );
        // Month names, and a leap day eight years out is still found.
        assert_eq!(
            fires("0 0 29 feb *", "UTC", "2026-12-01T00:00:00Z", 1)?,
            ["2028-02-29T00:00:00Z"]
        );
        // A date that never exists never fires.
        assert_eq!(
            fire(&cron("0 0 30 2 *"), "UTC", "2026-01-01T00:00:00Z")?,
            None
        );
        Ok(())
    }

    #[test]
    fn a_cron_spring_forward_gap_fires_just_after_the_gap() -> Test {
        // 2026-03-08: Los Angeles jumps 02:00 PST to 03:00 PDT, so 02:30 does not exist and, as
        // for `atTime`, fires after the gap (03:30 PDT).
        assert_eq!(
            fires(
                "30 2 * * *",
                "America/Los_Angeles",
                "2026-03-07T00:00:00Z",
                3
            )?,
            [
                "2026-03-07T10:30:00Z", // 02:30 PST the day before
                "2026-03-08T10:30:00Z", // 03:30 PDT
                "2026-03-09T09:30:00Z", // 02:30 PDT
            ]
        );
        // 02:00 sharp lands exactly on the end of the gap.
        assert_eq!(
            fires(
                "0 2 * * *",
                "America/Los_Angeles",
                "2026-03-08T00:00:00Z",
                2
            )?,
            ["2026-03-08T10:00:00Z", "2026-03-09T09:00:00Z"]
        );
        // Matches inside and just after the gap collapse to one fire each, in order, no repeats.
        assert_eq!(
            fires(
                "*/30 * * * *",
                "America/Los_Angeles",
                "2026-03-08T09:00:00Z",
                5
            )?,
            [
                "2026-03-08T09:30:00Z", // 01:30 PST
                "2026-03-08T10:00:00Z", // 02:00 -> 03:00 PDT
                "2026-03-08T10:30:00Z", // 02:30 -> 03:30 PDT
                "2026-03-08T11:00:00Z", // 04:00 PDT
                "2026-03-08T11:30:00Z",
            ]
        );
        // A restart between 03:00 and 03:30 still finds the 02:30 fire that is pushed to 03:30.
        assert_eq!(
            fires(
                "30 2 * * *",
                "America/Los_Angeles",
                "2026-03-08T10:10:00Z",
                1
            )?,
            ["2026-03-08T10:30:00Z"]
        );
        Ok(())
    }

    #[test]
    fn a_cron_fall_back_overlap_fires_once() -> Test {
        // 2026-11-01: Los Angeles repeats 01:00-02:00 (PDT, then PST). 01:30 happens twice.
        assert_eq!(
            fires(
                "30 1 * * *",
                "America/Los_Angeles",
                "2026-11-01T00:00:00Z",
                3
            )?,
            [
                "2026-11-01T08:30:00Z", // 01:30 PDT, the earlier one
                "2026-11-02T09:30:00Z", // not 09:30Z on the 1st
                "2026-11-03T09:30:00Z",
            ]
        );
        // Every half hour: the repeated hour (09:00Z and 09:30Z) does not fire a second time.
        assert_eq!(
            fires(
                "*/30 * * * *",
                "America/Los_Angeles",
                "2026-11-01T07:45:00Z",
                4
            )?,
            [
                "2026-11-01T08:00:00Z", // 01:00 PDT
                "2026-11-01T08:30:00Z", // 01:30 PDT
                "2026-11-01T10:00:00Z", // 02:00 PST
                "2026-11-01T10:30:00Z",
            ]
        );
        // After the overlap's first 01:30 fires, the next is not the second 01:30.
        assert_eq!(
            fire(
                &cron("30 1 * * *"),
                "America/Los_Angeles",
                "2026-11-01T08:30:00Z"
            )?,
            Some(at("2026-11-02T09:30:00Z")?)
        );
        Ok(())
    }

    #[test]
    fn a_bad_cron_is_an_error() {
        assert_eq!(
            next_fire(&cron("* * * * *"), "UTC", UnixMillis(0), UnixMillis(0)),
            Err(AutomationError::BadCron(ot_domain::CronError::EveryMinute))
        );
    }

    #[test]
    fn a_bad_timezone_is_an_error() -> Test {
        let spec = daily("09:00", Weekday::ALL);
        assert_eq!(
            next_fire(&spec, "Mars/Olympus", UnixMillis(0), UnixMillis(0)),
            Err(AutomationError::BadTimezone("Mars/Olympus".to_owned()))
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
            "automation/daily-triage/20261203-0905"
        );
        assert_eq!(slug("???", 40), "automation");
        assert!(is_worktree_branch("automation/daily-triage/20261203-0905"));
        assert!(is_worktree_branch("schedule/daily-triage/20261203-0905"));
        assert!(!is_worktree_branch("ot/schedule/daily-triage"));
        Ok(())
    }
}
