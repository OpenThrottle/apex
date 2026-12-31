//! The pure rules of the scheduled-job import (plan 9be2c046, D14): how a v1 cron pattern maps onto
//! apex's schedule kinds, and how v1's run statuses and triggers map onto D11's.
//!
//! | v1 cron | becomes |
//! | --- | --- |
//! | `M H * * *` | `atTime` at `H:M`, every day |
//! | `M H * * <days>` | `atTime` on those weekdays (`1-5`, `1,3,5`, `MON-FRI`, `0`/`7` = Sunday) |
//! | `*/N * * * *`, N a divisor of 60 in 5..=60 | `interval` of N minutes |
//! | `0 */N * * *`, N a divisor of 24 | `interval` of N hours |
//! | any other valid pattern (lists, ranges, a day of the month, a month) | a `cron` spec |
//! | not a valid apex cron (every minute, bad field, never fires, seconds) | a placeholder spec, the original cron kept in `imported_cron` |
//!
//! A 6-field pattern is read when its seconds field is exactly `0`.

use std::collections::BTreeSet;

use ot_store::domain::{
    AutomationRunStatus, AutomationRunTrigger, AutomationSpec, IntervalUnit, UnixMillis,
    WebhookCondition, WebhookConfig, WebhookKeyPath, WebhookOperator, WebhookPreset, WebhookSource,
    Weekday,
};

use crate::v1::{ScheduledJob, WebhookTrigger};

/// What a v1 webhook trigger became.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MappedWebhook {
    pub config: WebhookConfig,
    /// Filters apex has no operator for (not equals, prefix, a list of values, not exists).
    pub dropped_filters: usize,
    /// The `custom` preset has no counterpart: it imports as `generic`.
    pub custom_preset: bool,
}

/// Map a v1 trigger's settings (never its token or secret) onto a [`WebhookConfig`].
pub(crate) fn map_webhook(trigger: &WebhookTrigger) -> MappedWebhook {
    let defaults = WebhookConfig::default();
    let source_of = |path: &str| match path.strip_prefix("header:") {
        Some(name) => (WebhookSource::Header, name.trim().to_owned()),
        None => (WebhookSource::Body, path.trim().to_owned()),
    };
    let mut conditions = Vec::new();
    let mut dropped = 0usize;
    let filters: Vec<serde_json::Value> =
        serde_json::from_str(&trigger.filters).unwrap_or_default();
    for filter in &filters {
        let path = filter["path"].as_str().unwrap_or("");
        let value = &filter["value"];
        let single = value.as_str().map(str::to_owned).or_else(|| {
            match value.as_array().map(Vec::as_slice) {
                Some([only]) => only.as_str().map(str::to_owned),
                _ => None,
            }
        });
        let (operator, value) = match (filter["op"].as_str(), single) {
            (Some("equals" | "in"), Some(value)) => (WebhookOperator::Equals, Some(value)),
            (Some("exists"), _) => (WebhookOperator::Exists, None),
            _ => {
                dropped += 1;
                continue;
            }
        };
        let (source, path) = source_of(path);
        if path.is_empty() || conditions.len() >= ot_store::domain::WEBHOOK_MAX_CONDITIONS {
            dropped += 1;
            continue;
        }
        conditions.push(WebhookCondition {
            source,
            path,
            operator,
            value,
        });
    }
    let dedupe_key = trigger
        .delivery_id_header
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| WebhookKeyPath {
            source: WebhookSource::Header,
            path: name.to_owned(),
        });
    let config = WebhookConfig {
        preset: if trigger.signature_preset == "github" {
            WebhookPreset::Github
        } else {
            WebhookPreset::Generic
        },
        timestamp_tolerance_secs: u32::try_from(trigger.timestamp_tolerance_seconds.max(1))
            .unwrap_or(defaults.timestamp_tolerance_secs),
        conditions,
        dedupe_key,
        coalesce_window_secs: u32::try_from((trigger.coalesce_window_ms.max(0) + 999) / 1000)
            .unwrap_or(0),
        rate_per_minute: u32::try_from(trigger.rate_limit_per_minute.max(1))
            .unwrap_or(defaults.rate_per_minute),
        rate_per_hour: defaults.rate_per_hour,
    };
    MappedWebhook {
        config,
        dropped_filters: dropped,
        custom_preset: trigger.signature_preset == "custom",
    }
}

