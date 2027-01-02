//! Service layer that implements the api traits for the daemon.
//!
//! [`Service`] implements [`OtApiServer`] over the store and the loop; [`serve`] puts it on a Unix
//! socket (mode 0600) and, when enabled, a TCP port inside pinned self-signed TLS with per-device
//! tokens (ADR-10, ADR-15), both speaking JSON-RPC over WebSocket so subscriptions work on each.

mod action_suggestions;
mod actions;
mod agent;
mod agent_clients;
mod agent_devices;
mod agent_feedback;
mod agent_models;
mod agent_switches;
mod agent_tabs;
mod attachments;
mod auto_settle;
mod background;
mod browser;
mod browser_capture;
mod browser_pick;
mod browser_record;
mod browser_sites;
mod browser_tabs;
mod chain_runner;
mod chat_continue;
mod chat_edit;
mod chat_files;
mod chat_git;
mod chat_repositories;
mod chat_resume;
mod chat_rewind;
mod clone;
mod command_cleanup;
mod command_events;
mod command_log;
mod command_questions;
mod command_resume;
mod command_runs;
mod command_steps;
mod command_view;
mod composer_drafts;
mod composer_suggest;
mod context_summary;
mod cookie_import;
mod create;
mod cut;
mod device_sources;
mod device_tabs;
mod device_versions;
mod devices;
mod diagnostics;
mod discovery;
mod dispatch;
mod endpoints;
mod feedback;
mod files;
mod folder_secrets;
mod folders;
mod forge;
mod former_methods;
mod host_fs;
mod issue_candidates;
mod issues;
mod item_runs;
mod item_watch;
mod keep_awake;
mod local_discovery;
mod local_models;
mod machines;
mod run_subjects;
mod ssh_hosts;
pub use machines::default_machines_dir;
pub use trace_export::{NoTraceExport, TraceExport};
mod agent_updates;
mod automation_queue;
mod automation_state;
mod automations;
mod host;
mod host_notices;
mod loop_commands;
mod loop_slots;
mod loops;
mod mcp;
mod mcp_duplicates;
mod mcp_import;
mod model_fetch;
mod oauth;
mod one_password;
mod pairing;
pub mod path_env;
mod permissions;
mod phone;
mod power;
mod pr_watch;
mod preview_probe;
mod preview_tunnel;
mod processes;
mod project_context;
mod project_icons;
mod publish;
mod pull_request_agent;
mod pull_request_files;
mod pull_request_search;
mod pull_requests;
mod relay;
mod repository_pull;
mod retention;
mod review_guide;
mod review_watch;
mod rpc;
mod rpc_trace;
mod scheduler;
mod screenshots;
mod secret_files;
mod secret_requests;
mod serve;
mod session_import;
mod settings_file;
mod settle_actions;
mod shared_actions;
mod sign_in;
mod single_flight;
mod skill_copies;
mod skills;
mod snooze_wake;
mod storage;
mod themes;
mod trace_export;
mod triage;
mod updates;
pub use updates::UpdatesConfig;
mod tailscale_cert;
mod task_review;
mod terminal_pages;
pub use terminal_pages::LAUNCHER_NAME;
mod textgen;
mod tls;
mod usage;
mod usage_limits;
mod usage_source_fetch;
mod usage_sources;
mod visuals;
mod web_page;
mod webhook_automations;
mod webhook_intake;
mod webhook_relay;
mod workspace_file;
mod worktree_commands;

use background::Background;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ot_api::OtApiServer as _;
use ot_api::domain::{AgentClientId, AgentTier, DeviceId, DeviceScopes, WorktreeSettings};
use ot_chat::apps::McpApps;
use ot_chat::prepared::PreparedWorktrees;
use ot_chat::{CHAT_TURN_JOB, ChatConfig, ChatRunner};
pub use ot_devices::{DeviceHosts, SIMULATOR_HELPER_ARG, simulator_helper};
use ot_jobs::KindFilter;
use ot_jobs::{Jobs, JobsError, Worker, WorkerConfig};
use ot_loop::{
    ForgeRegistry, HarvestRunner, LedgerHarvests, PLAN_RUN, PR_WATCH, PlanRunner, PlanRuns,
    PrWatchConfig, PullRequestWatcher, PullRequestWatches, Reaper, ReaperConfig, RunnerConfig,
    SEARCH_INDEX, Search, SearchError, SearchQueue, WORKTREE_REAP,
};
use ot_store::domain::UnixMillis;
use ot_store::{CONTEXT_SUMMARY_JOB, EVENT_RETENTION_DAYS, SETTLE_SCRIPT_JOB, Store, StoreError};
use ot_usage::{ClaudeReader, CodexReader, USAGE_SCAN, UsageQueue, UsageScanner};
use tokio::sync::{Notify, broadcast, watch};
use tokio_util::sync::CancellationToken;

use crate::dispatch::Dispatch;
use crate::pairing::{Pairing, hashes_equal, sha256_hex, split_token};
use crate::phone::PhoneState;
use crate::power::PowerState;
use crate::relay::RelayState;
use crate::scheduler::SchedulerState;
use crate::webhook_relay::WebhookRelayState;

pub use chain_runner::STOPPED_REASON;
pub use clone::REPOSITORY_CLONE;
pub use folders::{add_folder, register_folder};
pub use local_models::KEY_REF as LOCAL_MODELS_KEY_REF;
pub use model_fetch::{MODEL_FETCH, ModelFileSpec, ModelSource};
pub use ot_agents::mcp::BuiltinMcp;
use ot_agents::mcp::McpContext;
pub use ot_agents::secrets::{MemorySecretStore, OpCli, SecretStore};
pub use ot_api::TextGenMode;
pub use ot_loop::{AssumeRoom, DiskCheck, Drivers, HookConfig, ScriptedDriver};
pub use ot_store::LiveSecrets;
pub use publish::PublishRequest;
pub use repository_pull::REPOSITORY_PULL;
pub use scheduler::{Clock, ManualClock, SystemClock, TickReport};
pub use serve::{
    Listeners, OwnedSocket, ServeError, Serving, TcpListen, clear_stale_socket, serve,
};
pub use tls::{TailscaleCerts, TlsError, TlsIdentity, load_or_create as load_tls_identity};
pub use webhook_relay::DEFAULT_URL as DEFAULT_WEBHOOK_RELAY_URL;

/// How often the daemon looks for a job no enqueue announced (a retry or delayed job coming due,
/// an expired lease) and wakes the idle workers. Enqueues and the store's chat turns wake them at
/// once, so this only bounds how late those come.
const JOB_DUE_POLL: Duration = Duration::from_secs(2);

/// How many chat turns may run at once.
const CHAT_LANES: usize = 4;

/// Clones run beside each other (they wait on the network), in lanes of their own so none waits
/// behind a plan run.
const CLONE_LANES: usize = 2;

/// Run every worker until shutdown.
async fn run_lanes<H: ot_jobs::Handler>(workers: Vec<Worker<H>>, shutdown: watch::Receiver<bool>) {
    let mut lanes = tokio::task::JoinSet::new();
    for worker in workers {
        lanes.spawn(worker.run(shutdown.clone()));
    }
    while lanes.join_next().await.is_some() {}
}

/// How long the jobs under way at a shutdown get to finish. A plan run or a chat turn can take
/// hours, so it is a chance for the quick ones, not a wait for all of them.
const JOB_GRACE: Duration = Duration::from_secs(2);

/// Wait for the worker [`Service::spawn_worker`] started to end, once its `shutdown` is `true`.
///
/// Jobs still running after [`JOB_GRACE`] are dropped where they are, which stops their agents.
/// Their rows stay `RUNNING`, as after a crash, so the next start resumes each plan run and
/// continues each chat turn.
///
/// # Errors
///
/// When the worker panicked.
pub async fn stop_worker(
    mut worker: tokio::task::JoinHandle<()>,
) -> Result<(), tokio::task::JoinError> {
    if let Ok(ended) = tokio::time::timeout(JOB_GRACE, &mut worker).await {
        return ended;
    }
    tracing::info!("jobs are still running; leaving them to the next start");
    worker.abort();
    let ended = worker.await;
    // A little past the grace, so an agent that ignores SIGTERM is seen to be killed.
    ot_agents::process::wait_all_stopped(
        ot_agents::process::STOP_GRACE + Duration::from_millis(500),
    )
    .await;
    match ended {
        Err(err) if err.is_cancelled() => Ok(()),
        ended => ended,
    }
}

/// How finished runs' branches reach a forge.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ForgeChoice {
    /// The real forges, chosen per repository at run time from its settings and remote host.
    #[default]
    Detect,
    /// Every repository gets a fake that pushes nothing and opens nothing; it numbers pull
    /// requests from 1. With a path, each one (with the forge kind, remote, draft and base it was
    /// asked to use) is appended there as a JSON line. For tests and local checks.
    Fake(Option<PathBuf>),
}

/// Why the daemon's state could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Search(#[from] SearchError),
}

/// The folder beside the database with the checkouts new worktrees are cloned from.
const WORKTREE_CACHES: &str = "worktree-cache";

/// A chat idle this long is settled by the auto-settle sweep (7 days).
pub const AUTO_SETTLE_IDLE_AFTER: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How often the idle auto-settle check runs.
pub const AUTO_SETTLE_IDLE_EVERY: Duration = Duration::from_secs(60 * 60);
/// How often the merged-pull-request auto-settle check runs.
pub const AUTO_SETTLE_PR_EVERY: Duration = Duration::from_secs(15 * 60);

