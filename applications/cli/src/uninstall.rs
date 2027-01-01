//! `ot uninstall`: take OpenThrottle off this machine in one command (the macOS app's Uninstall,
//! and the headless path).
//!
//! Four steps, in order, each best effort (a failed step never stops the next): `mcp` removes the
//! `openthrottle-apex` registration from every installed client, `links` removes the `ot` and
//! `ot-mcp` links, `daemon` stops `otd`, and, only with `--delete-data`, `data` deletes
//! `~/.openthrottle/apex`. Nothing else under `~/.openthrottle` is ever touched.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use clap::Args as ClapArgs;
use ot_client::{OtApiClient, PLAN_PAGE_MAX};
use serde::Serialize;

use crate::cli_tools::{
    EXIT_NEEDS_ADMIN, Failure, candidate_dirs, effective_path, removable_links, uninstall as unlink,
};
#[cfg(not(windows))]
use crate::daemon::stop_quietly;
use crate::daemon::{Where, connect, probe};
use crate::mcp_register::{self as register, Lookup, Outcome, SERVER, State, status as mcp_status};

/// Exit code when the app's login item is registered and neither `--app` nor `--force` was given.
/// (78 is `EX_CONFIG` in `sysexits.h`; distinct from 1 and from [`EXIT_NEEDS_ADMIN`].)
pub(crate) const EXIT_USE_APP: i32 = 78;

/// How long one question to the daemon may take when counting live work.
const COUNT_TIMEOUT: Duration = Duration::from_secs(10);

const AFTER_HELP: &str = "\
EXIT CODES
  0   done (including: nothing to do)
  1   a step failed (see its retry command), or the request was refused
  77  the links could not be removed without administrator rights; every other step was done
  78  the app's login item is registered: use Settings > Uninstall OpenThrottle in the app, or
      pass --force (login item stays registered) or --app (the app passes it)";

#[derive(Debug, ClapArgs)]
#[command(after_long_help = AFTER_HELP)]
pub(crate) struct Args {
    /// Also delete the data folder, `~/.openthrottle/apex`, permanently. Repositories, worktrees
    /// and models under `~/.openthrottle` are kept.
    #[arg(long)]
    delete_data: bool,
    /// The app is calling, and has already unregistered its login item: skip that check.
    #[arg(long)]
    app: bool,
    /// Go ahead although the app's login item is registered (it stays registered).
    #[arg(long)]
    force: bool,
    /// Change nothing: say what each step would do, and how much live work there is.
    #[arg(long)]
    dry_run: bool,
    /// One JSON object instead of text.
    #[arg(long)]
    json: bool,
    #[command(flatten)]
    at: Where,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    /// Something was removed (or, in a dry run, would be).
    Ok,
    /// Nothing to do.
    Skipped,
    Failed,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Step {
    /// `mcp`, `links`, `daemon` or `data`.
    pub(crate) step: &'static str,
    pub(crate) status: Status,
    pub(crate) detail: String,
    /// The command that retries a failed step.
    pub(crate) retry: Option<String>,
}

/// `ot uninstall --json`. Field names are camelCase and stable: the app reads it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Report {
    pub(crate) steps: Vec<Step>,
    /// The links need administrator rights (a directory is not writable by this user).
    pub(crate) needs_admin: bool,
    /// Agent runs (plan runs and automation runs) that are queued or running; with `--dry-run`
    /// only, and null when the daemon is not reachable.
    pub(crate) live_runs: Option<u64>,
    /// Enabled automations; with `--dry-run` only, and null when the daemon is not reachable.
    pub(crate) live_jobs: Option<u64>,
    pub(crate) exit_code: i32,
    /// Why nothing was done, when the launchd guard refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) refused: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) warnings: Vec<String>,
}

/// Everything the steps need from the machine, so tests can point them at a temp one.
pub(crate) struct Env<'a> {
    pub(crate) home: &'a Path,
    pub(crate) lookup: Lookup<'a>,
    /// The `ot-mcp` beside the running `ot`.
    pub(crate) expected_mcp: &'a Path,
    pub(crate) link_dirs: Vec<PathBuf>,
    pub(crate) socket: PathBuf,
    /// Whether the app's launchd job is loaded for this user.
    pub(crate) login_item_loaded: &'a dyn Fn() -> bool,
}

