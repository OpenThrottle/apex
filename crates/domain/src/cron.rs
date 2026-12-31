//! A 5-field cron expression read into the sets of values it allows (plan 9be2c046, the `cron`
//! schedule kind). Pure data: finding the next fire is `ot-automation`'s, describing is
//! [`describe`](crate::describe)'s.
//!
//! Fields are `minute hour day-of-month month day-of-week`. Each is a comma list of `*`, a value,
//! a range `a-b`, and optionally a step (`*/15`, `10-40/10`, `5/20`). Months and weekdays also take
//! three-letter English names; weekday `0` and `7` are both Sunday. As in Vixie cron, when both
//! day-of-month and day-of-week are restricted (do not start with `*`) a day matches if either
//! does. Seconds, `@daily`-style macros, `?`, `L`, `W` and `#` are not supported.

/// Why an expression is not a usable cron schedule.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CronError {
    #[error("a cron expression has 5 fields (minute hour day-of-month month day-of-week), not {0}")]
    FieldCount(usize),
    #[error("{text:?} is not valid in the {field} field")]
    BadField { field: &'static str, text: String },
    #[error("a schedule cannot fire every minute: pick the minutes, such as */5 or 0,30")]
    EveryMinute,
}

/// The values a cron expression allows, one bit per value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CronFields {
    /// Bit `n` is minute `n` (0 to 59).
    pub minutes: u64,
    /// Bit `n` is hour `n` (0 to 23).
    pub hours: u32,
    /// Bit `n` is day of the month `n` (1 to 31).
    pub days: u32,
    /// Bit `n` is month `n` (1 to 12).
    pub months: u16,
    /// Bit `n` is weekday `n`, Sunday 0 (0 to 6).
    pub weekdays: u8,
    /// The day-of-month field is not `*`.
    pub days_restricted: bool,
    /// The day-of-week field is not `*`.
    pub weekdays_restricted: bool,
}

const MONTH_NAMES: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const DAY_NAMES: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

struct Field {
    name: &'static str,
    min: u32,
    max: u32,
    names: &'static [&'static str],
    /// The value the first name stands for.
    names_from: u32,
}

impl Field {
    fn bad(&self, text: &str) -> CronError {
        CronError::BadField {
            field: self.name,
            text: text.to_owned(),
        }
    }

    fn value(&self, text: &str) -> Option<u32> {
        if let Some(i) = self.names.iter().position(|n| n.eq_ignore_ascii_case(text)) {
            return u32::try_from(i).ok().map(|i| i + self.names_from);
        }
        (!text.is_empty() && text.len() <= 2 && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse().ok())
            .flatten()
            .filter(|v| (self.min..=self.max).contains(v))
    }

    /// The bits of one field, as a mask over `min..=max`.
    fn parse(&self, text: &str) -> Result<u64, CronError> {
        let mut mask = 0u64;
        for item in text.split(',') {
            let (range, step) = match item.split_once('/') {
                Some((range, step)) => {
                    let step = (!step.is_empty() && step.len() <= 2)
                        .then(|| step.parse::<u32>().ok())
                        .flatten()
                        .filter(|s| *s >= 1)
                        .ok_or_else(|| self.bad(text))?;
                    (range, step)
                }
                None => (item, 1),
            };
            let (from, to) = if range == "*" {
                (self.min, self.max)
            } else if let Some((from, to)) = range.split_once('-') {
                let from = self.value(from).ok_or_else(|| self.bad(text))?;
                let mut to = self.value(to).ok_or_else(|| self.bad(text))?;
                // `FRI-SUN`: Sunday closes a week as 7.
                if self.max == 7 && to == 0 && from > 0 {
                    to = 7;
                }
                if from > to {
                    return Err(self.bad(text));
                }
                (from, to)
            } else {
                let from = self.value(range).ok_or_else(|| self.bad(text))?;
                // `5/20` runs from 5 to the end; a bare value is itself.
                (from, if item.contains('/') { self.max } else { from })
            };
            let mut value = from;
            while value <= to {
                mask |= 1 << value;
                value += step;
            }
        }
        Ok(mask)
    }
}

impl CronFields {
    /// Read `expression`. Refuses what is not 5 well-formed fields, and a minutes field that
    /// allows every minute (v1's rule: a schedule is not a loop).
    pub fn parse(expression: &str) -> Result<Self, CronError> {
        let parts: Vec<&str> = expression.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = parts.as_slice() else {
            return Err(CronError::FieldCount(parts.len()));
        };
        let field = |name, min, max, names, names_from| Field {
            name,
            min,
            max,
            names,
            names_from,
        };
        let minutes = field("minute", 0, 59, &[], 0).parse(minute)?;
        if minutes.count_ones() == 60 {
            return Err(CronError::EveryMinute);
        }
        let hours = field("hour", 0, 23, &[], 0).parse(hour)?;
        let days = field("day-of-month", 1, 31, &[], 1).parse(day)?;
        let months = field("month", 1, 12, &MONTH_NAMES, 1).parse(month)?;
        let mut weekdays = field("day-of-week", 0, 7, &DAY_NAMES, 0).parse(weekday)?;
        // Sunday is 0 and 7.
        if weekdays & (1 << 7) != 0 {
            weekdays |= 1;
        }
        // Each mask fits its integer: a field's own range bounds its bits.
        Ok(Self {
            minutes,
            hours: u32::try_from(hours).unwrap_or(u32::MAX),
            days: u32::try_from(days).unwrap_or(u32::MAX),
            months: u16::try_from(months).unwrap_or(u16::MAX),
            weekdays: u8::try_from(weekdays & 0x7f).unwrap_or(u8::MAX),
            days_restricted: !day.starts_with('*'),
            weekdays_restricted: !weekday.starts_with('*'),
        })
    }

