//! otd: the daemon that owns the SQLite file, the job runner and agent runs.

use std::fs::{File, TryLockError};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use clap::Parser;
use ot_service::TextGenMode;
use ot_service::path_env;
use ot_service::{
    AssumeRoom, BuiltinMcp, Config, DiskCheck, Drivers, ForgeChoice, HookConfig, Listeners,
    MemorySecretStore, ModelSource, ScriptedDriver, SecretStore, Service, TcpListen,
};
use tokio::sync::watch;
use tracing_subscriber::fmt::writer::MakeWriterExt as _;

mod otlp;

/// The OpenThrottle daemon.
#[derive(Debug, Parser)]
#[command(name = "otd", version = ot_api::version::version_str())]
struct Args {
    /// The SQLite file. Default: `~/.openthrottle/apex/otd.db` (ADR-13).
    #[arg(long, env = "OTD_DB")]
    db: Option<PathBuf>,
    /// The Unix socket for local clients. Default: next to the database, `otd.sock`.
    #[arg(long, env = "OTD_SOCKET")]
    socket: Option<PathBuf>,
    /// Also serve phones on this TCP address, e.g. `0.0.0.0:7420`, inside TLS with a self-signed
    /// certificate and per-device tokens (ADR-10, ADR-15). Bind a private-network address (a LAN
    /// or Tailscale IP) or `0.0.0.0`; never expose it to the internet. Without it, the "Phone
    /// access" setting saved in `phone-access.json` beside the database decides (off until turned
    /// on in Settings or with `ot phone-access on`); with it, this flag (and `OTD_TCP`, and
    /// `--advertise`) wins for the run and the saved setting cannot be changed until restart.
    #[arg(long, env = "OTD_TCP")]
    tcp: Option<SocketAddr>,
    /// The `host:port` a phone should use to reach `--tcp`, put in the pairing QR code; repeat for
    /// several (say a LAN address and a Tailscale one). Default: the bind address, or this
    /// machine's LAN address when binding `0.0.0.0`.
    #[arg(long, env = "OTD_ADVERTISE", value_delimiter = ',')]
    advertise: Vec<String>,
    /// The loopback address of the OAuth sign-in server that MCP clients use to connect to
    /// ot-mcp's Streamable HTTP transport (`ot-mcp --http`). Loopback only; `off` turns it off. If
    /// the port is taken, otd logs it and runs without.
    #[arg(long, env = "OTD_SIGN_IN", default_value = "127.0.0.1:7421")]
    sign_in: String,
    /// Where the TLS certificate and key live. Default: `tls` next to the database.
    #[arg(long, env = "OTD_TLS_DIR")]
    tls_dir: Option<PathBuf>,
    /// How long a pairing code works, in milliseconds.
    #[arg(long, default_value_t = 5 * 60 * 1_000)]
    pairing_ttl_ms: u64,
    /// Job lease length, in milliseconds: how soon a run a crash interrupted is resumed.
    #[arg(long, default_value_t = 30_000)]
    lease_ms: u64,
    /// The stub plan run's pause per task, in milliseconds.
    #[arg(long, default_value_t = 1_000)]
    stub_step_ms: u64,
    /// The cores running loops share between them. Default: the machine's. For tests.
    #[arg(long, hide = true)]
    loop_cores: Option<usize>,
    /// Settle an interactive run `STALE` after this long without a heartbeat, in milliseconds.
    #[arg(long, default_value_t = 15 * 60 * 1_000)]
    stale_run_ms: u64,
    /// How often to sweep for stale runs, in milliseconds.
    #[arg(long, default_value_t = 60_000)]
    sweep_ms: u64,
    /// How long after startup the first worktree cleanup pass is queued, in milliseconds.
    #[arg(long, default_value_t = 5 * 60 * 1_000)]
    reap_first_ms: u64,
    /// How often a worktree cleanup pass is queued after that, in milliseconds.
    #[arg(long, default_value_t = 60 * 60 * 1_000)]
    reap_every_ms: u64,
    /// How often unsent chat attachments are cleaned up, in milliseconds.
    #[arg(long, default_value_t = 6 * 60 * 60 * 1_000)]
    attachment_sweep_every_ms: u64,
    /// How old an unsent attachment gets before it is deleted, in milliseconds (tests shorten
    /// it).
    #[arg(long, hide = true, default_value_t = 30 * 24 * 60 * 60 * 1_000)]
    attachment_max_age_ms: u64,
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
    /// Where `model.fetch` downloads the model from: files are requested at `<url>/<file>`.
    /// Default: the pinned Hugging Face revision. The files are still checked against their
    /// compiled-in SHA-256s.
    #[arg(long, env = "OTD_MODEL_URL")]
    model_url: Option<String>,
    /// Drop the embedding model from memory after this long without a search or an indexing pass,
    /// in milliseconds. It loads again on the next use.
    #[arg(long, default_value_t = 10 * 60 * 1_000)]
    embedder_idle_ms: u64,
    /// Where the rotating logs go. Default: `logs` next to the database, i.e.
    /// `~/.openthrottle/apex/logs` (ADR-21). Logs always also go to stderr.
    #[arg(long, env = "OTD_LOG_DIR")]
    log_dir: Option<PathBuf>,
    /// Keep this many daily log files, whatever the `logs.retentionDays` setting says (Settings ›
    /// Storage). Without it the setting decides: 7 days unless changed.
    #[arg(long)]
    log_files: Option<usize>,
    /// Where finished runs open their pull requests: `gh` (GitHub) or `fake` (nowhere; for tests
    /// and local checks).
    #[arg(long, default_value = "gh", value_parser = ["gh", "fake"])]
    forge: String,
    /// With `--forge fake`, append each pull request it "opens" to this file as a JSON line.
    #[arg(long)]
    forge_log: Option<PathBuf>,
    /// The devices `devices.*` offers: `system` (this machine's simulators, emulators and phones) or
    /// `fake` (made-up ones; for tests and local checks; `fake-no-android` as without its SDK).
    #[arg(long, default_value = "system", value_parser = ["system", "fake", "fake-no-android"])]
    devices: String,
    /// With made-up devices, append what the devices are told to do, and each frame, to this file.
    #[arg(long)]
    devices_log: Option<PathBuf>,
    /// Where MCP server secrets are kept: `platform` (the macOS Keychain; on Linux nothing can be
    /// saved) or `memory` (this process only, lost on exit; for tests and local checks).
    #[arg(long, env = "OTD_SECRETS", default_value = "platform", value_parser = ["platform", "memory"])]
    secrets: String,
    /// The `ot-mcp` binary the built-in OpenThrottle MCP server runs. Default: the one beside this
    /// binary, else `ot-mcp` from PATH.
    #[arg(long, env = "OTD_MCP_BIN")]
    mcp_bin: Option<PathBuf>,
    /// Replace this process's PATH with the one the user's login shell has (`$SHELL -l -i -c`),
    /// plus `extra_path` (`ot path`), at start. Without it the inherited PATH is kept. Only the
    /// bundled launchd plist passes it: launchd's PATH is bare, so `claude`, `git` and `gh` would
    /// not be found.
    #[arg(long)]
    resolve_path: bool,
    /// Which generator writes chat titles, branch names and commit and PR text until one is chosen
    /// in Settings: `automatic` (the first signed-in agent CLI) or `off`.
    #[arg(long, env = "OTD_TEXTGEN", default_value = "automatic", value_parser = ["automatic", "off"])]
    textgen: String,
    /// Add the `scripted` agent driver (no CLI, no network, no model: it writes a file and answers
    /// a review with one canned line) beside the real ones. For `cargo xtask verify-app`'s sandbox.
    #[arg(long, hide = true)]
    scripted_driver: bool,
    /// Look for the browsers sign-ins can be imported from under this folder instead of the
    /// user's home. For `cargo xtask verify-app`'s sandbox, whose seeded browsers live there.
    #[arg(long, hide = true)]
    cookie_import_home: Option<PathBuf>,
    /// Read the agents' past sessions (`.claude`, `.codex`, `.pi`) from under this folder instead
    /// of the user's home. For `cargo xtask verify-app`'s sandbox, whose seeded sessions live there.
    #[arg(long, hide = true)]
    session_import_home: Option<PathBuf>,
    /// Wait this long after each imported session, so a screenshot can catch the import running.
    /// For `cargo xtask verify-app`'s sandbox.
    #[arg(long, hide = true, default_value_t = 0)]
    session_import_pause_ms: u64,
    /// Fetch a triage's source from this repository rather than apex's own on GitHub. For tests and
    /// `cargo xtask verify-app`'s sandbox.
    #[arg(long, hide = true)]
    triage_source: Option<String>,
    /// Start plan runs without looking at the disks' free space. For tests and `cargo xtask
    /// verify-app`'s sandbox, which must run on a full machine too. No environment variable, so
    /// nobody turns the check off by accident.
    #[arg(long, hide = true)]
    assume_disk_room: bool,
}