struct Options {
    delete_data: bool,
    app: bool,
    force: bool,
    dry_run: bool,
}

pub(crate) fn run(args: &Args) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let home = crate::home()?;
    let exe = std::env::current_exe()
        .and_then(ot_platform::files::canonicalize)
        .context("locating the running ot")?;
    let expected = exe
        .parent()
        .context("the running ot has no directory")?
        .join(format!("ot-mcp{}", std::env::consts::EXE_SUFFIX));
    let socket = args.at.socket()?;
    let process = std::env::var("PATH").unwrap_or_default();
    let effective = runtime.block_on(effective_path(&args.at));
    let claude = std::env::var("OT_CLAUDE_BIN").ok();
    let codex = std::env::var("OT_CODEX_BIN").ok();
    let ctx = Env {
        home: &home,
        lookup: Lookup {
            effective: &effective,
            process: &process,
            claude_override: claude.as_deref(),
            codex_override: codex.as_deref(),
        },
        expected_mcp: &expected,
        link_dirs: candidate_dirs(&home).to_vec(),
        socket,
        login_item_loaded: &crate::service::app_login_item_loaded,
    };
    let options = Options {
        delete_data: args.delete_data,
        app: args.app,
        force: args.force,
        dry_run: args.dry_run,
    };
    let report = runtime.block_on(execute(&ctx, &options));
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", render(&report, args.dry_run));
    }
    std::io::stdout().flush()?;
    if report.exit_code != 0 {
        std::process::exit(report.exit_code);
    }
    Ok(())
}

async fn execute(ctx: &Env<'_>, options: &Options) -> Report {
    let mut report = Report {
        steps: Vec::new(),
        needs_admin: false,
        live_runs: None,
        live_jobs: None,
        exit_code: 0,
        refused: None,
        warnings: Vec::new(),
    };
    if !options.app && (ctx.login_item_loaded)() {
        if options.force {
            report.warnings.push(
                "the OpenThrottle login item is still registered: remove it in System Settings > General > Login Items, or it comes back at the next login"
                    .to_owned(),
            );
        } else {
            report.refused = Some(
                "Use Settings → Uninstall OpenThrottle… in the app (it unregisters the login item first). Pass --force to go on anyway; the login item then stays registered."
                    .to_owned(),
            );
            report.exit_code = EXIT_USE_APP;
            return report;
        }
    }

    if options.dry_run {
        let counts = live_counts(&ctx.socket).await;
        report.live_runs = counts.map(|c| c.0);
        report.live_jobs = counts.map(|c| c.1);
    }

    report.steps.push(mcp_step(ctx, options.dry_run));
    let (links, needs_admin, other_failure) = links_step(ctx, options.dry_run);
    report.needs_admin = needs_admin;
    report.steps.push(links);
    let daemon = daemon_step(ctx, options.dry_run).await;
    let daemon_stopped = daemon.status != Status::Failed;
    report.steps.push(daemon);
    if options.delete_data {
        report
            .steps
            .push(data_step(ctx.home, daemon_stopped, options.dry_run));
    }

    let failed: Vec<&Step> = report
        .steps
        .iter()
        .filter(|s| s.status == Status::Failed)
        .collect();
    report.exit_code = if failed.is_empty() {
        0
    } else if needs_admin && !other_failure && failed.len() == 1 && failed[0].step == "links" {
        // Only the links, and only for want of rights: the app reruns this with them.
        EXIT_NEEDS_ADMIN
    } else {
        1
    };
    report
}

// ---- mcp -------------------------------------------------------------------------------------

