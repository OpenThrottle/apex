//! `report.md`: what `ot doctor` says and the end of otd's log, masked.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ot_domain::secret_shape::redact;

use crate::source::Source;

/// The version the report is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    pub version: String,
    /// `stable`, `nightly` or `dev`.
    pub track: String,
    pub os: String,
}

/// The end of a log file, masked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Log {
    pub file: String,
    pub tail: String,
}

/// What goes in `report.md`. Everything in it must already be masked, which [`doctor`] and
/// [`log_tail`] see to, except `summary`, which [`Report::markdown`] masks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The problem in the user's words.
    pub summary: String,
    pub build: Option<Build>,
    /// The socket nothing answered on, when otd is not running.
    pub no_daemon: Option<PathBuf>,
    pub doctor: String,
    pub log: Option<Log>,
    /// Which source the agent got; `None` when none was asked for.
    pub source: Option<Source>,
}

impl Report {
    #[must_use]
    pub fn markdown(&self, home: &str) -> String {
        let mut out = String::from("# OpenThrottle triage report\n\n");
        let summary = redact(self.summary.trim(), home);
        let _ = writeln!(
            out,
            "{}\n",
            if summary.is_empty() {
                "No summary given."
            } else {
                &summary
            }
        );
        if let Some(build) = &self.build {
            let _ = writeln!(
                out,
                "## Version\n\n- OpenThrottle {} ({})\n- {}\n",
                build.version, build.track, build.os
            );
        }
        if let Some(source) = &self.source {
            let _ = writeln!(out, "## Source\n\n{}\n", redact(&source.note(), home));
        }
        if let Some(socket) = &self.no_daemon {
            let _ = writeln!(
                out,
                "## Daemon\n\notd is not running: nothing answered on `{}`. The log below is from the \
                 last time it ran.\n",
                redact(&socket.display().to_string(), home)
            );
        }
        let _ = writeln!(out, "## ot doctor\n\n{}\n", fenced(&self.doctor));
        match &self.log {
            Some(log) => {
                let _ = writeln!(
                    out,
                    "## End of the otd log\n\n{}\n\n{}",
                    log.file,
                    fenced(&log.tail)
                );
            }
            None => out.push_str("## otd log\n\nNo log file was found.\n"),
        }
        out
    }
}

/// `text` in a code block whose fence is longer than any run of backticks in it, so that a log line
/// cannot end the block.
fn fenced(text: &str) -> String {
    let longest = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}text\n{text}\n{fence}")
}

/// `ot doctor`'s text report, from the `ot` binary `ot` about the daemon on `socket`, masked. It
/// exits non-zero when something is unhealthy, which is exactly when it is worth reading, so the
/// status is noted rather than treated as a failure. One that takes longer than `limit` is stopped.
pub async fn doctor(ot: &Path, socket: &Path, home: &str, limit: Duration) -> String {
    let run = tokio::process::Command::new(ot)
        .arg("doctor")
        .arg("--socket")
        .arg(socket)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let text = match tokio::time::timeout(limit, run).await {
        Ok(Ok(output)) => {
            let mut text = String::from_utf8_lossy(&output.stdout)
                .trim_end()
                .to_owned();
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.trim().is_empty() {
                let _ = write!(text, "\n\nstderr:\n{}", stderr.trim_end());
            }
            if !output.status.success() {
                let _ = write!(text, "\n\n(ot doctor exited with {})", output.status);
            }
            text
        }
        Ok(Err(err)) => format!("(could not run ot doctor: {err})"),
        Err(_) => format!("(ot doctor did not finish in {} s)", limit.as_secs()),
    };
    redact(&text, home)
}

/// The OS and its version, for example `macOS 15.1 (aarch64)`.
pub async fn os_description() -> String {
    let arch = std::env::consts::ARCH;
    let version = match std::env::consts::OS {
        "macos" => tokio::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .await
            .ok()
            .filter(|out| out.status.success())
            .map(|out| format!("macOS {}", String::from_utf8_lossy(&out.stdout).trim())),
        "linux" => std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|text| {
                text.lines()
                    .find_map(|line| line.strip_prefix("PRETTY_NAME="))
                    .map(|name| name.trim_matches('"').to_owned())
            }),
        _ => None,
    };
    format!(
        "{} ({arch})",
        version.unwrap_or_else(|| std::env::consts::OS.to_owned())
    )
}

/// The last `lines` lines of the newest file in `dir`, masked; `None` when it holds no file.
#[must_use]
pub fn log_tail(dir: &Path, lines: usize, home: &str) -> Option<Log> {
    let file = newest_file(dir)?;
    // A log cut off inside a character is still worth reading.
    let tail = std::fs::read(&file).map_or_else(
        |err| format!("(could not read it: {err})"),
        |bytes| last_lines(&String::from_utf8_lossy(&bytes), lines).to_owned(),
    );
    Some(Log {
        file: redact(&file.display().to_string(), home),
        tail: redact(&tail, home),
    })
}

/// The most recently modified file directly in `dir`.
fn newest_file(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file()
                .then(|| meta.modified().ok().map(|at| (at, entry.path())))
                .flatten()
        })
        .max_by_key(|(at, _)| *at)
        .map(|(_, path)| path)
}

/// The last `n` lines of `text`.
fn last_lines(text: &str, n: usize) -> &str {
    if n == 0 {
        return "";
    }
    let text = text.trim_end_matches('\n');
    let mut seen = 0;
    for (at, ch) in text.char_indices().rev() {
        if ch == '\n' {
            seen += 1;
            if seen == n {
                return &text[at + 1..];
            }
        }
    }
    text
}