/// The `name` binary beside this one, if there is one; else `name` from PATH. The running binary
/// is canonicalized first, so a symlink to it (`ot cli install` makes one for `ot`) still finds
/// the bundle's siblings (plan 9120e913, D8).
fn sibling_bin(name: &str) -> PathBuf {
    std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(name)))
        .filter(|bin| bin.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// The `ot` binary beside this one, if there is one; else `ot` from PATH.
fn default_ot_bin() -> PathBuf {
    sibling_bin("ot")
}

fn default_dir() -> anyhow::Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set; pass --db")?;
    Ok(ot_domain::data_dir(Path::new(&home)))
}

/// Make `dir` and its parents, owner-only from the start, if they do not exist.
fn create_private_dir(dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("creating {}", dir.display()))
}

/// Fail when `socket` does not fit a Unix socket address. Asked before anything is opened or
/// started: the bind that would reject it comes after the job worker has taken its leases.
fn check_socket_path(socket: &Path) -> anyhow::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::SocketAddr as UnixAddr;
    let Err(err) = UnixAddr::from_pathname(socket) else {
        return Ok(());
    };
    let len = socket.as_os_str().as_bytes().len();
    // The longest path this system takes (it differs by OS), found by asking it.
    let limit = (1..len)
        .take_while(|n| UnixAddr::from_pathname("x".repeat(*n)).is_ok())
        .count();
    Err(err).with_context(|| {
        format!(
            "cannot listen on the socket path {}: it is {len} bytes long and the limit is {limit}; \
             pass a shorter --socket (or OTD_SOCKET), or use a data folder nearer the root",
            socket.display()
        )
    })
}