fn mcp_step(ctx: &Env<'_>, dry_run: bool) -> Step {
    let mut notes = Vec::new();
    let mut removed = false;
    let mut failed = Vec::new();
    if dry_run {
        for c in mcp_status(&ctx.lookup, ctx.expected_mcp, None).clients {
            let name = c.client.name();
            match c.state {
                State::Connected | State::Stale => {
                    removed = true;
                    notes.push(format!("{name}: would remove {SERVER}"));
                }
                State::Customised => {
                    notes.push(format!("{name}: {SERVER} is customised, left alone"))
                }
                State::ClientMissing => notes.push(format!("{name}: not installed")),
                State::NotConnected => notes.push(format!("{name}: {SERVER} not registered")),
            }
        }
    } else {
        for (client, result) in
            register::uninstall(&ctx.lookup, ctx.expected_mcp, None, &mut register::NoTokens)
        {
            let name = client.name();
            match result {
                Ok(Outcome::Removed) => {
                    removed = true;
                    notes.push(format!("{name}: removed {SERVER}"));
                }
                Ok(Outcome::LeftAlone) => {
                    notes.push(format!("{name}: {SERVER} is customised, left alone"));
                }
                Ok(Outcome::Skipped) => notes.push(format!("{name}: not installed")),
                Ok(_) => notes.push(format!("{name}: {SERVER} not registered")),
                Err(err) => {
                    notes.push(format!("{name}: failed: {err:#}"));
                    failed.push(client);
                }
            }
        }
    }
    let retry = (!failed.is_empty()).then(|| {
        failed
            .iter()
            .map(|c| format!("ot mcp uninstall --client {}", c.name()))
            .collect::<Vec<_>>()
            .join("; ")
    });
    Step {
        step: "mcp",
        status: if retry.is_some() {
            Status::Failed
        } else if removed {
            Status::Ok
        } else {
            Status::Skipped
        },
        detail: notes.join("; "),
        retry,
    }
}

// ---- links -----------------------------------------------------------------------------------

/// The links step, whether a directory needs administrator rights, and whether another kind of
/// failure happened.
fn links_step(ctx: &Env<'_>, dry_run: bool) -> (Step, bool, bool) {
    let mut notes = Vec::new();
    let mut retries = Vec::new();
    let (mut admin, mut other) = (false, false);
    let mut any = false;
    for dir in &ctx.link_dirs {
        if dry_run {
            for link in removable_links(std::slice::from_ref(dir)) {
                any = true;
                notes.push(format!("would remove {}", link.display()));
            }
            continue;
        }
        // One directory at a time, so an unwritable one does not hide what another did.
        match unlink(std::slice::from_ref(dir)) {
            Ok(removed) => {
                any |= !removed.is_empty();
                notes.extend(removed.iter().map(|p| format!("removed {}", p.display())));
            }
            Err(failure) => {
                let needs_admin = matches!(failure, Failure::NeedsAdmin(_));
                admin |= needs_admin;
                other |= !needs_admin;
                notes.push(format!("failed: {failure}"));
                retries.push(if needs_admin && !cfg!(windows) {
                    format!("sudo ot cli uninstall --dir {}", dir.display())
                } else {
                    format!("ot cli uninstall --dir {}", dir.display())
                });
            }
        }
    }
    #[cfg(windows)]
    if ot_platform::windows::app::is_registered() {
        any = true;
        if dry_run {
            notes.push("would stop opening links with the app".to_owned());
        } else if let Err(err) = ot_platform::windows::app::unregister() {
            other = true;
            notes.push(format!("failed: the app still opens links: {err}"));
            retries.push("ot uninstall".to_owned());
        } else {
            notes.push("the app no longer opens links".to_owned());
        }
    }
    let failed = !retries.is_empty();
    let step = Step {
        step: "links",
        status: if failed {
            Status::Failed
        } else if any {
            Status::Ok
        } else {
            Status::Skipped
        },
        detail: if notes.is_empty() {
            "no links into the app".to_owned()
        } else {
            notes.join("; ")
        },
        retry: failed.then(|| retries.join("; ")),
    };
    (step, admin, other)
}

// ---- daemon ----------------------------------------------------------------------------------

