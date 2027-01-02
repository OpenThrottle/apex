//! `ot trace summary` on trace files in a folder of its own, with no otd.

use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

const DAY_MS: u64 = 24 * 60 * 60 * 1_000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(0))
}

/// The UTC day of `ms`, as a trace file is named.
fn day(ms: u64) -> String {
    // Howard Hinnant's civil_from_days, for days after 1970.
    let z = ms / DAY_MS + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let date = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{date:02}")
}

/// Writes one span that ended at `ended_ms` to the file of that day.
fn span(dir: &Path, name: &str, ended_ms: u64, outcome: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let line = json!({
        "trace_id": "t", "span_id": "s", "name": name,
        "start_ms": ended_ms - 2, "duration_us": 2_000, "outcome": outcome,
    });
    let path = dir.join(format!("trace.{}.jsonl", day(ended_ms)));
    let mut file = std::fs::File::options()
        .append(true)
        .create(true)
        .open(path)?;
    writeln!(file, "{line}")
}

/// `ot trace summary` with nothing of the caller's daemon in its environment.
fn summary(home: &Path, args: &[&str]) -> std::io::Result<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_ot"))
        .args(["trace", "summary"])
        .args(args)
        .env("HOME", home)
        .env_remove("OTD_SOCKET")
        .env_remove("OTD_DB")
        .env_remove("OTD_LOG_DIR")
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[test]
fn the_default_folder_is_read_with_no_daemon() -> std::io::Result<()> {
    let home = tempfile::tempdir()?;
    let logs = home.path().join(".openthrottle/apex/logs");
    std::fs::create_dir_all(&logs)?;
    let now = now_ms();
    span(&logs, "rpc", now, "ok")?;
    span(&logs, "rpc", now, "error")?;
    span(&logs, "turn", now, "cancelled")?;
    let table = summary(home.path(), &[])?;
    let rows: Vec<Vec<&str>> = table
        .lines()
        .map(|line| line.split_whitespace().collect())
        .collect();
    assert_eq!(
        rows,
        [
            vec![
                "SPAN",
                "COUNT",
                "FAILED",
                "CANCELLED",
                "FAIL%",
                "P50",
                "P95",
                "MAX"
            ],
            vec!["rpc", "2", "1", "0", "50.0", "2.0ms", "2.0ms", "2.0ms"],
            vec!["turn", "1", "0", "1", "0.0", "2.0ms", "2.0ms", "2.0ms"],
        ]
    );
    let cut = summary(home.path(), &["--limit", "1"])?;
    assert!(cut.contains("1 of 2 span names"), "{cut}");
    Ok(())
}

#[test]
fn since_leaves_out_what_ended_earlier_across_days() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let now = now_ms();
    span(dir.path(), "now", now, "ok")?;
    span(dir.path(), "yesterday", now - DAY_MS, "ok")?;
    span(dir.path(), "last_week", now - 7 * DAY_MS, "ok")?;
    let logs = dir.path().to_string_lossy();
    let names = |since: &str| -> std::io::Result<Vec<String>> {
        let text = summary(
            dir.path(),
            &["--log-dir", &logs, "--since", since, "--json"],
        )?;
        let report: Value = serde_json::from_str(&text)?;
        let rows = report["spans"].as_array().cloned().unwrap_or_default();
        Ok(rows
            .iter()
            .filter_map(|row| row["name"].as_str().map(str::to_owned))
            .collect())
    };
    assert_eq!(names("1h")?, ["now"]);
    assert_eq!(names("25h")?, ["now", "yesterday"]);
    assert_eq!(names("8d")?, ["last_week", "now", "yesterday"]);
    Ok(())
}

#[test]
fn json_keeps_its_field_names() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    span(dir.path(), "git", now_ms(), "ok")?;
    // `--db` names the data folder, whose `logs` is read.
    let logs = dir.path().join("logs");
    std::fs::create_dir(&logs)?;
    span(&logs, "job", now_ms(), "error")?;
    let db = dir.path().join("otd.db");
    let text = summary(dir.path(), &["--db", &db.to_string_lossy(), "--json"])?;
    let report: Value = serde_json::from_str(&text)?;
    assert_eq!(
        report,
        json!({
            "log_dir": logs,
            "since_ms": null,
            "files": 1,
            "spans": [{
                "name": "job", "count": 1, "failed": 1, "cancelled": 0, "failure_rate": 1.0,
                "p50_us": 2000, "p95_us": 2000, "max_us": 2000,
            }],
        })
    );
    Ok(())
}

#[test]
fn no_trace_files_says_where_it_looked() -> std::io::Result<()> {
    let home = tempfile::tempdir()?;
    let text = summary(home.path(), &["--since", "30m"])?;
    let looked = home.path().join(".openthrottle/apex/logs");
    assert_eq!(text, format!("no trace files in {}\n", looked.display()));
    Ok(())
}
