//! `ot`: the command-line tool.
//!
//! Agent hooks are subcommands of this one binary (ADR-05), so no hook needs Node or a script.
//! `ot thread` drives chats from a shell (plan 01a23a7f); `ot chat create|send|show|cancel` creates a chat, streams a turn's reply, prints a transcript and stops a turn (follow-up of plan 01a23011); `ot loop start` starts a plan's loop (plan 01a25c4d); `ot run start|list|show|cancel` starts, lists, follows and cancels plan runs (follow-up of plan 01a23011). `ot model` fetches the embedding model. `ot settings` reads and changes the daemon's settings (plan 01a239ed). `ot doctor` reports health (ADR-21); `ot pair`, `ot devices` and `ot phone-access` pair and manage phones (ADR-10); `ot daemon start|stop|status` runs `otd` headless (ADR-12), and `ot service install|uninstall|status` under a service manager (OT plan 01a2a1c2). `ot import v1` copies v1's data in (ADR-18). `ot step` runs a step of an automation script once, and `ot ask` asks a person a question from one (plan 735b50a9); `ot state` keeps a value for its next run (plan 01a2cfe3). `ot triage` drafts a bug report for review (plan 01a23a7f). `ot feedback` keeps an agent's report about OpenThrottle for the user to approve (plan 01a2d21b). `ot trace summary` reads otd's trace files, `ot environment` names this computer and links machines, and `ot app` opens the desktop app (plan 01a2d21b).

mod agents;
mod app;
mod ask;
mod automation;
mod automation_runs;
mod browser;
mod chain;
mod chat;
mod cli_tools;
mod context;
mod daemon;
mod device;
mod doctor;
mod environment;
mod feedback;
mod import_sessions;
mod loop_cmd;
mod mcp;
mod mcp_register;
mod model;
mod pair;
mod path;
mod phone_access;
mod project;
mod repo;
mod run;
mod run_labels;
mod service;
mod settings;
mod skill_usage;
mod state;
mod step;
mod storage;
mod terminal;
mod terminal_pages;
mod theme;
mod thread;
mod thread_changes;
mod trace;
mod triage;
mod triage_agent;
mod uninstall;
mod update;
mod usage;
mod verify_seed;
mod worktree_deregister;
mod worktree_settings;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};
use ot_client::OtApiClient;
use ot_client::domain::RunId;
use serde_json::Value;