/// How the daemon's parts are tuned. The defaults are for real use; tests shorten them.
#[derive(Clone, Debug)]
pub struct Config {
    /// How long a job lease lasts without a heartbeat, so how soon a crashed run is resumed.
    pub lease: Duration,
    /// The stub run's pause per task.
    pub stub_step: Duration,
    /// The cores running loops share; `None` asks the machine. Tests set it.
    pub loop_cores: Option<usize>,
    pub worker: WorkerConfig,
    /// How long an interactive run may go without a heartbeat before the sweep settles it `STALE`.
    pub stale_run_after: Duration,
    /// How often the stale-run sweep runs, besides once at startup.
    pub sweep_every: Duration,
    /// How long a chat must sit untouched before the auto-settle sweep settles it.
    pub auto_settle_idle_after: Duration,
    /// How often the idle auto-settle check runs, besides once at startup.
    pub auto_settle_idle_every: Duration,
    /// How often the merged-pull-request auto-settle check runs, besides once at startup.
    pub auto_settle_pr_every: Duration,
    /// How long an action a settled thread runs may take before it is stopped.
    pub settle_script_timeout: Duration,
    /// How long after startup the first worktree cleanup pass is queued (OT plan 4ae66d2c).
    pub reap_first: Duration,
    /// How often a worktree cleanup pass is queued after that.
    pub reap_every: Duration,
    /// How long after startup the first pass that pulls default branches is queued, for the
    /// repositories `sourceControl.autoPull` is on for.
    pub pull_first: Duration,
    /// How often such a pass is queued after that.
    pub pull_every: Duration,
    /// How long one repository's fetch may take.
    pub pull_fetch_timeout: Duration,
    /// How often unsent chat attachments are cleaned up, besides once at startup (plan b8f7f54e).
    pub attachment_sweep_every: Duration,
    /// How old an attachment no turn references gets before that cleanup deletes it.
    pub attachment_max_age: Duration,
    /// The longest `storage.usage` walks folders to measure them, in all. Keep it well under the
    /// 60 s a client waits for an answer.
    pub storage_walk_time: Duration,
    /// Where plan runs create their worktrees.
    pub worktrees_root: PathBuf,
    /// `otd --worktrees` / `OTD_WORKTREES`, when given: it replaces the built-in worktree location
    /// default (OT plan 4ae66d2c), and never a value saved in Settings.
    pub worktrees_override: Option<PathBuf>,
    /// The `ot` binary and daemon socket the agent hooks use; `None` registers no hooks.
    pub hooks: Option<HookConfig>,
    pub forge: ForgeChoice,
    /// The `PATH` the forge CLIs are probed on for `sourceControl.status`; `None` is the user's
    /// `PATH` plus the usual install directories. Tests point it at a folder of stub CLIs.
    pub forge_probe_path: Option<std::ffi::OsString>,
    /// The embedding model's folder (nomic-embed-text-v1.5). Need not exist: search is then
    /// full-text only.
    pub model_dir: PathBuf,
    /// Where `model.fetch` downloads the model from, and the sizes and checksums it must have.
    /// The pinned Hugging Face revision unless `OTD_MODEL_URL` (or a test) says otherwise.
    pub model_source: ModelSource,
    /// How long the embedding model stays in memory without being used.
    pub embedder_idle: Duration,
    /// Where the daemon writes its rotating logs, reported by `system.info`; `None` when it logs
    /// to stderr only.
    pub log_dir: Option<PathBuf>,
    /// How many daily log files `otd --log-files` keeps, when it was given: `logs.retentionDays` then
    /// deletes nothing.
    pub log_files: Option<usize>,
    /// Where the TLS certificate and key live. Default: `tls` beside the database.
    pub tls_dir: Option<PathBuf>,
    /// How long a pairing secret works (ADR-10).
    pub pairing_ttl: Duration,
    /// Where the scheduler and every automation call get the time. Tests inject a [`ManualClock`].
    pub clock: Arc<dyn Clock>,
    /// The agent drivers; `None` is the real ones (`claude` on PATH, or `OT_CLAUDE_BIN`). Tests
    /// pass a stand-in.
    pub drivers: Option<Drivers>,
    /// Whether `spawn_worker` also starts the scheduler. Tests that drive
    /// [`Service::scheduler_tick`] by hand turn it off.
    pub run_scheduler: bool,
    /// Where agent usage is read from.
    pub usage: UsageSources,
    /// How often usage is rescanned, besides once at startup and on `usage.refresh`.
    pub usage_scan_every: Duration,
    /// How often the forge is asked whether the pull requests chats and plan runs opened have
    /// merged (OT plan 700f39eb), besides once at startup. `None` turns the interval off; the
    /// startup pass still runs.
    pub pr_watch_every: Option<Duration>,
    /// How often the repositories of the automations that new issues or pull requests start are asked
    /// for them (plan a499dbeb, A14), besides once at startup. `None` never asks.
    pub item_watch_every: Option<Duration>,
    /// How long a pull request is watched for a merge after its chat recorded it or its run
    /// settled.
    pub pr_watch_max_age: Duration,
    /// Where MCP server secrets are kept (OT plan c95247a4); `None` is the platform's store: the
    /// macOS Keychain, or on Linux one that refuses to save. Tests pass a memory store. Either way
    /// 1Password references are kept beside the database and read by [`Self::op`].
    pub secrets: Option<Arc<dyn SecretStore>>,
    /// How 1Password's `op` is found. Tests that read a reference point it at a fake.
    pub op: OpCli,
    /// The values of threads' secrets, which the store keeps out of what it writes. `otd` keeps its
    /// own copy to keep them out of its log.
    pub live_secrets: LiveSecrets,
    /// The default data folder. A database in any other folder gets relay accounts of its own, so
    /// two daemons on one Keychain never share one. `None` treats every folder as another.
    pub default_data_dir: Option<PathBuf>,
    /// A folder of hand-made linked-machine files (`<name>.json`) to import into the database and
    /// delete (plan 01a2a1cb, R11). `None` imports nothing; `otd` passes the machines folder.
    pub machines_dir: Option<PathBuf>,
    /// How the built-in OpenThrottle MCP instance runs: this daemon's `ot-mcp` on its socket.
    /// `None` falls back to `ot-mcp` off `PATH` on its default socket.
    pub builtin_mcp: Option<BuiltinMcp>,
    /// How long an MCP server's OAuth sign-in waits for the browser to come back.
    pub oauth_sign_in_timeout: Duration,
    /// Starts the MCP servers a chat's agent used, to show their apps (plan 01a2344c).
    pub mcp_apps: McpApps,
    /// How `otd` resolved the process PATH at start (plan 9120e913), for `system.info`; `None`
    /// reports the PATH as inherited.
    pub path: Option<path_env::Resolution>,
    /// Waking the Mac for an automation and holding it awake mid-run; a no-op off macOS. Tests inject
    /// an [`ot_power::FakePower`].
    pub power: Arc<dyn ot_power::Power>,
    /// How often [`Self::power`] is asked for the host's state, which paces and pauses the
    /// background loops (`power.profile`).
    pub power_look_every: Duration,
    /// How far apart the overdue background loops start once a pause ends.
    pub resume_stagger: Duration,
    /// How long a turn waiting on the user still keeps the Mac awake (`duringTurns`).
    pub turn_wait_hold: Duration,
    /// otd's macOS privacy permissions (Screen Recording); tests inject an
    /// [`ot_permissions::FakePermissions`].
    pub permissions: Arc<dyn ot_permissions::Permissions>,
    /// What sends spans to the user's own receiver; `otd` supplies it (plan 01a2d21b).
    pub trace_export: Arc<dyn TraceExport>,
    /// Finds and starts the browser on the dedicated profile (plan 01a25310). Tests inject fakes, so
    /// none opens a browser.
    pub browser: ot_browser::BrowserHost,
    /// Finds and runs the simulators, emulators and phones of `devices.*` (plan 01a2a1bd). Tests and
    /// `otd --devices fake` use [`ot_devices::DeviceHosts::fake`].
    pub devices: ot_devices::DeviceHosts,
    /// Where `browser.importSources` looks for the user's own browsers (plan 01a27bad-f70c): this
    /// machine's. `otd --cookie-import-home` and tests point it at a home of seeded ones.
    pub cookie_sources: ot_cookie_import::Environment,
    /// How `files.search` builds and evicts its per-folder indexes. Tests shorten it.
    pub file_index: ot_file_index::RegistryConfig,
    /// The text-generation choice used until one is saved (plan 01a23a7f). `Off` here, so tests
    /// and embedders never run an agent for a title; `otd` passes `Automatic`.
    pub textgen_default: ot_api::TextGenMode,
    /// How often the chain runner looks for the attempts it watches to settle, besides at once
    /// on every chain or loop change.
    pub loop_poll: Duration,
    /// How long one `request_secret` call waits for the user: less than an agent's own limit on a
    /// tool call.
    pub secret_hold: Duration,
    /// The home folder whose `.claude`, `.codex` and `.pi` the session import reads; `None` is
    /// `$HOME`. Tests point it at a folder of seeded sessions.
    pub session_import_home: Option<PathBuf>,
    /// A wait after each imported session, so a test can cancel an import part-way; zero by
    /// default.
    pub session_import_pause: Duration,
    /// The release feed and where updates go (plan 01a2a1c2).
    pub updates: UpdatesConfig,
    /// The repository a triage's source is fetched from. Tests point it at a local one.
    pub triage_source: String,
    /// Whether there is room on disk for a plan run; `None` is the real check, this machine's
    /// data and worktree disks against `host.noticeThresholds`. Tests and
    /// `otd --assume-disk-room` pass [`AssumeRoom`].
    pub disk_check: Option<Arc<dyn DiskCheck>>,
}