/// What a job's schedule became.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mapped {
    pub spec: AutomationSpec,
    /// Set when the spec is only a placeholder: what v1 had, in words or as the cron pattern.
    pub imported: Option<String>,
}

/// The spec every unmappable schedule imports with (the automation is disabled, so it never fires).
fn placeholder() -> AutomationSpec {
    AutomationSpec::Interval {
        every: 1,
        unit: IntervalUnit::Days,
    }
}

fn fallback(imported: String) -> Mapped {
    Mapped {
        spec: placeholder(),
        imported: Some(imported),
    }
}

/// Map a job's schedule (cron, interval or once) to a spec.
pub(crate) fn map_job(job: &ScheduledJob) -> Mapped {
    match job.schedule_kind.as_str() {
        "interval" => match job.interval_ms {
            Some(ms) => interval_from_ms(ms)
                .map(|spec| Mapped {
                    spec,
                    imported: None,
                })
                .unwrap_or_else(|| fallback(format!("every {ms} ms"))),
            None => fallback("interval (no length recorded)".to_owned()),
        },
        "once" => fallback(match job.run_at {
            Some(at) => format!("once, at {at} (Unix ms)"),
            None => "once".to_owned(),
        }),
        _ => {
            let cron = job.cron_pattern.as_deref().unwrap_or("").trim();
            match parse_cron(cron).or_else(|| cron_spec(cron)) {
                Some(spec) => Mapped {
                    spec,
                    imported: None,
                },
                None => fallback(cron.to_owned()),
            }
        }
    }
}

/// An interval in whole minutes, hours or days within apex's bounds (5 minutes to 7 days).
fn interval_from_ms(ms: i64) -> Option<AutomationSpec> {
    if ms <= 0 || ms % 60_000 != 0 {
        return None;
    }
    let minutes = ms / 60_000;
    if !(5..=7 * 24 * 60).contains(&minutes) {
        return None;
    }
    let (every, unit) = if minutes % (24 * 60) == 0 {
        (minutes / (24 * 60), IntervalUnit::Days)
    } else if minutes % 60 == 0 {
        (minutes / 60, IntervalUnit::Hours)
    } else {
        (minutes, IntervalUnit::Minutes)
    };
    Some(AutomationSpec::Interval {
        every: u32::try_from(every).ok()?,
        unit,
    })
}

/// Parse a 5-field (or `0`-seconds 6-field) cron pattern into a spec, when one fits.
pub(crate) fn parse_cron(cron: &str) -> Option<AutomationSpec> {
    let mut fields: Vec<&str> = cron.split_whitespace().collect();
    if fields.len() == 6 {
        if fields[0] != "0" {
            return None;
        }
        fields.remove(0);
    }
    let [minute, hour, dom, month, dow] = fields.as_slice() else {
        return None;
    };
    if *dom != "*" || *month != "*" {
        return None;
    }

    if let Some(step) = minute.strip_prefix("*/") {
        if *hour != "*" || *dow != "*" {
            return None;
        }
        let every: u32 = parse_number(step)?;
        return ((5..=60).contains(&every) && 60 % every == 0).then_some(
            AutomationSpec::Interval {
                every,
                unit: IntervalUnit::Minutes,
            },
        );
    }
    if let Some(step) = hour.strip_prefix("*/") {
        if *minute != "0" || *dow != "*" {
            return None;
        }
        let every: u32 = parse_number(step)?;
        return ((1..=24).contains(&every) && 24 % every == 0).then_some(
            AutomationSpec::Interval {
                every,
                unit: IntervalUnit::Hours,
            },
        );
    }

    let minute: u32 = parse_number(minute)?;
    let hour: u32 = parse_number(hour)?;
    if minute > 59 || hour > 23 {
        return None;
    }
    let weekdays = parse_weekdays(dow)?;
    Some(AutomationSpec::AtTime {
        time: format!("{hour:02}:{minute:02}"),
        weekdays,
    })
}