/// Set by the OT Loop on the agent process it runs: which run the hook belongs to.
const RUN_ID_ENV: &str = "OT_RUN_ID";
/// The daemon's socket; the same variable `otd` reads.
const SOCKET_ENV: &str = "OTD_SOCKET";
/// How long a hook may take to reach the daemon before it gives up.
const HOOK_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Parser)]
#[command(name = "ot", version = ot_client::version::version_str(), about = "OpenThrottle command-line tool")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Handle an agent hook event an OT Loop run registered, reading its payload on stdin:
    /// `session-start` and `stop` are reported to otd as plan output; `pre-tool-use` is the
    /// unattended-run guard's verdict on one tool call (exit 2 refuses it). Any other event is
    /// reported as it is named.
    Hook {
        /// The hook event name: `session-start`, `stop` or `pre-tool-use`.
        event: String,
    },
    /// Report daemon health, schema version, model cache, paired devices, log location and the agent
    /// CLIs (claude, codex, antigravity, cursor, grok, opencode, copilot, pi, goose, cline, hermes) with the login each would bill.
    /// Exits non-zero when something is unhealthy.
    Doctor(doctor::Args),
    /// Gather `ot doctor` and the end of otd's log (home paths and secrets masked), and have the
    /// background text generator draft a GitHub issue for you to review. Files nothing: it prints
    /// the `gh issue create` command for the draft. With `--agent`, start an agent here to investigate
    /// instead, which works when the app will not start.
    Triage(triage::Args),
    /// Reports an agent writes about OpenThrottle itself: send one, for the user to approve in the
    /// app, or list them (OT plan 01a2d21b).
    #[command(after_long_help = feedback::HELP)]
    Feedback {
        #[command(subcommand)]
        action: feedback::Action,
    },
    /// Start, stop or inspect the `otd` daemon (headless and CI use; the macOS app runs it as a
    /// login item instead).
    Daemon {
        #[command(subcommand)]
        action: daemon::Action,
    },
    /// Run `otd` under launchd (macOS), systemd (Linux) or Task Scheduler (Windows), for a
    /// machine without the app.
    Service {
        #[command(subcommand)]
        action: service::Action,
    },
    /// Pair a phone: print a one-time code (and a QR code) for the OpenThrottle iOS app. Needs phone
    /// access on (`ot phone-access on`) (ADR-10).
    Pair(pair::PairArgs),
    /// Turn phone access on or off, or show it: whether the daemon serves phones over TCP+TLS,
    /// and where. Takes effect at once and is saved for the next start.
    PhoneAccess {
        #[command(subcommand)]
        action: phone_access::Action,
    },
    /// Name this computer and manage linked machines, as Settings › Machines does.
    Environment {
        #[command(subcommand)]
        action: environment::Action,
    },
    /// Open the desktop app; with a folder, a new thread for the repository there (macOS).
    App(app::Args),
    /// Show the PATH the daemon (and so every agent) runs with, or add directories to it
    /// (`extra_path`), for a tool your login shell does not put on PATH.
    Path {
        #[command(subcommand)]
        action: path::Action,
    },
    /// Put `ot` and `ot-mcp` on PATH as links into the app (`ot cli install`), remove them, or show
    /// where they are and whether another program shadows them (OT plan 9120e913).
    Cli {
        #[command(subcommand)]
        action: cli_tools::Action,
    },
    /// Register a folder as a repository (`ot repo add [path]`), or list the registered ones
    /// (`ot repo list`).
    Repo {
        #[command(subcommand)]
        action: repo::Action,
    },
    /// A project's folders: list, add, remove, rescan, or import a `.code-workspace` file (OT plan
    /// a2a61f62); and its context items: list, show, add, rm or refresh (OT plan 3ec070a7).
    Project {
        #[command(subcommand)]
        action: project::Action,
    },
    /// Show the project context a plan's prompts get, and exclude or include items for that plan
    /// (OT plan 3ec070a7).
    Plan {
        #[command(subcommand)]
        action: context::PlanAction,
    },
    /// Read a chain of plans as a tree and change its shape: list, show, add (on a plan or on
    /// `main`), move, reorder and remove (OT plan 01a25910).
    Chain {
        #[command(subcommand)]
        action: chain::Action,
    },
    /// Start a plan's loop from a shell, as the app's Start does, and with `--wait` follow its run
    /// until it settles; stop a loop; show the active loops or a plan's latest run (OT plan
    /// 01a25c4d). A wait's exit code says how the run ended.
    #[command(after_long_help = loop_cmd::EXIT_CODES)]
    Loop {
        #[command(subcommand)]
        action: loop_cmd::Action,
    },
    /// Start a run of a plan, list a plan's runs, show one with its tasks' statuses (`--follow`
    /// waits for it to settle) and ask one to stop. A follow's exit code says how the run ended.
    /// `subject` and `tag` are for a script an automation runs, and act on that automation run.
    #[command(after_long_help = run::EXIT_CODES)]
    Run {
        #[command(subcommand)]
        action: run::Action,
    },
    /// Read the terminals the daemon holds: list them, or print what one shows as plain text
    /// (OT plan 01a2445b). Read-only.
    Terminal {
        #[command(subcommand)]
        action: terminal::Action,
    },
    /// The themes this machine offers its apps (plan 01a2c5ba): list, print, publish and remove
    /// them, and set the one its desktop apps switch to.
    #[command(after_long_help = theme::HELP)]
    Theme {
        #[command(subcommand)]
        action: theme::Action,
    },
    /// Drive chats from a shell or script: list, read, start, send and wait (plan 01a23a7f), and
    /// see a chat's per-repository changes or rewind them (OT plan a2a61f62). A wait's exit code
    /// says how the turn ended.
    #[command(after_long_help = thread::EXIT_CODES)]
    Thread {
        #[command(subcommand)]
        action: thread::Action,
    },
    /// Create a chat, send it a message and stream the reply until the turn ends, show a chat as
    /// a transcript, or stop its turn in flight. A send's exit code says how the turn ended.
    #[command(after_long_help = chat::EXIT_CODES)]
    Chat {
        #[command(subcommand)]
        action: chat::Action,
    },
    /// Show the worktree settings that apply to a folder: where new worktrees go and their branch
    /// prefix (OT plan 4ae66d2c). The `ot-worktree` skill reads them with `--field`.
    WorktreeSettings(worktree_settings::Args),
    /// Read and change the daemon's settings (`repositories.location`, the forges, source
    /// control, issues), globally or for one repository: get, set, clear or list them.
    Settings {
        #[command(subcommand)]
        action: settings::Action,
    },
    /// The agent CLIs: versions and how each was installed (`ot agents list`), and updating one
    /// (`ot agents update claude`).
    Agents {
        #[command(subcommand)]
        action: agents::Action,
    },
    /// What the data takes on disk, and Reclaim: prune, checkpoint the WAL and VACUUM the database.
    Storage {
        #[command(subcommand)]
        action: storage::Action,
    },
    /// What otd did and how long it took, from its local trace files: latency and failure rates per
    /// kind of work. Reads the files itself, so otd may be stopped (OT plan 01a2d21b).
    Trace {
        #[command(subcommand)]
        action: trace::Action,
    },
    /// What is left of your subscriptions, and the tokens and estimated cost of your agents' calls by
    /// day and model, each as one JSON object (OT plan 01a2d21c).
    #[command(after_long_help = usage::HELP)]
    Usage {
        #[command(subcommand)]
        action: usage::Action,
    },
    /// Check for an update and install it (`ot update`, `ot update apply`), for machines with no
    /// app. `otd` does the download and starts a helper to swap the files.
    Update(update::Args),
    /// The embedding model that powers semantic search: show whether it is installed, download it
    /// (`ot model fetch`, checked against pinned checksums), or stop a download.
    Model {
        #[command(subcommand)]
        action: model::Action,
    },
    /// Drop a removed worktree's checkout record, or with `--check` ask whether an unsettled run
    /// still works in it (OT plan f2995bf7). The `ot-worktree` skill's destroy calls it.
    WorktreeDeregister(worktree_deregister::Args),
    /// Seed a sandbox daemon with known data for `cargo xtask verify-app`.
    #[command(hide = true)]
    VerifySeed(verify_seed::Args),
    /// Make an automation that runs a command in the fixture's checkout, for `cargo xtask verify-app`.
    #[command(name = "verify-command", hide = true)]
    VerifyAutomation(verify_seed::CommandArgs),
    /// File issues and make the automations that issues and pull requests start, for `cargo xtask
    /// verify-app`.
    #[command(hide = true)]
    VerifyItems(verify_seed::ItemsArgs),
    /// Link a sandbox daemon as a machine, for `cargo xtask verify-app`.
    #[command(hide = true)]
    VerifyLink(verify_seed::LinkArgs),
    /// The dedicated browser profile agents read signed-in pages with: show it, or open it in a
    /// visible window to sign in to a site (OT plan 01a25310).
    Browser {
        #[command(subcommand)]
        action: browser::Action,
    },
    /// List automations and their runs, start one, fire a webhook's as a delivery from the relay
    /// does (OT plan 01a2a1b8), and answer the questions their scripts ask (OT plan 735b50a9).
    // Its name before plan 73054dd5 still works, and is not shown.
    #[command(alias = "schedule")]
    Automation {
        #[command(subcommand)]
        action: automation::Action,
    },
    /// Run one step of a script an automation runs, and save that it finished: when the run is
    /// resumed, its saved output is printed instead of running it again (OT plan 735b50a9).
    #[command(after_long_help = step::HELP)]
    Step(step::Args),
    /// Ask a person a question from a script an automation runs, wait for the answer and print it. The
    /// question and its answer survive a restart (OT plan 735b50a9).
    #[command(after_long_help = ask::HELP)]
    Ask(ask::Args),
    /// Keep a value from one run of an automation's script to the next, and read it back (OT plan
    /// 01a2cfe3).
    #[command(after_long_help = state::HELP)]
    State(state::Args),
    /// Manage the MCP servers agents get in a run: the catalog, your servers, their secrets,
    /// allowed tools and where each is on (OT plan c95247a4).
    Mcp(mcp::Args),
    /// Start, look at and use an iOS Simulator, Android emulator or connected phone (OT plan
    /// 01a2a1bd). For paired phones, see `ot devices`.
    Device(device::Args),
    /// List and revoke paired devices and their sign-ins (`auth`). For simulators, `ot device`.
    Devices {
        #[command(subcommand)]
        action: pair::DevicesAction,
    },
    /// Remove everything `ot` set up: the MCP registrations, the PATH links and the daemon, and
    /// with `--delete-data` the data folder. The macOS app's Uninstall runs it.
    Uninstall(uninstall::Args),
    /// Report how a skill run ended: `ot skill-usage outcome --skill X --outcome success|error|
    /// abandoned`. Only checks its arguments and always exits 0; otd reads the line back from the
    /// agent's transcript (plan 01a25698).
    SkillUsage {
        #[command(subcommand)]
        action: skill_usage::Action,
    },
    /// Import data from another OpenThrottle version into apex's SQLite file.
    Import {
        #[command(subcommand)]
        from: ImportFrom,
    },
}