/// Take an exclusive lock on `otd.lock` beside the database, or fail naming the folder.
fn lock_data_dir(db: &Path) -> anyhow::Result<File> {
    let dir = db
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    create_private_dir(dir)?;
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

/// Keep the data folder to its owner: the database, the TLS key and the socket's neighbours are
/// private to the user (ADR-13). A folder `lock_data_dir` just made is already 0700, whatever the
/// umask (`create_private_dir` asks for the mode explicitly, and a umask only removes bits); a folder that exists with group or other access is
/// tightened to 0700 only when it is the default data folder, since a custom `--db` may sit in a
/// shared place (a home folder, `/tmp`) that is not ours to change. Anywhere else it only warns.
fn secure_data_dir(db: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = db
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mode = std::fs::metadata(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .permissions()
        .mode();
    if mode & 0o077 == 0 {
        return Ok(());
    }
    let is_default = default_dir().is_ok_and(|default| default == dir);
    if is_default {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("setting {} to 0700", dir.display()))?;
        tracing::warn!(dir = %dir.display(), was = format!("{:o}", mode & 0o777), "tightened the data folder to 0700");
    } else {
        tracing::warn!(
            dir = %dir.display(),
            mode = format!("{:o}", mode & 0o777),
            "the data folder {} is accessible to other users, and it holds your plans and device tokens' hashes. \
             otd leaves a folder you chose with --db as it is; to make it private, run: chmod 700 {}",
            dir.display(),
            shell_quote(dir)
        );
    }
    Ok(())
}

/// `path` as one shell word, single-quoted only when it needs to be, for a command a user copies.
fn shell_quote(path: &Path) -> String {
    let text = path.display().to_string();
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c));
    if plain {
        text
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// The most log files the appender keeps when `--log-files` is not given: every day of the longest
/// `logs.retentionDays`. The appender is made before the database can be read, so it must not
/// delete a file the setting keeps; `Service::sweep_logs` deletes by the setting.
const MOST_LOG_FILES: usize = ot_api::domain::MAX_LOG_RETENTION_DAYS as usize;

/// Writes each log line without the values of threads' secrets (plan 01a2c5bb): an error can quote
/// what an agent printed. `tracing_subscriber` hands over one whole line at a time.
#[derive(Clone)]
struct Scrubbed<M> {
    to: M,
    secrets: ot_service::LiveSecrets,
}

impl<'a, M: tracing_subscriber::fmt::MakeWriter<'a>> tracing_subscriber::fmt::MakeWriter<'a>
    for Scrubbed<M>
{
    type Writer = Scrubbed<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        Scrubbed {
            to: self.to.make_writer(),
            secrets: self.secrets.clone(),
        }
    }
}

