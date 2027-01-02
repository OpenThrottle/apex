//! `cargo xtask nightly`: the whole `ci` gate, then the agent drivers' `#[ignore]`d live tests.
//!
//! The live tests run a real turn on the user's own logins, so they never run from `ci`. Each CLI
//! runs alone: skipped when it is not installed or not signed in, retried once when it fails. One
//! whose every failure comes from the user's account ([`account_failure`]: no provider set up, no
//! credits left) counts as skipped too, without a retry. All of them run even when `ci` failed, and
//! the report keeps their failures apart from `ci`'s, so a broken driver is easy to tell from a
//! provider outage. The otd live tests stay manual.
//!
//! A red night has to be readable in the morning, from the worktree alone. So the gate's nextest
//! runs every test (`--no-fail-fast`), and `cargo xtask nightly` runs the night as a child of itself
//! ([`run`]) with the child's stdout and stderr in one pipe, copied to the terminal and to
//! `<target>/nightly/nightly.log`: that catches what the in-process checks print and what every
//! command they start prints, in order. The gate's `junit.xml` is copied beside the log before the
//! live tests overwrite it, and the free disk space at both ends is reported, never judged.

use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, bail};

use crate::{ci, workspace};

/// One CLI with live tests: the `live_<module>` it is tested in and the program it runs.
pub(crate) struct Cli {
    pub(crate) name: &'static str,
    pub(crate) module: &'static str,
    pub(crate) program: &'static str,
}

/// The 10 CLIs behind the 11 live tests in `crates/agents/tests/it/live_*.rs`.
pub(crate) const CLIS: &[Cli] = &[
    Cli {
        name: "cline",
        module: "live_cline",
        program: "cline",
    },
    Cli {
        name: "agy",
        module: "live_antigravity",
        program: "agy",
    },
    Cli {
        name: "codex",
        module: "live_codex",
        program: "codex",
    },
    Cli {
        name: "hermes",
        module: "live_hermes",
        program: "hermes",
    },
    Cli {
        name: "copilot",
        module: "live_copilot",
        program: "copilot",
    },
    Cli {
        name: "grok",
        module: "live_grok",
        program: "grok",
    },
    Cli {
        name: "opencode",
        module: "live_opencode",
        program: "opencode",
    },
    Cli {
        name: "pi",
        module: "live_pi",
        program: "pi",
    },
    Cli {
        name: "goose",
        module: "live_goose",
        program: "goose",
    },
    Cli {
        name: "cursor-agent",
        module: "live_cursor",
        program: "cursor-agent",
    },
];

/// Whether a CLI can run a live test at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Readiness {
    Ready,
    NotInstalled,
    NotSignedIn,
}

/// How one CLI's live tests ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    Passed,
    /// Failed for a reason of its own, and the retry did not pass.
    Failed,
    /// Could not run, or its account needs attention: the reason.
    Skipped(&'static str),
}

/// How one run of a CLI's live tests ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveRun {
    Passed,
    Failed,
    /// Every failed test failed because of the user's account: the reason.
    Account(&'static str),
}

/// The skip line for a CLI that cannot run, `None` when it can.
pub(crate) fn skip_reason(readiness: Readiness) -> Option<&'static str> {
    match readiness {
        Readiness::Ready => None,
        Readiness::NotInstalled => Some("not installed"),
        Readiness::NotSignedIn => Some("not signed in"),
    }
}

/// Run one CLI: skip it when it is not ready, else `run` it, and once more when it fails. An account
/// failure is a skip and is not retried; one on the retry does not excuse the failure before it.
pub(crate) fn run_cli(readiness: Readiness, mut run: impl FnMut() -> LiveRun) -> Outcome {
    if let Some(reason) = skip_reason(readiness) {
        return Outcome::Skipped(reason);
    }
    match run() {
        LiveRun::Passed => Outcome::Passed,
        LiveRun::Account(reason) => Outcome::Skipped(reason),
        LiveRun::Failed if run() == LiveRun::Passed => Outcome::Passed,
        LiveRun::Failed => Outcome::Failed,
    }
}