/// A `cron` spec for a pattern the structured kinds cannot say, when apex accepts it as it is: the
/// same rules as a schedule saved in the editor (5 fields, not every minute, fires some day). A
/// 6-field pattern drops its `0` seconds.
fn cron_spec(cron: &str) -> Option<AutomationSpec> {
    let mut fields: Vec<&str> = cron.split_whitespace().collect();
    if fields.len() == 6 {
        if fields[0] != "0" {
            return None;
        }
        fields.remove(0);
    }
    let spec = AutomationSpec::Cron {
        expression: fields.join(" "),
    };
    // The zone does not change whether a pattern parses or ever matches.
    ot_automation::validate(&spec, "UTC", UnixMillis(0)).ok()?;
    Some(spec)
}

/// A plain decimal number (no sign, no spaces).
fn parse_number(text: &str) -> Option<u32> {
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// The weekdays a day-of-week field names, Monday first; `*` is every day.
fn parse_weekdays(field: &str) -> Option<Vec<Weekday>> {
    if field == "*" {
        return Some(all_days());
    }
    let mut days: BTreeSet<Weekday> = BTreeSet::new();
    for item in field.split(',') {
        match item.split_once('-') {
            Some((from, to)) => {
                // Cron numbers Sunday 0 (and 7); a range runs in that order, so `FRI-SUN` is 5-7.
                let from = day_number(from)?;
                let mut to = day_number(to)?;
                if to == 0 && from > 0 {
                    to = 7;
                }
                if from > to {
                    return None;
                }
                for n in from..=to {
                    days.insert(weekday_of(n)?);
                }
            }
            None => {
                days.insert(weekday_of(day_number(item)?)?);
            }
        }
    }
    (!days.is_empty()).then(|| days.into_iter().collect())
}

fn all_days() -> Vec<Weekday> {
    use Weekday::{Fri, Mon, Sat, Sun, Thu, Tue, Wed};
    vec![Mon, Tue, Wed, Thu, Fri, Sat, Sun]
}

/// 0..=7 (Sunday is 0 and 7) or a three-letter name, case-insensitive.
fn day_number(text: &str) -> Option<u32> {
    match text.to_ascii_lowercase().as_str() {
        "sun" => Some(0),
        "mon" => Some(1),
        "tue" => Some(2),
        "wed" => Some(3),
        "thu" => Some(4),
        "fri" => Some(5),
        "sat" => Some(6),
        other => parse_number(other).filter(|n| *n <= 7),
    }
}

const fn weekday_of(n: u32) -> Option<Weekday> {
    Some(match n {
        0 | 7 => Weekday::Sun,
        1 => Weekday::Mon,
        2 => Weekday::Tue,
        3 => Weekday::Wed,
        4 => Weekday::Thu,
        5 => Weekday::Fri,
        6 => Weekday::Sat,
        _ => return None,
    })
}

/// A v1 run status as D11's, and whether a run that was still open in v1 had to be interrupted.
pub(crate) fn run_status(v1: &str) -> AutomationRunStatus {
    match v1 {
        "succeeded" | "no_op" => AutomationRunStatus::Completed,
        "cancelled" => AutomationRunStatus::Cancelled,
        "usage_limited" => AutomationRunStatus::UsageLimited,
        "missed" => AutomationRunStatus::Skipped,
        // Open in v1: nothing in apex will ever finish it.
        "queued" | "running" | "stalled" => AutomationRunStatus::Interrupted,
        _ => AutomationRunStatus::Failed,
    }
}

/// A v1 run trigger as D11's. `resume` and `webhook` have no counterpart and become `schedule`.
pub(crate) fn run_trigger(v1: &str) -> AutomationRunTrigger {
    if v1 == "manual" {
        AutomationRunTrigger::RunNow
    } else {
        AutomationRunTrigger::Schedule
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Weekday::{Fri, Mon, Sat, Sun, Thu, Tue, Wed};

    fn at(time: &str, weekdays: &[Weekday]) -> Option<AutomationSpec> {
        Some(AutomationSpec::AtTime {
            time: time.to_owned(),
            weekdays: weekdays.to_vec(),
        })
    }

    fn every(every: u32, unit: IntervalUnit) -> Option<AutomationSpec> {
        Some(AutomationSpec::Interval { every, unit })
    }

    #[test]
    fn daily_and_weekday_times_map_to_at_time() {
        assert_eq!(
            parse_cron("30 9 * * *"),
            at("09:30", &[Mon, Tue, Wed, Thu, Fri, Sat, Sun])
        );
        assert_eq!(parse_cron("0 0 * * *"), at("00:00", &all_days()));
        assert_eq!(
            parse_cron("15 17 * * 1-5"),
            at("17:15", &[Mon, Tue, Wed, Thu, Fri])
        );
        assert_eq!(parse_cron("0 8 * * 1,3,5"), at("08:00", &[Mon, Wed, Fri]));
        assert_eq!(
            parse_cron("0 8 * * MON-FRI"),
            at("08:00", &[Mon, Tue, Wed, Thu, Fri])
        );
        assert_eq!(parse_cron("0 8 * * sat,sun"), at("08:00", &[Sat, Sun]));
        assert_eq!(parse_cron("0 8 * * 0"), at("08:00", &[Sun]));
        assert_eq!(parse_cron("0 8 * * 7"), at("08:00", &[Sun]));
        assert_eq!(parse_cron("0 8 * * 5-7"), at("08:00", &[Fri, Sat, Sun]));
        assert_eq!(parse_cron("0 8 * * FRI-SUN"), at("08:00", &[Fri, Sat, Sun]));
        assert_eq!(parse_cron("0 8 * * 0,6"), at("08:00", &[Sat, Sun]));
    }

    #[test]
    fn a_six_field_pattern_needs_a_zero_seconds_field() {
        assert_eq!(parse_cron("0 30 9 * * 1"), at("09:30", &[Mon]));
        assert_eq!(parse_cron("30 30 9 * * 1"), None);
        assert_eq!(parse_cron("*/5 * * * * *"), None);
    }

    #[test]
    fn steps_map_to_intervals() {
        assert_eq!(parse_cron("*/15 * * * *"), every(15, IntervalUnit::Minutes));
        assert_eq!(parse_cron("*/5 * * * *"), every(5, IntervalUnit::Minutes));
        assert_eq!(parse_cron("*/60 * * * *"), every(60, IntervalUnit::Minutes));
        assert_eq!(parse_cron("0 */6 * * *"), every(6, IntervalUnit::Hours));
        assert_eq!(parse_cron("0 */1 * * *"), every(1, IntervalUnit::Hours));
        // Below the 5 minute floor, or not an even divisor (the fires would not be evenly spaced).
        assert_eq!(parse_cron("*/2 * * * *"), None);
        assert_eq!(parse_cron("*/7 * * * *"), None);
        assert_eq!(parse_cron("0 */5 * * *"), None);
        assert_eq!(parse_cron("*/15 9 * * *"), None);
        assert_eq!(parse_cron("30 */6 * * *"), None);
    }

    #[test]
    fn what_the_structured_kinds_cannot_say_is_not_structured() {
        for cron in [
            "",
            "* * * * *",
            "0,30 * * * *",
            "0 9 1 * *",
            "0 9 * 6 *",
            "0 9-17 * * *",
            "0 9,17 * * *",
            "0 9 * * 8",
            "0 24 * * *",
            "60 9 * * *",
            "0 9 * * FOO",
            "0 9 * * 5-1",
            "0 9 * *",
            "@daily",
        ] {
            assert_eq!(parse_cron(cron), None, "{cron:?}");
        }
    }

    fn cron(expression: &str) -> Option<AutomationSpec> {
        Some(AutomationSpec::Cron {
            expression: expression.to_owned(),
        })
    }

    #[test]
    fn a_valid_pattern_the_kinds_cannot_say_becomes_a_cron_spec() {
        for expression in [
            "0,30 * * * *",
            "0 9 1 * *",
            "0 9 * 6 *",
            "0 9-17 * * *",
            "0 9,17 * * 1-5",
            "0 9 13 * fri",
        ] {
            assert_eq!(cron_spec(expression), cron(expression), "{expression:?}");
        }
        // Whitespace is tidied, and `0` seconds dropped.
        assert_eq!(cron_spec("0  9 1   * *"), cron("0 9 1 * *"));
        assert_eq!(cron_spec("0 0 9 1 * *"), cron("0 9 1 * *"));
    }

    #[test]
    fn a_pattern_apex_refuses_stays_a_placeholder() {
        for expression in [
            "",
            "* * * * *",
            "*/1 9 * * *",
            "30 0 9 1 * *",
            "*/5 * * * * *",
            "0 9 * * 8",
            "0 24 * * *",
            "0 9 * * FOO",
            "0 9 * *",
            "@daily",
            "0 0 30 2 *",
        ] {
            assert_eq!(cron_spec(expression), None, "{expression:?}");
        }
    }

    #[test]
    fn interval_jobs_keep_whole_units_in_bounds() {
        assert_eq!(
            interval_from_ms(30 * 60_000),
            every(30, IntervalUnit::Minutes)
        );
        assert_eq!(
            interval_from_ms(2 * 3_600_000),
            every(2, IntervalUnit::Hours)
        );
        assert_eq!(interval_from_ms(86_400_000), every(1, IntervalUnit::Days));
        assert_eq!(interval_from_ms(60_000), None);
        assert_eq!(interval_from_ms(90_500), None);
        assert_eq!(interval_from_ms(8 * 86_400_000), None);
    }

    #[test]
    fn statuses_and_triggers_map_to_d11() {
        assert_eq!(run_status("succeeded"), AutomationRunStatus::Completed);
        assert_eq!(run_status("no_op"), AutomationRunStatus::Completed);
        assert_eq!(run_status("failed"), AutomationRunStatus::Failed);
        assert_eq!(run_status("cancelled"), AutomationRunStatus::Cancelled);
        assert_eq!(
            run_status("usage_limited"),
            AutomationRunStatus::UsageLimited
        );
        assert_eq!(run_status("missed"), AutomationRunStatus::Skipped);
        assert_eq!(run_status("queued"), AutomationRunStatus::Interrupted);
        assert_eq!(run_status("running"), AutomationRunStatus::Interrupted);
        assert_eq!(run_status("stalled"), AutomationRunStatus::Interrupted);
        assert_eq!(run_status("something new"), AutomationRunStatus::Failed);
        assert_eq!(run_trigger("manual"), AutomationRunTrigger::RunNow);
        assert_eq!(run_trigger("schedule"), AutomationRunTrigger::Schedule);
        assert_eq!(run_trigger("resume"), AutomationRunTrigger::Schedule);
        assert_eq!(run_trigger("webhook"), AutomationRunTrigger::Schedule);
    }

    #[test]
    fn a_v1_trigger_maps_onto_a_webhook_config_without_secrets() {
        let mapped = map_webhook(&WebhookTrigger {
            signature_preset: "github".to_owned(),
            timestamp_tolerance_seconds: 120,
            filters: r#"[{"op":"equals","path":"header:x-github-event","value":"push"},
                {"op":"in","path":"ref","value":["refs/heads/main"]},
                {"op":"exists","path":"repository.id"},
                {"op":"prefix","path":"ref","value":"refs/"},
                {"op":"in","path":"ref","value":["a","b"]}]"#
                .to_owned(),
            delivery_id_header: Some("X-GitHub-Delivery".to_owned()),
            coalesce_window_ms: 1_500,
            rate_limit_per_minute: 7,
        });
        let config = &mapped.config;
        assert_eq!(config.preset, WebhookPreset::Github);
        assert_eq!(config.timestamp_tolerance_secs, 120);
        assert_eq!(config.conditions.len(), 3);
        assert_eq!(config.conditions[0].source, WebhookSource::Header);
        assert_eq!(config.conditions[0].path, "x-github-event");
        assert_eq!(config.conditions[1].source, WebhookSource::Body);
        assert_eq!(config.conditions[2].operator, WebhookOperator::Exists);
        assert_eq!(mapped.dropped_filters, 2);
        assert_eq!(
            config.dedupe_key.as_ref().map(|key| key.path.as_str()),
            Some("X-GitHub-Delivery")
        );
        assert_eq!(
            (config.coalesce_window_secs, config.rate_per_minute),
            (2, 7)
        );
        assert!(config.validate().is_ok());
    }
}
