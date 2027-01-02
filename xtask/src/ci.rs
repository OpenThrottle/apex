//! `cargo xtask ci`: the local gate, cheapest checks first, stopping at the first failure.
//!
//! While CI is paused (see the header of `.github/workflows/ci.yml`) this is the only gate. With
//! no argument it checks the whole workspace: every crate's clippy and tests, every drift check,
//! cargo-deny and, on macOS, the Swift smoke build. That takes 15-25 minutes on a cold worktree,
//! so a branch is checked with `--base <rev>` instead (the loop's final list, and what a PR's
//! Testing section names): fmt, then clippy and nextest over the crates the branch's changes
//! affect and their dependents, the drift checks the changed files call for (the same as
//! `cargo xtask validate-task`), and the Swift smoke build when `ot-ffi` is affected or `native/`
//! changed. A change the scope cannot reason about (see [`UNSCOPED`]) runs the whole gate. The
//! whole gate still runs on `main` (AGENTS.md § Commands). There, `cargo xtask nightly` runs it
//! through [`run_every_test`], whose test step does not stop at the first failing test.
//!
//! Once every step has passed, it sweeps dead build units from this worktree's target dirs
//! (`cargo xtask sweep`). The sweep never fails the gate: an error is printed as a warning.

use std::path::Path;
use std::process::Command;
use std::time::Instant;

use anyhow::Context;

use crate::{
    Mode, affected, agent_config, app_icon, boundaries, codegen, licenses, spacing, sqlx_prepare,
    sweep, test_layout, tokens, validate_task, workspace,
};

/// Files and folders whose change the scoped gate cannot reason about: the toolchain, the
/// lockfile and the root manifest, workspace-wide lint and build settings, the nextest config,
/// xtask itself (which runs the gate) and fixtures shared across crates. Any of them changed runs
/// the whole gate, except an xtask file on [`XTASK_EXEMPT`].
const UNSCOPED: &[&str] = &[
    "rust-toolchain.toml",
    "Cargo.lock",
    "Cargo.toml",
    "clippy.toml",
    "rustfmt.toml",
    "deny.toml",
    ".cargo/",
    ".config/",
    "xtask/",
    "fixtures/",
    "tests/support/",
];

/// The xtask files that cannot change a gate verdict for any other crate: subcommands that
/// package, run or profile the app (`verify-app` scenarios, packaging, signing, repros), none of
/// which a gate step (`ci.rs`, `validate_task.rs`, `affected.rs`, `workspace.rs`, `test_bins.rs`)
/// calls. A change to one is scoped like crate source: clippy and nextest over `xtask`. A file
/// not listed here, new ones included, runs the whole gate, so forgetting one is safe. Add a file
/// only after reading its callers.
const XTASK_EXEMPT: &[&str] = &[
    "xtask/src/apple.rs",
    "xtask/src/daemon_repro.rs",
    "xtask/src/dev_app.rs",
    "xtask/src/device_server.rs",
    "xtask/src/local_signing.rs",
    "xtask/src/nightly.rs",
    "xtask/src/package.rs",
    "xtask/src/package_dioxus.rs",
    "xtask/src/port_palettes.rs",
    "xtask/src/profile_app.rs",
    "xtask/src/terminal_timing.rs",
    "xtask/src/verify_app.rs",
    "xtask/src/verify_sandbox.rs",
];

/// The first changed file the scope cannot reason about, if any.
fn unscoped(files: &[String]) -> Option<&str> {
    files.iter().map(String::as_str).find(|file| {
        !XTASK_EXEMPT.contains(file)
            && UNSCOPED.iter().any(|entry| {
                if entry.ends_with('/') {
                    file.starts_with(entry)
                } else {
                    file == entry
                }
            })
    })
}

/// Whether the scoped gate runs the Swift smoke build: the bindings' crate is affected, or the
/// Swift side changed.
fn needs_swift_smoke(scope: &affected::Scope) -> bool {
    scope.affected.contains("ot-ffi") || scope.files.iter().any(|file| file.starts_with("native/"))
}

/// Whether the scoped gate checks the compiled app icon: the `.icon` or its compiled copy changed.
fn needs_app_icon_check(scope: &affected::Scope) -> bool {
    scope.files.iter().any(|file| {
        file.starts_with(&format!("{}/", app_icon::ICON_SOURCE))
            || file.starts_with(&format!("{}/", app_icon::COMPILED))
    })
}

/// One step of the gate.
pub(crate) enum Step {
    /// A command to run from the workspace root.
    Command(&'static [&'static str]),
    /// An xtask check, called in-process.
    Xtask(fn(&Path) -> anyhow::Result<()>),
}

/// Print a step's name, run it from `root` and name it in the error when it fails.
pub(crate) fn run_step(root: &Path, name: &str, step: &Step) -> anyhow::Result<()> {
    println!("── {name}");
    match step {
        Step::Command(argv) => {
            let (program, args) = argv.split_first().context("empty command")?;
            run_command(root, program, args)
        }
        Step::Xtask(check) => check(root),
    }
    .with_context(|| format!("local gate failed at `{name}`"))
}