/// The account reason behind a failed nextest run, from its `output`: `None` unless every test that
/// did not pass is a plain `FAIL` with an account reason ([`account_reason`]). The summary's counts
/// must agree, so a timeout, a crash, a test that did not run and a build error are never excused.
pub(crate) fn account_failure(output: &str) -> Option<&'static str> {
    let lines: Vec<&str> = output.lines().collect();
    let end = lines
        .iter()
        .rposition(|line| line.trim_start().starts_with("Summary ["))?;
    let (_, summary) = lines[end].split_once(']')?;
    // Each test's output follows its `FAIL [` line; the summary repeats those lines without it.
    let reasons = lines[..end]
        .split(|line| line.trim_start().starts_with("FAIL ["))
        .skip(1)
        .map(account_reason)
        .collect::<Option<Vec<_>>>()?;
    let failed = count(summary, "failed")?;
    let all_ran = count(summary, "run")? == count(summary, "passed")? + failed;
    if all_ran && failed == reasons.len() {
        reasons.first().copied()
    } else {
        None
    }
}

/// The number before `word` in nextest's summary, `4 tests run: 1 passed, 3 failed, 602 skipped`.
/// `None` for the `3/4 tests run` of a run that was cut short.
fn count(summary: &str, word: &str) -> Option<usize> {
    let words: Vec<&str> = summary
        .split_whitespace()
        .map(|w| w.trim_end_matches([',', ':']))
        .filter(|w| !matches!(*w, "test" | "tests"))
        .collect();
    let at = words.iter().position(|w| *w == word)?;
    words.get(at.checked_sub(1)?)?.parse().ok()
}

/// The account reason one failed test's output shows: the events it prints hold exactly one
/// `Finished`, whose outcome is a usage limit or Hermes's own "no provider" error.
fn account_reason(output: &[&str]) -> Option<&'static str> {
    let mut outcomes = output.iter().flat_map(|line| finished_outcomes(line));
    let outcome = outcomes.next()?;
    if outcomes.next().is_some() {
        return None;
    }
    if outcome.starts_with("UsageLimited(UsageLimit {") {
        Some("usage limit or no credits")
    } else if outcome
        .starts_with("Error { message: \"Hermes is not connected to any AI provider yet. ")
    {
        Some("no provider set up")
    } else {
        None
    }
}

/// What follows each `Finished { outcome: ` in a line of `{:?}` output, leaving out any inside a
/// string: that is text a model or a tool wrote.
fn finished_outcomes(line: &str) -> Vec<&str> {
    const FINISHED: &str = "Finished { outcome: ";
    let mut found = Vec::new();
    let (mut quoted, mut escaped) = (false, false);
    for (at, c) in line.char_indices() {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if !quoted && let Some(outcome) = line[at..].strip_prefix(FINISHED) {
            found.push(outcome);
        }
    }
    found
}

/// The nextest filter that selects one CLI's live tests and no other.
pub(crate) fn filter(module: &str) -> String {
    format!("package(ot-agents) & test(/^{module}::/)")
}

/// What the report prints and whether the night failed.
pub(crate) struct Report {
    pub(crate) text: String,
    pub(crate) failed: bool,
}

/// The end-of-run report: a `ci` section and, apart from it, a `live drivers` section.
pub(crate) fn report(ci_error: Option<&str>, live: &[(&str, Outcome)]) -> Report {
    let mut text = String::from("── nightly report\n\nci\n");
    match ci_error {
        None => text.push_str("  passed\n"),
        Some(error) => text.push_str(&format!("  FAILED: {error}\n")),
    }
    let names = |wanted: &dyn Fn(&Outcome) -> bool| {
        let names: Vec<String> = live
            .iter()
            .filter(|(_, outcome)| wanted(outcome))
            .map(|(name, outcome)| match outcome {
                Outcome::Skipped(reason) => format!("{name} ({reason})"),
                _ => (*name).to_owned(),
            })
            .collect();
        if names.is_empty() {
            "none".to_owned()
        } else {
            names.join(", ")
        }
    };
    text.push_str("\nlive drivers\n");
    text.push_str(&format!(
        "  passed: {}\n",
        names(&|o| *o == Outcome::Passed)
    ));
    text.push_str(&format!(
        "  failed after retry: {}\n",
        names(&|o| *o == Outcome::Failed)
    ));
    text.push_str(&format!(
        "  skipped: {}\n",
        names(&|o| matches!(o, Outcome::Skipped(_)))
    ));
    let live_failed = live.iter().any(|(_, outcome)| *outcome == Outcome::Failed);
    Report {
        text,
        failed: ci_error.is_some() || live_failed,
    }
}