/// Remove an `ot service install` service first, or it starts `otd` again at the next login.
async fn daemon_step(ctx: &Env<'_>, dry_run: bool) -> Step {
    let service = if !crate::service::installed(ctx.home) {
        None
    } else if dry_run {
        Some("would remove the otd service".to_owned())
    } else {
        match crate::service::remove(ctx.home, &ctx.socket) {
            Ok(removed) => removed.map(|what| format!("removed the otd service ({what})")),
            Err(err) => {
                return Step {
                    step: "daemon",
                    status: Status::Failed,
                    detail: format!("removing the otd service: {err:#}"),
                    retry: Some("ot service uninstall".to_owned()),
                };
            }
        }
    };
    let retry = "ot daemon stop".to_owned();
    let (status, detail, retry) = if dry_run {
        match probe(&ctx.socket).await {
            Some(info) => (Status::Ok, format!("would stop otd pid={}", info.pid), None),
            None => (Status::Skipped, "otd is not running".to_owned(), None),
        }
    } else {
        #[cfg(windows)]
        let stopped = crate::service::login_entry::stop(&ctx.socket).await;
        #[cfg(not(windows))]
        let stopped = stop_quietly(&ctx.socket).await;
        match stopped {
            Ok(Some(pid)) => (Status::Ok, format!("stopped otd pid={pid}"), None),
            Ok(None) => (Status::Skipped, "otd is not running".to_owned(), None),
            Err(err) => (Status::Failed, format!("{err:#}"), Some(retry)),
        }
    };
    let (status, detail) = match service {
        Some(service) if status != Status::Failed => (Status::Ok, format!("{service}; {detail}")),
        Some(service) => (status, format!("{service}; {detail}")),
        None => (status, detail),
    };
    Step {
        step: "daemon",
        status,
        detail,
        retry,
    }
}

// ---- data ------------------------------------------------------------------------------------

/// The one folder `--delete-data` may remove: `<home>/.openthrottle/apex`, and only when `home`
/// is a real absolute folder (never an empty or relative `HOME`, never `/`).
fn guarded_data_dir(home: &Path) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        home.is_absolute() && home.parent().is_some(),
        "HOME ({}) is not an absolute home folder",
        home.display()
    );
    let dir = ot_client::domain::data_dir(home);
    let parent = dir.parent().context("the data folder has no parent")?;
    let exact = dir.file_name() == Some(std::ffi::OsStr::new("apex"))
        && parent.file_name() == Some(std::ffi::OsStr::new(".openthrottle"))
        && parent.parent() == Some(home);
    anyhow::ensure!(exact, "{} is not <home>/.openthrottle/apex", dir.display());
    Ok(dir)
}

fn data_step(home: &Path, daemon_stopped: bool, dry_run: bool) -> Step {
    let retry = if cfg!(windows) {
        format!(
            "rmdir /s /q \"{}\"",
            ot_client::domain::data_dir(home).display()
        )
    } else {
        "rm -rf ~/.openthrottle/apex".to_owned()
    };
    let (status, detail, retry) = match guarded_data_dir(home) {
        Err(err) => (Status::Failed, format!("not deleted: {err:#}"), None),
        Ok(dir) if std::fs::symlink_metadata(&dir).is_err() => (
            Status::Skipped,
            format!("{} does not exist", dir.display()),
            None,
        ),
        Ok(dir) if dry_run => (Status::Ok, format!("would delete {}", dir.display()), None),
        Ok(dir) if !daemon_stopped => (
            Status::Failed,
            format!("{} not deleted: otd is still running", dir.display()),
            Some("ot daemon stop && ot uninstall --delete-data".to_owned()),
        ),
        Ok(dir) => {
            let is_link = std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink());
            let result = if is_link {
                std::fs::remove_file(&dir)
            } else {
                std::fs::remove_dir_all(&dir)
            };
            match result {
                Ok(()) => (Status::Ok, format!("deleted {}", dir.display()), None),
                Err(err) => (
                    Status::Failed,
                    format!("deleting {}: {err}", dir.display()),
                    Some(retry),
                ),
            }
        }
    };
    Step {
        step: "data",
        status,
        detail,
        retry,
    }
}

// ---- live work -------------------------------------------------------------------------------