impl<W: std::io::Write> std::io::Write for Scrubbed<W> {
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        self.to.write_all(&self.secrets.log_line(line))?;
        Ok(line.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.to.flush()
    }
}

/// What flushes the log and trace files when dropped: held until exit.
struct LogGuards {
    /// Sends the spans the trace files get to the user's own receiver, when one is set.
    exporter: Arc<otlp::Exporter>,
    /// `None` when no log file could be opened.
    _log: Option<tracing_appender::non_blocking::WorkerGuard>,
    _trace: tracing_appender::non_blocking::WorkerGuard,
}

/// Log to stderr (for development and `launchd`'s capture) and to a daily-rotating file in
/// `dir` that keeps `keep` files, or [`MOST_LOG_FILES`] when the setting decides, and write finished
/// spans to the trace files beside it (`ot-trace`). No telemetry is sent to us. The OpenTelemetry
/// exporter ([`otlp`], ADR-21) is off by default, sends only to an address the user gives and gets
/// the very lines the trace files get (`docs/diagnostics.md`). If the file cannot be opened, stderr
/// still works.
fn init_logging(dir: &Path, keep: Option<usize>, secrets: &ot_service::LiveSecrets) -> LogGuards {
    use tracing_subscriber::Layer as _;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;

    let filter =
        || tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(Scrubbed {
            to: std::io::stderr,
            secrets: secrets.clone(),
        })
        .with_filter(filter());
    let appender = tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("otd")
        .filename_suffix("log")
        .max_log_files(keep.unwrap_or(MOST_LOG_FILES).max(1))
        .build(dir);
    let (spans, trace_guard) = ot_trace::non_blocking(dir);
    let exporter = otlp::Exporter::new(otlp::Environment::read(), ot_api::version::version_str());
    let traces = Scrubbed {
        to: spans.and(otlp::Lines(Arc::clone(&exporter))),
        secrets: secrets.clone(),
    };
    let log = match appender {
        Ok(appender) => {
            let (writer, guard) = tracing_appender::non_blocking(appender);
            tracing_subscriber::registry()
                .with(stderr)
                .with(
                    tracing_subscriber::fmt::layer()
                        .with_writer(Scrubbed {
                            to: writer,
                            secrets: secrets.clone(),
                        })
                        .with_ansi(false)
                        .with_filter(filter()),
                )
                .with(ot_trace::layer(traces))
                .init();
            Some(guard)
        }
        Err(err) => {
            tracing_subscriber::registry()
                .with(stderr)
                .with(ot_trace::layer(traces))
                .init();
            tracing::warn!(%err, dir = %dir.display(), "cannot write log files; logging to stderr only");
            None
        }
    };
    LogGuards {
        exporter,
        _log: log,
        _trace: trace_guard,
    }
}