/// Which transcripts the usage scan reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UsageSources {
    /// Claude Code and Codex at their default locations under the user's home.
    #[default]
    Local,
    /// These folders instead, for tests and local checks.
    Roots {
        claude: Vec<PathBuf>,
        codex: Vec<PathBuf>,
    },
}

impl UsageSources {
    fn scanner(&self, store: Store) -> UsageScanner {
        match self {
            Self::Local => UsageScanner::local(store),
            Self::Roots { claude, codex } => UsageScanner::new(
                store,
                vec![
                    Arc::new(ClaudeReader::new(claude.clone())),
                    Arc::new(CodexReader::new(codex.clone())),
                ],
            ),
        }
    }
}

/// `~/.openthrottle/models/nomic-ai/nomic-embed-text-v1.5`, v1's shared model cache (ADR-13).
fn default_model_dir() -> PathBuf {
    std::env::var_os("HOME").map_or_else(
        || PathBuf::from("models/nomic-embed-text-v1.5"),
        |home| ot_loop::default_model_dir(Path::new(&home)),
    )
}

impl Config {
    /// Look for the browsers sign-ins are imported from under `home` instead of the user's home
    /// (`otd --cookie-import-home`, for the verification sandbox).
    #[must_use]
    pub fn with_cookie_import_home(mut self, home: PathBuf) -> Self {
        self.cookie_sources.home = Some(home);
        self
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            lease: Duration::from_secs(30),
            stub_step: Duration::from_secs(1),
            loop_cores: None,
            worker: WorkerConfig::default(),
            stale_run_after: Duration::from_secs(15 * 60),
            sweep_every: Duration::from_secs(60),
            auto_settle_idle_after: AUTO_SETTLE_IDLE_AFTER,
            auto_settle_idle_every: AUTO_SETTLE_IDLE_EVERY,
            auto_settle_pr_every: AUTO_SETTLE_PR_EVERY,
            settle_script_timeout: Duration::from_secs(10 * 60),
            reap_first: Duration::from_secs(5 * 60),
            reap_every: Duration::from_secs(60 * 60),
            pull_first: Duration::from_secs(10),
            pull_every: Duration::from_secs(15 * 60),
            pull_fetch_timeout: Duration::from_secs(2 * 60),
            attachment_sweep_every: Duration::from_secs(6 * 60 * 60),
            attachment_max_age: Duration::from_secs(
                u64::from(ot_api::domain::ATTACHMENT_MAX_AGE_DAYS) * 24 * 60 * 60,
            ),
            storage_walk_time: ot_chat::automation_worktrees::SIZE_WALK_TIME,
            worktrees_root: std::env::temp_dir().join("ot-worktrees"),
            worktrees_override: None,
            hooks: None,
            forge: ForgeChoice::default(),
            forge_probe_path: None,
            model_dir: default_model_dir(),
            model_source: ModelSource::default(),
            embedder_idle: Duration::from_secs(10 * 60),
            log_dir: None,
            log_files: None,
            tls_dir: None,
            pairing_ttl: Duration::from_secs(5 * 60),
            clock: Arc::new(SystemClock),
            drivers: None,
            run_scheduler: true,
            usage: UsageSources::default(),
            usage_scan_every: Duration::from_secs(5 * 60),
            pr_watch_every: Some(Duration::from_secs(2 * 60)),
            item_watch_every: Some(Duration::from_secs(60)),
            pr_watch_max_age: ot_loop::PR_WATCH_MAX_AGE,
            secrets: None,
            op: OpCli::system(),
            live_secrets: LiveSecrets::default(),
            default_data_dir: path_env::home().map(|home| ot_api::domain::data_dir(&home)),
            machines_dir: None,
            builtin_mcp: None,
            oauth_sign_in_timeout: Duration::from_secs(10 * 60),
            mcp_apps: default_mcp_apps(),
            path: None,
            power: ot_power::system(),
            power_look_every: Duration::from_secs(15),
            resume_stagger: Duration::from_secs(5),
            turn_wait_hold: Duration::from_secs(30 * 60),
            permissions: ot_permissions::system(),
            trace_export: Arc::new(NoTraceExport),
            browser: ot_browser::BrowserHost::system(),
            devices: ot_devices::DeviceHosts::system(ot_api::version::version_str(), None),
            cookie_sources: ot_cookie_import::Environment::current(),
            file_index: ot_file_index::RegistryConfig::default(),
            textgen_default: ot_api::TextGenMode::Off,
            loop_poll: Duration::from_secs(2),
            secret_hold: Duration::from_secs(20),
            session_import_home: None,
            session_import_pause: Duration::ZERO,
            updates: UpdatesConfig::default(),
            triage_source: ot_triage::SOURCE_URL.to_owned(),
            disk_check: None,
        }
    }
}

/// MCP Apps over the daemon's HTTPS client, or over stdio alone when TLS cannot be set up.
fn default_mcp_apps() -> McpApps {
    const TIMEOUT: Duration = Duration::from_secs(30);
    match ot_oauth::https_client(TIMEOUT) {
        Ok(http) => McpApps::new(http, TIMEOUT),
        Err(err) => {
            tracing::error!(%err, "the MCP Apps HTTP client could not be set up");
            McpApps::without_http(TIMEOUT)
        }
    }
}

/// Who is on the other end of a connection, which decides what a method may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Caller {
    /// A client on the Unix socket: trusted as the local user.
    Local,
    /// A client on the Unix socket that identified itself as an agent's tool server (`ot-mcp`,
    /// by connecting on [`ot_api::AGENT_PATH`]): only the methods its tier allows (see
    /// [`agent`]), and of those, automations only on ones agents created.
    ///
    /// `client` is the outside-agent client whose token it presented (OT plan 01a23a7f), and
    /// `tier` that client's tier. An `ot-mcp` that presents no token is a legacy install:
    /// `client` is `None` and the tier is [`AgentTier::Full`], today's whole agent surface. The
    /// socket's file mode is still what keeps other users out; tiers limit what an agent the user
    /// connected may do.
    Agent {
        client: Option<AgentClientId>,
        tier: AgentTier,
    },
    /// A phone that presented a valid token. It can act only as itself.
    Device(DeviceId),
    /// A TCP client on the pairing path, which has no token yet.
    Anonymous,
}

impl Caller {
    /// An `ot-mcp` that presented no token: the whole agent surface, as before tiers.
    pub(crate) const LEGACY_AGENT: Self = Self::Agent {
        client: None,
        tier: AgentTier::Full,
    };

    pub(crate) const fn is_agent(self) -> bool {
        matches!(self, Self::Agent { .. })
    }
}

