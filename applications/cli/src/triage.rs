//! `ot triage`: gather what a bug report needs and draft a GitHub issue for you to review (plan
//! 01a23a7f).
//!
//! ```text
//! ot doctor ─┐
//!            ├─ redact ─▶ report.md ─▶ otd textgen.draftIssue ─▶ issue.md + title
//! otd log ───┘                              │ off / failed
//!                                           └──────────────▶ a template to fill in
//! ```
//!
//! Nothing is filed: it prints the `gh issue create` command for the files it wrote. Home paths
//! and anything that looks like a token or a password are masked before the report leaves `ot`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context;
use clap::Parser;
use ot_client::{OtApiClient, TextGenTest};

use crate::daemon::{Where, connect, probe};

/// Where OpenThrottle's issues are filed.
const ISSUE_REPO: &str = "OpenThrottle/apex";
/// The most characters of the report sent to the generator (its limit is 8,000).
const DRAFT_BUDGET: usize = 7_500;
/// The most characters of `ot doctor` kept in the draft's input; the log tail gets the rest.
const DOCTOR_BUDGET: usize = 4_000;
/// What a secret is replaced with.
const MASK: &str = "[redacted]";

#[derive(Debug, Parser)]
pub(crate) struct Args {
    /// What went wrong, in your words (quote it), e.g. `ot triage "chats stop after sleep"`.
    #[arg(value_name = "SUMMARY")]
    summary: Option<String>,
    #[command(flatten)]
    at: Where,
    /// Where to write `report.md` and `issue.md`. Default: `triage/<time>` in the data folder.
    #[arg(long, value_name = "DIR")]
    out: Option<PathBuf>,
    /// How many lines of the end of otd's newest log to include.
    #[arg(long, default_value_t = 150, value_name = "N")]
    log_lines: usize,
    /// Only collect the report; do not ask the text generator for a draft.
    #[arg(long)]
    no_draft: bool,
}

pub(crate) fn run(args: &Args) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let home = ot_platform::home_dir()
        .map(|home| home.display().to_string())
        .unwrap_or_default();
    let summary = args
        .summary
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;

    let doctor = redact(&doctor_report(&socket), &home);
    let info = runtime.block_on(probe(&socket));
    let log_dir = info
        .as_ref()
        .and_then(|info| info.log_dir.as_deref().map(PathBuf::from))
        .or_else(|| socket.parent().map(|dir| dir.join("logs")));
    let log = log_dir.as_deref().and_then(newest_file).map(|file| {
        let tail = std::fs::read_to_string(&file)
            .map(|text| last_lines(&text, args.log_lines).to_owned())
            .unwrap_or_else(|err| format!("(could not read it: {err})"));
        (
            redact(&file.display().to_string(), &home),
            redact(&tail, &home),
        )
    });

    let report = report_markdown(&summary, &doctor, log.as_ref());
    let out = match &args.out {
        Some(dir) => dir.clone(),
        None => socket
            .parent()
            .unwrap_or(Path::new("."))
            .join("triage")
            .join(stamp()),
    };
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let report_file = out.join("report.md");
    std::fs::write(&report_file, &report)
        .with_context(|| format!("writing {}", report_file.display()))?;

    let draft = if args.no_draft {
        None
    } else {
        let input = draft_input(&doctor, log.as_ref().map(|(_, tail)| tail.as_str()));
        Some(runtime.block_on(draft(&socket, &summary, &input)))
    };
    let (title, body, note) = issue(&summary, &report, draft.as_ref());
    let issue_file = out.join("issue.md");
    std::fs::write(&issue_file, &body)
        .with_context(|| format!("writing {}", issue_file.display()))?;

    println!("report: {}", report_file.display());
    println!("issue:  {}", issue_file.display());
    println!("{note}");
    println!();
    println!("title:  {title}");
    println!();
    println!("Review issue.md (it includes the report), then file it with:");
    println!(
        "  gh issue create --repo {ISSUE_REPO} --title {} --body-file {}",
        shell_quote(&title),
        shell_quote(&issue_file.display().to_string())
    );
    Ok(())
}