/// Exit for arguments clap rejects. `ot skill-usage …` must never fail the skill that runs it, so
/// there a parse error (an unknown flag, a missing value) is a warning and exit 0; help and
/// version print as usual.
fn parse_failed(error: &clap::Error) -> ! {
    use clap::error::ErrorKind;
    let help = matches!(
        error.kind(),
        ErrorKind::DisplayHelp
            | ErrorKind::DisplayVersion
            | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    );
    if !help && std::env::args().nth(1).as_deref() == Some("skill-usage") {
        let message = error.kind().as_str().unwrap_or("bad arguments");
        skill_usage::warn(message);
        std::process::exit(0);
    }
    error.exit()
}

#[derive(Debug, Subcommand)]
enum ImportFrom {
    /// Import v1's Postgres (projects, repositories, plans, tasks, runs, sessions, output, ledger, notes, embeddings).
    #[command(after_long_help = V1_RULES)]
    V1(V1Args),
    /// Import a Vibe Kanban export zip: each project becomes a project and a plan, each issue a task.
    #[command(after_long_help = VK_RULES)]
    VibeKanban(VibeKanbanArgs),
    /// Import past Claude Code, Codex and Pi sessions as searchable chats that can be resumed.
    #[command(after_long_help = import_sessions::RULES)]
    Sessions(import_sessions::Args),
}

