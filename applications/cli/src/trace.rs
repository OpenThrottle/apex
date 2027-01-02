//! `ot trace summary` (OT plan 01a2d21b): latency and failure rates per span name, from otd's
//! `trace.<date>.jsonl` files. It reads them itself, so it works when otd is stopped or broken.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use clap::{Args as ClapArgs, Subcommand};
use ot_trace::{SpanSummary, read_spans, spans_since, summarize, trace_files};
use serde::Serialize;

use crate::daemon::Where;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Per span name: how many, how many failed or were cancelled, and the p50, p95 and longest
    /// duration, busiest first. A cancelled span is not a failure.
    Summary(Args),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// The folder of the trace files. Default: `logs` in the data folder, which is where `--db` is,
    /// else where `--socket` is, else `~/.openthrottle/apex`.
    #[arg(long, env = "OTD_LOG_DIR", value_name = "DIR")]
    log_dir: Option<PathBuf>,
    /// Only what ended in this long before now, such as `90s`, `30m`, `12h` or `7d`. Default:
    /// everything still kept.
    #[arg(long, value_name = "TIME", value_parser = since)]
    since: Option<Duration>,
    /// The most span names listed.
    #[arg(long, default_value_t = 25, value_name = "N")]
    limit: usize,
    /// The result as JSON, for scripts. Durations are in microseconds.
    #[arg(long)]
    json: bool,
}

/// What `--json` prints. Its names are for scripts: keep them.
#[derive(Debug, Serialize)]
struct Report {
    log_dir: PathBuf,
    /// The start of the `--since` window, in Unix milliseconds.
    since_ms: Option<u64>,
    /// How many trace files the folder holds.
    files: usize,
    spans: Vec<SpanSummary>,
}

fn since(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let digits = text.find(|c: char| !c.is_ascii_digit());
    let (number, unit) = text.split_at(digits.unwrap_or(text.len()));
    let seconds = match unit {
        "s" => Some(1),
        "m" => Some(60),
        "h" => Some(60 * 60),
        "d" => Some(24 * 60 * 60),
        _ => None,
    };
    number
        .parse::<u64>()
        .ok()
        .zip(seconds)
        .and_then(|(number, seconds)| number.checked_mul(seconds))
        .map(Duration::from_secs)
        .ok_or_else(|| "write a number and s, m, h or d, such as 30m".to_owned())
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let Action::Summary(args) = action;
    let log_dir = log_dir(&args)?;
    let files = trace_files(&log_dir)
        .with_context(|| format!("reading {}", log_dir.display()))?
        .len();
    let since_ms = args.since.map(|window| {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        u64::try_from(now.saturating_sub(window).as_millis()).unwrap_or(0)
    });
    let mut spans = match since_ms {
        Some(since_ms) => summarize(spans_since(&log_dir, since_ms)),
        None => summarize(read_spans(&log_dir)),
    };
    let names = spans.len();
    spans.truncate(args.limit);
    let report = Report {
        log_dir,
        since_ms,
        files,
        spans,
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", text(&report, names));
    }
    Ok(())
}

fn log_dir(args: &Args) -> anyhow::Result<PathBuf> {
    if let Some(dir) = &args.log_dir {
        return Ok(dir.clone());
    }
    // As otd places them: beside the database, which `--db` names even when a socket is given too.
    let data_file = match &args.at.db {
        Some(db) => db.clone(),
        None => args.at.socket()?,
    };
    let data_file = std::path::absolute(&data_file).unwrap_or(data_file);
    Ok(data_file.with_file_name("logs"))
}

/// The table; `names` counts the span names before `--limit` cut them.
fn text(report: &Report, names: usize) -> String {
    let dir: &Path = &report.log_dir;
    if report.files == 0 {
        return format!("no trace files in {}\n", dir.display());
    }
    if names == 0 {
        let window = match report.since_ms {
            Some(_) => "no spans ended in that time",
            None => "no spans",
        };
        return format!("{window}, in the trace files of {}\n", dir.display());
    }
    let width = report
        .spans
        .iter()
        .map(|row| row.name.chars().count())
        .max()
        .unwrap_or(0)
        .max(4);
    let mut out = format!(
        "{:<width$}  {:>8}  {:>8}  {:>9}  {:>6}  {:>8}  {:>8}  {:>8}\n",
        "SPAN", "COUNT", "FAILED", "CANCELLED", "FAIL%", "P50", "P95", "MAX"
    );
    for row in &report.spans {
        out.push_str(&format!(
            "{:<width$}  {:>8}  {:>8}  {:>9}  {:>6}  {:>8}  {:>8}  {:>8}\n",
            row.name,
            row.count,
            row.failed,
            row.cancelled,
            format!("{:.1}", row.failure_rate * 100.0),
            duration(row.p50_us),
            duration(row.p95_us),
            duration(row.max_us),
        ));
    }
    if names > report.spans.len() {
        out.push_str(&format!(
            "{} of {names} span names; --limit shows more\n",
            report.spans.len()
        ));
    }
    out
}

fn duration(us: u64) -> String {
    let value = us as f64;
    match us {
        0..1_000 => format!("{us}us"),
        1_000..1_000_000 => format!("{:.1}ms", value / 1e3),
        1_000_000..60_000_000 => format!("{:.1}s", value / 1e6),
        60_000_000..3_600_000_000 => format!("{:.1}m", value / 6e7),
        _ => format!("{:.1}h", value / 3.6e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_takes_a_number_and_a_unit() {
        assert_eq!(since("30m"), Ok(Duration::from_secs(1800)));
        assert_eq!(since("2d"), Ok(Duration::from_secs(172_800)));
        for bad in ["", "30", "m", "1.5h", "-1m", "30min", "99999999999999999d"] {
            assert!(since(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn durations_are_in_the_unit_that_reads_best() {
        let shown: Vec<String> = [999, 1_500, 2_000_000, 90_000_000, 5_400_000_000]
            .into_iter()
            .map(duration)
            .collect();
        assert_eq!(shown, ["999us", "1.5ms", "2.0s", "1.5m", "1.5h"]);
    }
}