/// `ot doctor`'s text report, run as this same binary against the same socket. It exits non-zero
/// when something is unhealthy, which is exactly when it is worth reading, so the status is noted
/// rather than treated as a failure.
fn doctor_report(socket: &Path) -> String {
    let output = std::env::current_exe().and_then(|exe| {
        Command::new(exe)
            .arg("doctor")
            .arg("--socket")
            .arg(socket)
            .output()
    });
    match output {
        Ok(output) => {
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
        Err(err) => format!("(could not run ot doctor: {err})"),
    }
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
fn tail_chars(text: &str, max: usize) -> &str {
    let count = text.chars().count();
    if count <= max {
        return text;
    }
    text.char_indices()
        .nth(count - max)
        .map_or(text, |(at, _)| &text[at..])
}

/// The first `max` characters of `text`, on a character boundary.
fn head_chars(text: &str, max: usize) -> &str {
    text.char_indices()
        .nth(max)
        .map_or(text, |(at, _)| &text[..at])
}

/// `text` with `home` shortened to `~` and anything that looks like a secret masked: a token with
/// a well-known prefix, the word after `Bearer`, and the value of a `key=value` or `key: value`
/// whose key names a secret.
fn redact(text: &str, home: &str) -> String {
    let text = if home.len() > 1 {
        text.replace(home, "~")
    } else {
        text.to_owned()
    };
    text.lines().map(redact_line).collect::<Vec<_>>().join("\n")
}

fn redact_line(line: &str) -> String {
    let mut out = Vec::new();
    let mut mask_next = false;
    for word in line.split(' ') {
        if mask_next && !word.is_empty() {
            out.push(MASK.to_owned());
            mask_next = false;
            continue;
        }
        let bare = word.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | '(' | ')'));
        if bare.eq_ignore_ascii_case("bearer") {
            mask_next = true;
            out.push(word.to_owned());
        } else if looks_like_token(bare) {
            out.push(word.replace(bare, MASK));
        } else if let Some((key, sep)) = secret_key(bare) {
            if bare.len() > key.len() + sep.len() {
                out.push(word.replace(bare, &format!("{key}{sep}{MASK}")));
            } else {
                // `password: hunter2`: the value is the next word.
                mask_next = true;
                out.push(word.to_owned());
            }
        } else {
            out.push(word.to_owned());
        }
    }
    out.join(" ")
}

/// Whether `word` is a token with a well-known prefix.
fn looks_like_token(word: &str) -> bool {
    const PREFIXES: [&str; 12] = [
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "sess-",
    ];
    word.len() >= 16 && PREFIXES.iter().any(|prefix| word.starts_with(prefix))
}

/// `word`'s key and separator when it is `key=…` or `key:…` and the key names a secret.
fn secret_key(word: &str) -> Option<(&str, &str)> {
    const NAMES: [&str; 6] = ["token", "secret", "password", "passwd", "api_key", "apikey"];
    let at = word.find(['=', ':'])?;
    let (key, rest) = word.split_at(at);
    let lower = key.to_ascii_lowercase();
    if key.is_empty()
        || !NAMES.iter().any(|name| lower.contains(name))
        || rest[1..].starts_with("//")
    {
        return None;
    }
    Some((key, &rest[..1]))
}

/// The report written to `report.md`.
fn report_markdown(summary: &str, doctor: &str, log: Option<&(String, String)>) -> String {
    let mut report = String::from("# OpenThrottle triage report\n\n");
    let _ = writeln!(
        report,
        "{}\n",
        if summary.is_empty() {
            "No summary given."
        } else {
            summary
        }
    );
    let _ = writeln!(report, "## ot doctor\n\n```text\n{doctor}\n```\n");
    match log {
        Some((file, tail)) => {
            let _ = writeln!(
                report,
                "## End of the otd log\n\n{file}\n\n```text\n{tail}\n```"
            );
        }
        None => report.push_str("## otd log\n\nNo log file was found.\n"),
    }
    report
}

/// What the generator reads: doctor's report (cut to [`DOCTOR_BUDGET`]) and as much of the end of
/// the log as fits in [`DRAFT_BUDGET`]. The newest log lines matter most, so the log is cut from
/// its start.
fn draft_input(doctor: &str, log: Option<&str>) -> String {
    let doctor = head_chars(doctor, DOCTOR_BUDGET);
    let mut input = format!("ot doctor:\n{doctor}");
    if let Some(log) = log {
        let room = DRAFT_BUDGET.saturating_sub(input.chars().count() + 32);
        let _ = write!(input, "\n\nEnd of the otd log:\n{}", tail_chars(log, room));
    }
    input
}

async fn draft(socket: &Path, summary: &str, input: &str) -> TextGenTest {
    let result = async {
        connect(socket)
            .await?
            .textgen_draft_issue(summary.to_owned(), input.to_owned())
            .await
            .context("asking the daemon for a draft")
    }
    .await;
    result.unwrap_or_else(|err| TextGenTest {
        error: Some(draft_failure(&err)),
        ..TextGenTest::default()
    })
}

/// Why asking the daemon for a draft failed, in a few words.
fn draft_failure(err: &anyhow::Error) -> String {
    let cause = err.root_cause().to_string();
    if cause.contains("Method not found") {
        "the running daemon cannot draft issues yet: update OpenThrottle".to_owned()
    } else {
        cause
    }
}

