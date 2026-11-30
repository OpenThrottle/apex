//! otd: the daemon that owns the SQLite file, the job runner and agent runs.

use std::fs::{File, TryLockError};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use clap::Parser;
use ot_service::{Config, ForgeChoice, HookConfig, Listeners, Service};
use tokio::sync::watch;

/// The OpenThrottle daemon.
#[derive(Debug, Parser)]
#[command(name = "otd", version)]
struct Args {
    /// The SQLite file. Default: `~/.openthrottle/apex/otd.db` (ADR-13).
    #[arg(long, env = "OTD_DB")]
    db: Option<PathBuf>,
    /// The Unix socket for local clients. Default: next to the database, `otd.sock`.
    #[arg(long, env = "OTD_SOCKET")]
    socket: Option<PathBuf>,
    /// Also serve on this TCP address, e.g. `127.0.0.1:7420`. Off by default.
    #[arg(long, env = "OTD_TCP")]
    tcp: Option<SocketAddr>,
    /// Job lease length, in milliseconds: how soon a run a crash interrupted is resumed.
    #[arg(long, default_value_t = 30_000)]
    lease_ms: u64,
    /// The stub plan run's pause per task, in milliseconds.
    #[arg(long, default_value_t = 1_000)]
    stub_step_ms: u64,
    /// Settle an interactive run `STALE` after this long without a heartbeat, in milliseconds.
    #[arg(long, default_value_t = 15 * 60 * 1_000)]
    stale_run_ms: u64,
    /// How often to sweep for stale runs, in milliseconds.
    #[arg(long, default_value_t = 60_000)]
    sweep_ms: u64,
    /// Where plan runs create their git worktrees. Default: `worktrees` next to the database.
    #[arg(long, env = "OTD_WORKTREES")]
    worktrees: Option<PathBuf>,
    /// The `ot` binary agent hooks run. Default: the `ot` next to `otd`, else `ot` on PATH.
    #[arg(long, env = "OTD_OT_BIN")]
    ot_bin: Option<PathBuf>,
    /// The embedding model (nomic-embed-text-v1.5) folder. Default:
    /// `~/.openthrottle/models/nomic-ai/nomic-embed-text-v1.5`, v1's cache. Without the model
    /// files, search is full-text only.
    #[arg(long, env = "OTD_MODEL_DIR")]
    model_dir: Option<PathBuf>,
    /// Drop the embedding model from memory after this long without a search or an indexing pass,
    /// in milliseconds. It loads again on the next use.
    #[arg(long, default_value_t = 10 * 60 * 1_000)]
    embedder_idle_ms: u64,
    /// Where finished runs open their pull requests: `gh` (GitHub) or `fake` (nowhere; for tests
    /// and local checks).
    #[arg(long, default_value = "gh", value_parser = ["gh", "fake"])]
    forge: String,
    /// With `--forge fake`, append each pull request it "opens" to this file as a JSON line.
    #[arg(long)]
    forge_log: Option<PathBuf>,
}

/// The `ot` binary beside this one, if there is one; else `ot` from PATH.
fn default_ot_bin() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("ot")))
        .filter(|ot| ot.is_file())
        .unwrap_or_else(|| PathBuf::from("ot"))
}

fn default_dir() -> anyhow::Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set; pass --db")?;
    Ok(PathBuf::from(home).join(".openthrottle/apex"))
}

/// Take an exclusive lock on `otd.lock` beside the database, or fail naming the folder.
fn lock_data_dir(db: &Path) -> anyhow::Result<File> {
    let dir = db
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join("otd.lock");
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => bail!(
            "another otd already holds the lock on {} ({}); stop it first",
            dir.display(),
            path.display()
        ),
        Err(TryLockError::Error(err)) => {
            Err(err).with_context(|| format!("locking {}", path.display()))
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();

    let db = match args.db {
        Some(db) => db,
        None => default_dir()?.join("otd.db"),
    };
    let socket = args.socket.unwrap_or_else(|| db.with_file_name("otd.sock"));
    let socket = std::path::absolute(&socket).unwrap_or(socket);
    let config = Config {
        lease: Duration::from_millis(args.lease_ms),
        stub_step: Duration::from_millis(args.stub_step_ms),
        stale_run_after: Duration::from_millis(args.stale_run_ms),
        sweep_every: Duration::from_millis(args.sweep_ms),
        worktrees_root: args
            .worktrees
            .unwrap_or_else(|| db.with_file_name("worktrees")),
        hooks: Some(HookConfig {
            ot_bin: args.ot_bin.unwrap_or_else(default_ot_bin),
            socket: socket.clone(),
        }),
        forge: match args.forge.as_str() {
            "fake" => ForgeChoice::Fake(args.forge_log),
            _ => ForgeChoice::Gh,
        },
        embedder_idle: Duration::from_millis(args.embedder_idle_ms),
        ..Config::default()
    };
    let config = match args.model_dir {
        Some(model_dir) => Config {
            model_dir,
            ..config
        },
        None => config,
    };

    // Held until the process exits: it proves no other daemon owns this folder, which is what
    // makes reclaiming every leftover `RUNNING` job at startup safe.
    let _lock = lock_data_dir(&db)?;

    let service = Service::open(&db, config)
        .await
        .with_context(|| format!("opening {}", db.display()))?;
    let (shutdown_tx, shutdown) = watch::channel(false);
    let worker = service
        .spawn_worker(shutdown)
        .await
        .context("starting the job worker")?;
    let serving = ot_service::serve(
        service,
        Listeners {
            unix: Some(socket.clone()),
            tcp: args.tcp,
        },
    )
    .await?;
    // One line on stdout once every listener is bound, so a supervisor or test can wait for it.
    println!(
        "otd ready socket={} tcp={}",
        socket.display(),
        serving
            .tcp
            .map_or_else(|| "-".to_owned(), |addr| addr.to_string())
    );

    tokio::signal::ctrl_c()
        .await
        .context("waiting for Ctrl-C")?;
    tracing::info!("shutting down");
    let _ = serving.handle.stop();
    let _ = shutdown_tx.send(true);
    worker.await.context("job worker panicked")?;
    let _ = std::fs::remove_file(&socket);
    Ok(())
}
