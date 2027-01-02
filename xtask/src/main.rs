//! `cargo xtask <command>`: the repo's own automation, in Rust so it needs nothing but cargo.

mod affected;
mod agent_config;
mod app_icon;
mod apple;
mod boundaries;
mod check;
mod ci;
mod codegen;
mod daemon_repro;
mod dev_app;
mod device_server;
#[cfg(all(test, unix))]
mod install_script;
mod licenses;
mod local_signing;
mod nightly;
mod package;
mod package_dioxus;
mod port_palettes;
mod process_group;
mod profile_app;
mod spacing;
mod sqlx_prepare;
mod sweep;
mod terminal_timing;
mod test_bins;
mod test_db;
mod test_layout;
mod tokens;
mod validate_task;
mod verify_app;
mod verify_sandbox;
mod workspace;

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(name = "cargo xtask", about = "Repo automation for apex")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the whole local gate (fmt, clippy, nextest, every drift check, deny, and on macOS the
    /// Swift smoke build), stopping at the first failure. With `--base`, only what the changes
    /// since its merge-base call for. After a pass it sweeps this worktree's dead build units; a
    /// failed sweep only warns.
    Ci {
        /// Scope the gate to what changed since the merge-base with this rev (a branch's check:
        /// `origin/main`). Falls back to the whole gate when the change touches what the scope
        /// cannot reason about.
        #[arg(long)]
        base: Option<String>,
    },
    /// Run the whole `ci` gate, then, even if it failed, the agent drivers' live tests (real
    /// turns on the local logins), one CLI at a time. A CLI that is not installed or not signed in
    /// is skipped; a failure is retried once. Reports `ci` and the live drivers apart. The gate
    /// runs every test even after one fails. Everything printed is also written to
    /// `<target>/nightly/nightly.log`, with the gate's `junit.xml` kept beside it.
    Nightly {
        /// The night itself, its output already going to the log: how `nightly` runs itself.
        #[arg(long, hide = true)]
        logged: bool,
    },
    /// The narrow check while you work: clippy, then the tests of the crates you name (or of those
    /// with uncommitted changes). Prints a line per step, or the end of a failing step's output,
    /// and exits non-zero on a failure; the whole output is in a log in the target folder.
    Check {
        /// Crates to test, by package (`ot-store`), folder (`store`) or path (`crates/store`).
        crates: Vec<String>,
        /// Run only the tests whose name contains this.
        #[arg(long)]
        test: Option<String>,
    },
    /// Run a check scoped to what changed since `--base`: fmt, then clippy and nextest over the
    /// affected crates, then each conditional check the changed files call for.
    ValidateTask {
        /// The commit the task started from; its commits, uncommitted and untracked files count.
        #[arg(long, default_value = "HEAD")]
        base: String,
    },
    /// Fail when a crate depends on one it may not, or app-core pulls in a UI framework.
    CheckBoundaries,
    /// Fail on a padding, gap or line height in either view layer that is not a design token.
    CheckSpacing,
    /// Fail when a crate has more than one top-level `tests/*.rs` file (one test binary each).
    CheckTests,
    /// nextest's setup script: copies of `ot` and `otd` for the tests that spawn them, taken from
    /// this run's build when fresh, else built into `<target>/test-bins`.
    TestBins,
    /// nextest's setup script: a database with every migration applied, which debug builds copy
    /// for each new test database instead of replaying the migrations.
    TestDb,
    /// Delete build units and incremental dirs in `target.noindex/` that cargo could never reuse.
    Sweep {
        /// Keep every unit written in the last this many minutes, even a dead one.
        #[arg(long, default_value_t = sweep::DEFAULT_MIN_AGE_MINUTES)]
        min_age: u64,
        /// List what would be deleted without deleting it.
        #[arg(long)]
        dry_run: bool,
        /// Sweep every checkout `git worktree list` knows, not only this one.
        #[arg(long)]
        all_worktrees: bool,
    },
    /// Print the workspace crates a change touches, plus every crate that depends on them.
    Affected {
        /// The ref to diff against, through its merge-base with HEAD.
        #[arg(long, default_value = "origin/main")]
        base: String,
        #[arg(long, value_enum, default_value_t = affected::Format::Lines)]
        format: affected::Format,
    },
    /// Generate the UniFFI Swift bindings into native/generated/.
    Codegen {
        /// Generate into a temporary directory and fail if the committed bindings differ.
        #[arg(long)]
        check: bool,
    },
    /// Regenerate the offline query data in .sqlx/ from the migrations, so builds need no database.
    SqlxPrepare {
        /// Fail if the committed query data is out of date instead of writing it.
        #[arg(long)]
        check: bool,
    },
    /// Generate the design tokens into CSS and Swift.
    Tokens {
        /// Fail if a generated file is out of date instead of writing it.
        #[arg(long)]
        check: bool,
    },
    /// Collect the licence of everything apex ships into the committed file app-core embeds.
    Licenses {
        /// Fail if the committed file is out of date instead of writing it.
        #[arg(long)]
        check: bool,
    },
    /// Compile AppIcon.icon into the committed AppIcon.compiled/ (macOS 26+), the copy an older
    /// host ships.
    AppIcon {
        /// Fail if the committed copy is stale or incomplete instead of writing it (no actool).
        #[arg(long)]
        check: bool,
    },
    /// Compile DeviceServer.java into the committed device-server.dex (ot-devices). Needs a JDK and an
    /// Android SDK.
    DeviceServer,
    /// Port OpenThrottle v1's palettes (HSL, from the monorepo's TS data) into tokens.toml.
    PortPalettes {
        /// The v1 monorepo checkout.
        monorepo: PathBuf,
    },
    /// Build the SwiftUI app (macOS or the iOS simulator) with swiftc; prints the .app path.
    AppleApp {
        #[arg(long, value_enum, default_value_t = apple::Platform::Macos)]
        platform: apple::Platform,
        #[arg(long)]
        release: bool,
        /// The cargo profile: `dev`, `release` or `profiling` (release with symbols kept).
        #[arg(long, value_enum)]
        profile: Option<apple::BuildProfile>,
    },
    /// Bundle the dev build of `ot-app` as `OpenThrottle Dev.app` under target.noindex/dev-app/, with its own
    /// bundle id, so computer use can find it (macOS); prints the .app path.
    DevApp,
    /// Create this Mac's self-signed code-signing identity, in its own keychain under
    /// ~/.openthrottle/signing/. The package commands then sign local builds with it, so macOS
    /// keeps privacy grants (Screen Recording, …) from one build to the next.
    LocalSigning,
    /// Build `OpenThrottle.app` and a DMG for macOS (ADR-19): signed with APPLE_SIGNING_IDENTITY,
    /// else the `local-signing` identity, else ad hoc; notarized only with App Store Connect API key variables.
    PackageMacos {
        /// The release version; default: OT_VERSION, the tag in GITHUB_REF_NAME, else 0.0.0.
        #[arg(long)]
        version: Option<String>,
    },
    /// Build the iOS device app and, with signing and App Store Connect credentials, upload it to
    /// TestFlight.
    PackageIos {
        #[arg(long)]
        version: Option<String>,
    },
    /// Bundle the Dioxus app (`ot-app`) for this platform with `dx bundle`, into
    /// target.noindex/package/dioxus-<os>/. On macOS: `OpenThrottle.app` with `otd`, `ot` and `ot-mcp` and
    /// the login item, signed (with APPLE_SIGNING_IDENTITY, else the `local-signing` identity, else
    /// ad hoc), plus a DMG and its SHA-256 in `<dmg>.sha256`.
    PackageDioxus {
        /// A Rust target triple, e.g. x86_64-pc-windows-msvc; default: this machine's.
        #[arg(long)]
        target: Option<String>,
        /// The release version; default: OT_VERSION, the tag in GITHUB_REF_NAME, else 0.0.0.
        #[arg(long)]
        version: Option<String>,
        /// macOS: fail, before building, unless the DMG will be signed with a Developer ID and
        /// notarized; then check that Gatekeeper accepts it. The release workflow sets it.
        #[arg(long)]
        require_notarized: bool,
    },
    /// Bundle the Dioxus app for iPhone and iPad into target.noindex/package/dioxus-ios/: signed into an
    /// IPA with IOS_SIGNING_IDENTITY and IOS_PROVISIONING_PROFILE, ad hoc otherwise.
    PackageDioxusMobile {
        /// Build for the iOS simulator (target.noindex/package/dioxus-ios-sim/), reading this Mac's daemon.
        #[arg(long)]
        simulator: bool,
        /// Upload the signed IPA to TestFlight (needs the App Store Connect API key variables).
        #[arg(long)]
        upload: bool,
        #[arg(long)]
        version: Option<String>,
    },
    /// Install the Dioxus app from package-dioxus as a first install and then as updates, under its
    /// own identity and a data folder in /tmp, and time each launch until its daemon answers.
    DaemonRepro {
        /// Updates to install after the first install.
        #[arg(long, default_value_t = 1)]
        updates: u32,
        /// Seconds a launch may take to reach the daemon before the run fails.
        #[arg(long, default_value_t = 60)]
        timeout: u64,
        /// Seconds a launch should take; slower ones are listed.
        #[arg(long, default_value_t = 10)]
        target: u64,
        /// Launch each update with no window, as a menu-bar-only app.
        #[arg(long)]
        window_closed: bool,
        /// Leave the copy installed and running afterwards.
        #[arg(long)]
        keep: bool,
    },
    /// Run a scripted scenario in the Dioxus app built from this worktree, against a seeded
    /// sandbox daemon, and write one window-only PNG per `shot` step to `--out`, or to a loop run's
    /// `OT_SCREENSHOT_DIR` without it (`list` lists the scenarios). Fails, naming the step, when one
    /// fails or Screen Recording is not allowed.
    VerifyApp {
        #[arg(required_unless_present = "check_access")]
        scenario: Option<String>,
        /// Only check Screen Recording access for the process this runs under, then exit: no
        /// scenario, build or sandbox. Passes off macOS, where the check does not apply.
        #[arg(long, conflicts_with_all = ["scenario", "out", "no_build", "script"])]
        check_access: bool,
        /// Where the screenshots go: `<n>-<name>.png`. Defaults to `OT_SCREENSHOT_DIR` when set.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Use the binaries the last debug build left.
        #[arg(long)]
        no_build: bool,
        /// Run these steps instead of the scenario's (to try a broken one).
        #[arg(long)]
        script: Option<String>,
    },
    /// Start the sandbox `verify-app` drives (a daemon built from this worktree, with the scripted
    /// driver, seeded from a fixture repository) and print the ids it seeded, then stop it.
    VerifySandbox {
        /// Use the `otd` and `ot` the last debug build left.
        #[arg(long)]
        no_build: bool,
        /// Start from an empty sandbox instead of the last run's.
        #[arg(long)]
        fresh: bool,
    },
    /// Run a profiling scenario (OT plans f7745a8b, 01a25c16) in the Dioxus app against a copy of
    /// the database and print app, webview and otd CPU and main-thread busy time (`list` lists the
    /// scenarios).
    ProfileApp {
        scenario: String,
        /// The database to copy. Default: ~/.openthrottle/apex/otd.db.
        #[arg(long)]
        db: Option<PathBuf>,
        /// Use the binaries the last profiling build left.
        #[arg(long)]
        no_build: bool,
        /// Record this many seconds instead of the scenario's own.
        #[arg(long)]
        seconds: Option<u32>,
        /// The thread to open, by title prefix. Default: the one with the most turns.
        #[arg(long)]
        chat: Option<String>,
        /// The plan to open, by full id. Default: the one with the most tasks.
        #[arg(long)]
        plan: Option<String>,
        /// `fake`, or `gh` for the real forge (read-only calls).
        #[arg(long, default_value = "fake", value_parser = ["fake", "gh"])]
        forge: String,
        /// Clear deleted_at on every chat in the copy.
        #[arg(long)]
        undelete_chats: bool,
        /// Copy the database again rather than reuse the indexed copy of an earlier run.
        #[arg(long)]
        fresh_copy: bool,
        /// Launch the app without waiting for the daemon to finish indexing.
        #[arg(long)]
        no_settle: bool,
        /// Record with Instruments' Time Profiler instead of `sample`.
        #[arg(long)]
        time_profiler: bool,
        /// A frame to report the time of (repeat); default: the frames the plan's tasks name.
        #[arg(long = "symbol")]
        symbols: Vec<String>,
        /// Save a screenshot of the screen as the capture ends, to check what it recorded.
        #[arg(long)]
        screenshot: bool,
        /// Leave the app and the daemon running.
        #[arg(long)]
        keep: bool,
    },
    /// Median and p95 of the `OTT` lines a terminal widget logs with `OT_TERMINAL_TIMING=1`.
    TerminalTiming {
        /// A log file; default: stdin.
        file: Option<PathBuf>,
    },
    /// Compile the committed Swift bindings against the Rust static library and run them (macOS).
    SwiftSmoke,
    /// Lint commit messages as conventional commits.
    LintCommit {
        /// A commit message file (what git passes the commit-msg hook).
        #[arg(conflicts_with = "range", required_unless_present = "range")]
        file: Option<PathBuf>,
        /// A revision range, e.g. origin/main..HEAD: lint every commit in it.
        #[arg(long)]
        range: Option<String>,
    },
    /// Point git at .githooks/ (commit-msg lint and attribution guard).
    InstallHooks,
    /// Regenerate every agent tool's config from .agents/agent-config.json.
    AgentConfig {
        /// Fail if a generated file is out of date instead of writing it.
        #[arg(long)]
        check: bool,
    },
}

