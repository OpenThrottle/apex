//! `ot daemon start|stop|status`: run `otd` headless, for CI and servers (ADR-12).
//!
//! On macOS the app registers `otd` as a login item instead; this is the same daemon, started
//! from a shell. `otd` has a single-instance lock on its data folder, so starting is idempotent.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use clap::{Args as ClapArgs, Subcommand};
use ot_client::{Client, DaemonInfo, OtApiClient};
use ot_platform::process::spawn_detached;

/// How long `start` waits for the daemon's socket to answer, and `stop` for it to go away.
const WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);
/// How long one call may take, unless `OT_CALL_TIMEOUT_MS` says otherwise.
const CALL_DEFAULT: Duration = Duration::from_secs(3);

/// How long one call to the daemon may take: 3 s, or the milliseconds in the hidden
/// `OT_CALL_TIMEOUT_MS`. The daemon's own tests raise it, so a loaded test machine cannot turn a
/// slow answer into a failure (OT plan f2995bf7).
pub(crate) fn call_timeout() -> Duration {
    call_timeout_or(CALL_DEFAULT)
}

/// [`call_timeout`] for a call that waits `default` rather than 3 s.
pub(crate) fn call_timeout_or(default: Duration) -> Duration {
    std::env::var("OT_CALL_TIMEOUT_MS")
        .ok()
        .and_then(|ms| ms.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map_or(default, Duration::from_millis)
}

/// Where the daemon is: either an explicit socket, or the default data folder's.
#[derive(Debug, ClapArgs)]
pub(crate) struct Where {
    /// The daemon's Unix socket. Default: `otd.sock` beside `--db`, else in
    /// `~/.openthrottle/apex`. On Windows the path names a pipe, and there is no such file.
    #[arg(long, env = "OTD_SOCKET", global = true)]
    pub(crate) socket: Option<PathBuf>,
    /// The daemon's SQLite file; its folder is the data folder (ADR-13).
    #[arg(long, env = "OTD_DB", global = true)]
    pub(crate) db: Option<PathBuf>,
}

impl Where {
    pub(crate) fn socket(&self) -> anyhow::Result<PathBuf> {
        if let Some(socket) = &self.socket {
            return Ok(std::path::absolute(socket).unwrap_or_else(|_| socket.clone()));
        }
        let dir = match &self.db {
            Some(db) => db
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
                .to_owned(),
            None => ot_client::domain::data_dir(&crate::home()?),
        };
        let socket = dir.join("otd.sock");
        Ok(std::path::absolute(&socket).unwrap_or(socket))
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Start `otd` in the background and wait until it answers. Does nothing, successfully, if one
    /// is already running.
    Start {
        #[command(flatten)]
        at: Where,
        /// The `otd` binary. Default: the `otd` next to this `ot`, else `otd` on PATH.
        #[arg(long, value_name = "PATH")]
        otd: Option<PathBuf>,
        /// Extra arguments for `otd`, after `--`.
        #[arg(last = true)]
        otd_args: Vec<String>,
    },
    /// Ask the daemon to shut down gracefully and wait until it has. Succeeds if none is running.
    Stop {
        #[command(flatten)]
        at: Where,
    },
    /// Say whether the daemon is running. Exits 3 when it is not.
    Status {
        #[command(flatten)]
        at: Where,
    },
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        match action {
            Action::Start { at, otd, otd_args } => start(&at, otd, &otd_args).await,
            Action::Stop { at } => stop(&at).await,
            Action::Status { at } => status(&at).await,
        }
    })
}

/// The daemon's self-report, or `None` when nothing answers on `socket`.
pub(crate) async fn probe(socket: &Path) -> Option<DaemonInfo> {
    let call = async {
        let client = ot_client::connect_unix(socket).await.ok()?;
        client.system_info().await.ok()
    };
    tokio::time::timeout(call_timeout(), call)
        .await
        .ok()
        .flatten()
}

/// A connection, for callers that make their own calls.
pub(crate) async fn connect(socket: &Path) -> anyhow::Result<Client> {
    tokio::time::timeout(call_timeout(), ot_client::connect_unix(socket))
        .await
        .context("timed out connecting")?
        .with_context(|| format!("connecting to {}", socket.display()))
}

fn describe(info: &DaemonInfo, socket: &Path) -> String {
    format!(
        "otd {} pid={} socket={}",
        info.version,
        info.pid,
        socket.display()
    )
}

/// The `otd` beside the running `ot`, else the bare name for PATH lookup.
pub(crate) fn find_otd(explicit: Option<PathBuf>) -> PathBuf {
    explicit
        .or_else(|| {
            let exe = std::env::current_exe()
                .and_then(ot_platform::files::canonicalize)
                .ok()?;
            beside(&exe, "otd")
        })
        .unwrap_or_else(|| PathBuf::from("otd"))
}

