//! `cargo xtask validate-task --base <sha>`: a check scoped to what changed since `<sha>`.
//!
//! The full gate (`cargo xtask ci`) takes minutes; this is the narrower check of one task's work:
//! `cargo fmt --all --check`; then, when the change affects any crate, clippy and nextest over the
//! affected crates and their dependents; then each conditional check the changed files call for.
//! The changed files are the ones `cargo xtask affected` sees: committed since `--base`,
//! uncommitted and untracked. It stops at the first failure and prints each step's name.
//!
//! Clippy and nextest keep `--workspace`, so they build the same units as the gate and reuse its
//! cache; a `-p` selection would compile another feature set and leave a second copy of every crate
//! in `target/`. The nextest filter limits only which tests run.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

use anyhow::Context;

use crate::ci::{self, Step};
use crate::{
    Mode, affected, agent_config, boundaries, codegen, licenses, spacing, sqlx_prepare,
    test_layout, tokens,
};

/// The release watcher's script test: bash, jq and coreutils against a fake `gh`.
pub(crate) const RELEASE_FOLLOW_TEST: &[&str] = &["bash", ".github/scripts/release-follow.test.sh"];

/// The release build's file-time script's test: python3 and git in a throwaway repository.
pub(crate) const SOURCE_TIMES_TEST: &[&str] = &["python3", ".github/scripts/source-times.test.py"];

/// The Homebrew cask bump's test: bash on a made-up cask.
pub(crate) const BUMP_CASK_TEST: &[&str] = &["bash", ".github/scripts/bump-cask.test.sh"];

/// The release job's `gh release` wrapper's test: bash and git against a fake `gh`.
pub(crate) const RELEASE_WRITE_TEST: &[&str] = &["bash", ".github/scripts/release-write.test.sh"];

/// A check that runs only when the changed files call for it. Declared in the order the gate runs
/// them, which is the order they run here: first the ones that only read files, then the two that
/// compile ([`Check::compiles`]), which wait for clippy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Check {
    Boundaries,
    AgentConfig,
    Tokens,
    Spacing,
    TestLayout,
    SkillLayout,
    ReleaseFollow,
    SourceTimes,
    BumpCask,
    ReleaseWrite,
    Deny,
    Licenses,
    Codegen,
    SqlxPrepare,
}

impl Check {
    /// Whether it builds crates, so it is worth running only once clippy says they compile.
    fn compiles(self) -> bool {
        matches!(self, Self::Codegen | Self::SqlxPrepare)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Boundaries => "check-boundaries",
            Self::AgentConfig => "agent-config --check",
            Self::Codegen => "codegen --check",
            Self::Tokens => "tokens --check",
            Self::Spacing => "check-spacing",
            Self::TestLayout => "check-tests",
            Self::SqlxPrepare => "sqlx-prepare --check",
            Self::SkillLayout => "skill layout",
            Self::ReleaseFollow => "release-follow test",
            Self::SourceTimes => "source-times test",
            Self::BumpCask => "bump-cask test",
            Self::ReleaseWrite => "release-write test",
            Self::Deny => "cargo-deny",
            Self::Licenses => "licenses --check",
        }
    }

    fn step(self) -> Step {
        match self {
            Self::Boundaries => Step::Xtask(boundaries::run),
            Self::AgentConfig => Step::Xtask(|root| agent_config::run(root, Mode::Check)),
            Self::Codegen => Step::Xtask(|root| codegen::run(root, Mode::Check)),
            Self::Tokens => Step::Xtask(|root| tokens::run(root, Mode::Check)),
            Self::Spacing => Step::Xtask(spacing::run),
            Self::TestLayout => Step::Xtask(test_layout::run),
            Self::SqlxPrepare => Step::Xtask(|root| sqlx_prepare::run(root, Mode::Check)),
            Self::SkillLayout => {
                Step::Command(&["bash", "skills/ot-skill-sync/scripts/sync.sh", "--check"])
            }
            Self::ReleaseFollow => Step::Command(RELEASE_FOLLOW_TEST),
            Self::SourceTimes => Step::Command(SOURCE_TIMES_TEST),
            Self::BumpCask => Step::Command(BUMP_CASK_TEST),
            Self::ReleaseWrite => Step::Command(RELEASE_WRITE_TEST),
            Self::Deny => Step::Command(&["cargo", "deny", "--locked", "check"]),
            Self::Licenses => Step::Xtask(|root| licenses::run(root, Mode::Check)),
        }
    }
}