/// Printed by `ot import vibe-kanban --help`.
const VK_RULES: &str = "\
Reads the zip VK's export page gives you (or a folder holding its issues.csv and projects.csv).
Only runs when you run it; nothing is imported automatically.
  * A project becomes an apex project and one plan of its name, tagged vibe-kanban.
  * An issue becomes a task: Backlog -> BACKLOG, To do -> PENDING, In progress and In review ->
    IN_PROGRESS, Done -> COMPLETED, Cancelled -> CANCELED. A parent issue becomes the parent task.
  * VK's export has no issue relations, so `blocking` links cannot be imported. Attachments are
    not imported.
  * Safe to re-run: a project whose plan already exists is skipped.";

#[derive(Debug, clap::Args)]
struct VibeKanbanArgs {
    /// The export: vibe-kanban-export-<date>.zip, or a folder with its CSV files.
    path: PathBuf,
    /// The apex SQLite file to write; created and migrated if missing.
    #[arg(long, value_name = "PATH")]
    db: Option<PathBuf>,
}

/// Printed by `ot import v1 --help`; the same rules as the `ot-import` crate docs.
const V1_RULES: &str = "\
WRITE RULES (ADR-18)
  * Safe to re-run, as often as needed before cutover: each row is upserted by its v1 id (v1's
    UUIDs are kept, so Plan-Id / Task-Id footers still resolve).
  * v1 always wins for imported rows: a row that came from v1 is overwritten with v1's values, so
    an edit made to it in apex is lost on the next run.
  * Rows created in apex are never touched: they have other ids, and the importer deletes nothing,
    except that a plan it imports gets exactly v1's tags (its old plan_tags rows are replaced) and
    a project it imports gets exactly v1's repository links. Links of a project created in apex are
    left alone.
  * v1 has no project colour or abbreviation: a new project gets a colour seeded by its id (the
    same one each run) and an abbreviation derived from its name; a re-run keeps whatever apex
    holds. v1's plan order within a project is not carried.
  * A plan whose repository is not one of its project's keeps both, and the importer links that
    repository to the project (apex refuses to save the plan otherwise) and prints a warning.
    A repository, checkout or ledger artifact apex already holds under another id is kept as is.
  * v1 is only read: every Postgres session is read-only (default_transaction_read_only=on).
  * Rows deleted in v1 are skipped; a copy an earlier run made is left in place.
  * Embeddings are copied from v1, not recomputed (v1's vectors match apex's embedder at a median
    cosine of 0.992), so the import needs no model and takes seconds, not minutes.

