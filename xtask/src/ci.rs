//! `cargo xtask ci`: the whole local gate, in the order CI runs it, stopping at the first failure.
//!
//! While CI is paused (see the header of `.github/workflows/ci.yml`) this is the only gate, so run it
//! before every push. It checks the whole workspace rather than only the affected crates: locally
//! the cost is seconds, and a stale crate cannot slip through.
//!
//! Once every step has passed, it sweeps dead build units from this worktree's target dirs
//! (`cargo xtask sweep`). The sweep never fails the gate: an error is printed as a warning.

use std::path::Path;
use std::process::Command;
use std::time::Instant;

use anyhow::Context;

use crate::{
    Mode, agent_config, boundaries, codegen, spacing, sqlx_prepare, sweep, test_layout, tokens,
    workspace,
};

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

fn steps() -> Vec<(&'static str, Step)> {
    let mut steps = vec![
        ("fmt", Step::Command(&["cargo", "fmt", "--all", "--check"])),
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
            "nextest",
            Step::Command(&["cargo", "nextest", "run", "--workspace", "--locked"]),
        ),
        ("check-boundaries", Step::Xtask(boundaries::run)),
        (
            "agent-config --check",
            Step::Xtask(|root| agent_config::run(root, Mode::Check)),
        ),
        (
            "codegen --check",
            Step::Xtask(|root| codegen::run(root, Mode::Check)),
        ),
        (
            "tokens --check",
            Step::Xtask(|root| tokens::run(root, Mode::Check)),
        ),
        ("check-spacing", Step::Xtask(spacing::run)),
        ("check-tests", Step::Xtask(test_layout::run)),
        (
            "sqlx-prepare --check",
            Step::Xtask(|root| sqlx_prepare::run(root, Mode::Check)),
        ),
        (
            "skill layout",
            Step::Command(&["bash", "skills/ot-skill-sync/scripts/sync.sh", "--check"]),
        ),
        (
            "cargo-deny",
            Step::Command(&["cargo", "deny", "--locked", "check"]),
        ),
    ];
    if cfg!(target_os = "macos") {
        steps.push(("swift-smoke", Step::Xtask(codegen::swift_smoke)));
    }
    steps
}

pub(crate) fn run(root: &Path) -> anyhow::Result<()> {
    let started = Instant::now();
    for (name, step) in steps() {
        run_step(root, name, &step)?;
    }
    println!("── local gate passed in {:.0?}", started.elapsed());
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
