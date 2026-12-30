//! `cargo xtask nightly`: the whole `ci` gate, then the agent drivers' `#[ignore]`d live tests.
//!
//! The live tests run a real turn on the user's own logins, so they never run from `ci`. Each CLI
//! runs alone: skipped when it is not installed or not signed in, retried once when it fails. One
//! whose every failure comes from the user's account ([`account_failure`]: no provider set up, no
//! credits left) counts as skipped too, without a retry. All of them run even when `ci` failed, and
//! the report keeps their failures apart from `ci`'s, so a broken driver is easy to tell from a
//! provider outage. The otd live tests stay manual.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::bail;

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
        .or_else(|| env::var_os("HOME").map(|home| Path::new(&home).join(default)))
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

pub(crate) fn run(root: &Path) -> anyhow::Result<()> {
    let ci_error = ci::run(root, None).err().map(|e| format!("{e:#}"));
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
    fn skips_alone_pass_and_a_ci_failure_alone_fails() {
        let live = [("pi", Outcome::Skipped("not signed in"))];
        assert!(!report(None, &live).failed);
        let red = report(Some("clippy"), &live);
        assert!(red.failed);
        assert!(red.text.contains("FAILED: clippy"));
    }
}