/// The issue's title, its body (the draft or a template, then the report), and a line saying
/// which it is.
fn issue(summary: &str, report: &str, draft: Option<&TextGenTest>) -> (String, String, String) {
    let appendix = format!(
        "\n\n<details><summary>Diagnostic report (ot triage)</summary>\n\n{}\n</details>\n",
        report.trim_end()
    );
    if let Some(TextGenTest {
        output: Some(text),
        generator,
        ..
    }) = draft
    {
        let (title, body) = text.split_once('\n').unwrap_or((text, ""));
        return (
            title.trim().to_owned(),
            format!("{}{appendix}", body.trim()),
            format!("drafted by {generator}: check every claim before filing"),
        );
    }
    let note = match draft {
        None => "not drafted (--no-draft): issue.md is a template to fill in".to_owned(),
        Some(test) => format!(
            "not drafted ({}): issue.md is a template to fill in",
            test.error.as_deref().unwrap_or("no text came back")
        ),
    };
    let title = if summary.is_empty() {
        "Problem with OpenThrottle".to_owned()
    } else {
        head_chars(summary, 72).to_owned()
    };
    let body = format!(
        "## What happened\n\n{}\n\n## Steps to reproduce\n\n1. \n\n## Expected\n\n\n## Environment\n\nSee the report below.{appendix}",
        if summary.is_empty() {
            "<!-- What did you do, and what went wrong? -->"
        } else {
            summary
        }
    );
    (title, body, note)
}

/// `text` quoted for a POSIX shell.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The folder name for this run: seconds since the epoch, so runs sort by time.
fn stamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |at| at.as_secs())
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_paths_and_secrets_are_masked() {
        let text = "log at /Users/pat/.openthrottle/apex/logs\n\
                    Authorization: Bearer abc.def.ghi\n\
                    key sk-ant-0123456789abcdef in \"ghp_0123456789abcdefghij\",\n\
                    OPENAI_API_KEY=sk-short token: hunter2 password=swordfish\n\
                    url=https://example.com tokens counted: 12";
        let out = redact(text, "/Users/pat");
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

    #[test]
    fn the_last_lines_are_kept() {
        assert_eq!(last_lines("a\nb\nc\n", 2), "b\nc");
        assert_eq!(last_lines("a\nb", 5), "a\nb");
        assert_eq!(last_lines("a\nb", 0), "");
    }

    #[test]
    fn the_draft_input_keeps_the_newest_log_lines_within_budget() {
        let doctor = "d".repeat(10_000);
        let log = format!("{}NEWEST", "old\n".repeat(5_000));
        let input = draft_input(&doctor, Some(&log));
        assert!(input.chars().count() <= DRAFT_BUDGET, "{}", input.len());
        assert!(input.ends_with("NEWEST"));
        assert!(input.starts_with("ot doctor:\nddd"));
    }

    #[test]
    fn a_draft_becomes_the_issue_and_the_report_is_attached() {
        let draft = TextGenTest {
            generator: "claude · haiku".to_owned(),
            output: Some("otd exits on start\n\n## What happened\n\nIt exits.".to_owned()),
            ..TextGenTest::default()
        };
        let (title, body, note) = issue("it exits", "# report", Some(&draft));
        assert_eq!(title, "otd exits on start");
        assert!(body.starts_with("## What happened\n\nIt exits."));
        assert!(body.contains("<details>") && body.contains("# report"));
        assert!(note.contains("claude · haiku"));
    }

    #[test]
    fn without_a_draft_the_issue_is_a_template_saying_why() {
        let failed = TextGenTest {
            error: Some("text generation is off".to_owned()),
            ..TextGenTest::default()
        };
        let (title, body, note) = issue("", "# report", Some(&failed));
        assert_eq!(title, "Problem with OpenThrottle");
        assert!(body.starts_with("## What happened"));
        assert!(body.contains("# report"));
        assert!(note.contains("text generation is off"));
        let (title, _, note) = issue("chats stall", "# report", None);
        assert_eq!(title, "chats stall");
        assert!(note.contains("--no-draft"));
    }

    #[test]
    fn options_after_the_summary_are_options() -> anyhow::Result<()> {
        let args =
            Args::try_parse_from(["triage", "chats stall", "--out", "/tmp/x", "--no-draft"])?;
        assert_eq!(args.summary.as_deref(), Some("chats stall"));
        assert_eq!(args.out, Some(PathBuf::from("/tmp/x")));
        assert!(args.no_draft);
        Ok(())
    }

    #[test]
    fn titles_are_quoted_for_the_shell() {
        assert_eq!(shell_quote("it's broken"), r"'it'\''s broken'");
    }

    #[test]
    fn the_newest_log_file_is_picked() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("otd.log.1"), "old")?;
        let older = SystemTime::now() - std::time::Duration::from_secs(60);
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
}