/// The file `name` in the directory of the (already canonical) `exe`, when it exists. Canonical
/// matters: `ot` run through a symlink in `~/.local/bin` finds the `otd` in the bundle it links
/// into, not one next to the link (plan 9120e913, D8).
fn beside(exe: &Path, name: &str) -> Option<PathBuf> {
    exe.parent()
        .map(|dir| dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
        .filter(|sibling| sibling.is_file())
}

async fn start(at: &Where, otd: Option<PathBuf>, otd_args: &[String]) -> anyhow::Result<()> {
    let socket = at.socket()?;
    if let Some(info) = probe(&socket).await {
        println!("already running: {}", describe(&info, &socket));
        return Ok(());
    }
    let otd = find_otd(otd);
    let mut command = Command::new(&otd);
    if let Some(db) = &at.db {
        command.arg("--db").arg(db);
    }
    command.arg("--socket").arg(&socket).args(otd_args);
    // Detached (so a Ctrl-C or hangup at this terminal does not reach it), no stdio. It logs to
    // its log folder.
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = spawn_detached(&mut command)
        .with_context(|| format!("starting {}; pass --otd <path>", otd.display()))?;

    let started = Instant::now();
    loop {
        if let Some(info) = probe(&socket).await {
            println!("started: {}", describe(&info, &socket));
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            // Another `ot daemon start` (or the app) may have won the race for the lock.
            if let Some(info) = probe(&socket).await {
                println!("already running: {}", describe(&info, &socket));
                return Ok(());
            }
            bail!(
                "{} exited with {status} before it answered; run it in the foreground to see why: {} --socket {}",
                otd.display(),
                otd.display(),
                socket.display()
            );
        }
        if started.elapsed() > WAIT {
            bail!(
                "{} did not answer on {} within {}s",
                otd.display(),
                socket.display(),
                WAIT.as_secs()
            );
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn stop(at: &Where) -> anyhow::Result<()> {
    let socket = at.socket()?;
    match stop_quietly(&socket).await? {
        Some(pid) => println!("stopped: otd pid={pid}"),
        None => println!("not running ({})", socket.display()),
    }
    Ok(())
}

/// Ask the daemon on `socket` to shut down and wait until it has; the stopped daemon's pid, or
/// `None` when none was running. Prints nothing (`ot uninstall --json` calls it).
pub(crate) async fn stop_quietly(socket: &Path) -> anyhow::Result<Option<u32>> {
    let Some(info) = probe(socket).await else {
        return Ok(None);
    };
    let process = crate::os::Watched::new(info.pid);
    let client = connect(socket).await?;
    client
        .system_shutdown()
        .await
        .context("asking the daemon to shut down")?;
    drop(client);
    let started = Instant::now();
    // The socket stops answering before otd has put everything away, and a pipe leaves no file.
    while probe(socket).await.is_some()
        || socket.exists()
        || process.as_ref().is_some_and(|otd| otd.is_running())
    {
        if started.elapsed() > WAIT {
            bail!(
                "otd pid={} was asked to stop but has not after {}s",
                info.pid,
                WAIT.as_secs()
            );
        }
        tokio::time::sleep(POLL).await;
    }
    Ok(Some(info.pid))
}

async fn status(at: &Where) -> anyhow::Result<()> {
    let socket = at.socket()?;
    if let Some(info) = probe(&socket).await {
        println!("running: {}", describe(&info, &socket));
        println!("uptime: {}", crate::doctor::duration(info.uptime_ms));
        Ok(())
    } else {
        println!("not running ({})", socket.display());
        std::process::exit(3);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_symlinked_ot_finds_the_otd_beside_its_target() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = ot_platform::files::canonicalize(tmp.path()).expect("canonical");
        let macos = root.join("OpenThrottle.app/Contents/MacOS");
        let bin = root.join("bin");
        std::fs::create_dir_all(&macos).expect("macos");
        std::fs::create_dir_all(&bin).expect("bin");
        for name in ["ot", "otd"] {
            std::fs::write(macos.join(name), "").expect("write");
        }
        let link = bin.join("ot");
        std::os::unix::fs::symlink(macos.join("ot"), &link).expect("symlink");
        // Without canonicalizing there is no `otd` beside the link.
        assert_eq!(beside(&link, "otd"), None);
        let resolved = ot_platform::files::canonicalize(&link).expect("canonical link");
        assert_eq!(beside(&resolved, "otd"), Some(macos.join("otd")));
    }
}
