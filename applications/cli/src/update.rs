//! `ot update [check|apply|finish]` (OT plan 01a2a1c2): update OpenThrottle from a shell, and the
//! detached helper that swaps the installed files once `otd` has stopped.
//!
//! `check` and `apply` ask the daemon (`updates.check`, `updates.apply`). `finish` is started by
//! `otd` itself, detached so it outlives it: it waits for `otd` to exit, swaps the staged files in,
//! starts the new version, and puts the old files back if the new `otd` does not answer in time.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use clap::{Args as ClapArgs, Subcommand, ValueEnum};
use ot_client::OtApiClient;
use ot_client::UpdateState;

use crate::daemon::{Where, connect, probe};
use crate::repo::rpc_error;

/// How long the new `otd` has to answer before the old files are put back.
const ANSWER_WITHIN: Duration = Duration::from_secs(60);
/// How long the helper waits for the old `otd` (and the app) to exit.
const EXIT_WITHIN: Duration = Duration::from_secs(90);
const POLL: Duration = Duration::from_millis(200);

#[derive(Debug, ClapArgs)]
pub(crate) struct Args {
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Read the release feed now and say what is available. The default.
    Check(CheckArgs),
    /// Install the downloaded update; `otd` stops and starts again as the new version.
    Apply(ApplyArgs),
    /// Swap staged files in once `otd` has stopped. Started by `otd`; not for hand use.
    #[command(hide = true)]
    Finish(Box<FinishArgs>),
}

#[derive(Debug, ClapArgs)]
struct CheckArgs {
    #[command(flatten)]
    at: Where,
    /// Check this track instead of the setting.
    #[arg(long, value_enum)]
    track: Option<Track>,
    /// The result as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
struct ApplyArgs {
    #[command(flatten)]
    at: Where,
    /// Check this track first, instead of the setting.
    #[arg(long, value_enum)]
    track: Option<Track>,
    /// Do not wait for the commands of automations that are running: they are stopped.
    #[arg(long)]
    now: bool,
    /// The result as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Track {
    Stable,
    Nightly,
}

impl Track {
    fn as_str(self) -> String {
        match self {
            Self::Stable => "stable",
            Self::Nightly => "nightly",
        }
        .to_owned()
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum Kind {
    /// A macOS app bundle.
    App,
    /// The `otd`, `ot` and `ot-mcp` binaries of a script install.
    Binaries,
    /// Nothing to swap (Homebrew already replaced the app): quit the app, open it again and check
    /// the new `otd` answers.
    Reopen,
}

#[derive(Debug, ClapArgs)]
struct FinishArgs {
    #[arg(long, value_enum)]
    kind: Kind,
    /// The installed bundle, or the folder holding the installed binaries.
    #[arg(long)]
    target: PathBuf,
    /// The new bundle, or the folder holding the new binaries.
    #[arg(long)]
    staged: PathBuf,
    /// Where the old files go while the new ones prove themselves.
    #[arg(long)]
    backup: PathBuf,
    /// The `otd` process to wait for.
    #[arg(long)]
    wait_pid: u32,
    /// The version the new `otd` must answer with.
    #[arg(long)]
    expect_version: String,
    #[command(flatten)]
    at: Where,
    /// Seconds to give the new `otd` to answer.
    #[arg(long, default_value_t = ANSWER_WITHIN.as_secs())]
    answer_within: u64,
}

pub(crate) fn run(args: Args) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        match args.action.unwrap_or(Action::Check(CheckArgs {
            at: Where {
                socket: None,
                db: None,
            },
            track: None,
            json: false,
        })) {
            Action::Check(args) => {
                let client = connect(&args.at.socket()?).await?;
                let status = client
                    .updates_check(args.track.map(Track::as_str))
                    .await
                    .map_err(rpc_error)?;
                show(&status, args.json)
            }
            Action::Apply(args) => {
                let client = connect(&args.at.socket()?).await?;
                let mut status = client
                    .updates_check(args.track.map(Track::as_str))
                    .await
                    .map_err(rpc_error)?;
                // The download runs in the background: wait for it, so one command is enough on a
                // machine nobody is watching.
                let started = Instant::now();
                while matches!(
                    status.state,
                    UpdateState::Available { .. } | UpdateState::Downloading { .. }
                ) && started.elapsed() < Duration::from_secs(30 * 60)
                {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    status = client.updates_status().await.map_err(rpc_error)?;
                    if matches!(status.state, UpdateState::Available { .. })
                        && status.command.is_some()
                    {
                        break;
                    }
                }
                let go_ahead = args.now && !status.waiting_for.is_empty();
                if !go_ahead
                    && !matches!(status.state, UpdateState::Ready { .. })
                    && status.command.is_none()
                {
                    show(&status, args.json)?;
                    if matches!(status.state, UpdateState::Failed { .. }) {
                        bail!("not updated");
                    }
                    return Ok(());
                }
                let status = client
                    .updates_apply(Some(args.now))
                    .await
                    .map_err(rpc_error)?;
                show(&status, args.json)
            }
            Action::Finish(args) => finish(&args).await,
        }
    })
}