/// The daemon's state. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Service {
    store: Store,
    runs: PlanRuns,
    harvests: LedgerHarvests,
    /// Queues the `pr_watch` job (OT plan 700f39eb).
    pr_watches: PullRequestWatches,
    jobs: Jobs,
    search: Search,
    search_queue: SearchQueue,
    /// Reads agent usage from local transcripts, as the `usage_scan` job.
    usage: UsageScanner,
    usage_queue: UsageQueue,
    /// The power profile and the host's state, which the background loops are paced by.
    background: Arc<watch::Sender<background::Conditions>>,
    /// The reads of subscription limits, one at a time per agent.
    limit_reads: usage_limits::LimitReads,
    /// The agent drivers; `chat.capabilities` reads what they declare.
    drivers: Drivers,
    /// Where finished runs' branches go, and what the cleanup's merged check asks.
    forges: Arc<ForgeRegistry>,
    /// Which forge CLIs are installed and signed in, cached, for `sourceControl.status`.
    forge_probe: Arc<ot_loop::Probe>,
    /// Which issue tracker each repository's issues live in, and its adapter (OT plan 01a2344c).
    issues: Arc<ot_issues::TrackerRegistry>,
    /// The lists the issue pickers offer, kept per repository.
    issue_candidates: Arc<issue_candidates::CandidateCache>,
    pull_requests: Arc<pull_requests::PullRequestCache>,
    pull_request_details: Arc<pull_requests::PullRequestDetailCache>,
    pull_request_files: Arc<pull_request_files::PullRequestFilesCache>,
    /// Worktree cleanup (OT plan 4ae66d2c): the `worktree_reap` job's handler, and `worktrees.cleanup*`.
    /// The worktrees made while first messages are typed.
    prepared: PreparedWorktrees,
    /// The private files of threads' secrets (plan 01a2c5bb).
    secret_files: ot_chat::secret_files::SecretFiles,
    /// Held while a secret request is made or answered, so it is asked and answered once.
    secret_requests: Arc<tokio::sync::Mutex<()>>,
    /// Held while an agent's report is counted and written (plan 01a2d21b).
    agent_feedback_adding: Arc<tokio::sync::Mutex<()>>,
    reaper: Reaper,
    config: Config,
    db_path: PathBuf,
    started_at: UnixMillis,
    started: Instant,
    /// Notified by `system.shutdown`; the daemon's main waits on it beside its signals.
    shutdown_requested: Arc<Notify>,
    caller: Caller,
    pairing: Arc<Pairing>,
    /// Links being made by code (plan 01a2a1cb, R11).
    machines: Arc<machines::Machines>,
    /// The loopback OAuth server for ot-mcp's HTTP transport (OT plan 01a23a7f).
    sign_in: Arc<sign_in::SignIn>,
    /// The chunked attachment uploads in flight.
    uploads: Arc<attachments::Uploads>,
    /// Held while a triage uses the clone they share.
    triage_clone: Arc<tokio::sync::Mutex<()>>,
    /// The packs of threads being continued here, by transfer (plan 01a2a1cb, R13).
    receives: Arc<chat_continue::Receives>,
    phone: Arc<PhoneState>,
    relay: Arc<RelayState>,
    /// What this data folder's relay keys and webhook secrets are called in the secret store.
    folder_secrets: Arc<folder_secrets::FolderSecrets>,
    /// The webhook relay setting and its connection (plan 01a2a1b8).
    webhook_relay: Arc<WebhookRelayState>,
    /// The saved `extra_path`, and how the process PATH was resolved.
    path: Arc<path_env::PathState>,
    /// The "wake this Mac for automation runs" setting and the wake and hold in force.
    power_state: Arc<PowerState>,
    /// The "keep this Mac awake" setting and its hold.
    keep_awake: Arc<keep_awake::KeepAwakeState>,
    /// The machine's latest reading and its sampler (`host.stats`).
    host_state: Arc<host::HostState>,
    /// How the repositories watched for new issues and pull requests answer.
    item_watch: Arc<item_watch::ItemWatchState>,
    /// The measurement and the Reclaim in progress (`storage.*`).
    storage_state: Arc<storage::StorageState>,
    /// The updater's state (`updates.*`).
    updates: Arc<updates::UpdateRuntime>,
    /// The published themes and the machine's default (`themes.*`).
    themes: Arc<themes::Themes>,
    /// Agent CLI updates and their newest versions (`agents.update`).
    agent_updates: Arc<agent_updates::AgentUpdates>,
    /// Background text generation: the saved choice and the service the runners share.
    textgen_settings: Arc<textgen::TextGenSettings>,
    /// How 1Password references are read (plan 01a2c5bb).
    one_password: Arc<one_password::OnePasswordSettings>,
    suggestions: Arc<composer_suggest::Suggestions>,
    /// What the icons the repositories' `project.json` files name are (plan 01a2bf50).
    project_icons: Arc<ot_git::project_icon::ProjectIcons>,
    /// The user's added and renamed models.
    agent_models: Arc<agent_models::AgentModelSettings>,
    /// Local models: the saved OpenAI-compatible endpoint the `local` driver uses.
    local_models: Arc<local_models::LocalModelSettings>,
    /// The models the local endpoint serves, as last asked.
    local_discovery: Arc<local_discovery::ModelDiscovery>,
    /// Told the id of each device as it is revoked, so its open connections can close.
    revoked: broadcast::Sender<DeviceId>,
    /// Told the id of each device whose scopes changed, so its open connections close and the next
    /// one is registered with the new scopes.
    rescoped: broadcast::Sender<DeviceId>,
    /// Told the id of each outside-agent client as it is revoked, renewed or re-tiered, so its
    /// open connections close and it reconnects with what it now holds.
    agent_clients_changed: broadcast::Sender<AgentClientId>,
    /// Notified after every automation write, so the scheduler (which sleeps until the next fire)
    /// looks again at once.
    automation_changed: Arc<Notify>,
    /// Notified after every `chat.snooze` and `chat.wake`, so the wake timer (which sleeps until
    /// the next wake time) looks again at once.
    snooze_changed: Arc<Notify>,
    /// Notified after every `chat.resumeAtReset`, so the resume timer looks again at once.
    resume_changed: Arc<Notify>,
    /// What the scheduler remembers between ticks.
    scheduler: Arc<Mutex<SchedulerState>>,
    /// Held from deciding whether an automation's run may start until it is written, so two fires at
    /// once never both take the last free place (`automation_queue`).
    automation_starts: Arc<tokio::sync::Mutex<()>>,
    /// The automation commands running now (plan 735b50a9).
    commands: Arc<command_runs::CommandRuns>,
    /// The daemon-wide keep-awake hold while any loop is active or any chain runs (decision 6);
    /// its lock keeps the chain runner's steps from overlapping.
    loops_awake: Arc<tokio::sync::Mutex<Option<ot_power::Awake>>>,
    /// How many loop slots are open (`loops.maxConcurrent`): the loop workers claim only in
    /// slots below it.
    loop_slots: Arc<watch::Sender<usize>>,
    /// Where MCP server secrets live, how the built-in instance runs and who refreshes OAuth
    /// tokens (OT plan c95247a4).
    mcp: McpContext,
    /// MCP servers' OAuth sign-ins and refreshes; also `mcp.oauth`, as the refresher.
    oauth: Arc<oauth::McpOAuthFlows>,
    /// The `repository_clone` jobs' progress and results, by job id.
    clones: clone::Clones,
    /// The default-branch pulls under way.
    pulls: repository_pull::Pulls,
    /// The embedding model's download: its progress, and the stream of changes to it.
    model_fetches: model_fetch::ModelFetches,
    /// One lazily built, idle-evicted index per folder, behind `files.search`.
    file_index: ot_file_index::IndexRegistry,
    /// Project actions' terminals, and the events about them.
    terminals: actions::Terminals,
    /// What settled threads still have to stop, and which of their scripts failed.
    settle_state: Arc<settle_actions::SettleState>,
    /// Repository discovery in project root folders, and the watchers that keep it current (OT
    /// plan a2a61f62).
    discovery: Arc<discovery::Discovery>,
    /// The browsers otd runs, one per profile (plan 01a27bad-f70c), and its own DevTools
    /// connection to each for the streamed tabs, made on first use and again after the browser
    /// restarts.
    browsers: Arc<browser::Browsers>,
    /// A thread's kept browser tabs that are open in that browser now, and who follows them
    /// (`browser.tabs.*`, plan 01a27bad).
    user_tabs: Arc<browser_tabs::UserTabs>,
    /// The open device streams (`devices.*`, plan 01a2a1bd).
    devices: Arc<devices::Devices>,
    /// Tells `devices.tabs.subscribe` followers which thread's tabs changed.
    device_tabs: Arc<device_tabs::TabFeed>,
    /// The devices agents opened, and which the user holds (`devices.agent.*`), in memory only.
    agent_devices: Arc<agent_devices::AgentDevices>,
    /// The tabs agents' browser servers report, by the chat or run their grant names (plan
    /// 01a27bad), in memory only.
    agent_tabs: Arc<agent_tabs::AgentTabs>,
    /// The thread tabs being recorded (`browser.tabs.recordStart`, plan 01a27bad).
    recordings: Arc<browser_record::Recordings>,
    /// The session import job, its progress and the saved dismissal of its one-time card (plan
    /// 01a29eb2).
    session_imports: Arc<session_import::SessionImports>,
}