/// Log each panic, in place of the default message on stderr (logs go there too). A panic in a
/// request or a job ends only that task, so without this nothing in the log file says why a call
/// was never answered. `RUST_BACKTRACE=1` adds the backtrace.
fn log_panics() {
    std::panic::set_hook(Box::new(|panic| {
        let message = panic.payload_as_str().unwrap_or("(no message)");
        let location = panic.location().map(ToString::to_string);
        let thread = std::thread::current();
        let backtrace = std::backtrace::Backtrace::capture();
        let backtrace = (backtrace.status() == std::backtrace::BacktraceStatus::Captured)
            .then(|| backtrace.to_string());
        tracing::error!(
            panic = message,
            location = location.as_deref(),
            thread = thread.name(),
            backtrace,
            "panicked"
        );
    }));
}

/// Install the SIGTERM and SIGINT handlers now, and return a future that resolves when one
/// arrives (SIGTERM is what `launchd` and `ot daemon stop` fallbacks send). Installing is separate
/// from waiting so it can finish before the ready line: a signal sent after that line is then
/// handled, never the default action.
fn termination() -> anyhow::Result<impl std::future::Future<Output = &'static str>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).context("installing the SIGTERM handler")?;
    let mut int = signal(SignalKind::interrupt()).context("installing the SIGINT handler")?;
    Ok(async move {
        tokio::select! {
            _ = term.recv() => "SIGTERM",
            _ = int.recv() => "SIGINT",
        }
    })
}

/// Set this process's PATH. Edition 2024 makes `set_var` unsafe because another thread may read
/// the environment at the same time; this runs before the tokio runtime and any thread of ours
/// exists (the log appender's worker only writes files), which is why it is done here and once.
#[allow(unsafe_code)]
fn set_process_path(path: &str) {
    // SAFETY: called from `main` before the runtime is built, while this is the only thread that
    // touches the environment.
    unsafe { std::env::set_var("PATH", path) };
}

/// Forget the terminal this otd was itself started from, when that is an OpenThrottle terminal: its
/// page launcher belongs to another otd, and what this one starts (agents above all) must not get it.
/// Like [`set_process_path`], only before the runtime exists.
#[allow(unsafe_code)]
fn forget_outer_terminal() {
    let outer = std::env::var_os("BROWSER")
        .is_some_and(|browser| Path::new(&browser).ends_with(ot_service::LAUNCHER_NAME));
    // SAFETY: called from `main` before the runtime is built, while this is the only thread that
    // touches the environment.
    unsafe {
        if outer {
            std::env::remove_var("BROWSER");
        }
        std::env::remove_var(ot_api::TERMINAL_ID_ENV);
    }
}