/// The conditional checks `files` call for. `uses_sqlx_query` says whether a changed source file
/// holds a `sqlx::query!` family call.
fn checks_for(files: &[String], uses_sqlx_query: impl Fn(&str) -> bool) -> BTreeSet<Check> {
    let mut checks = BTreeSet::new();
    for file in files {
        let file = file.as_str();
        let name = file.rsplit('/').next().unwrap_or(file);
        if file.starts_with("crates/ffi/") || file.starts_with("crates/ffi-bindgen/") {
            checks.insert(Check::Codegen);
        }
        if file.starts_with("databases/")
            || file.starts_with(".sqlx/")
            || ((file.starts_with("crates/") || file.starts_with("applications/"))
                && file.ends_with(".rs")
                && uses_sqlx_query(file))
        {
            checks.insert(Check::SqlxPrepare);
        }
        if file.starts_with("crates/ui/") && (file.ends_with(".css") || file.ends_with(".rs")) {
            checks.insert(Check::Spacing);
        }
        if file.starts_with("crates/design-tokens/") {
            checks.insert(Check::Tokens);
        }
        if name == "Cargo.toml" || file == "xtask/src/boundaries.rs" {
            checks.insert(Check::Boundaries);
        }
        if name == "Cargo.toml" || name == "Cargo.lock" || file == "deny.toml" {
            checks.insert(Check::Deny);
        }
        if name == "Cargo.toml"
            || name == "Cargo.lock"
            || file.starts_with("vendor/")
            || file.starts_with("crates/ui/assets/vendor/")
            || matches!(
                file,
                "licenses.toml" | "crates/app-core/assets/licenses.json.gz"
            )
        {
            checks.insert(Check::Licenses);
        }
        if file.starts_with("tests/") || file.contains("/tests/") {
            checks.insert(Check::TestLayout);
        }
        if file.starts_with(".github/scripts/")
            || (file.starts_with(".github/workflows/release") && file.ends_with(".yml"))
        {
            checks.insert(Check::ReleaseFollow);
            checks.insert(Check::SourceTimes);
            checks.insert(Check::BumpCask);
            checks.insert(Check::ReleaseWrite);
        }
        if matches!(
            file,
            ".agents/agent-config.json" | ".claude/settings.json" | ".mcp.json"
        ) {
            checks.insert(Check::AgentConfig);
        }
    }
    // The skill layout check takes seconds and looks at the checkout the gate runs in, so every
    // scoped run does it: a stale link shows up whatever the change touched.
    checks.insert(Check::SkillLayout);
    checks
}

/// `package(a)|package(b)…`, or `None` when no crate is affected.
fn nextest_filter(affected: &BTreeSet<String>) -> Option<String> {
    if affected.is_empty() {
        return None;
    }
    Some(
        affected
            .iter()
            .map(|name| format!("package({name})"))
            .collect::<Vec<_>>()
            .join("|"),
    )
}

pub(crate) fn run(root: &Path, base: &str) -> anyhow::Result<()> {
    let started = Instant::now();
    let scope = affected::scope(root, base)?;
    run_scope(root, &scope, "validate-task")?;
    println!("── validate-task passed in {:.0?}", started.elapsed());
    Ok(())
}