impl Service {
    /// Open the database at `path` and wire everything over it.
    pub async fn open(path: &Path, config: Config) -> Result<Self, OpenError> {
        let store = Store::open(path)
            .await?
            .with_live_secrets(config.live_secrets.clone());
        store.fail_interrupted_agent_feedback().await?;
        let pruned = store.prune_events(EVENT_RETENTION_DAYS).await?;
        if pruned > 0 {
            tracing::info!(pruned, "pruned events past retention");
        }
        let jobs = Jobs::new(store.pool().clone(), config.lease).with_wake(store.job_wake());
        let runs = PlanRuns::new(store.clone(), jobs.clone());
        let harvests = LedgerHarvests::new(store.clone(), jobs.clone());
        let pr_watches = PullRequestWatches::new(jobs.clone());
        let search = Search::open(store.clone(), &config.model_dir, config.embedder_idle).await?;
        let search_queue = SearchQueue::new(store.clone(), jobs.clone());
        let usage = config.usage.scanner(store.clone());
        let usage_queue = UsageQueue::new(jobs.clone());
        let config_ttl = config.pairing_ttl;
        let textgen_default = config.textgen_default;
        let agent_models =
            agent_models::AgentModelSettings::new(path.with_file_name(agent_models::FILE));
        let drivers = config.drivers.clone().unwrap_or_else(Drivers::standard);
        drivers.set_model_overrides(agent_models.load());
        let config_path = config.path.clone();
        let folder_secrets =
            folder_secrets::FolderSecrets::new(path, config.default_data_dir.as_deref());
        let one_password = ot_agents::secrets::open_store(
            config.secrets.clone(),
            path.parent().unwrap_or_else(|| Path::new("")),
            config.op.clone(),
        );
        let secrets: Arc<dyn SecretStore> = Arc::clone(&one_password) as _;
        let oauth = Arc::new(oauth::McpOAuthFlows::new(
            store.clone(),
            Arc::clone(&secrets),
            config.oauth_sign_in_timeout,
        ));
        let mcp = McpContext {
            secrets: Arc::clone(&secrets),
            builtin: config.builtin_mcp.clone(),
            browser: config
                .builtin_mcp
                .as_ref()
                .map(|builtin| ot_agents::mcp::BrowserMcp {
                    command: builtin.command.clone(),
                    socket: builtin.socket.clone(),
                }),
            oauth: Some(Arc::clone(&oauth) as Arc<dyn ot_agents::mcp::McpAuthRefresher>),
            browser_grants: ot_agents::browser_grant::BrowserGrants::default(),
            devices: config
                .builtin_mcp
                .as_ref()
                .map(|builtin| ot_agents::mcp::DevicesMcp {
                    command: builtin.command.clone(),
                    socket: builtin.socket.clone(),
                    cli: config.hooks.as_ref().map(|hooks| hooks.ot_bin.clone()),
                }),
            device_grants: ot_agents::device_grant::DeviceGrants::default(),
            turn_grants: ot_agents::turn_grant::TurnGrants::default(),
        };
        let forge_probe = Arc::new(
            config
                .forge_probe_path
                .clone()
                .map_or_else(ot_loop::Probe::system, ot_loop::Probe::new)
                .with_secrets(Arc::clone(&secrets)),
        );
        // The registry asks the same probe as Settings, so one answer (and one cache) serves both.
        let forges = Arc::new(match &config.forge {
            ForgeChoice::Detect => ForgeRegistry::new(store.clone(), Arc::clone(&secrets))
                .with_probe(Arc::clone(&forge_probe) as Arc<dyn ot_loop::ForgeProbe>),
            ForgeChoice::Fake(log) => ForgeRegistry::fake(store.clone(), log.clone()),
        });
        let issues = Arc::new(match &config.forge {
            ForgeChoice::Detect => ot_issues::TrackerRegistry::new(
                store.clone(),
                Arc::clone(&secrets),
                Arc::clone(&forges),
            ),
            // The fake forge's daemon reads issues from an in-memory fake too.
            ForgeChoice::Fake(_) => ot_issues::TrackerRegistry::fake(
                store.clone(),
                Arc::clone(&secrets),
                Arc::clone(&forges),
                // `OT_FAKE_ISSUES_UNREACHABLE` makes every issue call fail as unavailable, so
                // `cargo xtask verify-app` can draw the signed-out error state.
                // `OT_FAKE_PULL_REQUESTS` names a JSON file that slows down or fails its pull
                // request pages (`FakeTracker::with_pull_request_script`).
                Arc::new({
                    let github = ot_api::domain::IssueTrackerKind::GitHub;
                    let fake = if std::env::var_os("OT_FAKE_ISSUES_UNREACHABLE").is_some() {
                        ot_issues::FakeTracker::unreachable(github)
                    } else {
                        ot_issues::FakeTracker::new(github)
                    };
                    match std::env::var_os("OT_FAKE_PULL_REQUESTS") {
                        Some(path) => fake.with_pull_request_script(path),
                        None => fake,
                    }
                }),
            ),
        });
        let worktree_defaults = config
            .worktrees_override
            .as_ref()
            .map_or_else(WorktreeSettings::default, |root| {
                WorktreeSettings::built_in(root.to_string_lossy())
            });
        let reaper = Reaper::new(
            store.clone(),
            Arc::clone(&forges),
            ReaperConfig {
                worktree_caches: Some(path.with_file_name(WORKTREE_CACHES)),
                ..ReaperConfig::new(worktree_defaults.clone())
            },
        );
        let prepared = PreparedWorktrees::new(
            store.clone(),
            &ot_git::Git::new("git")
                .with_worktree_caches(Some(path.with_file_name(WORKTREE_CACHES))),
            config.worktrees_root.clone(),
            worktree_defaults.clone(),
        );
        let secret_files = ot_chat::secret_files::SecretFiles::new(
            store.clone(),
            path.with_file_name(secret_files::FOLDER),
        );
        let file_index = ot_file_index::IndexRegistry::new(config.file_index.clone());
        device_sources::restore(&store, &config.devices).await?;
        Ok(Self {
            store,
            runs,
            harvests,
            pr_watches,
            jobs,
            search,
            search_queue,
            drivers,
            forges,
            forge_probe,
            issues,
            issue_candidates: Arc::default(),
            pull_requests: Arc::default(),
            pull_request_details: Arc::default(),
            pull_request_files: Arc::default(),
            reaper,
            prepared,
            secret_files,
            secret_requests: Arc::default(),
            agent_feedback_adding: Arc::default(),
            usage,
            usage_queue,
            background: Arc::default(),
            limit_reads: usage_limits::LimitReads::default(),
            config,
            db_path: path.to_owned(),
            started_at: UnixMillis::now(),
            started: Instant::now(),
            shutdown_requested: Arc::new(Notify::new()),
            caller: Caller::Local,
            pairing: Arc::new(Pairing::new(config_ttl)),
            machines: Arc::default(),
            sign_in: Arc::default(),
            uploads: Arc::default(),
            triage_clone: Arc::default(),
            receives: Arc::default(),
            phone: Arc::new(PhoneState::load(path.with_file_name(phone::FILE))),
            folder_secrets: Arc::new(folder_secrets),
            relay: Arc::new(RelayState::load(path.with_file_name(relay::FILE))),
            webhook_relay: Arc::new(WebhookRelayState::load(
                path.with_file_name(webhook_relay::FILE),
            )),
            path: Arc::new(path_env::PathState::load(
                path.parent()
                    .filter(|dir| !dir.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new(".")),
                config_path,
            )),
            power_state: Arc::new(PowerState::load(path.with_file_name(power::FILE))),
            keep_awake: Arc::new(keep_awake::KeepAwakeState::load(
                path.with_file_name(keep_awake::FILE),
            )),
            host_state: Arc::default(),
            item_watch: Arc::default(),
            storage_state: Arc::default(),
            updates: Arc::default(),
            themes: Arc::new(themes::Themes::new(path)),
            agent_updates: Arc::default(),
            suggestions: Arc::default(),
            one_password: Arc::new(one_password::OnePasswordSettings::load(
                path.with_file_name(one_password::FILE),
                one_password,
            )),
            textgen_settings: Arc::new(textgen::TextGenSettings::load(
                path.with_file_name(textgen::FILE),
                textgen_default,
            )),
            local_models: Arc::new(local_models::LocalModelSettings::load(
                path.with_file_name(local_models::FILE),
            )),
            local_discovery: Arc::default(),
            project_icons: Arc::default(),
            agent_models: Arc::new(agent_models),
            revoked: broadcast::channel(64).0,
            rescoped: broadcast::channel(64).0,
            agent_clients_changed: broadcast::channel(64).0,
            automation_changed: Arc::new(Notify::new()),
            snooze_changed: Arc::new(Notify::new()),
            resume_changed: Arc::new(Notify::new()),
            scheduler: Arc::new(Mutex::new(SchedulerState::default())),
            automation_starts: Arc::default(),
            commands: Arc::default(),
            loops_awake: Arc::default(),
            loop_slots: Arc::new(
                watch::channel(ot_api::domain::loop_slots(&serde_json::Value::Null)).0,
            ),
            mcp,
            oauth,
            clones: clone::Clones::default(),
            pulls: repository_pull::Pulls::default(),
            model_fetches: model_fetch::ModelFetches::default(),
            file_index,
            terminals: actions::Terminals::default(),
            settle_state: Arc::default(),
            discovery: Arc::new(discovery::Discovery::new(
                ot_git::Git::new("git"),
                discovery::WATCH_DEBOUNCE,
            )),
            browsers: Arc::default(),
            user_tabs: Arc::default(),
            devices: Arc::default(),
            device_tabs: Arc::default(),
            agent_devices: Arc::default(),
            agent_tabs: Arc::default(),
            recordings: Arc::default(),
            session_imports: Arc::new(session_import::SessionImports::load(
                path.with_file_name(session_import::FILE),
            )),
        })
    }

    /// Replace the agent drivers (the real ones by default): what `chat.capabilities` lists and
    /// what chat workers run. For tests and embedders; call it before serving or spawning workers.
    #[must_use]
    pub fn with_drivers(mut self, drivers: Drivers) -> Self {
        drivers.set_model_overrides(self.agent_models.load());
        self.drivers = drivers;
        self
    }

    /// The store behind the service, for the parts of the daemon that write alongside it (the
    /// chat runner publishes deltas and events through it).
    #[must_use]
    pub const fn store(&self) -> &Store {
        &self.store
    }

    /// The fake forge every repository maps to, when the service was opened with
    /// `ForgeChoice::Fake` (tests): what it answers about pull requests can be set through it.
    #[must_use]
    pub fn fake_forge(&self) -> Option<&Arc<ot_loop::FakeForge>> {
        self.forges.fake_forge()
    }

    /// The built-in worktree settings defaults: the flag's location when `otd` was started with
    /// one, else `~/.openthrottle/worktrees`.
    #[must_use]
    pub fn worktree_defaults(&self) -> WorktreeSettings {
        self.config
            .worktrees_override
            .as_ref()
            .map_or_else(WorktreeSettings::default, |root| {
                WorktreeSettings::built_in(root.to_string_lossy())
            })
    }

    /// Where the checkouts new worktrees are cloned from live, one per repository (the `fast_clone`
    /// worktree setting).
    pub(crate) fn worktree_caches(&self) -> PathBuf {
        self.db_path.with_file_name(WORKTREE_CACHES)
    }

    /// The folder holding the TLS certificate and key.
    fn tls_dir(&self) -> PathBuf {
        self.config
            .tls_dir
            .clone()
            .unwrap_or_else(|| self.db_path.with_file_name("tls"))
    }

    /// A clone that answers as `caller`.
    fn as_caller(&self, caller: Caller) -> Self {
        Self {
            caller,
            ..self.clone()
        }
    }