/// Runs in the foreground and never daemonizes itself, so `launchd` (the login item) and `ot daemon
/// start` own its lifetime. A fatal startup error exits non-zero so `launchd` restarts it; SIGTERM
/// and `system.shutdown` stop it cleanly with exit 0.
///
/// Not `#[tokio::main]`: with `--resolve-path` the PATH is set before the runtime exists.
fn main() -> anyhow::Result<()> {
    ot_api::version::stamp(option_env!("OT_VERSION"), option_env!("OT_TRACK"));
    let started = Instant::now();
    // The status probe otd runs itself as: it answers before the arguments are even parsed, so
    // it opens no database, socket or log.
    if let Some(status) = ot_permissions::answer_probe(std::env::args_os().skip(1)) {
        println!("{status}");
        return Ok(());
    }
    // The simulator helper otd runs itself as (docs/devices.md), as early for the same reason.
    let mut words = std::env::args().skip(1);
    if words.next().as_deref() == Some(ot_service::SIMULATOR_HELPER_ARG) {
        let udid = words
            .next()
            .context("the helper needs a simulator's UDID")?;
        ot_service::simulator_helper(&udid);
        return Ok(());
    }
    let mut args = Args::parse();

    let db = match args.db.take() {
        Some(db) => db,
        None => default_dir()?.join("otd.db"),
    };
    // Before anything else makes it (the log folder is inside it): a new data folder is 0700.
    let data_dir = db
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    if let Some(dir) = db.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_private_dir(dir)?;
    }
    let log_dir = args
        .log_dir
        .take()
        .unwrap_or_else(|| db.with_file_name("logs"));
    // Shared by the log and the store: what a thread's secret is must be in neither.
    let secrets = ot_service::LiveSecrets::default();
    let log_guards = init_logging(&log_dir, args.log_files, &secrets);
    log_panics();

    forget_outer_terminal();
    let home = path_env::home();
    let path = if args.resolve_path {
        let shell = path_env::login_shell(std::env::var_os("SHELL").as_deref());
        // Without waiting for the shell when it answered before: the listeners come first, and
        // it is asked in the background (`Service::spawn_path_retry`).
        let resolution = path_env::quick(
            shell.as_deref(),
            &data_dir,
            home.as_deref(),
            path_env::SHELL_TIMEOUT,
        );
        set_process_path(&resolution.path);
        Some(resolution)
    } else {
        // Agent CLIs installed into the well-known folders are found here too.
        let inherited = std::env::var("PATH").unwrap_or_default();
        set_process_path(&path_env::with_well_known(&inherited, home.as_deref()));
        None
    };
    match &path {
        Some(resolution) => tracing::info!(
            path = %resolution.path,
            source = resolution.source.as_str(),
            extra_path = resolution.extra_path_applied,
            asking_shell = resolution.pending,
            "resolved PATH"
        ),
        None => tracing::info!(
            path = %std::env::var("PATH").unwrap_or_default(),
            source = "inherited",
            "keeping the inherited PATH"
        ),
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("building the tokio runtime")?;
    let exporter = Arc::clone(&log_guards.exporter);
    let result = runtime.block_on(run(args, db, log_dir, secrets, path, started, exporter));
    // Dropping the runtime waits for every blocking task, and a PTY reader blocks for as long as
    // anything holds its terminal open (a job that left the shell's process group, say).
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN);
    log_guards.exporter.flush();
    result
}

/// How long the runtime waits for blocking tasks once the daemon has stopped.
const RUNTIME_SHUTDOWN: Duration = Duration::from_secs(2);

/// Whole milliseconds since `since`, for the log.
fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