CONNECTION
  By default the connection comes from POSTGRES_* in <v1-repo>/.env, with host.docker.internal
  read as localhost:6010. --database-url overrides it.";

#[derive(Debug, clap::Args)]
struct V1Args {
    /// The apex SQLite file to write; created and migrated if missing.
    #[arg(long, value_name = "PATH")]
    db: Option<PathBuf>,
    /// A postgres:// URL for v1, instead of the one built from v1's .env.
    #[arg(
        long,
        env = "OT_V1_DATABASE_URL",
        value_name = "URL",
        hide_env_values = true
    )]
    database_url: Option<String>,
    /// The v1 checkout whose .env holds the POSTGRES_* values.
    #[arg(long, env = "OT_V1_REPO", value_name = "DIR")]
    v1_repo: Option<PathBuf>,
}

fn main() -> anyhow::Result<()> {
    ot_client::version::stamp(option_env!("OT_VERSION"), option_env!("OT_TRACK"));
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => parse_failed(&error),
    };
    match cli.command {
        Command::Hook { event } => hook(&event),
        Command::Doctor(args) => doctor::run(&args),
        Command::Triage(args) => triage::run(&args),
        Command::Feedback { action } => feedback::run(action),
        Command::Daemon { action } => daemon::run(action),
        Command::Service { action } => service::run(action),
        Command::Pair(args) => pair::pair(&args),
        Command::Device(args) => device::run(args),
        Command::Devices { action } => pair::devices(action),
        Command::PhoneAccess { action } => phone_access::run(action),
        Command::Environment { action } => environment::run(action),
        Command::App(args) => app::run(&args),
        Command::Path { action } => path::run(action),
        Command::Cli { action } => cli_tools::run(action),
        Command::Repo { action } => repo::run(action),
        Command::Project { action } => project::run(action),
        Command::Plan { action } => context::run_plan(action),
        Command::Chain { action } => chain::run(action),
        Command::Loop { action } => match loop_cmd::run(action)? {
            0 => Ok(()),
            code => std::process::exit(i32::from(code)),
        },
        Command::Run { action } => match run::run(action)? {
            0 => Ok(()),
            code => std::process::exit(i32::from(code)),
        },
        Command::Terminal { action } => terminal::run(action),
        Command::Theme { action } => theme::run(action),
        Command::Thread { action } => match thread::run(action)? {
            0 => Ok(()),
            code => std::process::exit(i32::from(code)),
        },
        Command::Chat { action } => match chat::run(action)? {
            0 => Ok(()),
            code => std::process::exit(i32::from(code)),
        },
        Command::WorktreeSettings(args) => worktree_settings::run(&args),
        Command::Settings { action } => settings::run(action),
        Command::Agents { action } => agents::run(action),
        Command::Storage { action } => storage::run(action),
        Command::Trace { action } => trace::run(action),
        Command::Usage { action } => usage::run(action),
        Command::Update(args) => update::run(args),
        Command::Model { action } => model::run(action),
        Command::WorktreeDeregister(args) => worktree_deregister::run(&args),
        Command::VerifySeed(args) => verify_seed::run(&args),
        Command::VerifyAutomation(args) => verify_seed::command(&args),
        Command::VerifyItems(args) => verify_seed::items(&args),
        Command::VerifyLink(args) => verify_seed::link(&args),
        Command::Browser { action } => browser::run(action),
        Command::Automation { action } => automation::run(action),
        Command::Ask(args) => std::process::exit(ask::run(&args)),
        Command::State(args) => std::process::exit(state::run(args)),
        Command::Step(args) => std::process::exit(step::run(&args)),
        Command::Mcp(args) => mcp::run(args),
        Command::Uninstall(args) => uninstall::run(&args),
        Command::SkillUsage { action } => {
            skill_usage::run(action);
            Ok(())
        }
        Command::Import {
            from: ImportFrom::V1(args),
        } => import_v1(&args),
        Command::Import {
            from: ImportFrom::VibeKanban(args),
        } => import_vibe_kanban(&args),
        Command::Import {
            from: ImportFrom::Sessions(args),
        } => import_sessions::run(&args),
    }
}