/// The last `max` characters of `text`, on a character boundary.
#[must_use]
pub fn tail_chars(text: &str, max: usize) -> &str {
    let count = text.chars().count();
    if count <= max {
        return text;
    }
    text.char_indices()
        .nth(count - max)
        .map_or(text, |(at, _)| &text[at..])
}

/// The first `max` characters of `text`, on a character boundary.
#[must_use]
pub fn head_chars(text: &str, max: usize) -> &str {
    text.char_indices()
        .nth(max)
        .map_or(text, |(at, _)| &text[..at])
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use ot_domain::secret_shape::{key_prefixes, known_key};

    use super::*;

    const HOME: &str = "/Users/pat";

    #[test]
    fn home_paths_and_secrets_are_masked() {
        let text = "log at /Users/pat/.openthrottle/apex/logs\n\
                    Authorization: Bearer abc.def.ghi\n\
                    key sk-ant-0123456789abcdef in \"ghp_0123456789abcdefghij\",\n\
                    OPENAI_API_KEY=sk-short token: hunter2 password=swordfish\n\
                    url=https://example.com tokens counted: 12";
        let out = redact(text, HOME);
        assert!(out.contains("log at ~/.openthrottle/apex/logs"), "{out}");
        assert!(out.contains("Bearer [redacted]"), "{out}");
        assert!(!out.contains("abc.def.ghi"), "{out}");
        assert!(!out.contains("sk-ant-0123456789abcdef"), "{out}");
        assert!(out.contains("\"[redacted]\","), "{out}");
        assert!(out.contains("OPENAI_API_KEY=[redacted]"), "{out}");
        assert!(out.contains("token: [redacted]"), "{out}");
        assert!(out.contains("password=[redacted]"), "{out}");
        assert!(
            !out.contains("hunter2") && !out.contains("swordfish"),
            "{out}"
        );
        // Ordinary words survive.
        assert!(out.contains("url=https://example.com"), "{out}");
        assert!(out.contains("counted: 12"), "{out}");
    }

    /// Every known key format and the home folder, in every part of the report.
    #[tokio::test]
    async fn a_report_holds_no_home_path_and_no_known_key() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().display().to_string();
        let keys: Vec<String> = key_prefixes()
            .map(|prefix| match prefix {
                "AKIA" | "ASIA" => format!("{prefix}IOSFODNN7EXAMPLE"),
                _ => format!("{prefix}a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R"),
            })
            .collect();
        let dirty: String = keys
            .iter()
            .map(|key| format!("{home}/x {key} url=https://h/?k={key} {{\"v\":\"{key}\"}}\n"))
            .collect();
        for key in &keys {
            assert!(known_key(key).is_some(), "{key}");
        }
        let logs = dir.path().join("logs");
        std::fs::create_dir(&logs)?;
        std::fs::write(logs.join("otd.log"), &dirty)?;
        let ot = dir.path().join("ot");
        std::fs::write(
            &ot,
            format!("#!/bin/sh\ncat '{home}/logs/otd.log'\nexit 1\n"),
        )?;
        #[cfg(unix)]
        std::fs::set_permissions(&ot, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        let report = Report {
            summary: dirty.clone(),
            build: None,
            no_daemon: Some("/Users/pat/data/otd.sock".into()),
            doctor: doctor(&ot, &dir.path().join("s"), &home, Duration::from_secs(20)).await,
            log: log_tail(&logs, 100, &home),
            source: Some(Source::Missing { why: dirty.clone() }),
        }
        .markdown(&home);
        assert!(!report.contains(&home), "{report}");
        for key in &keys {
            assert!(!report.contains(key.as_str()), "{key}: {report}");
        }
        assert!(report.contains("ot doctor exited with"), "{report}");
        assert!(report.contains("~/logs/otd.log"), "{report}");
        Ok(())
    }

    #[test]
    fn a_log_line_cannot_end_the_code_block() {
        assert_eq!(fenced("a"), "```text\na\n```");
        assert_eq!(fenced("```\n# hi"), "````text\n```\n# hi\n````");
    }

    #[test]
    fn a_report_without_anything_says_so() {
        let report = Report::default().markdown(HOME);
        assert!(report.contains("No summary given."));
        assert!(report.contains("No log file was found."));
        assert!(!report.contains("## Source") && !report.contains("## Version"));
    }

    #[test]
    fn the_last_lines_are_kept() {
        assert_eq!(last_lines("a\nb\nc\n", 2), "b\nc");
        assert_eq!(last_lines("a\nb", 5), "a\nb");
        assert_eq!(last_lines("a\nb", 0), "");
    }

    #[test]
    fn the_newest_log_file_is_picked() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("otd.log.1"), "old")?;
        let older = SystemTime::now() - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(dir.path().join("otd.log.1"))?
            .set_modified(older)?;
        std::fs::write(dir.path().join("otd.log.2"), "new")?;
        std::fs::create_dir(dir.path().join("sub"))?;
        assert_eq!(newest_file(dir.path()), Some(dir.path().join("otd.log.2")));
        assert_eq!(newest_file(&dir.path().join("missing")), None);
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_ot_is_said() {
        let text = doctor(
            Path::new("/no/such/ot"),
            Path::new("/s"),
            HOME,
            Duration::MAX,
        )
        .await;
        assert!(text.starts_with("(could not run ot doctor:"), "{text}");
    }
}