async fn run(
    args: Args,
    db: PathBuf,
    log_dir: PathBuf,
    live_secrets: ot_service::LiveSecrets,
    path: Option<path_env::Resolution>,
    started: Instant,
    trace_export: Arc<otlp::Exporter>,
) -> anyhow::Result<()> {
    let path_ms = millis(started);
    let socket = args.socket.unwrap_or_else(|| db.with_file_name("otd.sock"));
    let socket = std::path::absolute(&socket).unwrap_or(socket);
    check_socket_path(&socket)?;
    // Before a database is opened or a worker started: a daemon that cannot have the socket
    // (another otd serves it) must not touch anything.
    ot_service::clear_stale_socket(&socket)?;
    let config = Config {
        lease: Duration::from_millis(args.lease_ms),
        stub_step: Duration::from_millis(args.stub_step_ms),
        loop_cores: args.loop_cores.filter(|cores| *cores > 0),
        stale_run_after: Duration::from_millis(args.stale_run_ms),
        sweep_every: Duration::from_millis(args.sweep_ms),
        reap_first: Duration::from_millis(args.reap_first_ms),
        reap_every: Duration::from_millis(args.reap_every_ms),
        attachment_sweep_every: Duration::from_millis(args.attachment_sweep_every_ms),
        attachment_max_age: Duration::from_millis(args.attachment_max_age_ms),
        worktrees_root: args
            .worktrees
            .clone()
            .unwrap_or_else(|| db.with_file_name("worktrees")),
        worktrees_override: args.worktrees,
        hooks: Some(HookConfig {
            ot_bin: args.ot_bin.unwrap_or_else(default_ot_bin),
            socket: socket.clone(),
        }),
        forge: match args.forge.as_str() {
            "fake" => ForgeChoice::Fake(args.forge_log),
            _ => ForgeChoice::Detect,
        },
        devices: match args.devices.as_str() {
            "fake" => ot_service::DeviceHosts::fake(args.devices_log),
            "fake-no-android" => ot_service::DeviceHosts::fake_without_android(args.devices_log),
            _ => ot_service::DeviceHosts::system(ot_api::version::version_str(), db.parent()),
        },
        embedder_idle: Duration::from_millis(args.embedder_idle_ms),
        log_dir: Some(log_dir),
        log_files: args.log_files,
        tls_dir: args.tls_dir,
        pairing_ttl: Duration::from_millis(args.pairing_ttl_ms),
        builtin_mcp: Some(BuiltinMcp {
            command: args.mcp_bin.unwrap_or_else(|| sibling_bin("ot-mcp")),
            socket: socket.clone(),
        }),
        live_secrets,
        secrets: (args.secrets == "memory")
            .then(|| Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
        path,
        disk_check: args
            .assume_disk_room
            .then(|| Arc::new(AssumeRoom) as Arc<dyn DiskCheck>),
        permissions: match std::env::current_exe() {
            Ok(otd) => ot_permissions::from_otd(otd),
            Err(error) => {
                tracing::warn!(%error, "no path to otd's executable: a new Screen Recording grant may need a restart to be seen");
                ot_permissions::system()
            }
        },
        machines_dir: ot_service::default_machines_dir(),
        trace_export,
        textgen_default: if args.textgen == "off" {
            TextGenMode::Off
        } else {
            TextGenMode::Automatic
        },
        drivers: args.scripted_driver.then(|| {
            // A second one, so a thread can switch agents with no real CLI.
            Drivers::standard()
                .with("scripted", ScriptedDriver::shared("scripted"))
                .with("scripted-b", ScriptedDriver::shared("scripted-b"))
        }),
        ..Config::default()
    };
    let config = match args.cookie_import_home {
        Some(home) => config.with_cookie_import_home(home),
        None => config,
    };
    let config = match args.triage_source {
        Some(triage_source) => Config {
            triage_source,
            ..config
        },
        None => config,
    };
    let config = Config {
        session_import_home: args.session_import_home,
        session_import_pause: std::time::Duration::from_millis(args.session_import_pause_ms),
        // The real daemon looks for updates; a test's service does not.
        updates: ot_service::UpdatesConfig {
            enabled: ot_api::version::track() != ot_api::version::Track::Dev,
            socket: Some(socket.clone()),
            ..ot_service::UpdatesConfig::default()
        },
        ..config
    };
    let config = Config {
        model_source: ModelSource::pinned(args.model_url.as_deref()),
        ..config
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
    secure_data_dir(&db)?;

    let opening = Instant::now();
    let service = Service::open(&db, config)
        .await
        .with_context(|| format!("opening {}", db.display()))?;
    let open_ms = millis(opening);
    // Here as well as in the periodic cleanup, so an otd that never runs for long prunes too.
    if let Err(error) = service.sweep_logs().await {
        tracing::warn!(%error, "could not delete old log files");
    }
    let starting_worker = Instant::now();
    let shutdown_requested = service.shutdown_requested();
    let (shutdown_tx, shutdown) = watch::channel(false);
    // Before the worker: it holds the agents' PATH back until the login shell has answered, so
    // no job looks an agent up on the PATH about to be replaced.
    service.spawn_path_retry();
    service.watch_themes();
    let worker = service
        .spawn_worker(shutdown.clone())
        .await
        .context("starting the job worker")?;
    service.spawn_file_index_sweep(shutdown);
    let worker_ms = millis(starting_worker);
    let binding = Instant::now();
    let sign_in = match args.sign_in.as_str() {
        "off" => None,
        bind => Some(
            bind.parse::<SocketAddr>()
                .with_context(|| format!("--sign-in {bind:?} is not an address or `off`"))?,
        ),
    };
    let terminals = service.clone();
    // Before the listeners and the ready line, so a signal sent once ready is always handled.
    let termination = termination()?;
    let serving = ot_service::serve(
        service,
        Listeners {
            unix: Some(socket.clone()),
            tcp: args.tcp.map(|bind| TcpListen {
                bind,
                advertise: args.advertise,
            }),
            sign_in,
        },
    )
    .await?;
    // One line on stdout once every listener is bound, so a supervisor or test can wait for it.
    println!(
        "otd ready socket={} tcp={} fp={} signin={}",
        socket.display(),
        serving
            .tcp
            .map_or_else(|| "-".to_owned(), |addr| addr.to_string()),
        serving.fingerprint.as_deref().unwrap_or("-"),
        serving
            .sign_in
            .map_or_else(|| "-".to_owned(), |addr| addr.to_string()),
    );

    // Where a start's time went, up to the listeners: a slow one is found here, not guessed at.
    tracing::info!(
        path_ms,
        open_ms,
        worker_ms,
        listen_ms = millis(binding),
        total_ms = millis(started),
        "startup"
    );
    tracing::info!(
        version = ot_api::version::version(),
        pid = std::process::id(),
        "otd ready"
    );
    tokio::select! {
        signal = termination => tracing::info!(signal, "shutting down"),
        () = shutdown_requested.notified() => {
            // Let the `system.shutdown` reply reach its caller before the listeners close.
            tokio::time::sleep(Duration::from_millis(150)).await;
            tracing::info!("shutting down on request");
        }
    }
    let _ = serving.handle.stop();
    let _ = shutdown_tx.send(true);
    // Open terminals go with the daemon: nothing could reach them afterwards.
    terminals.stop_terminals().await;
    // So do automation commands; the next start decides what becomes of their runs.
    terminals.stop_commands().await;
    // A plan run can take hours: what does not finish in a moment is left to the next start.
    ot_service::stop_worker(worker)
        .await
        .context("job worker panicked")?;
    if let Some(owned) = &serving.unix_socket {
        owned.remove_if_ours();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_is_written_to_the_log_file_with_where_it_happened() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let secrets = ot_service::LiveSecrets::default();
        let guards = init_logging(dir.path(), Some(1), &secrets);
        assert!(guards._log.is_some(), "the log file opens");
        log_panics();
        secrets.add(
            ot_domain::ChatSecretId::new_v7(),
            ot_domain::ChatId::new_v7(),
            "API_KEY",
            "hunter2-hunter2",
            [],
        );
        tracing::warn!(error = "unexpected \"hunter2-hunter2\"", "an agent's line");
        let task = std::thread::Builder::new()
            .name("a-request".to_owned())
            .spawn(|| panic!("no provider for {}", "tls"))?;
        assert!(task.join().is_err());
        // Dropping it flushes the file.
        drop(guards);
        let mut log = String::new();
        for file in std::fs::read_dir(dir.path())? {
            log.push_str(&std::fs::read_to_string(file?.path())?);
        }
        for part in [
            "ERROR",
            "panicked",
            "no provider for tls",
            "main.rs:",
            "a-request",
            "[secret API_KEY]",
        ] {
            assert!(log.contains(part), "{part:?} is missing from {log:?}");
        }
        assert!(!log.contains("hunter2"), "a secret is in {log:?}");
        Ok(())
    }
}