    /// The methods a connection of this kind may call.
    pub(crate) fn methods_for(
        &self,
        caller: Caller,
    ) -> Result<jsonrpsee::Methods, jsonrpsee::core::RegisterMethodError> {
        let module = self.as_caller(caller).into_rpc();
        Ok(former_methods::with_former(match caller {
            Caller::Anonymous => return Ok(serve::pairing_only(module)),
            Caller::Local => module.into(),
            // Least privilege: the scopes of a device are in the table, so the router asks
            // `methods_for_device`. This is what a device with no scope but `read` gets.
            Caller::Device(_) => agent::device_methods(module, DeviceScopes::new([])),
            Caller::Agent { tier, .. } => agent::agent_methods(module, tier),
        }))
    }

    /// The methods a connection of `device` may call, holding `scopes`.
    pub(crate) fn methods_for_device(
        &self,
        device: DeviceId,
        scopes: DeviceScopes,
    ) -> jsonrpsee::Methods {
        former_methods::with_former(agent::device_methods(
            self.as_caller(Caller::Device(device)).into_rpc(),
            scopes,
        ))
    }

    /// The scopes of a paired device; `None` once it is revoked.
    pub(crate) async fn device_scopes(
        &self,
        device: DeviceId,
    ) -> Result<Option<DeviceScopes>, StoreError> {
        Ok(self.store.get_device(device).await?.map(|d| d.scopes))
    }

    /// A feed of the ids of devices whose scopes changed, from now on.
    pub(crate) fn rescopes(&self) -> broadcast::Receiver<DeviceId> {
        self.rescoped.subscribe()
    }

    /// A feed of revoked device ids, from now on.
    pub(crate) fn revocations(&self) -> broadcast::Receiver<DeviceId> {
        self.revoked.subscribe()
    }

    /// Whether `device` is still paired.
    pub(crate) async fn device_is_paired(&self, device: DeviceId) -> Result<bool, StoreError> {
        Ok(self.store.get_device(device).await?.is_some())
    }

    /// Check a bearer token: `Ok(device)` only if it is that device's current token. Every
    /// failure looks the same to the caller (`Err(())`), and the hash comparison runs in constant
    /// time even when the device is unknown.
    pub(crate) async fn authenticate(&self, token: Option<&str>) -> Result<DeviceId, ()> {
        let (id, secret) = token.and_then(split_token).ok_or(())?;
        let stored = self.store.device_token_hash(id).await.map_err(|err| {
            tracing::error!(%err, "could not look up a device token");
        })?;
        let presented = sha256_hex(secret);
        let known = stored.is_some();
        let stored = stored.unwrap_or_else(|| "0".repeat(64));
        if hashes_equal(&stored, &presented) && known {
            if let Err(err) = self.store.touch_device(id).await {
                tracing::warn!(%err, "could not record a device's last-seen time");
            }
            Ok(id)
        } else {
            Err(())
        }
    }

    /// Notified when a client calls `system.shutdown`. A request made before anyone waits is kept.
    #[must_use]
    pub fn shutdown_requested(&self) -> Arc<Notify> {
        Arc::clone(&self.shutdown_requested)
    }

    /// Notified after every successful automation create, update, enable or disable, duplicate,
    /// delete and run-now (`notify_one`, so a change made while nobody waits is kept). The
    /// scheduler waits on it beside its sleep until the next fire.
    #[must_use]
    pub fn automation_changed(&self) -> Arc<Notify> {
        Arc::clone(&self.automation_changed)
    }

    /// The time every automation call uses. One place, so the scheduler can make it injectable.
    pub(crate) fn now(&self) -> UnixMillis {
        self.config.clock.now()
    }

    /// Settle `STALE` the open runs nothing will finish: see [`Store::sweep_stale_runs`]. Returns
    /// how many it settled.
    pub async fn sweep_stale_runs(&self) -> Result<usize, StoreError> {
        let settled = self
            .store
            .sweep_stale_runs(self.config.stale_run_after)
            .await?;
        for run in &settled {
            tracing::warn!(
                run_id = %run.id,
                reason = run.settled_reason.as_deref().unwrap_or(""),
                "settled a stale run"
            );
        }
        Ok(settled.len())
    }

    /// Ask the login shell for the PATH in the background: at once when `otd` started from the
    /// last good one without asking ([`path_env::quick`], [`path_env::SHELL_TIMEOUT`]), and, when
    /// the shell was too slow or failed, again and again ([`path_env::RETRY_AFTER`],
    /// [`path_env::BACKGROUND_TIMEOUT`] each) until it answers. The answer is adopted live and
    /// the agents are looked up again, so they appear without restarting `otd`. Does nothing
    /// when the PATH needs no asking.
    pub fn spawn_path_retry(&self) {
        if !self.path.wants_retry() {
            return;
        }
        let path = Arc::clone(&self.path);
        let drivers = self.drivers.clone();
        // Taken here, before the ask is spawned, and let go by its first `reresolve`.
        path.hold_until_asked();
        path.set_retrying(true);
        tokio::spawn(async move {
            if path.pending() {
                let state = Arc::clone(&path);
                let asked =
                    tokio::task::spawn_blocking(move || state.reresolve(path_env::SHELL_TIMEOUT))
                        .await;
                match asked {
                    Ok(Some(_)) => drivers.forget(),
                    Ok(None) => {}
                    // The lookup died holding the PATH back: nothing else will let it go.
                    Err(_) => ot_agents::search_path::release(),
                }
                if !path.wants_retry() {
                    path.set_retrying(false);
                    return;
                }
            }
            for delay in path_env::RETRY_AFTER {
                tokio::time::sleep(delay).await;
                if !path.wants_retry() {
                    path.set_retrying(false);
                    return;
                }
                let state = Arc::clone(&path);
                let adopted = tokio::task::spawn_blocking(move || {
                    state.reresolve(path_env::BACKGROUND_TIMEOUT)
                })
                .await;
                if let Ok(Some(resolution)) = adopted {
                    drivers.forget();
                    if resolution.source == ot_api::PathSource::LoginShell {
                        path.set_retrying(false);
                        return;
                    }
                }
            }
            path.set_retrying(false);
            tracing::warn!("the login shell never answered; keeping the fallback PATH");
        });
    }

    /// Queue what a start owes: the ledger, the search index and the pull request watch each catch up
    /// with whatever happened while the daemon was down. In the background, after the workers
    /// exist.
    async fn catch_up(&self) {
        let started = Instant::now();
        // Catch the ledger up with whatever landed while the daemon was down.
        match self.harvests.enqueue_all().await {
            Ok(queued) => tracing::info!(queued, "queued a footer harvest per repository"),
            Err(err) => tracing::warn!(%err, "could not queue the startup footer harvests"),
        }
        // Index whatever the index lacks (a database from before indexing, a lost index), then
        // whatever was marked and not yet indexed when the last daemon stopped.
        match self.search.backfill().await {
            Ok(marked) => tracing::info!(marked, "marked entities missing from the search index"),
            Err(err) => tracing::warn!(%err, "could not backfill the search index"),
        }
        if let Err(err) = self.search_queue.enqueue_if_dirty().await {
            tracing::warn!(%err, "could not queue the startup search indexing");
        }
        // Record the pull requests that merged while the daemon was down. That pass only writes
        // state; clients decide what is news.
        if let Err(err) = self.pr_watches.enqueue_if_idle().await {
            tracing::warn!(%err, "could not queue the startup pull request watch");
        }
        tracing::info!(
            took_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "caught up after the start"
        );
    }