    /// Whether the calendar day `month`/`day`, which falls on `weekday` (Sunday 0), is allowed.
    #[must_use]
    pub const fn allows_day(&self, month: u8, day: u8, weekday: u8) -> bool {
        if self.months & (1 << month) == 0 {
            return false;
        }
        let in_month = self.days & (1 << day) != 0;
        let in_week = self.weekdays & (1 << weekday) != 0;
        if self.days_restricted && self.weekdays_restricted {
            in_month || in_week
        } else {
            in_month && in_week
        }
    }

    /// The allowed minutes, ascending.
    #[must_use]
    pub fn minute_list(&self) -> Vec<u32> {
        (0..60).filter(|m| self.minutes & (1 << m) != 0).collect()
    }

    /// The allowed hours, ascending.
    #[must_use]
    pub fn hour_list(&self) -> Vec<u32> {
        (0..24).filter(|h| self.hours & (1 << h) != 0).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<CronFields, CronError> {
        CronFields::parse(text)
    }

    #[test]
    fn reads_values_ranges_lists_and_steps() -> Result<(), CronError> {
        let f = parse("0,30 9-17/4 1,15 jan,JUN-aug mon-fri")?;
        assert_eq!(f.minute_list(), vec![0, 30]);
        assert_eq!(f.hour_list(), vec![9, 13, 17]);
        assert_eq!(f.days, (1 << 1) | (1 << 15));
        assert_eq!(f.months, (1 << 1) | (1 << 6) | (1 << 7) | (1 << 8));
        assert_eq!(f.weekdays, 0b0111110);
        assert!(f.days_restricted && f.weekdays_restricted);
        assert_eq!(parse("*/20 * * * *")?.minute_list(), vec![0, 20, 40]);
        assert_eq!(parse("5/20 * * * *")?.minute_list(), vec![5, 25, 45]);
        assert_eq!(parse("0 0 * * 7")?.weekdays, 1);
        assert_eq!(parse("0 0 * * fri-sun")?.weekdays, 0b1100001);
        assert!(!parse("0 0 */2 * *")?.days_restricted);
        Ok(())
    }

    #[test]
    fn refuses_what_is_not_a_schedule() {
        assert_eq!(parse("* * * * *"), Err(CronError::EveryMinute));
        assert_eq!(parse("*/1 9 * * *"), Err(CronError::EveryMinute));
        assert_eq!(parse("0-59 * * * *"), Err(CronError::EveryMinute));
        assert_eq!(parse("0 9 * *"), Err(CronError::FieldCount(4)));
        assert_eq!(parse("0 0 9 * * *"), Err(CronError::FieldCount(6)));
        assert_eq!(parse("@daily"), Err(CronError::FieldCount(1)));
        for bad in [
            "60 * * * *",
            "0 24 * * *",
            "0 0 0 * *",
            "0 0 32 * *",
            "0 0 * 13 *",
            "0 0 * * 8",
            "0 0 * * foo",
            "5-1 * * * *",
            "*/0 * * * *",
            "0, * * * *",
            "0 0 L * *",
            "0 0 ? * *",
            "0 0 * * 1#2",
            "-1 * * * *",
        ] {
            assert!(
                matches!(parse(bad), Err(CronError::BadField { .. })),
                "{bad:?}: {:?}",
                parse(bad)
            );
        }
    }

    #[test]
    fn a_day_matches_by_month_and_then_either_day_field() -> Result<(), CronError> {
        // Both restricted: the 13th, or any Friday.
        let both = parse("0 0 13 * fri")?;
        assert!(both.allows_day(2, 13, 3)); // Wednesday the 13th
        assert!(both.allows_day(2, 6, 5)); // Friday the 6th
        assert!(!both.allows_day(2, 7, 6));
        // One restricted: that one alone.
        let monthly = parse("0 0 1 * *")?;
        assert!(monthly.allows_day(5, 1, 4));
        assert!(!monthly.allows_day(5, 2, 5));
        let june = parse("0 0 * 6 *")?;
        assert!(june.allows_day(6, 30, 2));
        assert!(!june.allows_day(7, 1, 3));
        Ok(())
    }
}
