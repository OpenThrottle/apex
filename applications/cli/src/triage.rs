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
//! The report is `ot-triage`'s, which otd's `triage.prepare` uses too.
//!
//! With `--agent` there is no draft: the folder also gets the playbook and the source, and an agent's
//! own CLI starts in it, in this terminal (`triage_agent`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use clap::Parser;
use ot_client::{OtApiClient, TextGenTest};
use ot_git::Git;
use ot_triage::{
    Build, PLAYBOOK, PLAYBOOK_FILE, REPORT_FILE, Report, SOURCE_CLONE, SOURCE_FOLDER, SOURCE_URL,
    Source, SourceRequest, head_chars, tail_chars,
};

use crate::daemon::{Where, connect, probe};
use crate::triage_agent;

/// How long `ot doctor` may take.
const DOCTOR_LIMIT: Duration = Duration::from_secs(60);
/// How long fetching the source for `--agent` may take.
const SOURCE_LIMIT: Duration = Duration::from_secs(120);
/// Where OpenThrottle's issues are filed.
const ISSUE_REPO: &str = "OpenThrottle/apex";
/// The most characters of the report sent to the generator (its limit is 8,000).
const DRAFT_BUDGET: usize = 7_500;
/// The most characters of `ot doctor` kept in the draft's input; the log tail gets the rest.
const DOCTOR_BUDGET: usize = 4_000;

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
    /// Start an agent in this terminal to investigate, instead of drafting an issue: `claude`, `codex`
    /// or `antigravity`. With no value, the only one installed. It asks before it edits or runs
    /// anything, and works with no otd running.
    #[arg(long, value_name = "AGENT", num_args = 0..=1, default_missing_value = "")]
    agent: Option<String>,
    /// The model the agent uses, as its own `--model` takes it.
    #[arg(long, value_name = "ID", requires = "agent", value_parser = model)]
    model: Option<String>,
    /// Where to fetch the source from, for tests.
    #[arg(long, value_name = "URL", default_value = SOURCE_URL, hide = true)]
    source: String,
}

/// A model id, and not something the agent could take for a flag.
fn model(id: &str) -> Result<String, String> {
    match id.trim() {
        "" => Err("name a model".to_owned()),
        id if id.starts_with('-') => Err("a model id does not start with `-`".to_owned()),
        id => Ok(id.to_owned()),
    }
}

pub(crate) fn run(args: &Args) -> anyhow::Result<()> {
    // Before anything slow, as this is where a mistyped or missing agent is found.
    let agent = args
        .agent
        .as_deref()
        .map(triage_agent::choose)
        .transpose()?;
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

    if agent.is_some() {
        refuse_used_folder(args.out.as_deref())?;
        eprintln!("Collecting the report and OpenThrottle's source…");
    }

    let doctor = runtime.block_on(async {
        match std::env::current_exe() {
            Ok(ot) => ot_triage::doctor(&ot, &socket, &home, DOCTOR_LIMIT).await,
            Err(err) => format!("(could not run ot doctor: {err})"),
        }
    });
    let info = runtime.block_on(probe(&socket));
    let log_dir = info
        .as_ref()
        .and_then(|info| info.log_dir.as_deref().map(PathBuf::from))
        .or_else(|| socket.parent().map(|dir| dir.join("logs")));
    let log = log_dir
        .as_deref()
        .and_then(|dir| ot_triage::log_tail(dir, args.log_lines, &home));

    let out = match &args.out {
        Some(dir) => {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            dir.clone()
        }
        None => {
            let root = ot_triage::root(socket.parent().unwrap_or(Path::new(".")));
            ot_triage::new_folder(&root)
                .with_context(|| format!("making a folder in {}", root.display()))?
        }
    };
    if let Some((cli, program)) = agent {
        let folder = std::path::absolute(&out).unwrap_or(out);
        let clone = ot_triage::root(socket.parent().unwrap_or(Path::new("."))).join(SOURCE_CLONE);
        let (source, os) = runtime.block_on(async {
            tokio::join!(
                source(&args.source, &clone, &folder),
                ot_triage::os_description()
            )
        });
        let note = source.note();
        let report = Report {
            summary: summary.clone(),
            build: Some(Build {
                version: ot_client::version::version_str().to_owned(),
                track: format!("{:?}", ot_client::version::track()).to_lowercase(),
                os,
            }),
            no_daemon: info.is_none().then_some(socket),
            doctor,
            log,
            source: Some(source),
        }
        .markdown(&home);
        write(&folder.join(REPORT_FILE), &report)?;
        write(&folder.join(PLAYBOOK_FILE), PLAYBOOK)?;
        drop(runtime);
        eprintln!("{note}");
        eprintln!("folder: {}", folder.display());
        eprintln!(
            "Starting {}. What it reads there goes to its model provider.",
            cli.label
        );
        let prompt = triage_agent::prompt(&summary, &home);
        let model = args.model.as_deref();
        let code = triage_agent::start(cli, program.as_os_str(), &folder, model, &prompt)
            .with_context(|| format!("starting {}", program.display()))?;
        std::process::exit(code);
    }

    let input = draft_input(&doctor, log.as_ref().map(|log| log.tail.as_str()));
    let report = Report {
        summary: summary.clone(),
        doctor,
        log,
        ..Report::default()
    }
    .markdown(&home);
    let report_file = out.join(REPORT_FILE);
    write(&report_file, &report)?;

    let draft = if args.no_draft {
        None
    } else {
        Some(runtime.block_on(draft(&socket, &summary, &input)))
    };
    let (title, body, note) = issue(&summary, &report, draft.as_ref());
    let issue_file = out.join("issue.md");
    write(&issue_file, &body)?;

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
    println!();
    println!("To have an agent investigate in this terminal instead: ot triage --agent");
    Ok(())
}

fn write(file: &Path, text: &str) -> anyhow::Result<()> {
    std::fs::write(file, text).with_context(|| format!("writing {}", file.display()))
}

/// Refuse an `--out` that already has a `source`: the checkout goes there, and one that fails is
/// deleted.
fn refuse_used_folder(out: Option<&Path>) -> anyhow::Result<()> {
    let taken = out.map(|dir| dir.join(SOURCE_FOLDER));
    if let Some(taken) = taken.filter(|taken| taken.symlink_metadata().is_ok()) {
        bail!(
            "{} already exists: choose another --out folder",
            taken.display()
        );
    }
    Ok(())
}

/// Check out the source of this version of `ot`, which is installed together with otd.
async fn source(url: &str, clone: &Path, folder: &Path) -> Source {
    use ot_client::version::{Track, track, version_str};
    SourceRequest {
        git: &Git::new("git"),
        url,
        version: version_str(),
        dev: track() == Track::Dev,
        clone,
        into: &folder.join(SOURCE_FOLDER),
        limit: SOURCE_LIMIT,
    }
    .fetch()
    .await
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