    /// Start the job worker and the stale-run sweep. Both stop, the worker after finishing any
    /// job in hand, once `shutdown` is `true`: [`stop_worker`] bounds that wait.
    ///
    /// First releases every run another (dead) worker left `RUNNING`, so a crash is recovered at
    /// once rather than after its lease. The caller must hold the data-folder lock: that is what
    /// proves no other daemon is alive to own those runs.
    pub async fn spawn_worker(
        &self,
        shutdown: watch::Receiver<bool>,
    ) -> Result<tokio::task::JoinHandle<()>, JobsError> {
        // Before any turn goes on: the values of the secrets in threads' files are known again, and
        // the files that ran out while no otd ran are deleted.
        self.sweep_secret_files().await;
        // Threads imported before imports took the default permission mode, once.
        match self.raise_imported_access().await {
            Ok(Some(raised)) if raised > 0 => {
                tracing::info!(raised, "gave imported threads the default permission mode");
            }
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(%err, "could not raise the imported threads' permission mode")
            }
        }
        // Worktrees prepared for messages the last otd never got.
        if let Err(err) = self.prepared.clear_leftovers().await {
            tracing::warn!(%err, "could not read the prepared worktrees left behind");
        }
        // Probing the agent CLIs takes a moment: text generation comes on in the background, and
        // until then every generation keeps today's text.
        let service = self.clone();
        tokio::spawn(async move { service.apply_textgen().await });
        // The local endpoint may be slow or down: its models come on in the background too.
        // The profile and the host's state, before any background work asks about them.
        self.refresh_background().await;
        let service = self.clone();
        let mut models_shutdown = shutdown.clone();
        let mut models_pace = self.pace(Background::LocalModels, Duration::ZERO, Duration::ZERO);
        tokio::spawn(async move {
            tokio::select! {
                () = models_pace.due() => {
                    service
                        .refresh_local_models(false, local_models::KeyUse::NoPrompt)
                        .await;
                }
                () = async { _ = models_shutdown.wait_for(|stop| *stop).await; } => {}
            }
        });
        // Visuals shown before every one was kept get their row (plan 01a27cfe): idempotent.
        let service = self.clone();
        tokio::spawn(async move {
            match service.backfill_visuals().await {
                Ok(0) => {}
                Ok(added) => tracing::info!(added, "kept the HTML of earlier visuals"),
                Err(err) => tracing::warn!(%err, "could not backfill the kept visuals"),
            }
        });
        // A full rescan of every project folder and the folder watchers; never holds up startup.
        let service = self.clone();
        tokio::spawn(async move { service.discovery.rescan_all(&service.store).await });
        let forges = Arc::clone(&self.forges);
        // Shutdown stops a usage scan between files, and a thread's summary, so quitting never waits
        // out a long one.
        let usage_stop = CancellationToken::new();
        let mcp = self.mcp.clone();
        let runner_config = RunnerConfig {
            mcp: mcp.clone(),
            hooks: self.config.hooks.clone(),
            stub_step: self.config.stub_step,
            worktree_defaults: self.worktree_defaults(),
            textgen: self.textgen(),
            runs_folder: self.runs_folder(),
            worktree_caches: Some(self.worktree_caches()),
            ..RunnerConfig::new(self.config.worktrees_root.clone())
        };
        let runner_config = RunnerConfig {
            cores: self.config.loop_cores.unwrap_or(runner_config.cores),
            ..runner_config
        };
        let handler = Arc::new(Dispatch {
            service: self.clone(),
            plan_runs: PlanRunner::new(
                self.store.clone(),
                runner_config,
                self.drivers.clone(),
                forges,
            )
            .with_driver_check(Arc::new(local_models::LocalAwareCheck {
                service: self.clone(),
                registry: ot_loop::RegistryCheck(self.drivers.clone()),
            }))
            .with_disk_check(
                self.config
                    .disk_check
                    .clone()
                    .unwrap_or_else(|| Arc::new(host_notices::DiskRoom(self.clone()))),
            )
            .with_browser_check(Arc::new(browser::Installed(self.config.browser.clone())))
            .with_visual_renderer(Arc::new(ot_loop::McpVisualRenderer {
                command: self
                    .config
                    .builtin_mcp
                    .as_ref()
                    .map_or_else(|| "ot-mcp".into(), |builtin| builtin.command.clone()),
            }))
            .with_permission_check(Arc::new(permissions::ScreenRecording(Arc::clone(
                &self.config.permissions,
            )))),
            chats: ChatRunner::new(
                self.store.clone(),
                self.drivers.clone(),
                ChatConfig {
                    worktrees_root: self.config.worktrees_root.clone(),
                    worktree_defaults: self.worktree_defaults(),
                    worktree_caches: Some(self.worktree_caches()),
                    prepared: Some(self.prepared.clone()),
                    mcp,
                    textgen: self.textgen(),
                    ..ChatConfig::default()
                },
            )
            .with_issue_reader({
                let service = self.clone();
                ot_chat::IssueReader::new(move |repository_id, key| {
                    let service = service.clone();
                    async move { service.read_issue_for_context(repository_id, &key).await }
                })
            }),
            harvests: HarvestRunner::new(self.store.clone(), Arc::clone(&self.forges)),
            pr_watch: PullRequestWatcher::new(
                self.store.clone(),
                Arc::clone(&self.forges),
                PrWatchConfig {
                    max_age: self.config.pr_watch_max_age,
                },
            )
            .with_sink(Arc::new(pr_watch::ThreadWake {
                service: self.clone(),
            })),
            reaper: self.reaper.clone(),
            search: self.search.clone(),
            usage: self.usage.clone().stop_on(usage_stop.clone()),
            clones: clone::CloneRunner {
                store: self.store.clone(),
                clones: self.clones.clone(),
                git: ot_git::Git::new("git"),
            },
            model_fetches: model_fetch::ModelFetchRunner {
                fetches: self.model_fetches.clone(),
                source: self.config.model_source.clone(),
                dir: self.config.model_dir.clone(),
                search: self.search.clone(),
                queue: self.search_queue.clone(),
            },
            repository_pulls: repository_pull::RepositoryPulls {
                service: self.clone(),
                stop: usage_stop.clone(),
            },
            context_summaries: context_summary::ContextSummaries {
                store: self.store.clone(),
                service: self.clone(),
                stop: usage_stop.clone(),
            },
            settle_scripts: settle_actions::SettleScripts {
                service: self.clone(),
                shutdown: shutdown.clone(),
            },
        });
        // Lanes over the one queue: a plan run can take hours, and nothing else must wait behind
        // it, so the general lane takes every kind but those with lanes of their own.
        let worker = Worker::new(self.jobs.clone(), Arc::clone(&handler), self.config.worker)
            .with_kinds(KindFilter::Except(vec![
                PLAN_RUN.to_owned(),
                SEARCH_INDEX.to_owned(),
                CHAT_TURN_JOB.to_owned(),
                WORKTREE_REAP.to_owned(),
                PR_WATCH.to_owned(),
                USAGE_SCAN.to_owned(),
                REPOSITORY_CLONE.to_owned(),
                MODEL_FETCH.to_owned(),
                CONTEXT_SUMMARY_JOB.to_owned(),
                REPOSITORY_PULL.to_owned(),
                SETTLE_SCRIPT_JOB.to_owned(),
            ]));
        // Plan runs get one lane per loop slot; `loops.maxConcurrent` decides how many claim, and
        // the claim order (the job's priority) puts a user's loop before an agent's.
        self.refresh_loop_slots().await;
        self.refresh_agent_niceness().await;
        self.refresh_trace_export().await;
        let loop_workers: Vec<_> = (0..loop_slots::pool_size())
            .map(|slot| {
                Worker::new(self.jobs.clone(), Arc::clone(&handler), self.config.worker)
                    .with_kinds(KindFilter::Only(vec![PLAN_RUN.to_owned()]))
                    .with_slot(slot, self.loop_slots.subscribe())
            })
            .collect();
        // Chat turns get lanes of their own too, so a chat never waits behind a plan run. A turn
        // that waits behind another of its chat (send-now) holds a lane, hence more than one.
        let chat_workers: Vec<_> = (0..CHAT_LANES)
            .map(|_| {
                Worker::new(self.jobs.clone(), Arc::clone(&handler), self.config.worker)
                    .with_kinds(KindFilter::Only(vec![CHAT_TURN_JOB.to_owned()]))
            })
            .collect();
        let clone_workers: Vec<_> = (0..CLONE_LANES)
            .map(|_| {
                Worker::new(self.jobs.clone(), Arc::clone(&handler), self.config.worker)
                    .with_kinds(KindFilter::Only(vec![REPOSITORY_CLONE.to_owned()]))
            })
            .collect();
        // So does the model download: it takes minutes and waits on the network.
        let model_worker = Worker::new(self.jobs.clone(), Arc::clone(&handler), self.config.worker)
            .with_kinds(KindFilter::Only(vec![MODEL_FETCH.to_owned()]));
        // And a thread's summary, which waits on an agent.
        let summary_worker =
            Worker::new(self.jobs.clone(), Arc::clone(&handler), self.config.worker)
                .with_kinds(KindFilter::Only(vec![CONTEXT_SUMMARY_JOB.to_owned()]));
        // And default-branch pulls: they wait on the network, and cleanup must not wait for them.
        let pull_worker = Worker::new(self.jobs.clone(), Arc::clone(&handler), self.config.worker)
            .with_kinds(KindFilter::Only(vec![REPOSITORY_PULL.to_owned()]));
        // Settled threads' scripts: one worker, so they run one at a time.
        let settle_script_worker =
            Worker::new(self.jobs.clone(), Arc::clone(&handler), self.config.worker)
                .with_kinds(KindFilter::Only(vec![SETTLE_SCRIPT_JOB.to_owned()]));
        // Usage scans get a lane of their own too, so `usage.refresh` never waits behind a run.
        let usage_worker = Worker::new(self.jobs.clone(), Arc::clone(&handler), self.config.worker)
            .with_kinds(KindFilter::Only(vec![USAGE_SCAN.to_owned()]));
        let search_worker =
            Worker::new(self.jobs.clone(), Arc::clone(&handler), self.config.worker)
                .with_kinds(KindFilter::Only(vec![SEARCH_INDEX.to_owned()]));
        // Cleanup is quick but must not wait behind a plan run that takes hours; neither must the
        // pull request watch, which shares its lane.
        let reap_worker = Worker::new(self.jobs.clone(), handler, self.config.worker).with_kinds(
            KindFilter::Only(vec![WORKTREE_REAP.to_owned(), PR_WATCH.to_owned()]),
        );
        // Before anything is claimed: each chain entry a restart interrupted is marked and its
        // run settled, so the orphan release below never resumes it (decision 13).
        if let Err(err) = self.recover_chains().await {
            tracing::warn!(%err, "could not recover the chains after the start");
        }
        // Neither has claimed anything yet, so this releases only what a dead daemon left.
        let released = self.jobs.release_orphans(worker.owner()).await?;
        if released > 0 {
            tracing::warn!(released, "reclaimed runs a crashed daemon left behind");
        }
        // Released jobs with no attempts left will never be claimed again: settle them now.
        self.fail_exhausted_leases().await;
        // Catching up with what happened while the daemon was down only queues work, and on a
        // cold disk it took seconds: it never holds up the listeners (plan 1859ca43).
        let service = self.clone();
        tokio::spawn(async move { service.catch_up().await });
        // After the orphan release, so a run whose job that release is about to resume is not
        // judged on a half-recovered queue.
        if let Err(err) = self.sweep_stale_runs().await {
            tracing::warn!(%err, "the startup stale-run sweep failed");
        }
        // Chats deleted before deletion pruned their snapshot refs: in the background, git is slow.
        let service = self.clone();
        tokio::spawn(async move {
            let cleaned = service.sweep_deleted_chat_snapshots().await;
            if cleaned > 0 {
                tracing::info!(cleaned, "pruned the snapshots of deleted chats");
            }
        });
        tracing::info!(owner = worker.owner(), "job worker started");
        let service = self.clone();
        let sweep_shutdown = shutdown.clone();
        let wake_shutdown = shutdown.clone();
        let search_shutdown = shutdown.clone();
        let wake_service = self.clone();
        let host_shutdown = shutdown.clone();
        let host_service = self.clone();
        let checkpoint_shutdown = shutdown.clone();
        let checkpoint_service = self.clone();
        let chat_shutdown = shutdown.clone();
        let loop_shutdown = shutdown.clone();
        let reap_shutdown = shutdown.clone();
        let reap_automation_shutdown = shutdown.clone();
        let reap_service = self.clone();
        let exhausted_shutdown = shutdown.clone();
        let exhausted_service = self.clone();
        let power_shutdown = shutdown.clone();
        let power_service = self.clone();
        let turn_awake_shutdown = shutdown.clone();
        let turn_awake_service = self.clone();
        let scheduler_shutdown = shutdown.clone();
        let webhook_relay_shutdown = shutdown.clone();
        let webhook_relay_service = self.clone();
        let scheduler_service = self.clone();
        let clone_shutdown = shutdown.clone();
        let model_shutdown = shutdown.clone();
        let summary_shutdown = shutdown.clone();
        let pull_shutdown = shutdown.clone();
        let pull_automation_shutdown = shutdown.clone();
        let pull_service = self.clone();
        let usage_shutdown = shutdown.clone();
        let usage_tick_shutdown = shutdown.clone();
        let usage_service = self.clone();
        let pr_watch_shutdown = shutdown.clone();
        let pr_watch_service = self.clone();
        let item_watch_shutdown = shutdown.clone();
        let item_watch_service = self.clone();
        let settle_shutdown = shutdown.clone();
        let settle_service = self.clone();
        let settle_script_shutdown = shutdown.clone();
        let settle_actions_shutdown = shutdown.clone();
        let settle_actions_service = self.clone();
        let secrets_shutdown = shutdown.clone();
        let secrets_service = self.clone();
        let snooze_shutdown = shutdown.clone();
        let snooze_service = self.clone();
        let update_shutdown = shutdown.clone();
        let update_service = self.clone();
        let resume_shutdown = shutdown.clone();
        let resume_service = self.clone();
        let review_shutdown = shutdown.clone();
        let review_service = self.clone();
        let mut usage_stop_watch = shutdown.clone();
        let chain_shutdown = shutdown.clone();
        let chain_service = self.clone();
        let attachment_shutdown = shutdown.clone();
        let attachment_service = self.clone();
        let retention_shutdown = shutdown.clone();
        let retention_service = self.clone();
        let due_jobs = self.jobs.clone();
        let due_shutdown = shutdown.clone();
        Ok(tokio::spawn(async move {
            tokio::join!(
                // One look for due jobs a tick, for every worker: they wait on it, not the table.
                due_jobs.watch_due(JOB_DUE_POLL, due_shutdown),
                run_lanes(chat_workers, chat_shutdown),
                run_lanes(loop_workers, loop_shutdown),
                run_lanes(clone_workers, clone_shutdown),
                model_worker.run(model_shutdown),
                summary_worker.run(summary_shutdown),
                pull_worker.run(pull_shutdown),
                pull_service.repository_pull_loop(pull_automation_shutdown),
                usage_worker.run(usage_shutdown),
                usage_service.usage_scan_loop(usage_tick_shutdown),
                pr_watch_service.pr_watch_loop(pr_watch_shutdown),
                item_watch_service.item_watch_loop(item_watch_shutdown),
                async move {
                    while !*usage_stop_watch.borrow() {
                        if usage_stop_watch.changed().await.is_err() {
                            break;
                        }
                    }
                    usage_stop.cancel();
                },
                worker.run(shutdown),
                search_worker.run(search_shutdown),
                reap_worker.run(reap_shutdown),
                reap_service.reap_loop(reap_automation_shutdown),
                exhausted_service.exhausted_lease_loop(exhausted_shutdown),
                power_service.power_look_loop(power_shutdown),
                turn_awake_service.turn_awake_loop(turn_awake_shutdown),
                service.sweep_loop(sweep_shutdown),
                settle_service.auto_settle_loop(settle_shutdown),
                settle_script_worker.run(settle_script_shutdown),
                settle_actions_service.settle_actions_loop(settle_actions_shutdown),
                secrets_service.secret_files_loop(secrets_shutdown),
                snooze_service.snooze_wake_loop(snooze_shutdown),
                resume_service.chat_resume_loop(resume_shutdown),
                review_service.review_watch_loop(review_shutdown),
                wake_service.search_wake_loop(wake_shutdown),
                host_service.host_sample_loop(host_shutdown),
                update_service.update_loop(update_shutdown),
                checkpoint_service.wal_checkpoint_loop(checkpoint_shutdown),
                chain_service.chain_loop(chain_shutdown),
                attachment_service.attachment_sweep_loop(attachment_shutdown),
                retention_service.retention_loop(retention_shutdown),
                webhook_relay_service.webhook_relay_loop(webhook_relay_shutdown),
                async move {
                    if scheduler_service.config.run_scheduler {
                        scheduler_service.scheduler_loop(scheduler_shutdown).await;
                    }
                },
            );
        }))
    }

    /// Fail the jobs whose lease ran out on their last attempt, about once a lease; startup
    /// already did it once. Kept off the claim path so an idle worker poll never writes.
    async fn exhausted_lease_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let every = self.jobs.lease().max(Duration::from_millis(1));
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await; // the first tick is immediate; startup already swept
        while !*shutdown.borrow() {
            tokio::select! {
                _ = tick.tick() => self.fail_exhausted_leases().await,
                _ = shutdown.changed() => {}
            }
        }
    }

    async fn fail_exhausted_leases(&self) {
        match self.jobs.fail_exhausted_leases().await {
            Ok(0) => {}
            Ok(failed) => tracing::warn!(failed, "failed jobs whose last attempt's lease ran out"),
            Err(err) => tracing::warn!(%err, "could not fail jobs out of attempts"),
        }
    }

    /// Queue a worktree cleanup pass `reap_first` after startup and every `reap_every` after that
    /// (OT plan 4ae66d2c), unless the last one is still queued or running.
    async fn reap_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let mut pace = self.pace(
            Background::WorktreeReap,
            self.config.reap_every,
            self.config.reap_first,
        );
        while !*shutdown.borrow() {
            tokio::select! {
                () = pace.due() => {
                    match self.jobs.has_open(WORKTREE_REAP).await {
                        Ok(true) => {}
                        Ok(false) => {
                            if let Err(err) =
                                self.jobs.enqueue(WORKTREE_REAP, &serde_json::json!({})).await
                            {
                                tracing::warn!(%err, "could not queue a worktree cleanup pass");
                            }
                        }
                        Err(err) => tracing::warn!(%err, "could not check for a cleanup pass"),
                    }
                }
                _ = shutdown.changed() => {}
            }
        }
    }

    /// Queue the indexing job after each write that changed indexed text.
    async fn search_wake_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let wake = self.store.search_wake();
        while !*shutdown.borrow() {
            tokio::select! {
                () = wake.notified() => {
                    if let Err(err) = self.search_queue.enqueue_if_dirty().await {
                        tracing::warn!(%err, "could not queue search indexing");
                    }
                }
                _ = shutdown.changed() => {}
            }
        }
    }

    /// Queue a usage scan at start and every `usage_scan_every` after it, as `power.profile`
    /// paces it.
    async fn usage_scan_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let mut pace = self.pace(
            Background::UsageScan,
            self.config.usage_scan_every,
            Duration::ZERO,
        );
        while !*shutdown.borrow() {
            tokio::select! {
                () = pace.due() => {
                    if let Err(err) = self.usage_queue.enqueue_if_idle().await {
                        tracing::warn!(%err, "could not queue a usage scan");
                    }
                }
                _ = shutdown.changed() => {}
            }
        }
    }

    async fn sweep_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(self.config.sweep_every.max(Duration::from_millis(1)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await; // the first tick is immediate; startup already swept
        while !*shutdown.borrow() {
            tokio::select! {
                _ = tick.tick() => {
                    if let Err(err) = self.sweep_stale_runs().await {
                        tracing::warn!(%err, "the stale-run sweep failed");
                    }
                    self.sweep_deleted_chat_snapshots().await;
                    // A mark no wake-up announced (a missed one, a write from before a restart).
                    if let Err(err) = self.search_queue.enqueue_if_dirty().await {
                        tracing::warn!(%err, "could not queue search indexing");
                    }
                }
                _ = shutdown.changed() => {}
            }
        }
    }
}