fn home() -> anyhow::Result<PathBuf> {
    Ok(PathBuf::from(
        std::env::var_os("HOME").context("HOME is not set")?,
    ))
}

/// `ot import v1`: resolve the two ends, run the importer, print its per-table summary.
fn import_v1(args: &V1Args) -> anyhow::Result<()> {
    let home = home()?;
    let db = match &args.db {
        Some(db) => db.clone(),
        None => ot_client::domain::data_dir(&home).join("otd.db"),
    };
    let options = match &args.database_url {
        Some(url) => ot_import::v1::options_from_url(url)?,
        None => {
            let repo = match &args.v1_repo {
                Some(repo) => repo.clone(),
                None => home.join("Development/openthrottle/monorepo"),
            };
            ot_import::v1::options_from_repo(&repo)?
        }
    };
    println!("importing v1 (read-only) into {}", db.display());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let summary = runtime.block_on(ot_import::import_v1(&db, options))?;
    println!("{summary}");
    Ok(())
}

/// `ot import vibe-kanban`: read the export, write plans and tasks, print the counts.
fn import_vibe_kanban(args: &VibeKanbanArgs) -> anyhow::Result<()> {
    let db = match &args.db {
        Some(db) => db.clone(),
        None => ot_client::domain::data_dir(&home()?).join("otd.db"),
    };
    println!("importing {} into {}", args.path.display(), db.display());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let report = runtime.block_on(ot_import::vibe_kanban::import_into(&db, &args.path))?;
    println!("{report}");
    Ok(())
}