fn show(status: &ot_client::UpdateStatus, json: bool) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(status)?);
        return Ok(());
    }
    println!(
        "version:  {} ({} track)",
        status.current_version, status.track
    );
    match &status.state {
        UpdateState::UpToDate => println!("up to date"),
        UpdateState::Available { version, notes } => {
            println!("available: {version}");
            if !notes.is_empty() {
                println!("  {notes}");
            }
        }
        UpdateState::Downloading {
            version,
            received_bytes,
            total_bytes,
        } => println!("downloading {version}: {received_bytes} of {total_bytes} bytes"),
        UpdateState::Ready { version } => println!("ready: {version}; run `ot update apply`"),
        UpdateState::Installing { version, .. } if !status.waiting_for.is_empty() => println!(
            "{version} installs when these commands finish: {}; `ot update apply --now` stops them",
            status.waiting_for.join(", ")
        ),
        UpdateState::Installing { version, .. } => println!("installing {version}; otd restarts"),
        UpdateState::Failed { reason } => println!("failed: {reason}"),
    }
    if let Some(command) = &status.command {
        println!("update with: {command}");
    }
    Ok(())
}

/// One file or folder to replace: `target` goes to `backup`, `staged` takes its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pair {
    pub(crate) target: PathBuf,
    pub(crate) staged: PathBuf,
    pub(crate) backup: PathBuf,
}

/// The pairs to swap for an install of `kind`.
pub(crate) fn plan(
    kind: Kind,
    target: &Path,
    staged: &Path,
    backup: &Path,
) -> std::io::Result<Vec<Pair>> {
    match kind {
        Kind::Reopen => Ok(Vec::new()),
        Kind::App => Ok(vec![Pair {
            target: target.to_owned(),
            staged: staged.to_owned(),
            backup: backup.to_owned(),
        }]),
        Kind::Binaries => {
            std::fs::create_dir_all(backup)?;
            let mut pairs = Vec::new();
            for entry in std::fs::read_dir(staged)? {
                let name = entry?.file_name();
                pairs.push(Pair {
                    target: target.join(&name),
                    staged: staged.join(&name),
                    backup: backup.join(&name),
                });
            }
            pairs.sort_by(|a, b| a.target.cmp(&b.target));
            Ok(pairs)
        }
    }
}

/// Move every `target` aside and the `staged` file into its place, all or nothing: a failure part
/// way puts back what was moved and returns the error.
pub(crate) fn swap(pairs: &[Pair]) -> std::io::Result<()> {
    let mut done = 0;
    let result = (|| {
        for pair in pairs {
            // A target that is not there (a first install of one binary) has nothing to keep.
            let had = pair.target.exists();
            if had {
                std::fs::rename(&pair.target, &pair.backup)?;
            }
            if let Err(err) = std::fs::rename(&pair.staged, &pair.target) {
                if had {
                    let _ = std::fs::rename(&pair.backup, &pair.target);
                }
                return Err(err);
            }
            done += 1;
        }
        Ok(())
    })();
    if result.is_err() {
        roll_back(&pairs[..done]);
    }
    result
}

/// Put every backed-up file back, setting aside whatever replaced it as `<name>.failed`.
pub(crate) fn roll_back(pairs: &[Pair]) {
    for pair in pairs.iter().rev() {
        if !pair.backup.exists() {
            continue;
        }
        let mut failed = pair.target.clone().into_os_string();
        failed.push(".failed");
        let failed = PathBuf::from(failed);
        let _ = remove(&failed);
        if pair.target.exists() {
            let _ = std::fs::rename(&pair.target, &failed);
        }
        let _ = std::fs::rename(&pair.backup, &pair.target);
        let _ = remove(&failed);
    }
}

fn remove(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(_) => Ok(()),
    }
}

fn pid_alive(pid: u32) -> bool {
    // SAFETY-free: `kill -0` through the shell tool avoids a libc dependency here.
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The pids of processes running a program inside `bundle`.
fn pids_in(bundle: &Path) -> Vec<u32> {
    let pattern = format!("{}/Contents/", bundle.display());
    Command::new("pgrep")
        .args(["-f", &pattern])
        .output()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|l| l.trim().parse().ok())
                .filter(|pid| *pid != std::process::id())
                .collect()
        })
        .unwrap_or_default()
}

async fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < limit {
        if done() {
            return true;
        }
        tokio::time::sleep(POLL).await;
    }
    done()
}