/// `(live runs, live jobs)` from the daemon, or `None` when it cannot be asked.
///
/// There is no single count in the API, so: runs are the plan runs that are not settled (one
/// `run.list` per plan) plus the automations whose newest run is queued or running; jobs are the
/// enabled automations.
async fn live_counts(socket: &Path) -> Option<(u64, u64)> {
    let ask = async {
        let client = connect(socket).await.ok()?;
        let mut runs = 0_u64;
        let mut after = None;
        loop {
            let page = client
                .plan_page(
                    after,
                    Some(PLAN_PAGE_MAX),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
                .await
                .ok()?;
            for item in page.page.items {
                let plan_runs = client.run_list(item.plan.id).await.ok()?;
                runs += plan_runs.iter().filter(|r| !r.status.is_settled()).count() as u64;
            }
            match page.page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        let automations = client.automation_list().await.ok()?;
        let jobs = automations.iter().filter(|s| s.automation.enabled).count() as u64;
        runs += automations
            .iter()
            .filter(|s| s.last_run.as_ref().is_some_and(|r| r.status.is_open()))
            .count() as u64;
        Some((runs, jobs))
    };
    tokio::time::timeout(COUNT_TIMEOUT, ask)
        .await
        .ok()
        .flatten()
}

// ---- output ----------------------------------------------------------------------------------

fn render(report: &Report, dry_run: bool) -> String {
    let mut out = String::new();
    if let Some(reason) = &report.refused {
        let _ = writeln!(out, "ot uninstall: {reason}");
        return out;
    }
    for warning in &report.warnings {
        let _ = writeln!(out, "warning: {warning}");
    }
    for step in &report.steps {
        let label = match (step.status, dry_run) {
            (Status::Ok, true) => "would remove",
            (Status::Ok, false) => "removed",
            (Status::Skipped, _) => "nothing to do",
            (Status::Failed, _) => "failed",
        };
        let _ = writeln!(out, "{:<7} {label}: {}", step.step, step.detail);
        if let Some(retry) = &step.retry {
            let _ = writeln!(out, "        retry: {retry}");
        }
    }
    if dry_run {
        let show = |n: Option<u64>| {
            n.map_or_else(
                || "unknown (daemon not reachable)".to_owned(),
                |n| n.to_string(),
            )
        };
        let _ = writeln!(out, "live runs: {}", show(report.live_runs));
        let _ = writeln!(out, "live jobs: {}", show(report.live_jobs));
        out.push_str("dry run: nothing was changed\n");
    }
    if report.needs_admin {
        let _ = writeln!(
            out,
            "some links need administrator rights (exit code {EXIT_NEEDS_ADMIN})"
        );
    }
    out
}

// Unix only: everything here is about links to the tools (docs/windows.md).
#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    struct Fixture {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        home: PathBuf,
        bin: PathBuf,
        macos: PathBuf,
        expected: PathBuf,
        socket: PathBuf,
    }

    fn script(path: &Path, body: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{body}")).expect("script");
        ot_platform::files::set_mode(path, 0o755).expect("chmod");
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = ot_platform::files::canonicalize(tmp.path()).expect("canonical");
        let home = root.join("home");
        let bin = root.join("bin");
        let macos = root.join("OpenThrottle.app/Contents/MacOS");
        for dir in [&home, &bin, &macos, &home.join(".local/bin")] {
            std::fs::create_dir_all(dir).expect("dir");
        }
        for name in ["ot", "ot-mcp", "otd"] {
            std::fs::write(macos.join(name), "").expect("binary");
        }
        Fixture {
            expected: macos.join("ot-mcp"),
            socket: root.join("none/otd.sock"),
            _tmp: tmp,
            root,
            home,
            bin,
            macos,
        }
    }

    impl Fixture {
        fn state(&self, client: &str) -> PathBuf {
            self.root.join(format!("{client}.state"))
        }

        fn registered(&self, client: &str) -> bool {
            self.state(client).exists()
        }

        /// A fake client keeping its one registration in a file. `get` prints what the real one
        /// prints; `remove` fails when `<client>.fail` exists.
        fn fake_client(&self, client: &str) {
            let state = self.state(client).display().to_string();
            let fail = self
                .root
                .join(format!("{client}.fail"))
                .display()
                .to_string();
            let get = if client == "claude" {
                r#"printf '%s:\n  Scope: User config\n  Status: ok Connected\n  Type: stdio\n  Command: %s\n  Args:\n  Environment:\n' "$3" "$(cat 'STATE')""#
            } else {
                r#"printf '{"name":"%s","enabled":true,"transport":{"type":"stdio","command":"%s","args":[],"env":null}}\n' "$3" "$(cat 'STATE')""#
            }
            .replace("STATE", &state);
            script(
                &self.bin.join(client),
                &format!(
                    r#"case "$2" in
  remove) [ -f '{fail}' ] && {{ echo "boom" >&2; exit 1; }}; rm -f '{state}' ;;
  get) [ -f '{state}' ] || {{ echo "No MCP server named \"$3\" found"; exit 1; }}
    {get} ;;
esac
"#
                ),
            );
            std::fs::write(self.state(client), self.expected.display().to_string()).expect("seed");
        }

        fn dirs(&self) -> Vec<PathBuf> {
            vec![
                self.home.join(".local/bin"),
                self.root.join("usr-local-bin"),
            ]
        }

        /// Links into the bundle in both candidate directories.
        fn links(&self) -> Vec<PathBuf> {
            let mut links = Vec::new();
            for dir in self.dirs() {
                std::fs::create_dir_all(&dir).expect("dir");
                for name in ["ot", "ot-mcp"] {
                    let link = dir.join(name);
                    symlink(self.macos.join(name), &link).expect("link");
                    links.push(link);
                }
            }
            links
        }

        fn data(&self) -> PathBuf {
            ot_client::domain::data_dir(&self.home)
        }

        /// A data folder with a file, and the folders next to it that must survive.
        fn seed_data(&self) {
            for dir in ["apex", "repositories", "worktrees", "models"] {
                let dir = self.home.join(".openthrottle").join(dir);
                std::fs::create_dir_all(&dir).expect("dir");
                std::fs::write(dir.join("keep.txt"), "x").expect("file");
            }
        }

        fn run(&self, options: &Options, loaded: bool) -> Report {
            let effective = format!("{}:/usr/bin:/bin", self.bin.display());
            let loaded = move || loaded;
            let env = Env {
                home: &self.home,
                lookup: Lookup {
                    effective: &effective,
                    process: "/nonexistent",
                    claude_override: None,
                    codex_override: None,
                },
                expected_mcp: &self.expected,
                link_dirs: self.dirs(),
                socket: self.socket.clone(),
                login_item_loaded: &loaded,
            };
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(execute(&env, options))
        }
    }

    fn options(delete_data: bool) -> Options {
        Options {
            delete_data,
            app: true,
            force: false,
            dry_run: false,
        }
    }

    fn step<'a>(report: &'a Report, name: &str) -> &'a Step {
        report
            .steps
            .iter()
            .find(|s| s.step == name)
            .unwrap_or_else(|| panic!("no step {name}"))
    }

    #[test]
    fn everything_is_removed_and_the_steps_come_in_order() {
        let f = fixture();
        f.fake_client("claude");
        f.fake_client("codex");
        let links = f.links();
        f.seed_data();
        let report = f.run(&options(true), false);
        assert_eq!(report.exit_code, 0, "{report:?}");
        assert!(!report.needs_admin);
        let order: Vec<_> = report.steps.iter().map(|s| (s.step, s.status)).collect();
        assert_eq!(
            order,
            [
                ("mcp", Status::Ok),
                ("links", Status::Ok),
                ("daemon", Status::Skipped),
                ("data", Status::Ok)
            ]
        );
        assert!(!f.registered("claude") && !f.registered("codex"));
        assert!(links.iter().all(|l| l.symlink_metadata().is_err()));
        assert!(!f.data().exists());
        assert!(f.macos.join("ot").exists(), "the app's binaries stay");
    }

    #[test]
    fn a_failing_client_does_not_stop_the_other_steps() {
        let f = fixture();
        f.fake_client("claude");
        f.fake_client("codex");
        std::fs::write(f.root.join("codex.fail"), "").expect("fail");
        let links = f.links();
        let report = f.run(&options(false), false);
        let mcp = step(&report, "mcp");
        assert_eq!(mcp.status, Status::Failed);
        assert_eq!(
            mcp.retry.as_deref(),
            Some("ot mcp uninstall --client codex")
        );
        assert!(mcp.detail.contains("claude: removed"), "{}", mcp.detail);
        assert!(!f.registered("claude") && f.registered("codex"));
        assert_eq!(step(&report, "links").status, Status::Ok);
        assert!(links.iter().all(|l| l.symlink_metadata().is_err()));
        assert_eq!(report.exit_code, 1);
    }

    #[test]
    fn a_missing_client_is_skipped() {
        let f = fixture();
        f.fake_client("claude");
        let report = f.run(&options(false), false);
        let mcp = step(&report, "mcp");
        assert_eq!(mcp.status, Status::Ok);
        assert!(
            mcp.detail.contains("codex: not installed"),
            "{}",
            mcp.detail
        );
        assert_eq!(report.exit_code, 0);
    }

    #[test]
    fn an_unwritable_link_directory_exits_77_after_every_other_step() {
        let f = fixture();
        f.fake_client("claude");
        f.fake_client("codex");
        let links = f.links();
        f.seed_data();
        let locked = f.root.join("usr-local-bin");
        ot_platform::files::set_mode(&locked, 0o555).expect("chmod");
        let writable_anyway = std::fs::write(locked.join("probe"), "").is_ok();
        let report = f.run(&options(true), false);
        ot_platform::files::set_mode(&locked, 0o755).expect("chmod");
        if writable_anyway {
            // Running as root: permissions do not apply, so there is nothing to observe.
            return;
        }
        assert_eq!(report.exit_code, EXIT_NEEDS_ADMIN, "{report:?}");
        assert!(report.needs_admin);
        let links_step = step(&report, "links");
        assert_eq!(links_step.status, Status::Failed);
        assert_eq!(
            links_step.retry.as_deref(),
            Some(format!("sudo ot cli uninstall --dir {}", locked.display()).as_str())
        );
        // The writable directory was cleaned, the locked one was not, and the rest ran.
        assert!(links[0].symlink_metadata().is_err());
        assert!(links[2].symlink_metadata().is_ok());
        assert!(!f.registered("claude") && !f.registered("codex"));
        assert_eq!(step(&report, "data").status, Status::Ok);
        assert!(!f.data().exists());
    }

    #[test]
    fn delete_data_removes_only_the_apex_folder() {
        let f = fixture();
        f.seed_data();
        let report = f.run(&options(true), false);
        assert_eq!(step(&report, "data").status, Status::Ok);
        let openthrottle = f.home.join(".openthrottle");
        assert!(!openthrottle.join("apex").exists());
        for kept in ["repositories", "worktrees", "models"] {
            assert!(openthrottle.join(kept).join("keep.txt").is_file(), "{kept}");
        }
        // Without the flag nothing is deleted and there is no data step.
        f.seed_data();
        let report = f.run(&options(false), false);
        assert!(report.steps.iter().all(|s| s.step != "data"));
        assert!(openthrottle.join("apex/keep.txt").is_file());
        // A second run finds nothing.
        std::fs::remove_dir_all(openthrottle.join("apex")).expect("rm");
        let report = f.run(&options(true), false);
        assert_eq!(step(&report, "data").status, Status::Skipped);
    }

    #[test]
    fn the_data_guard_accepts_only_the_exact_folder() {
        assert_eq!(
            guarded_data_dir(Path::new("/Users/me")).expect("ok"),
            PathBuf::from(ot_platform::abs!("/Users/me/.openthrottle/apex"))
        );
        for bad in ["", "relative/home", "/"] {
            assert!(guarded_data_dir(Path::new(bad)).is_err(), "{bad:?}");
        }
        // An empty HOME through the whole step: refused, nothing relative is touched.
        let step = data_step(Path::new(""), true, false);
        assert_eq!(step.status, Status::Failed);
        assert!(step.detail.contains("not deleted"), "{}", step.detail);
    }

    #[test]
    fn no_daemon_running_is_not_an_error() {
        let f = fixture();
        let report = f.run(&options(false), false);
        let daemon = step(&report, "daemon");
        assert_eq!(daemon.status, Status::Skipped);
        assert_eq!(daemon.detail, "otd is not running");
        assert_eq!(report.exit_code, 0);
    }

    #[test]
    fn the_launchd_guard_refuses_unless_app_or_force() {
        let f = fixture();
        f.fake_client("claude");
        let links = f.links();
        let mut options = options(false);
        options.app = false;
        let report = f.run(&options, true);
        assert_eq!(report.exit_code, EXIT_USE_APP);
        assert_ne!(EXIT_USE_APP, EXIT_NEEDS_ADMIN);
        assert!(report.steps.is_empty());
        assert!(
            report
                .refused
                .as_deref()
                .is_some_and(|r| r.contains("Settings → Uninstall OpenThrottle…"))
        );
        assert!(f.registered("claude") && links[0].symlink_metadata().is_ok());

        // Not loaded: no guard.
        assert_eq!(f.run(&options, false).exit_code, 0);
        assert!(!f.registered("claude"));
        f.fake_client("claude");
        let links = f.links();

        // --app skips the check.
        options.app = true;
        assert_eq!(f.run(&options, true).exit_code, 0);
        assert!(!f.registered("claude") && links[0].symlink_metadata().is_err());

        // --force goes ahead and warns.
        f.fake_client("claude");
        options.app = false;
        options.force = true;
        let report = f.run(&options, true);
        assert_eq!(report.exit_code, 0);
        assert!(report.warnings.iter().any(|w| w.contains("login item")));
        assert!(!f.registered("claude"));
    }

    #[test]
    fn a_dry_run_changes_nothing() {
        let f = fixture();
        f.fake_client("claude");
        f.fake_client("codex");
        let links = f.links();
        f.seed_data();
        let mut options = options(true);
        options.dry_run = true;
        let report = f.run(&options, false);
        assert_eq!(report.exit_code, 0);
        assert!(f.registered("claude") && f.registered("codex"));
        assert!(links.iter().all(|l| l.symlink_metadata().is_ok()));
        assert!(f.data().join("keep.txt").is_file());
        assert_eq!(step(&report, "mcp").status, Status::Ok);
        assert!(step(&report, "mcp").detail.contains("would remove"));
        assert!(step(&report, "links").detail.contains("would remove"));
        assert!(step(&report, "data").detail.starts_with("would delete"));
        // No daemon: the counts are unknown.
        assert_eq!((report.live_runs, report.live_jobs), (None, None));
        let text = render(&report, true);
        assert!(text.contains("would remove"), "{text}");
        assert!(text.contains("dry run: nothing was changed"), "{text}");
    }

    #[test]
    fn the_json_shape_is_camel_case_and_stable() {
        let f = fixture();
        f.fake_client("claude");
        std::fs::write(f.root.join("claude.fail"), "").expect("fail");
        let report = f.run(&options(false), false);
        let value = serde_json::to_value(&report).expect("json");
        let object = value.as_object().expect("object");
        let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["exitCode", "liveJobs", "liveRuns", "needsAdmin", "steps"]
        );
        assert_eq!(value["exitCode"], 1);
        assert_eq!(value["needsAdmin"], false);
        assert!(value["liveRuns"].is_null() && value["liveJobs"].is_null());
        let steps = value["steps"].as_array().expect("steps");
        let names: Vec<_> = steps
            .iter()
            .map(|s| s["step"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(names, ["mcp", "links", "daemon"]);
        let mcp = &steps[0];
        assert_eq!(mcp["status"], "failed");
        assert_eq!(mcp["retry"], "ot mcp uninstall --client claude");
        assert!(mcp["detail"].is_string());
        assert_eq!(steps[1]["status"], "skipped");
        assert!(steps[1]["retry"].is_null());
        let text = render(&report, false);
        assert!(
            text.contains("retry: ot mcp uninstall --client claude"),
            "{text}"
        );
    }
}