/// Report the event to `otd` (`run.hookEvent`) when the agent runs inside an OT Loop run, which
/// sets [`RUN_ID_ENV`]; outside one, do nothing. Always allows the event: a hook that cannot reach
/// the daemon says so on stderr and exits 0, so it never blocks the agent. `pre-tool-use` is the
/// exception: it is the guard's verdict ([`pre_tool_use`]), never reported.
///
/// A hook prints nothing on stdout; agents treat stdout as feedback.
fn hook(event: &str) -> anyhow::Result<()> {
    // Drain the payload first so the agent never blocks on a full pipe.
    let mut payload = Vec::new();
    std::io::stdin().read_to_end(&mut payload)?;
    if event == "pre-tool-use" {
        // Judged here, with no round trip to otd: it runs before every tool call. The runner
        // reads a refusal back from the tool's error, so nothing is reported.
        pre_tool_use(&payload);
        return Ok(());
    }
    let Some(run_id) = std::env::var(RUN_ID_ENV)
        .ok()
        .filter(|id| !id.trim().is_empty())
    else {
        return Ok(());
    };
    if let Err(err) = report_hook(event, &run_id, &payload) {
        eprintln!("ot hook {event}: not reported to otd: {err:#}");
    }
    Ok(())
}

/// The guard's verdict on one tool call (plan 01a28f12): in a guarded run, whose agent has
/// [`ot_guard::CONTEXT_ENV`], a call the rules match is refused. A refusal exits 2 with its
/// message on stderr, which Claude Code, Codex, Cursor and Grok all take as "block, and tell the
/// model this", and also prints it on stdout as the JSON their structured forms read. Anything
/// else, and every call outside a guarded run, exits 0 and prints nothing. A context that cannot
/// be read refuses: the run asked for the guard, so it fails closed.
fn pre_tool_use(payload: &[u8]) {
    let Some(context) = std::env::var_os(ot_guard::CONTEXT_ENV).filter(|text| !text.is_empty())
    else {
        return;
    };
    let message = match serde_json::from_str::<ot_guard::Context>(&context.to_string_lossy()) {
        Err(err) => format!(
            "{}the guard could not read this run's context ({err}), so it refuses every call",
            ot_guard::REFUSAL_PREFIX
        ),
        Ok(context) => {
            let payload = serde_json::from_slice::<Value>(payload).unwrap_or(Value::Null);
            match ot_guard::hook_verdict(&payload, &context) {
                ot_guard::Verdict::Allow => return,
                ot_guard::Verdict::Refuse(refusal) => refusal.message(),
            }
        }
    };
    println!("{}", deny_json(&message));
    eprintln!("{message}");
    std::process::exit(2);
}

/// A refusal in each hook form's structured shape at once: Claude Code's and Codex's
/// `hookSpecificOutput`, Cursor's `permission` and Grok's `agent_message`.
fn deny_json(message: &str) -> Value {
    serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": message,
        },
        "decision": "block",
        "reason": message,
        "permission": "deny",
        "agent_message": message,
        "user_message": message,
    })
}

fn report_hook(event: &str, run_id: &str, payload: &[u8]) -> anyhow::Result<()> {
    let run_id: RunId = run_id
        .trim()
        .parse()
        .with_context(|| format!("{RUN_ID_ENV} is not a run id"))?;
    let socket = match std::env::var_os(SOCKET_ENV) {
        Some(socket) => PathBuf::from(socket),
        None => ot_client::domain::data_dir(Path::new(
            &std::env::var_os("HOME").context("HOME is not set")?,
        ))
        .join("otd.sock"),
    };
    let payload = if payload.iter().all(u8::is_ascii_whitespace) {
        None
    } else {
        Some(
            serde_json::from_slice::<Value>(payload)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(payload).into_owned())),
        )
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(HOOK_TIMEOUT, async {
            let client = ot_client::connect_unix(&socket).await?;
            client
                .run_hook_event(run_id, event.to_owned(), payload)
                .await?;
            anyhow::Ok(())
        })
        .await
        .context("timed out")?
    })
}