/// Run `program` with `args` from `root`, through the toolchain's cargo when it is `cargo`.
pub(crate) fn run_command(root: &Path, program: &str, args: &[&str]) -> anyhow::Result<()> {
    let mut command = if program == "cargo" {
        workspace::cargo()
    } else {
        Command::new(program)
    };
    workspace::run(command.current_dir(root).args(args))
}

/// How far the whole gate's test step goes once a test has failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tests {
    /// Nextest's default: stop, so a red gate is red early.
    StopAtFailure,
    /// The nightly: run the rest, so one night reports every failure.
    RunAll,
}

impl Tests {
    fn argv(self) -> &'static [&'static str] {
        match self {
            Self::StopAtFailure => &["cargo", "nextest", "run", "--workspace", "--locked"],
            Self::RunAll => &[
                "cargo",
                "nextest",
                "run",
                "--workspace",
                "--locked",
                "--no-fail-fast",
            ],
        }
    }
}

/// The whole gate's steps, cheapest first. A gate stops at its first failure, so a check that takes
/// seconds must not wait behind the test run: 7 of 49 red loop gates in December 2026 failed on a
/// drift check after every test had passed, 5 to 16 minutes in. fmt and the checks that only read
/// files come first, then clippy, then the two drift checks that compile, then the tests.
fn steps(tests: Tests) -> Vec<(&'static str, Step)> {
    let mut steps = vec![
        ("fmt", Step::Command(&["cargo", "fmt", "--all", "--check"])),
        ("check-boundaries", Step::Xtask(boundaries::run)),
        (
            "agent-config --check",
            Step::Xtask(|root| agent_config::run(root, Mode::Check)),
        ),
        (
            "tokens --check",
            Step::Xtask(|root| tokens::run(root, Mode::Check)),
        ),
        (
            "app-icon --check",
            Step::Xtask(|root| app_icon::run(root, Mode::Check)),
        ),
        ("check-spacing", Step::Xtask(spacing::run)),
        ("check-tests", Step::Xtask(test_layout::run)),
        (
            "skill layout",
            Step::Command(&["bash", "skills/ot-skill-sync/scripts/sync.sh", "--check"]),
        ),
        (
            "release-follow test",
            Step::Command(validate_task::RELEASE_FOLLOW_TEST),
        ),
        (
            "source-times test",
            Step::Command(validate_task::SOURCE_TIMES_TEST),
        ),
        (
            "bump-cask test",
            Step::Command(validate_task::BUMP_CASK_TEST),
        ),
        (
            "release-write test",
            Step::Command(validate_task::RELEASE_WRITE_TEST),
        ),
        (
            "cargo-deny",
            Step::Command(&["cargo", "deny", "--locked", "check"]),
        ),
        (
            "licenses --check",
            Step::Xtask(|root| licenses::run(root, Mode::Check)),
        ),
        (
            "clippy",
            Step::Command(&[
                "cargo",
                "clippy",
                "--workspace",
                "--all-targets",
                "--locked",
                "--",
                "-D",
                "warnings",
            ]),
        ),
        (
            "codegen --check",
            Step::Xtask(|root| codegen::run(root, Mode::Check)),
        ),
        (
            "sqlx-prepare --check",
            Step::Xtask(|root| sqlx_prepare::run(root, Mode::Check)),
        ),
        ("nextest", Step::Command(tests.argv())),
    ];
    if cfg!(target_os = "macos") {
        steps.push(("swift-smoke", Step::Xtask(codegen::swift_smoke)));
    }
    steps
}

/// The whole gate, or with `base` the gate scoped to what changed since its merge-base.
pub(crate) fn run(root: &Path, base: Option<&str>) -> anyhow::Result<()> {
    gate(root, base, Tests::StopAtFailure)
}

/// The whole gate for the nightly: it still stops at the first failing step, but its test step runs
/// every test.
pub(crate) fn run_every_test(root: &Path) -> anyhow::Result<()> {
    gate(root, None, Tests::RunAll)
}