/// fmt, clippy and nextest over `scope`'s affected crates, and the conditional checks its files
/// call for; `name` heads a failure. Shared with `cargo xtask ci --base`.
pub(crate) fn run_scope(root: &Path, scope: &affected::Scope, name: &str) -> anyhow::Result<()> {
    let fail = |step: &str| format!("{name} failed at `{step}`");

    println!("── fmt");
    ci::run_command(root, "cargo", &["fmt", "--all", "--check"]).with_context(|| fail("fmt"))?;

    // Cheapest first: a drift check that fails after the tests costs the whole test run.
    let uses_sqlx_query = |file: &str| {
        std::fs::read_to_string(root.join(file)).is_ok_and(|text| text.contains("sqlx::query"))
    };
    let (compiling, reading): (Vec<Check>, Vec<Check>) = checks_for(&scope.files, uses_sqlx_query)
        .into_iter()
        .partition(|check| check.compiles());
    for check in reading {
        ci::run_step(root, check.name(), &check.step())?;
    }

    let filter = nextest_filter(&scope.affected);
    if filter.is_some() {
        println!("── clippy");
        ci::run_command(
            root,
            "cargo",
            &[
                "clippy",
                "--workspace",
                "--all-targets",
                "--locked",
                "--",
                "-D",
                "warnings",
            ],
        )
        .with_context(|| fail("clippy"))?;
    }
    for check in compiling {
        ci::run_step(root, check.name(), &check.step())?;
    }
    if let Some(filter) = filter {
        println!("── nextest ({} affected crates)", scope.affected.len());
        ci::run_command(
            root,
            "cargo",
            &["nextest", "run", "--workspace", "--locked", "-E", &filter],
        )
        .with_context(|| fail("nextest"))?;
    } else {
        println!("── no affected crates: skipping clippy and nextest");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checks(files: &[&str]) -> Vec<Check> {
        let files: Vec<String> = files.iter().map(|file| (*file).to_owned()).collect();
        checks_for(&files, |file| file.ends_with("/query.rs"))
            .into_iter()
            .collect()
    }

    #[test]
    fn the_release_scripts_and_workflows_call_for_their_tests() {
        for file in [
            ".github/scripts/release-follow.sh",
            ".github/scripts/source-times.py",
            ".github/scripts/release-write.sh",
            ".github/workflows/release-retry.yml",
            ".github/workflows/release.yml",
        ] {
            assert_eq!(
                checks(&[file]),
                [
                    Check::SkillLayout,
                    Check::ReleaseFollow,
                    Check::SourceTimes,
                    Check::BumpCask,
                    Check::ReleaseWrite
                ],
                "{file}"
            );
        }
        assert_eq!(checks(&[".github/workflows/ci.yml"]), [Check::SkillLayout]);
    }

    #[test]
    fn docs_call_for_no_conditional_check() {
        assert_eq!(
            checks(&["docs/browser.md", "README.md", "AGENTS.md"]),
            [Check::SkillLayout]
        );
    }

    #[test]
    fn plain_source_calls_for_no_conditional_check() {
        assert_eq!(
            checks(&["crates/domain/src/lib.rs", "xtask/src/ci.rs"]),
            [Check::SkillLayout]
        );
    }

    #[test]
    fn ffi_calls_for_codegen() {
        assert_eq!(
            checks(&["crates/ffi/src/lib.rs"]),
            [Check::SkillLayout, Check::Codegen]
        );
        assert_eq!(
            checks(&["crates/ffi-bindgen/src/main.rs"]),
            [Check::SkillLayout, Check::Codegen]
        );
    }

    #[test]
    fn a_migration_or_a_query_calls_for_sqlx_prepare() {
        assert_eq!(
            checks(&["databases/openthrottle/migrations/0003_x.sql"]),
            [Check::SkillLayout, Check::SqlxPrepare]
        );
        assert_eq!(
            checks(&[".sqlx/query-ab.json"]),
            [Check::SkillLayout, Check::SqlxPrepare]
        );
        assert_eq!(
            checks(&["crates/store/src/query.rs"]),
            [Check::SkillLayout, Check::SqlxPrepare]
        );
        assert_eq!(checks(&["crates/store/src/other.rs"]), [Check::SkillLayout]);
        // Only product code runs queries; xtask names the macro in strings and docs.
        assert_eq!(checks(&["xtask/src/query.rs"]), [Check::SkillLayout]);
    }

    #[test]
    fn ui_css_and_rsx_call_for_check_spacing() {
        let spacing = [Check::Spacing, Check::SkillLayout];
        assert_eq!(checks(&["crates/ui/assets/app.css"]), spacing);
        assert_eq!(checks(&["crates/ui/src/button.rs"]), spacing);
        assert_eq!(checks(&["crates/ui/README.md"]), [Check::SkillLayout]);
        assert_eq!(
            checks(&["crates/app-core/src/lib.rs"]),
            [Check::SkillLayout]
        );
    }

    #[test]
    fn design_tokens_call_for_tokens() {
        assert_eq!(
            checks(&["crates/design-tokens/tokens.toml"]),
            [Check::Tokens, Check::SkillLayout]
        );
    }

    #[test]
    fn a_manifest_calls_for_boundaries_and_deny() {
        assert_eq!(
            checks(&["crates/new/Cargo.toml"]),
            [
                Check::Boundaries,
                Check::SkillLayout,
                Check::Deny,
                Check::Licenses
            ]
        );
        assert_eq!(
            checks(&["Cargo.lock"]),
            [Check::SkillLayout, Check::Deny, Check::Licenses]
        );
    }

    #[test]
    fn what_ships_beside_the_lockfile_calls_for_licenses() {
        for file in [
            "vendor/tao/LICENSE",
            "licenses.toml",
            "crates/ui/assets/vendor/xterm/LICENSE",
            "crates/app-core/assets/licenses.json.gz",
        ] {
            assert_eq!(
                checks(&[file]),
                [Check::SkillLayout, Check::Licenses],
                "{file}"
            );
        }
    }

    #[test]
    fn a_tests_folder_calls_for_check_tests() {
        let layout = [Check::TestLayout, Check::SkillLayout];
        assert_eq!(checks(&["crates/store/tests/a.rs"]), layout);
        assert_eq!(checks(&["tests/b.rs"]), layout);
        assert_eq!(checks(&["crates/store/src/tests.rs"]), [Check::SkillLayout]);
    }

    #[test]
    fn every_scoped_run_checks_the_skill_layout() {
        assert_eq!(checks(&["skills/ot-plans/SKILL.md"]), [Check::SkillLayout]);
        assert_eq!(checks(&["crates/loop/src/runner.rs"]), [Check::SkillLayout]);
        assert_eq!(checks(&[]), [Check::SkillLayout]);
    }

    #[test]
    fn agent_config_calls_for_its_check() {
        assert_eq!(
            checks(&[".agents/agent-config.json"]),
            [Check::AgentConfig, Check::SkillLayout]
        );
    }

    #[test]
    fn checks_run_in_gate_order_once_each() {
        assert_eq!(
            checks(&[
                "skills/x/SKILL.md",
                "crates/ffi/a.rs",
                "crates/ffi/b.rs",
                "Cargo.toml"
            ]),
            [
                Check::Boundaries,
                Check::SkillLayout,
                Check::Deny,
                Check::Licenses,
                Check::Codegen
            ]
        );
    }

    #[test]
    fn the_filter_names_each_affected_package() {
        assert_eq!(nextest_filter(&BTreeSet::new()), None);
        let affected = BTreeSet::from(["ot-api".to_owned(), "ot-store".to_owned()]);
        assert_eq!(
            nextest_filter(&affected).as_deref(),
            Some("package(ot-api)|package(ot-store)")
        );
    }
}
