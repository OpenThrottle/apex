//! `cargo xtask nightly`: the whole `ci` gate, then the agent drivers' `#[ignore]`d live tests.
//!
//! The live tests run a real turn on the user's own logins, so they never run from `ci`. Each CLI
//! runs alone: skipped when it is not installed or not signed in, retried once when it fails. All
//! of them run even when `ci` failed, and the report keeps their failures apart from `ci`'s, so a
//! broken driver is easy to tell from a provider outage. The otd live tests stay manual.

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
    /// Failed twice: the first run and the retry.
    Failed,
    Skipped(&'static str),
}

/// The skip line for a CLI that cannot run, `None` when it can.
pub(crate) fn skip_reason(readiness: Readiness) -> Option<&'static str> {
    match readiness {
        Readiness::Ready => None,
        Readiness::NotInstalled => Some("not installed"),
        Readiness::NotSignedIn => Some("not signed in"),
    }
}

/// Run one CLI: skip it when it is not ready, else `run` it, and once more when it fails.
pub(crate) fn run_cli(readiness: Readiness, mut run: impl FnMut() -> bool) -> Outcome {
    if let Some(reason) = skip_reason(readiness) {
        return Outcome::Skipped(reason);
    }
    if run() || run() {
        Outcome::Passed
    } else {
        Outcome::Failed
    }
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
/// The others have no cheap probe: a missing login shows as a failed test, not a skip.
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

fn run_live(root: &Path, cli: &Cli) -> bool {
    let filter = filter(cli.module);
    let mut command = workspace::cargo();
    command.current_dir(root).args([
        "nextest",
        "run",
        "--workspace",
        "--run-ignored",
        "only",
        "-E",
        &filter,
    ]);
    workspace::run(&mut command).is_ok()
}

pub(crate) fn run(root: &Path) -> anyhow::Result<()> {
    let ci_error = ci::run(root, None).err().map(|e| format!("{e:#}"));
    let mut live = Vec::new();
    for cli in CLIS {
        println!("── live: {}", cli.name);
        let ready = readiness(cli);
        if let Some(reason) = skip_reason(ready) {
            println!("skipped: {} {reason}", cli.name);
        }
        let outcome = run_cli(ready, || run_live(root, cli));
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
            true
        });
        assert_eq!(outcome, Outcome::Skipped("not installed"));
        assert_eq!(
            run_cli(Readiness::NotSignedIn, || true),
            Outcome::Skipped("not signed in")
        );
        assert_eq!(runs, 0);
    }

    #[test]
    fn a_failed_run_is_retried_once() {
        let mut results = vec![false, true].into_iter();
        assert_eq!(
            run_cli(Readiness::Ready, || results.next().unwrap_or(false)),
            Outcome::Passed
        );
        let mut runs = 0;
        let outcome = run_cli(Readiness::Ready, || {
            runs += 1;
            false
        });
        assert_eq!(outcome, Outcome::Failed);
        assert_eq!(runs, 2);
        let mut runs = 0;
        run_cli(Readiness::Ready, || {
            runs += 1;
            true
        });
        assert_eq!(runs, 1);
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