/// Find `program` on PATH.
fn on_path(program: &str) -> bool {
    env::var_os("PATH")
        .is_some_and(|paths| env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

fn home_dir(var: &str, default: &str) -> Option<PathBuf> {
    env::var_os(var)
        .map(PathBuf::from)
        .or_else(|| ot_platform::home_dir().map(|home| home.join(default)))
}

/// Sign-in the way ot-agents' account probing reads it, for the CLIs whose login is a file.
/// The others have no cheap probe: a missing login shows as a failed test, which is a skip only when
/// [`account_failure`] knows its text (Hermes with no provider).
fn signed_in(cli: &Cli) -> bool {
    let read = |var, default, file: &str| {
        home_dir(var, default).and_then(|dir| fs::read_to_string(dir.join(file)).ok())
    };
    match cli.name {
        "codex" => {
            env::var_os("OPENAI_API_KEY").is_some()
                || read("CODEX_HOME", ".codex", "auth.json").is_some_and(|s| !s.trim().is_empty())
        }
        "grok" => {
            env::var_os("XAI_API_KEY").is_some()
                || read("GROK_HOME", ".grok", "auth.json").is_some_and(|s| !s.trim().is_empty())
        }
        "copilot" => {
            env::var_os("COPILOT_GITHUB_TOKEN").is_some()
                || read("COPILOT_HOME", ".copilot", "config.json")
                    .is_some_and(|s| s.contains("lastLoggedInUser"))
        }
        _ => true,
    }
}

fn readiness(cli: &Cli) -> Readiness {
    if !on_path(cli.program) {
        Readiness::NotInstalled
    } else if !signed_in(cli) {
        Readiness::NotSignedIn
    } else {
        Readiness::Ready
    }
}

fn run_live(root: &Path, cli: &Cli) -> LiveRun {
    let filter = filter(cli.module);
    let mut command = workspace::cargo();
    // Every test reports, and without colour codes: `account_failure` reads the output.
    command.current_dir(root).args([
        "nextest",
        "run",
        "--workspace",
        "--run-ignored",
        "only",
        "--no-fail-fast",
        "--color",
        "never",
        "-E",
        &filter,
    ]);
    match workspace::run_keeping_stderr(&mut command) {
        Ok((true, _)) => LiveRun::Passed,
        Ok((false, output)) => account_failure(&output).map_or(LiveRun::Failed, LiveRun::Account),
        Err(error) => {
            eprintln!("{error:#}");
            LiveRun::Failed
        }
    }
}

/// Where nextest writes the gate's and every live run's `junit.xml`, from the workspace root: the
/// store dir in `.config/nextest.toml`, which does not follow `CARGO_TARGET_DIR`.
const JUNIT: &str = "target.noindex/nextest/default/junit.xml";

/// How long the log waits, once the night has ended, for output still in the pipe. A process the
/// night left behind holds the pipe open, and must not keep the nightly from ending.
const DRAIN_GRACE: Duration = Duration::from_secs(5);

/// The folder under the target directory that holds the log and the gate's `junit.xml`.
fn kept_dir(root: &Path) -> anyhow::Result<PathBuf> {
    let target = workspace::metadata_no_deps(root)?.target_directory;
    Ok(target.into_std_path_buf().join("nightly"))
}

/// `cargo xtask nightly`: the night itself when `logged`, else this program again as `logged`, with
/// everything it prints copied into the log.
pub(crate) fn run(root: &Path, logged: bool) -> anyhow::Result<()> {
    let dir = kept_dir(root)?;
    let log_path = dir.join("nightly.log");
    if logged {
        return night(root, &dir, &log_path);
    }
    fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let mut log = File::create(&log_path)
        .with_context(|| format!("could not create {}", log_path.display()))?;
    let start = format!("── nightly log: {}", log_path.display());
    println!("{start}");
    writeln!(log, "{start}")?;
    let program = env::current_exe().context("could not find the running xtask")?;
    let mut command = Command::new(program);
    command.current_dir(root).args(["nightly", "--logged"]);
    let status = tee(command, log, DRAIN_GRACE)?;
    if !status.success() {
        bail!(
            "the nightly ended with {status}; its log is {}",
            log_path.display()
        );
    }
    Ok(())
}

/// Run `command` with its stdout and stderr in one pipe, copying what comes through to stdout and to
/// `log`. Returns when it has exited and the pipe is closed, or `grace` after it exited.
fn tee(mut command: Command, mut log: File, grace: Duration) -> anyhow::Result<ExitStatus> {
    let (mut reader, writer) = io::pipe().context("could not make a pipe")?;
    command.stdout(writer.try_clone()?).stderr(writer);
    let mut child = command
        .spawn()
        .with_context(|| format!("could not start {command:?}"))?;
    // The command holds our copies of the write end: the pipe cannot close while they are open.
    drop(command);
    let (done, drained) = mpsc::channel();
    thread::spawn(move || {
        let mut chunk = [0; 8192];
        let mut log_failed = false;
        loop {
            let read = match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => &chunk[..read],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    eprintln!("could not read the night's output: {e}");
                    break;
                }
            };
            // Both are best effort: the pipe must keep draining, or the night blocks on it.
            let _ = io::stdout().write_all(read);
            if let Err(e) = log.write_all(read)
                && !log_failed
            {
                log_failed = true;
                eprintln!("the nightly log is incomplete: {e}");
            }
        }
        let _ = done.send(());
    });
    let status = child.wait().context("could not wait for the night")?;
    let _ = drained.recv_timeout(grace);
    Ok(status)
}