/// Ask the running app to quit, then end what is left of it.
async fn quit_app(bundle: &Path) {
    let _ = Command::new("osascript")
        .args([
            "-e",
            &format!("tell application \"{}\" to quit", bundle.display()),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if wait_until(Duration::from_secs(15), || pids_in(bundle).is_empty()).await {
        return;
    }
    for pid in pids_in(bundle) {
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }
    wait_until(Duration::from_secs(10), || pids_in(bundle).is_empty()).await;
}

/// Start whatever `kind` of install runs: the app is opened, a script install's `otd` started.
fn restart(kind: Kind, target: &Path, at: &Where) -> anyhow::Result<()> {
    match kind {
        Kind::App | Kind::Reopen => {
            Command::new("open")
                .arg(target)
                .status()
                .context("opening the app")?;
        }
        Kind::Binaries => {
            // Under a service manager it must be started by it, or nothing supervises it.
            if crate::service::restart_if_managed(&crate::home()?, &target.join("otd")) {
                return Ok(());
            }
            let mut command = Command::new(target.join("ot"));
            command.args(["daemon", "start"]);
            if let Some(socket) = &at.socket {
                command.arg("--socket").arg(socket);
            }
            if let Some(db) = &at.db {
                command.arg("--db").arg(db);
            }
            command
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .context("starting otd")?;
        }
    }
    Ok(())
}

async fn answers_with(socket: &Path, version: &str) -> bool {
    probe(socket)
        .await
        .is_some_and(|info| info.version == version)
}

async fn finish(args: &FinishArgs) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    if !wait_until(EXIT_WITHIN, || !pid_alive(args.wait_pid)).await {
        bail!(
            "otd (pid {}) did not exit; nothing was changed",
            args.wait_pid
        );
    }
    if matches!(args.kind, Kind::App | Kind::Reopen) {
        quit_app(&args.target).await;
    }
    let pairs = plan(args.kind, &args.target, &args.staged, &args.backup)?;
    if let Err(err) = swap(&pairs) {
        let _ = restart(args.kind, &args.target, &args.at);
        bail!("swapping in the update failed and the old files were kept: {err}");
    }
    restart(args.kind, &args.target, &args.at)?;
    let limit = Duration::from_secs(args.answer_within);
    let mut ok = false;
    let started = Instant::now();
    while started.elapsed() < limit {
        if answers_with(&socket, &args.expect_version).await {
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    if ok {
        for pair in &pairs {
            let _ = remove(&pair.backup);
        }
        println!("updated to {}", args.expect_version);
        return Ok(());
    }
    // The new otd never answered: stop what is running, put the old files back and start them.
    if matches!(args.kind, Kind::App | Kind::Reopen) {
        quit_app(&args.target).await;
    } else {
        let _ = crate::daemon::stop_quietly(&socket).await;
    }
    roll_back(&pairs);
    restart(args.kind, &args.target, &args.at)?;
    bail!(
        "otd did not answer as {} within {}s; the previous version was put back",
        args.expect_version,
        limit.as_secs()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_swap_keeps_the_old_bundle_aside() {
        let dir = tempfile::tempdir().unwrap();
        let (t, s, b) = (
            dir.path().join("A.app"),
            dir.path().join(".A.new"),
            dir.path().join("A.old"),
        );
        write(&t.join("v"), "old");
        write(&s.join("v"), "new");
        let pairs = plan(Kind::App, &t, &s, &b).unwrap();
        swap(&pairs).unwrap();
        assert_eq!(read(&t.join("v")), "new");
        assert_eq!(read(&b.join("v")), "old");
        assert!(!s.exists());
    }

    #[test]
    fn a_failed_swap_rolls_back_to_the_old_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let (t, b) = (dir.path().join("A.app"), dir.path().join("A.old"));
        write(&t.join("v"), "old");
        // The staged bundle is missing: moving it in fails after the old one was moved aside.
        let pairs = plan(Kind::App, &t, &dir.path().join("missing"), &b).unwrap();
        assert!(swap(&pairs).is_err());
        assert_eq!(read(&t.join("v")), "old");
        assert!(!b.exists());
    }

    #[test]
    fn binaries_swap_all_or_none() {
        let dir = tempfile::tempdir().unwrap();
        let (t, s, b) = (
            dir.path().join("bin"),
            dir.path().join("new"),
            dir.path().join("old"),
        );
        for name in ["ot", "otd"] {
            write(&t.join(name), "old");
            write(&s.join(name), "new");
        }
        let mut pairs = plan(Kind::Binaries, &t, &s, &b).unwrap();
        // The second one's staged file vanishes before the swap.
        std::fs::remove_file(&pairs[1].staged).unwrap();
        assert!(swap(&pairs).is_err());
        assert_eq!(read(&t.join("ot")), "old");
        assert_eq!(read(&t.join("otd")), "old");
        // Without the fault, both move.
        write(&s.join("ot"), "new");
        write(&s.join("otd"), "new");
        pairs = plan(Kind::Binaries, &t, &s, &b).unwrap();
        swap(&pairs).unwrap();
        assert_eq!(read(&t.join("ot")), "new");
        assert_eq!(read(&t.join("otd")), "new");
    }

    #[test]
    fn rolling_back_after_a_good_swap_restores_the_old_files() {
        let dir = tempfile::tempdir().unwrap();
        let (t, s, b) = (
            dir.path().join("A.app"),
            dir.path().join("n"),
            dir.path().join("A.old"),
        );
        write(&t.join("v"), "old");
        write(&s.join("v"), "new");
        let pairs = plan(Kind::App, &t, &s, &b).unwrap();
        swap(&pairs).unwrap();
        roll_back(&pairs);
        assert_eq!(read(&t.join("v")), "old");
        assert!(!b.exists());
    }
}