/// Whether a generator writes its output or verifies the committed copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Mode {
    Write,
    Check,
}

impl Mode {
    fn from_check(check: bool) -> Self {
        if check { Self::Check } else { Self::Write }
    }
}

fn main() -> anyhow::Result<()> {
    let root = workspace::root()?;
    match Cli::parse().command {
        Command::Ci { base } => ci::run(&root, base.as_deref()),
        Command::Nightly { logged } => nightly::run(&root, logged),
        Command::ValidateTask { base } => validate_task::run(&root, &base),
        Command::Check { crates, test } => check::run(&root, &crates, test.as_deref()),
        Command::CheckBoundaries => boundaries::run(&root),
        Command::CheckSpacing => spacing::run(&root),
        Command::CheckTests => test_layout::run(&root),
        Command::TestBins => test_bins::run(&root),
        Command::TestDb => test_db::run(&root),
        Command::Sweep {
            min_age,
            dry_run,
            all_worktrees,
        } => sweep::run(
            &root,
            &sweep::Options {
                min_age_minutes: min_age,
                dry_run,
                all_worktrees,
            },
        ),
        Command::Affected { base, format } => affected::run(&root, &base, format),
        Command::Codegen { check } => codegen::run(&root, Mode::from_check(check)),
        Command::SqlxPrepare { check } => sqlx_prepare::run(&root, Mode::from_check(check)),
        Command::Tokens { check } => tokens::run(&root, Mode::from_check(check)),
        Command::Licenses { check } => licenses::run(&root, Mode::from_check(check)),
        Command::AppIcon { check } => app_icon::run(&root, Mode::from_check(check)),
        Command::DeviceServer => device_server::run(&root),
        Command::PortPalettes { monorepo } => port_palettes::run(&root, &monorepo),
        Command::AppleApp {
            platform,
            release,
            profile,
        } => apple::build(
            &root,
            platform,
            apple::BuildProfile::resolve(release, profile),
        )
        .map(drop),
        Command::DevApp => dev_app::run(&root),
        Command::LocalSigning => local_signing::run(),
        Command::PackageMacos { version } => package::macos(&root, version),
        Command::PackageIos { version } => package::ios(&root, version),
        Command::PackageDioxus {
            target,
            version,
            require_notarized,
        } => package_dioxus::run(&root, target, version, require_notarized),
        Command::PackageDioxusMobile {
            simulator,
            upload,
            version,
        } => package_dioxus::mobile(&root, simulator, upload, version),
        Command::DaemonRepro {
            updates,
            timeout,
            target,
            window_closed,
            keep,
        } => daemon_repro::run(
            &root,
            &daemon_repro::Options {
                updates,
                timeout,
                target,
                window_closed,
                keep,
            },
        ),
        Command::ProfileApp {
            scenario,
            db,
            no_build,
            seconds,
            chat,
            plan,
            forge,
            undelete_chats,
            fresh_copy,
            no_settle,
            time_profiler,
            symbols,
            screenshot,
            keep,
        } => profile_app::run(
            &root,
            &profile_app::Options {
                scenario,
                db,
                no_build,
                seconds,
                chat,
                plan,
                forge,
                undelete_chats,
                fresh_copy,
                no_settle,
                time_profiler,
                symbols,
                screenshot,
                keep,
            },
        ),
        Command::VerifyApp {
            check_access: true, ..
        } => verify_app::check_access(&root),
        Command::VerifyApp {
            scenario,
            out,
            no_build,
            script,
            check_access: false,
        } => verify_app::run(
            &root,
            &verify_app::Options {
                // Clap requires it without --check-access.
                scenario: scenario.unwrap_or_default(),
                out,
                no_build,
                script,
            },
        ),
        Command::VerifySandbox { no_build, fresh } => verify_sandbox::run(&root, no_build, fresh),
        Command::TerminalTiming { file } => terminal_timing::run(file.as_deref()),
        Command::SwiftSmoke => codegen::swift_smoke(&root),
        Command::LintCommit { file, range } => {
            xtask_commit_lint::run(&root, file.as_deref(), range.as_deref())
                .map_err(anyhow::Error::from_boxed)
        }
        Command::InstallHooks => workspace::install_hooks(&root),
        Command::AgentConfig { check } => agent_config::run(&root, Mode::from_check(check)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verify_app(args: &[&str]) -> Result<Command, clap::Error> {
        let argv = ["xtask", "verify-app"].iter().chain(args);
        Cli::try_parse_from(argv).map(|cli| cli.command)
    }

    #[test]
    fn check_access_needs_no_scenario() {
        assert!(matches!(
            verify_app(&["--check-access"]),
            Ok(Command::VerifyApp {
                check_access: true,
                scenario: None,
                out: None,
                no_build: false,
                script: None,
            })
        ));
    }

    #[test]
    fn a_scenario_run_still_needs_a_scenario() {
        assert!(verify_app(&[]).is_err());
        assert!(matches!(
            verify_app(&["list"]),
            Ok(Command::VerifyApp { check_access: false, scenario: Some(s), .. }) if s == "list"
        ));
    }

    #[test]
    fn check_access_takes_no_run_options() {
        assert!(verify_app(&["--check-access", "list"]).is_err());
        assert!(verify_app(&["--check-access", "--out", "shots"]).is_err());
        assert!(verify_app(&["--check-access", "--no-build"]).is_err());
    }
}