/// The free space of the disk `path` is on, as the report words it, or `unknown`. Information only:
/// the packaging steps print it too (`package::print_free_disk`).
pub(crate) fn free_space(path: &Path) -> String {
    workspace::output(Command::new("df").arg("-Pk").arg(path))
        .ok()
        .and_then(|output| available_kib(&output))
        .map_or_else(
            || "unknown".to_owned(),
            |kib| format!("{:.1} GiB", kib as f64 / (1024.0 * 1024.0)),
        )
}

/// The `Available` column of `df -Pk` for one path: the number before the capacity's `%`, since a
/// file system's name may hold spaces.
fn available_kib(df: &str) -> Option<u64> {
    let columns: Vec<&str> = df.lines().nth(1)?.split_whitespace().collect();
    let capacity = columns.iter().position(|column| column.ends_with('%'))?;
    columns.get(capacity.checked_sub(1)?)?.parse().ok()
}

/// Remove a `junit.xml` an earlier run left, so one found after the gate is the gate's own.
fn forget(path: &Path) -> anyhow::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("could not remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Copy the gate's `junit.xml` to `kept`: what the report says about it.
fn keep_junit(junit: &Path, kept: &Path) -> String {
    if !junit.is_file() {
        return "none: the gate wrote none".to_owned();
    }
    match fs::copy(junit, kept) {
        Ok(_) => kept.display().to_string(),
        Err(e) => format!("not copied: {e}"),
    }
}

/// The report's last section: what the night kept, and the disk it ran on.
fn kept_section(log: &Path, junit: &str, free_at_start: &str, free_at_end: &str) -> String {
    format!(
        "kept\n  log: {}\n  gate junit.xml: {junit}\n\n\
         free disk\n  at the start: {free_at_start}\n  at the end: {free_at_end}\n",
        log.display()
    )
}

fn night(root: &Path, dir: &Path, log_path: &Path) -> anyhow::Result<()> {
    let free_at_start = free_space(root);
    println!("── free disk: {free_at_start}");
    let junit = root.join(JUNIT);
    let kept_junit = dir.join("junit.xml");
    forget(&junit)?;
    forget(&kept_junit)?;
    let ci_error = ci::run_every_test(root).err().map(|e| format!("{e:#}"));
    // Before the live tests, whose nextest runs write the same file.
    let junit = keep_junit(&junit, &kept_junit);
    let mut live = Vec::new();
    for cli in CLIS {
        println!("── live: {}", cli.name);
        let outcome = run_cli(readiness(cli), || run_live(root, cli));
        if let Outcome::Skipped(reason) = outcome {
            println!("skipped: {} ({reason})", cli.name);
        }
        live.push((cli.name, outcome));
    }
    let report = report(ci_error.as_deref(), &live);
    println!("{}", report.text);
    println!(
        "{}",
        kept_section(log_path, &junit, &free_at_start, &free_space(root))
    );
    if report.failed {
        bail!("nightly failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cli_that_is_not_ready_is_skipped_and_never_run() {
        let mut runs = 0;
        let outcome = run_cli(Readiness::NotInstalled, || {
            runs += 1;
            LiveRun::Passed
        });
        assert_eq!(outcome, Outcome::Skipped("not installed"));
        assert_eq!(
            run_cli(Readiness::NotSignedIn, || LiveRun::Passed),
            Outcome::Skipped("not signed in")
        );
        assert_eq!(runs, 0);
    }

    #[test]
    fn a_failed_run_is_retried_once() {
        let mut results = [LiveRun::Failed, LiveRun::Passed].into_iter();
        assert_eq!(
            run_cli(Readiness::Ready, || results.next().unwrap()),
            Outcome::Passed
        );
        let mut runs = 0;
        let outcome = run_cli(Readiness::Ready, || {
            runs += 1;
            LiveRun::Failed
        });
        assert_eq!(outcome, Outcome::Failed);
        assert_eq!(runs, 2);
        let mut runs = 0;
        run_cli(Readiness::Ready, || {
            runs += 1;
            LiveRun::Passed
        });
        assert_eq!(runs, 1);
    }

    #[test]
    fn an_account_failure_is_skipped_without_a_retry() {
        let mut runs = 0;
        let outcome = run_cli(Readiness::Ready, || {
            runs += 1;
            LiveRun::Account("no provider set up")
        });
        assert_eq!(outcome, Outcome::Skipped("no provider set up"));
        assert_eq!(runs, 1);
        let report = report(None, &[("hermes", outcome)]);
        assert!(!report.failed);
        assert!(report.text.contains("failed after retry: none"));
        assert!(report.text.contains("skipped: hermes (no provider set up)"));
    }

    #[test]
    fn an_account_failure_on_the_retry_does_not_excuse_the_first_failure() {
        let mut results = [LiveRun::Failed, LiveRun::Account("no provider set up")].into_iter();
        assert_eq!(
            run_cli(Readiness::Ready, || results.next().unwrap()),
            Outcome::Failed
        );
    }

    // What the live tests printed on 2026-12-30: the panic of a failed `assert_success`.
    const NO_PROVIDER: &str = r#"assertion `left == right` failed: [SessionStarted { session_id: "01a2c92b-c6b8-761d-8ccd-996c4ee78729", model: None }, Other { kind: "system", raw: Object {"model": String(""), "type": String("system")} }, Finished { outcome: Error { message: "Hermes is not connected to any AI provider yet. Run `hermes model` to pick one, type `/login` in chat, or add a key with `hermes auth add <provider>`. (Advanced: put an API key such as OPENROUTER_API_KEY in ~/.openthrottle/hermes/01a2c92b-c6b8-761d-8ccd-996c4ee78729/.env.)" }, result: None, cost_usd: None, turns: None, usage: None, last_call_usage: None, context_window: None }]
      left: Error { message: "Hermes is not connected to any AI provider yet. Run `hermes model` to pick one, type `/login` in chat, or add a key with `hermes auth add <provider>`. (Advanced: put an API key such as OPENROUTER_API_KEY in ~/.openthrottle/hermes/01a2c92b-c6b8-761d-8ccd-996c4ee78729/.env.)" }
     right: Success"#;
    const NO_CREDITS: &str = r#"assertion `left == right` failed: [SessionStarted { session_id: "01a2c92b-c6b8-71f0-8414-4310a5fb19b0", model: None }, Other { kind: "system_notification", raw: Object {"msg": String("Please check your account with your provider to add more credits, then resend your message to continue."), "notificationType": String("creditsExhausted"), "type": String("systemNotification")} }, Finished { outcome: UsageLimited(UsageLimit { window: None, resets_at: None }), result: None, cost_usd: None, turns: Some(1), usage: Some(TokenUsage { input: 0, output: 0, cache_read: 0, cache_creation: 0 }), last_call_usage: None, context_window: None }]
      left: UsageLimited(UsageLimit { window: None, resets_at: None })
     right: Success"#;
    // Made up: the resumed turn answered, and wrongly, quoting both account outcomes.
    const WRONG_ANSWER: &str = r#"the resumed turn remembers: [Text("I \"saw\" Finished { outcome: UsageLimited(UsageLimit { window: None } and Hermes is not connected to any AI provider yet. "), Finished { outcome: Success, result: None, cost_usd: None, turns: Some(1), usage: None, last_call_usage: None, context_window: None }]"#;

    /// Nextest's output for a run where each of `panics` is one failed test, ending in `summary`.
    fn nextest(panics: &[&str], summary: &str) -> String {
        let total = panics.len();
        let status = |i: usize| {
            format!(
                "        FAIL [   5.928s] ({}/{total}) ot-agents::it live_x::t{i}\n",
                i + 1
            )
        };
        let mut text = format!(
            "    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.41s\n\
             ────────────\n    Starting {total} tests across 2 binaries (602 tests and 67 binaries skipped)\n"
        );
        for (i, panic) in panics.iter().enumerate() {
            text.push_str(&status(i));
            text.push_str(&format!(
                "  stdout ───\n\n    running 1 test\n    test live_x::t{i} ... FAILED\n\n    \
                 test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 158 filtered out; finished in 5.92s\n\n  \
                 stderr ───\n\n    thread 'live_x::t{i}' (1724234) panicked at crates/agents/tests/it/live_x.rs:52:5:\n    \
                 {panic}\n    note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n\n"
            ));
        }
        text.push_str(&format!(
            "────────────\n     Summary [   6.158s] {summary}\n"
        ));
        (0..total).for_each(|i| text.push_str(&status(i)));
        text.push_str("error: test run failed\n");
        text
    }

    #[test]
    fn account_failures_are_named() {
        let hermes = nextest(
            &[NO_PROVIDER; 3],
            "3 tests run: 0 passed, 3 failed, 601 skipped",
        );
        assert_eq!(account_failure(&hermes), Some("no provider set up"));
        let goose = nextest(&[NO_CREDITS], "1 test run: 0 passed, 1 failed, 603 skipped");
        assert_eq!(account_failure(&goose), Some("usage limit or no credits"));
        let one_passed = nextest(
            &[NO_CREDITS],
            "2 tests run: 1 passed (1 slow), 1 failed, 602 skipped",
        );
        assert_eq!(
            account_failure(&one_passed),
            Some("usage limit or no credits")
        );
    }

    #[test]
    fn a_real_failure_or_a_mix_is_not_an_account_failure() {
        let one = "1 test run: 0 passed, 1 failed, 603 skipped";
        let network = NO_PROVIDER.replace(
            "Hermes is not connected to any AI provider yet.",
            "Connection error.",
        );
        let twice = format!("{NO_CREDITS}\n    {NO_CREDITS}");
        for panic in [WRONG_ANSWER, &network, &twice, "the turn reports its usage"] {
            assert_eq!(account_failure(&nextest(&[panic], one)), None, "{panic}");
        }
        let two = "2 tests run: 0 passed, 2 failed, 602 skipped";
        for mix in [[NO_CREDITS, WRONG_ANSWER], [WRONG_ANSWER, NO_PROVIDER]] {
            assert_eq!(account_failure(&nextest(&mix, two)), None);
        }
    }

    #[test]
    fn a_run_whose_summary_does_not_add_up_is_not_an_account_failure() {
        for summary in [
            "2 tests run: 0 passed, 1 failed, 1 timed out, 602 skipped",
            "2 tests run: 0 passed, 2 failed, 602 skipped",
            "1/2 tests run: 0 passed, 1 failed, 602 skipped",
        ] {
            let output = nextest(&[NO_CREDITS], summary);
            assert_eq!(account_failure(&output), None, "{summary}");
        }
        assert_eq!(
            account_failure("error: could not compile `ot-agents`"),
            None
        );
    }

    #[test]
    fn the_filter_selects_one_module_of_ot_agents() {
        assert_eq!(filter("live_pi"), "package(ot-agents) & test(/^live_pi::/)");
        assert_eq!(CLIS.len(), 10);
        assert!(
            CLIS.iter()
                .all(|c| !c.module.contains("chat") && !c.module.contains("loop"))
        );
    }

    #[test]
    fn the_report_keeps_live_failures_apart_from_ci() {
        let live = [
            ("pi", Outcome::Passed),
            ("codex", Outcome::Failed),
            ("grok", Outcome::Skipped("not installed")),
        ];
        let report = report(None, &live);
        assert!(report.failed);
        assert!(report.text.contains("ci\n  passed"));
        assert!(report.text.contains("live drivers\n  passed: pi"));
        assert!(report.text.contains("failed after retry: codex"));
        assert!(report.text.contains("skipped: grok (not installed)"));
    }

    #[test]
    fn the_log_holds_both_streams_and_the_exit_status_comes_through() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("night.log");
        let mut command = Command::new(ot_platform::shell::sh_here());
        command.args(["-c", "echo out; echo err >&2; sh -c 'echo child'; exit 3"]);
        let status = tee(command, File::create(&path).unwrap(), DRAIN_GRACE).unwrap();
        assert_eq!(status.code(), Some(3));
        assert_eq!(fs::read_to_string(&path).unwrap(), "out\nerr\nchild\n");
    }

    #[test]
    fn a_process_left_behind_does_not_hold_the_nightly_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("night.log");
        let mut command = Command::new(ot_platform::shell::sh_here());
        command.args(["-c", "sleep 30 & echo done"]);
        let started = std::time::Instant::now();
        let grace = Duration::from_millis(500);
        let status = tee(command, File::create(&path).unwrap(), grace).unwrap();
        assert!(status.success());
        assert!(started.elapsed() < Duration::from_secs(20));
        assert_eq!(fs::read_to_string(&path).unwrap(), "done\n");
    }

    #[test]
    fn the_free_space_is_the_available_column_of_df() {
        let df = "Filesystem 1024-blocks Used Available Capacity Mounted on\n\
                  map auto home 1000 400 600 40% /System/Volumes/Data\n";
        assert_eq!(available_kib(df), Some(600));
        assert_eq!(available_kib("df: no such file"), None);
        // Windows has no `df`.
        #[cfg(unix)]
        assert!(free_space(Path::new("/")).ends_with(" GiB"));
    }

    #[test]
    fn only_the_junit_of_this_gate_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (junit, kept) = (dir.path().join("junit.xml"), dir.path().join("kept.xml"));
        fs::write(&junit, "an earlier run").unwrap();
        forget(&junit).unwrap();
        forget(&kept).unwrap();
        assert_eq!(keep_junit(&junit, &kept), "none: the gate wrote none");
        fs::write(&junit, "the gate").unwrap();
        assert_eq!(keep_junit(&junit, &kept), kept.display().to_string());
        fs::write(&junit, "a live run").unwrap();
        assert_eq!(fs::read_to_string(&kept).unwrap(), "the gate");
    }

    #[test]
    fn the_junit_path_is_where_nextest_writes_it() {
        let root = workspace::root().unwrap();
        let config = fs::read_to_string(root.join(".config/nextest.toml")).unwrap();
        let config: toml::Table = config.parse().unwrap();
        let store = config["store"]["dir"].as_str().unwrap();
        let file = config["profile"]["default"]["junit"]["path"]
            .as_str()
            .unwrap();
        assert_eq!(JUNIT, format!("{store}/default/{file}"));
    }

    #[test]
    fn the_report_names_the_log_and_the_disk_at_both_ends() {
        let text = kept_section(
            Path::new("/t/nightly.log"),
            "/t/junit.xml",
            "40.0 GiB",
            "2.5 GiB",
        );
        assert!(text.contains("log: /t/nightly.log"));
        assert!(text.contains("gate junit.xml: /t/junit.xml"));
        assert!(text.contains("at the start: 40.0 GiB\n  at the end: 2.5 GiB"));
    }

    #[test]
    fn skips_alone_pass_and_a_ci_failure_alone_fails() {
        let live = [("pi", Outcome::Skipped("not signed in"))];
        assert!(!report(None, &live).failed);
        let red = report(Some("clippy"), &live);
        assert!(red.failed);
        assert!(red.text.contains("FAILED: clippy"));
    }
}