/// [`run`] and [`run_every_test`]; `tests` applies to the whole gate, the only one the nightly runs.
fn gate(root: &Path, base: Option<&str>, tests: Tests) -> anyhow::Result<()> {
    let started = Instant::now();
    let scoped = match base {
        Some(base) => {
            let scope = affected::scope(root, base)?;
            match unscoped(&scope.files) {
                Some(file) => {
                    println!(
                        "── {file} changed, which the scope cannot reason about: the whole gate"
                    );
                    None
                }
                None => Some(scope),
            }
        }
        None => None,
    };
    match scoped {
        Some(scope) => {
            println!(
                "── scoped to {} changed files and {} affected crates since {}",
                scope.files.len(),
                scope.affected.len(),
                base.unwrap_or_default()
            );
            validate_task::run_scope(root, &scope, "local gate")?;
            if cfg!(target_os = "macos") && needs_swift_smoke(&scope) {
                run_step(root, "swift-smoke", &Step::Xtask(codegen::swift_smoke))?;
            }
            if needs_app_icon_check(&scope) {
                run_step(
                    root,
                    "app-icon --check",
                    &Step::Xtask(|root| app_icon::run(root, Mode::Check)),
                )?;
            }
            println!("── scoped local gate passed in {:.0?}", started.elapsed());
        }
        None => {
            for (name, step) in steps(tests) {
                run_step(root, name, &step)?;
            }
            println!("── local gate passed in {:.0?}", started.elapsed());
        }
    }
    // Only after a pass, and never fatal: the sweep is housekeeping, not part of the gate.
    println!("── sweep");
    let options = sweep::Options {
        min_age_minutes: sweep::DEFAULT_MIN_AGE_MINUTES,
        dry_run: false,
        all_worktrees: false,
    };
    if let Err(error) = sweep::run(root, &options) {
        eprintln!("sweep failed: {error:#}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn files(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn what_only_reads_files_runs_before_what_compiles_and_the_tests_come_last() {
        let names: Vec<&str> = steps(Tests::StopAtFailure)
            .iter()
            .map(|(name, _)| *name)
            .collect();
        let at = |name: &str| names.iter().position(|step| *step == name);
        assert_eq!(at("fmt"), Some(0));
        for cheap in [
            "check-boundaries",
            "check-spacing",
            "skill layout",
            "cargo-deny",
        ] {
            assert!(at(cheap) < at("clippy"), "{cheap}");
        }
        for compiles in ["clippy", "codegen --check", "sqlx-prepare --check"] {
            assert!(at(compiles) < at("nextest"), "{compiles}");
        }
    }

    #[test]
    fn only_the_nightly_runs_the_tests_past_a_failure() {
        let nextest = |tests| {
            steps(tests)
                .into_iter()
                .find_map(|(name, step)| match step {
                    Step::Command(argv) if name == "nextest" => Some(argv),
                    _ => None,
                })
                .unwrap()
        };
        assert!(!nextest(Tests::StopAtFailure).contains(&"--no-fail-fast"));
        assert!(nextest(Tests::RunAll).contains(&"--no-fail-fast"));
    }

    #[test]
    fn docs_and_crate_sources_can_be_scoped() {
        assert_eq!(
            unscoped(&files(&[
                "AGENTS.md",
                "skills/ot-plans/SKILL.md",
                "crates/loop/src/runner.rs",
                "crates/loop/Cargo.toml",
                "crates/loop/tests/it/main.rs",
                "native/apple/App.swift",
            ])),
            None
        );
    }

    #[test]
    fn what_the_scope_cannot_reason_about_runs_the_whole_gate() {
        for file in [
            "rust-toolchain.toml",
            "Cargo.lock",
            "Cargo.toml",
            "clippy.toml",
            ".cargo/config.toml",
            ".config/nextest.toml",
            "xtask/src/ci.rs",
            "fixtures/replays/claude/a.jsonl",
            "tests/support/bins.rs",
        ] {
            assert_eq!(unscoped(&files(&["README.md", file])), Some(file), "{file}");
        }
    }

    #[test]
    fn an_exempt_xtask_file_can_be_scoped() {
        assert_eq!(
            unscoped(&files(&["xtask/src/verify_app.rs", "xtask/src/package.rs"])),
            None
        );
    }

    #[test]
    fn an_unlisted_xtask_file_runs_the_whole_gate() {
        for file in [
            "xtask/src/brand_new.rs",
            "xtask/src/boundaries.rs",
            "xtask/Cargo.toml",
        ] {
            assert_eq!(
                unscoped(&files(&["xtask/src/verify_app.rs", file])),
                Some(file),
                "{file}"
            );
        }
    }

    #[test]
    fn an_exempt_file_does_not_hide_an_unscoped_one() {
        assert_eq!(
            unscoped(&files(&[
                "xtask/src/verify_app.rs",
                "Cargo.lock",
                "xtask/src/dev_app.rs"
            ])),
            Some("Cargo.lock")
        );
    }

    #[test]
    fn the_swift_smoke_build_runs_when_the_bindings_or_the_swift_side_change() {
        let scope = |affected: &[&str], changed: &[&str]| affected::Scope {
            files: files(changed),
            affected: affected
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<BTreeSet<_>>(),
        };
        assert!(needs_swift_smoke(&scope(
            &["ot-domain", "ot-ffi"],
            &["crates/domain/src/a.rs"]
        )));
        assert!(needs_swift_smoke(&scope(&[], &["native/apple/App.swift"])));
        assert!(!needs_swift_smoke(&scope(
            &["ot-loop", "ot-service"],
            &["crates/loop/src/a.rs"]
        )));
        assert!(!needs_swift_smoke(&scope(&[], &["AGENTS.md"])));
    }
}
