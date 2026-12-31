//! `cargo xtask profile-app <scenario>`: re-run one of the profiling scenarios of OT plans f7745a8b
//! and 01a25c16 with one command and print the numbers every fix there is judged by: the app's CPU
//! seconds, its webview's (WebKit's content and GPU processes, which draw the Dioxus page), its main
//! thread's busy milliseconds, and `otd`'s CPU seconds.
//!
//! It never touches the real daemon or its data. It copies the database (`sqlite3 .backup`) into
//! a sandbox under `/tmp`, turns the copy's automations off, serves it from a second `otd` on its
//! own socket (no sign-in server, memory secrets, no textgen, the forge faked unless asked for),
//! launches the Dioxus app (`ot-app`; the SwiftUI app is frozen) against that socket with the
//! scenario's `OT_APP_SCRIPT` (`ot_app_core::script`), and records the app with `sample` (or
//! Instruments' Time Profiler with `--time-profiler`). Both binaries are built with the `profiling`
//! cargo profile, so every frame has a name.
//!
//! The script logs each step to `app.log` in the sandbox, and a step that cannot find its target
//! ends the app: the run then fails with that step rather than reporting a capture of the wrong
//! screen. A script still running when the capture ends fails it too (after printing the numbers).
//! `--screenshot` saves the screen as the capture ends, to check once what a scenario recorded.
//!
//! Before the app launches it waits for the daemon to index whatever the copy has marked for search
//! (restored chats take minutes), and keeps that indexed copy under `/tmp/ot-profile-copy` for the
//! next run (`--fresh-copy` copies the database again).
//!
//! A capture starts once the app has drawn its first view, so launch is left out (AppKit loads
//! WritingTools on the main thread then, for well over a second). The script's first step waits
//! for a file this writes once `sample` is attached, so every step is inside the capture; then it
//! opens the scenario's tab, so every scenario's route is drawn inside it too. Every CPU number
//! is counted from the first view, so launch is left out of those too; a `launch` line reports it
//! on its own (wall time to the first view, and the app's and webview's CPU by then).

use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};

use crate::apple::BuildProfile;
use crate::codegen::target_dir;
use crate::workspace;

/// Short on purpose: a Unix socket path holds about 100 bytes.
const SANDBOX: &str = "/tmp/ot-profile";
/// The prepared, fully indexed copy of the database from an earlier run, reused unless
/// `--fresh-copy`: indexing a copy's restored chats takes minutes of CPU.
const CACHED_COPY: &str = "/tmp/ot-profile-copy";
/// Frames whose time `--symbol` reports when none is given: the costs the plan's tasks name.
const DEFAULT_SYMBOLS: &[&str] = &[
    "ot_app_core::app::App>::view",
    "VirtualDom>::render_immediate",
    "VirtualDom>::run_scope",
    "VirtualDom>::process_events",
    "send_edits",
    "evaluateJavaScript",
];
/// The WebKit processes a `WKWebView` starts for its app, by executable name.
const WEBKIT_CONTENT: &str = "com.apple.WebKit.WebContent";
const WEBKIT_GPU: &str = "com.apple.WebKit.GPU";
/// A quiet moment the script starts with once the recorder is attached, as a baseline.
const LEAD_MS: u32 = 300;
/// Forty characters, for the typing scenarios.
const TYPED: &str = "profiling the composer one key at a time";

/// One scenario: the tab its script opens first, what it does then, and how long it is recorded
/// (plus a second, for [`LEAD_MS`] and the script's own waits).
/// `{chat}` in a script is the thread to open, `{plan}` the plan (see `Options`). `stream` spends
/// agent credits: run it only with a go-ahead.
struct Scenario {
    name: &'static str,
    about: &'static str,
    tab: Option<&'static str>,
    script: &'static str,
    seconds: u32,
}

const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "idle",
        about: "launch and sit on the default screen",
        tab: None,
        script: "",
        seconds: 5,
    },
    Scenario {
        name: "threads",
        about: "launch to the Threads list",
        tab: Some("chats"),
        script: "",
        seconds: 6,
    },
    Scenario {
        name: "open-thread",
        about: "open the longest thread and wait until a turn of it is drawn in view",
        tab: Some("chats"),
        script: "chat:{chat},shown",
        seconds: 8,
    },
    Scenario {
        name: "stream",
        about: "send a message in the longest thread and record the reply streaming (runs its agent)",
        tab: Some("chats"),
        // No comma in the message: a comma ends a step.
        script: "chat:{chat},send:Explain in about 600 words what this thread has covered so far.",
        seconds: 45,
    },
    Scenario {
        name: "type-composer",
        about: "type 40 characters into the longest thread's composer",
        tab: Some("chats"),
        script: "chat:{chat},sleep:2000,type:{typed}",
        seconds: 10,
    },
    Scenario {
        name: "type-plans-filter",
        about: "type 40 characters into the Plans title filter",
        tab: Some("plans"),
        script: "sleep:1500,filtertype:{typed}",
        seconds: 9,
    },
    Scenario {
        name: "palette",
        about: "type a query into the ⌘K palette over the longest thread",
        tab: Some("chats"),
        script: "chat:{chat},sleep:2000,palettetype:performance t",
        seconds: 7,
    },
    Scenario {
        name: "scroll",
        about: "jump the longest thread to its top and back seven times, loading earlier turns once",
        tab: Some("chats"),
        script: "chat:{chat},sleep:2000,scroll:top,sleep:500,earlier,sleep:1000,scroll:top,sleep:500,\
                 scroll:bottom,sleep:500,scroll:top,sleep:500,scroll:bottom,sleep:500,scroll:top,\
                 sleep:500,scroll:bottom,sleep:500,scroll:top,sleep:500,scroll:bottom,sleep:500,\
                 scroll:top,sleep:500,scroll:bottom,sleep:500,scroll:top,sleep:500,scroll:bottom",
        seconds: 12,
    },
    Scenario {
        name: "plan",
        about: "open the plan with the most tasks",
        tab: Some("plans"),
        script: "plan:{plan}",
        seconds: 6,
    },
    Scenario {
        name: "live-run",
        about: "start a run of the biggest plan on the stub driver and watch its run screen",
        tab: Some("plans"),
        script: "plan:{plan},sleep:1000,startrun",
        seconds: 26,
    },
    Scenario {
        name: "task-steps",
        about: "open the biggest plan's first task and step through ten more (J)",
        tab: Some("plans"),
        script: "plan:{plan},task:1,sleep:1500,tasknext,sleep:400,tasknext,sleep:400,tasknext,\
                 sleep:400,tasknext,sleep:400,tasknext,sleep:400,tasknext,sleep:400,tasknext,\
                 sleep:400,tasknext,sleep:400,tasknext,sleep:400,tasknext",
        seconds: 10,
    },
    Scenario {
        name: "terminal-burst",
        about: "print 24 MB in a terminal under the longest thread",
        tab: Some("chats"),
        script: "chat:{chat},newterm,sleep:2000,termsend:yes 'the quick brown fox jumps over the lazy dog fifty' | head -n 400000\\n",
        seconds: 10,
    },
    Scenario {
        name: "terminal-tabs",
        about: "open three terminals and switch tabs twelve times",
        tab: Some("chats"),
        script: "chat:{chat},newterm,sleep:800,newterm,sleep:800,newterm,sleep:1500,termnext,\
                 sleep:300,termnext,sleep:300,termnext,sleep:300,termnext,sleep:300,termnext,\
                 sleep:300,termnext,sleep:300,termnext,sleep:300,termnext,sleep:300,termnext,\
                 sleep:300,termnext,sleep:300,termnext,sleep:300,termnext",
        seconds: 12,
    },
    Scenario {
        name: "panel-resize",
        about: "open the terminal panel and resize it three times",
        tab: Some("chats"),
        script: "chat:{chat},newterm,sleep:1500,panel:200,sleep:400,panel:520,sleep:400,panel:320",
        seconds: 6,
    },
    Scenario {
        name: "search",
        about: "run one Search query",
        tab: Some("search"),
        script: "query:performance",
        seconds: 6,
    },
    Scenario {
        name: "automations",
        about: "open the Automations list and the first automation",
        tab: Some("automations"),
        script: "sched",
        seconds: 6,
    },
    Scenario {
        name: "automation-editor",
        about: "open the first automation's editor",
        tab: Some("automations"),
        script: "sched,schedit",
        seconds: 6,
    },
    Scenario {
        name: "type-automation-editor",
        about: "type 40 characters into the first automation's name, in its editor",
        tab: Some("automations"),
        script: "sched,schedit,sleep:1500,schedtype:{typed}",
        seconds: 9,
    },
    Scenario {
        name: "projects",
        about: "open the Projects list",
        tab: Some("projects"),
        script: "",
        seconds: 5,
    },
    Scenario {
        name: "repositories",
        about: "open the Repositories list",
        tab: Some("repositories"),
        script: "",
        seconds: 5,
    },
    Scenario {
        name: "usage",
        about: "open Usage",
        tab: Some("usage"),
        script: "",
        seconds: 6,
    },
    Scenario {
        name: "usage-provider",
        about: "open Usage filtered to one provider",
        tab: Some("usage"),
        script: "provider:claude",
        seconds: 6,
    },
    Scenario {
        name: "settings",
        about: "open Settings",
        tab: Some("settings"),
        script: "",
        seconds: 5,
    },
    Scenario {
        name: "issues",
        about: "open Issues (empty unless --forge gh)",
        tab: Some("issues"),
        script: "",
        seconds: 6,
    },
];

pub(crate) struct Options {
    pub(crate) scenario: String,
    /// The database to copy. Default: `~/.openthrottle/apex/otd.db`.
    pub(crate) db: Option<PathBuf>,
    /// Use the binaries already built with the `profiling` profile.
    pub(crate) no_build: bool,
    /// Record this many seconds instead of the scenario's own.
    pub(crate) seconds: Option<u32>,
    /// The thread `{chat}` opens, by title prefix. Default: the copy's thread with the most turns,
    /// by id.
    pub(crate) chat: Option<String>,
    /// The plan `{plan}` opens. Default: the copy's plan with the most tasks.
    pub(crate) plan: Option<String>,
    /// `fake` (default) or `gh`, the real forge (read-only calls).
    pub(crate) forge: String,
    /// Clear `deleted_at` on every chat in the copy, so soft-deleted threads count.
    pub(crate) undelete_chats: bool,
    /// Launch the app while the daemon may still be indexing (a busy daemon, as on a first launch).
    pub(crate) no_settle: bool,
    /// Copy the database again instead of reusing the prepared copy of an earlier run.
    pub(crate) fresh_copy: bool,
    /// Record with Instruments' Time Profiler (hangs) instead of `sample`.
    pub(crate) time_profiler: bool,
    /// Frames to report the inclusive time of. Default: `DEFAULT_SYMBOLS`.
    pub(crate) symbols: Vec<String>,
    /// Save a screenshot as the capture ends.
    pub(crate) screenshot: bool,
    /// Leave the app and the daemon running at the end.
    pub(crate) keep: bool,
}

pub(crate) fn run(root: &Path, options: &Options) -> anyhow::Result<()> {
    if options.scenario == "list" {
        for scenario in SCENARIOS {
            println!(
                "{:<18} {:>3} s  {}",
                scenario.name, scenario.seconds, scenario.about
            );
        }
        return Ok(());
    }
    let Some(scenario) = SCENARIOS.iter().find(|s| s.name == options.scenario) else {
        bail!(
            "no scenario `{}`; `cargo xtask profile-app list` lists them",
            options.scenario
        );
    };
    if !cfg!(target_os = "macos") {
        bail!("profile-app records the macOS app, so it runs on macOS only");
    }

    let target = target_dir(root)?;
    let otd = target
        .join(BuildProfile::Profiling.target_subdir())
        .join("otd");
    let app = target
        .join(BuildProfile::Profiling.target_subdir())
        .join("ot-app");
    if !options.no_build {
        workspace::run(workspace::cargo().current_dir(root).args([
            "build",
            "--profile",
            "profiling",
            "--package",
            "otd",
            "--package",
            "ot-app",
        ]))?;
    }
    for binary in [&otd, &app] {
        if !binary.is_file() {
            bail!("{} is missing; run without --no-build", binary.display());
        }
    }

    let sandbox = PathBuf::from(SANDBOX);
    if sandbox.exists() {
        fs::remove_dir_all(&sandbox).context("clearing the last run's sandbox")?;
    }
    fs::create_dir_all(sandbox.join("data")).context("creating the sandbox")?;
    let db = sandbox.join("data/otd.db");
    let cached = PathBuf::from(CACHED_COPY).join(if options.undelete_chats {
        "undeleted.db"
    } else {
        "otd.db"
    });
    let reuse = !options.fresh_copy && cached.is_file();
    if reuse {
        fs::copy(&cached, &db).context("reusing the prepared copy")?;
        eprintln!(
            "profile-app: reusing {} (--fresh-copy to copy again)",
            cached.display()
        );
    } else {
        let source = match &options.db {
            Some(db) => db.clone(),
            None => home()?.join(".openthrottle/apex/otd.db"),
        };
        copy_database(&source, &db, options.undelete_chats)?;
    }

    let script = fill_script(scenario.script, &db, options)?;
    if script.contains("startrun") {
        stub_the_run(&db, &script)?;
    }
    let seconds = options.seconds.unwrap_or(scenario.seconds);

    let socket = sandbox.join("data/otd.sock");
    let daemon_log = sandbox.join("otd.log");
    let mut daemon = start_daemon(
        &otd,
        &sandbox,
        &socket,
        &daemon_log,
        &options.forge,
        &[],
        &[],
        false,
    )?;
    if let Err(err) = settle_index(&db, options.no_settle).and_then(|()| {
        if reuse || options.no_settle {
            return Ok(());
        }
        fs::create_dir_all(CACHED_COPY)?;
        workspace::run(
            Command::new("sqlite3")
                .arg(&db)
                .arg(format!(".backup '{}'", cached.display())),
        )
    }) {
        let _ = daemon.kill();
        return Err(err);
    }
    let result = record(
        &app, &sandbox, &socket, scenario, &script, seconds, options, &daemon,
    );
    if !options.keep {
        let _ = daemon.kill();
        let _ = daemon.wait();
    }
    let report = result?;
    println!("scenario      {} ({seconds} s)", scenario.name);
    println!("app CPU       {:.2} s", report.app_cpu);
    match report.main_busy_ms {
        Some(ms) => println!("main thread   {ms} ms busy"),
        None => println!("main thread   (see the trace)"),
    }
    println!(
        "webview CPU   {:.2} s content, {:.2} s GPU",
        report.webview_cpu, report.gpu_cpu
    );
    println!("otd CPU       {:.2} s", report.otd_cpu);
    println!(
        "launch        {} ms to the first view (polled every 50 ms), {:.2} s app CPU, {:.2} s \
         webview CPU by then",
        report.launch_ms, report.launch_app_cpu, report.launch_webview_cpu
    );
    for (symbol, ms) in &report.symbols {
        println!("  {ms:>6} ms  {symbol}");
    }
    println!("capture       {}", report.capture.display());
    if let Some(shot) = &report.screenshot {
        println!("screenshot    {}", shot.display());
    }
    println!("app log       {}", report.app_log.display());
    println!("otd log       {}", daemon_log.display());
    if options.keep {
        println!(
            "left running: app pid {}, otd pid {}",
            report.app_pid,
            daemon.id()
        );
    }
    if let Some(unfinished) = report.unfinished {
        bail!(
            "the script was still running when the capture ended (pass a longer --seconds \
             if it was only slow):\n{unfinished}"
        );
    }
    Ok(())
}

fn home() -> anyhow::Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME is not set")
}

/// `sqlite3 .backup` (safe against a live daemon), then the copy's automations off so nothing runs.
fn copy_database(source: &Path, copy: &Path, undelete_chats: bool) -> anyhow::Result<()> {
    if !source.is_file() {
        bail!("no database at {}; pass --db", source.display());
    }
    workspace::run(
        Command::new("sqlite3")
            .arg(source)
            .arg(format!(".backup '{}'", copy.display())),
    )
    .context("copying the database")?;
    // The live daemon may be from before migration 0174, which the profiled one applies to the copy.
    let table = query(
        copy,
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('automations', 'schedules');",
    )?;
    let mut sql = format!("UPDATE {} SET enabled = 0;", table.trim());
    if undelete_chats {
        sql.push_str("UPDATE chats SET deleted_at = NULL WHERE deleted_at IS NOT NULL;");
    }
    workspace::run(Command::new("sqlite3").arg(copy).arg(sql)).context("preparing the copy")
}

/// Wait until the daemon has indexed everything marked for search, so its embedding is not what a
/// capture measures (a fresh copy's restored chats take minutes).
fn settle_index(db: &Path, skip: bool) -> anyhow::Result<()> {
    if skip {
        return Ok(());
    }
    // The daemon marks what the index lacks a moment after it starts: let it.
    sleep(Duration::from_secs(3));
    let started = Instant::now();
    let mut said = false;
    loop {
        let left: u64 = query(db, "SELECT COUNT(*) FROM search_dirty;")?
            .parse()
            .unwrap_or(0);
        if left == 0 {
            return Ok(());
        }
        if started.elapsed() > Duration::from_secs(20 * 60) {
            bail!("the search index still has {left} entities to index after 20 minutes");
        }
        if !said || started.elapsed().as_secs().is_multiple_of(30) {
            eprintln!("profile-app: waiting for the search index ({left} left)");
            said = true;
        }
        sleep(Duration::from_secs(1));
    }
}

fn query(db: &Path, sql: &str) -> anyhow::Result<String> {
    Ok(workspace::output(Command::new("sqlite3").arg(db).arg(sql))?
        .trim()
        .to_owned())
}

/// Make the run a script starts free: the plan it opens runs on the `stub` driver, which only
/// moves task statuses (one a second) and never starts an agent, and every task of it is pending
/// again so the run has work for the whole capture.
fn stub_the_run(db: &Path, script: &str) -> anyhow::Result<()> {
    let Some(plan) = script
        .split(',')
        .find_map(|step| step.strip_prefix("plan:"))
        .filter(|plan| plan.len() == 36 && !plan.contains('\''))
    else {
        bail!("a script that starts a run must open its plan first (`plan:<full id>`)");
    };
    workspace::run(Command::new("sqlite3").arg(db).arg(format!(
        "UPDATE plans SET status = 'PENDING', run_config_json = json_set(\
         COALESCE(run_config_json, '{{}}'), '$.run.driver', 'stub') WHERE id = '{plan}';\
         UPDATE tasks SET status = 'PENDING' WHERE plan_id = '{plan}';"
    )))
}

/// Put the thread, the plan and the typed text into the scenario's script.
fn fill_script(script: &str, db: &Path, options: &Options) -> anyhow::Result<String> {
    let mut filled = script.to_owned();
    if filled.contains("{chat}") {
        // `--chat` is a title prefix, which the script finds in the Threads list; the default is
        // the thread's id, which opens it even when the list does not show it (a plan's chat).
        let chat = match &options.chat {
            // A comma would split the step; the title's prefix up to it is enough to find the row.
            Some(chat) => chat.split(',').next().unwrap_or_default().to_owned(),
            None => query(
                db,
                "SELECT c.id FROM chats c JOIN chat_turns t ON t.chat_id = c.id \
                 WHERE c.deleted_at IS NULL AND c.archived_at IS NULL \
                 GROUP BY c.id ORDER BY COUNT(*) DESC LIMIT 1;",
            )?,
        };
        if chat.is_empty() {
            bail!("the copy has no visible thread to open; pass --chat or --undelete-chats");
        }
        filled = filled.replace("{chat}", &chat);
    }
    if filled.contains("{plan}") {
        let plan = match &options.plan {
            Some(plan) => plan.clone(),
            None => query(
                db,
                "SELECT plan_id FROM tasks GROUP BY plan_id ORDER BY COUNT(*) DESC LIMIT 1;",
            )?,
        };
        if plan.len() != 36 {
            bail!("no plan to open; pass --plan with a full plan id");
        }
        filled = filled.replace("{plan}", &plan);
    }
    Ok(filled.replace("{typed}", TYPED))
}

/// Start a sandboxed `otd` on `socket` over `sandbox/data/otd.db` and wait for the socket (shared
/// with `verify-app`'s sandbox). `extra` is more daemon flags.
#[allow(clippy::too_many_arguments)]
pub(crate) fn start_daemon(
    otd: &Path,
    sandbox: &Path,
    socket: &Path,
    log: &Path,
    forge: &str,
    extra: &[&str],
    env: &[(&str, &str)],
    own_group: bool,
) -> anyhow::Result<Child> {
    let output = fs::File::create(log).context("creating the daemon's log")?;
    let mut command = Command::new(otd);
    if own_group {
        crate::process_group::own_group(&mut command);
    }
    let mut child = command
        .arg("--db")
        .arg(sandbox.join("data/otd.db"))
        .arg("--socket")
        .arg(socket)
        .arg("--tls-dir")
        .arg(sandbox.join("data/tls"))
        .arg("--worktrees")
        .arg(sandbox.join("data/worktrees"))
        .arg("--log-dir")
        .arg(sandbox.join("data/logs"))
        .args(["--sign-in", "off", "--secrets", "memory", "--textgen", "off"])
        .args(["--forge", forge])
        // No worktree cleanup pass during a capture.
        .args(["--reap-first-ms", "86400000"])
        .args(extra)
        .envs(env.iter().copied())
        .env_remove("OTD_TCP")
        // Never the user's own linked-machine files: otd imports them and deletes them.
        .env("OT_MACHINES_DIR", sandbox.join("machines"))
        .stdout(output.try_clone()?)
        .stderr(output)
        .spawn()
        .with_context(|| format!("starting {}", otd.display()))?;
    if own_group {
        crate::process_group::register(&child);
    }
    let started = Instant::now();
    while UnixStream::connect(socket).is_err() {
        if started.elapsed() > Duration::from_secs(60) {
            if own_group {
                crate::process_group::kill_group(&mut child);
            }
            bail!(
                "otd did not open {} within 60 s; see {}",
                socket.display(),
                log.display()
            );
        }
        sleep(Duration::from_millis(100));
    }
    Ok(child)
}

struct Report {
    app_cpu: f64,
    /// WebKit's content processes for the app's page, and its GPU process.
    webview_cpu: f64,
    gpu_cpu: f64,
    otd_cpu: f64,
    main_busy_ms: Option<u64>,
    symbols: Vec<(String, u64)>,
    capture: PathBuf,
    screenshot: Option<PathBuf>,
    app_log: PathBuf,
    /// Launch, which the capture leaves out: the wall time from spawn to the first view, and the
    /// CPU the app and its WebKit content processes spent by then.
    launch_ms: u128,
    launch_app_cpu: f64,
    launch_webview_cpu: f64,
    /// The script had not finished: the last step it logged.
    unfinished: Option<String>,
    app_pid: u32,
}

#[allow(clippy::too_many_arguments)]
fn record(
    app: &Path,
    sandbox: &Path,
    socket: &Path,
    scenario: &Scenario,
    script: &str,
    seconds: u32,
    options: &Options,
    daemon: &Child,
) -> anyhow::Result<Report> {
    // The script waits for this file, which is written once the recorder is attached.
    let go = sandbox.join("go");
    let _ = fs::remove_file(&go);
    let script = lead_script(&go, scenario.tab, script);
    let otd_before = cpu_seconds(daemon.id())?;
    // WebKit's processes already running belong to other apps: the app's are the ones it adds.
    let webkit_before = webkit_pids()?;
    let app_log = sandbox.join("app.log");
    let log = fs::File::create(&app_log).context("creating the app's log")?;
    let mut launch = Command::new(app);
    launch
        .env("OT_SOURCE", "daemon")
        .env("OTD_SOCKET", socket)
        .env("OT_APP_CACHE_DIR", sandbox.join("app-cache"))
        .env("OT_APP_SCRIPT", script)
        .env_remove("OT_APP_WINDOW_SIZE")
        .stdout(log.try_clone()?)
        .stderr(log);
    let spawned = Instant::now();
    let mut child = launch.spawn().context("launching the app")?;
    let pid = child.id();
    wait_for_first_view(&mut child, &app_log)?;
    let launch_ms = spawned.elapsed().as_millis();
    let app_before = cpu_seconds(pid)?;
    // The app's WebKit processes (it has drawn, so they run) and their CPU so far.
    let mut webkit_start = Vec::new();
    let mut launch_webview_cpu = 0.0;
    for (webkit_pid, kind) in webkit_pids()? {
        if !webkit_before
            .iter()
            .any(|(before, _)| *before == webkit_pid)
        {
            let cpu = cpu_seconds(webkit_pid).unwrap_or(0.0);
            if matches!(kind, WebKit::Content) {
                launch_webview_cpu += cpu;
            }
            webkit_start.push((webkit_pid, cpu));
        }
    }
    let seconds = seconds + 1;
    let capture = if options.time_profiler {
        let trace = sandbox.join(format!("{}.trace", scenario.name));
        let mut recorder = Command::new("xcrun")
            .args([
                "xctrace",
                "record",
                "--template",
                "Time Profiler",
                "--attach",
            ])
            .arg(pid.to_string())
            .args(["--time-limit", &format!("{seconds}s"), "--output"])
            .arg(&trace)
            .spawn()
            .context("starting xctrace")?;
        // xctrace says nothing when it is attached; it takes about this long.
        sleep(Duration::from_secs(3));
        fs::write(&go, "").context("starting the script")?;
        let status = recorder.wait()?;
        if !status.success() {
            bail!("xctrace failed ({status})");
        }
        trace
    } else {
        let file = sandbox.join(format!("{}.sample.txt", scenario.name));
        let sampled = sample(pid, seconds, &file, &go);
        if let Err(err) = sampled {
            // An app that ended before `sample` attached (a script that did not parse, say).
            if let Some(status) = child.try_wait()? {
                bail!(
                    "the app exited ({status}) before the capture:\n{}",
                    script_lines(&app_log, true)
                );
            }
            return Err(err);
        }
        file
    };
    // A script that failed has ended the app: report the step, not a capture of the wrong screen.
    if let Some(status) = child.try_wait()? {
        bail!(
            "the app exited ({status}) during the capture:\n{}",
            script_lines(&app_log, true)
        );
    }
    let screenshot = if options.screenshot {
        // A missing Screen Recording grant is not worth losing the capture over.
        let shot = sandbox.join(format!("{}.png", scenario.name));
        match workspace::run(Command::new("screencapture").arg("-x").arg(&shot)) {
            Ok(()) => Some(shot),
            Err(err) => {
                eprintln!("profile-app: no screenshot: {err:#}");
                None
            }
        }
    } else {
        None
    };
    let app_cpu = cpu_seconds(pid)? - app_before;
    let (mut webview_cpu, mut gpu_cpu) = (0.0, 0.0);
    for (webkit_pid, kind) in webkit_pids()? {
        if webkit_before
            .iter()
            .any(|(before, _)| *before == webkit_pid)
        {
            continue;
        }
        let start = webkit_start
            .iter()
            .find(|(started, _)| *started == webkit_pid)
            .map_or(0.0, |(_, cpu)| *cpu);
        let seconds = cpu_seconds(webkit_pid).unwrap_or(start) - start;
        match kind {
            WebKit::Content => webview_cpu += seconds,
            WebKit::Gpu => gpu_cpu += seconds,
        }
    }
    let otd_cpu = cpu_seconds(daemon.id())? - otd_before;
    if !options.keep {
        let _ = child.kill();
        let _ = child.wait();
    }
    // Its last lines say where it got to, and what a stalled step is waiting for.
    let unfinished =
        (!script_lines(&app_log, false).contains("done at")).then(|| script_lines(&app_log, true));
    let (main_busy_ms, symbols) = if options.time_profiler {
        (None, Vec::new())
    } else {
        // `sample` names Rust frames by their v0 mangled symbols (`_RNv…`): demangle them in place,
        // so the report reads and `--symbol App::view` matches.
        let text = demangle(&fs::read_to_string(&capture).context("reading the sample")?);
        fs::write(&capture, &text).context("writing the demangled sample")?;
        let wanted: Vec<&str> = if options.symbols.is_empty() {
            DEFAULT_SYMBOLS.to_vec()
        } else {
            options.symbols.iter().map(String::as_str).collect()
        };
        let capture_ms = u64::from(seconds) * 1000;
        let per_sample = ms_per_sample(&text, capture_ms).unwrap_or(1.0);
        let symbols = wanted
            .iter()
            .map(|symbol| {
                let samples = inclusive_samples(&text, symbol);
                ((*symbol).to_owned(), scaled(samples, per_sample))
            })
            .collect();
        (main_thread_busy_ms(&text, capture_ms), symbols)
    };
    Ok(Report {
        app_cpu,
        webview_cpu,
        gpu_cpu,
        otd_cpu,
        main_busy_ms,
        symbols,
        capture,
        screenshot,
        app_log,
        launch_ms,
        launch_app_cpu: app_before,
        launch_webview_cpu,
        unfinished,
        app_pid: pid,
    })
}

/// Record `pid` with `sample` into `file`, writing `go` once it is sampling: `sample` can take
/// well over a second to attach to the app, and a script that started on a timer could be over
/// before then.
fn sample(pid: u32, seconds: u32, file: &Path, go: &Path) -> anyhow::Result<()> {
    use std::io::{BufRead, BufReader};
    let mut child = Command::new("sample")
        .arg(pid.to_string())
        .arg(seconds.to_string())
        .arg("1")
        .arg("-mayDie")
        .arg("-file")
        .arg(file)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("starting sample")?;
    let mut said = Vec::new();
    if let Some(stderr) = child.stderr.take() {
        for line in BufReader::new(stderr).lines() {
            let line = line?;
            // `Sampling process <pid> for <n> seconds …`: it is recording.
            if line.starts_with("Sampling process") && !go.exists() {
                fs::write(go, "").context("starting the script")?;
            }
            said.push(line);
        }
    }
    let status = child.wait()?;
    if !status.success() || !go.exists() {
        bail!("sample failed ({status}):\n{}", said.join("\n"));
    }
    Ok(())
}

/// The script the app runs: wait for `go`, [`LEAD_MS`], the scenario's tab, then its own steps.
fn lead_script(go: &Path, tab: Option<&str>, script: &str) -> String {
    let mut steps = vec![format!("go:{}", go.display()), format!("sleep:{LEAD_MS}")];
    steps.extend(tab.map(|tab| format!("tab:{tab}")));
    if !script.is_empty() {
        steps.push(script.to_owned());
    }
    steps.join(",")
}

/// Wait until the app logs its first view (the script's runner does), so the capture leaves the
/// launch out.
fn wait_for_first_view(child: &mut Child, log: &Path) -> anyhow::Result<()> {
    let started = Instant::now();
    loop {
        if fs::read_to_string(log)
            .unwrap_or_default()
            .contains("ot-app script: first view")
        {
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            bail!(
                "the app exited ({status}) before its first view:\n{}",
                script_lines(log, true)
            );
        }
        if started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            bail!("the app drew no view within 60 s; see {}", log.display());
        }
        sleep(Duration::from_millis(50));
    }
}

/// The script's lines in the app's log (`ot-app script: …` and `ot-app: …`); with `tail`, only the
/// last ten.
fn script_lines(log: &Path, tail: bool) -> String {
    let text = fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("ot-app"))
        .collect();
    let from = if tail {
        lines.len().saturating_sub(10)
    } else {
        0
    };
    lines[from..].join("\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WebKit {
    Content,
    Gpu,
}

/// Every running WebKit content and GPU process, from `ps`.
fn webkit_pids() -> anyhow::Result<Vec<(u32, WebKit)>> {
    let out = workspace::output(Command::new("ps").args(["-A", "-o", "pid=,comm="]))?;
    Ok(parse_webkit(&out))
}

fn parse_webkit(ps: &str) -> Vec<(u32, WebKit)> {
    ps.lines()
        .filter_map(|line| {
            let (pid, command) = line.trim().split_once(' ')?;
            let kind = if command.ends_with(WEBKIT_CONTENT) {
                WebKit::Content
            } else if command.ends_with(WEBKIT_GPU) {
                WebKit::Gpu
            } else {
                return None;
            };
            Some((pid.parse().ok()?, kind))
        })
        .collect()
}

/// Every mangled Rust symbol in `text` (a word starting `_R` or `_ZN`), demangled without its hash.
fn demangle(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut words = line.split(' ').peekable();
        while let Some(word) = words.next() {
            match rustc_demangle::try_demangle(word) {
                Ok(symbol) if word.starts_with("_R") || word.starts_with("_ZN") => {
                    out.push_str(&format!("{symbol:#}"));
                }
                _ => out.push_str(word),
            }
            if words.peek().is_some() {
                out.push(' ');
            }
        }
    }
    out
}

/// A process's CPU time so far, from `ps -o cputime` (`[[hh:]mm:]ss.cc`).
fn cpu_seconds(pid: u32) -> anyhow::Result<f64> {
    let out =
        workspace::output(Command::new("ps").args(["-o", "cputime=", "-p", &pid.to_string()]))?;
    parse_cputime(out.trim()).with_context(|| format!("reading ps cputime `{}`", out.trim()))
}

fn parse_cputime(text: &str) -> Option<f64> {
    text.split(':').try_fold(0.0, |total, part| {
        part.parse::<f64>().ok().map(|n| total * 60.0 + n)
    })
}

/// One call-tree line of a `sample` report: its depth (the column its count starts at), its
/// sample count and the rest of the line.
fn tree_line(line: &str) -> Option<(usize, u64, &str)> {
    let start = line.find(|c: char| c.is_ascii_digit())?;
    if !line[..start]
        .chars()
        .all(|c| matches!(c, ' ' | '+' | '!' | ':' | '|'))
    {
        return None;
    }
    let rest = &line[start..];
    let end = rest.find(' ')?;
    let count = rest[..end].parse().ok()?;
    Some((start, count, rest[end..].trim_start()))
}

/// The thread blocks of a `sample` report's call graph: each thread's header line and its lines.
fn threads(text: &str) -> Vec<(&str, Vec<&str>)> {
    let graph = text
        .split_once("Call graph:")
        .map_or("", |(_, rest)| rest)
        .split("\nTotal number in stack")
        .next()
        .unwrap_or_default();
    let mut threads: Vec<(&str, Vec<&str>)> = Vec::new();
    for line in graph.lines() {
        match tree_line(line) {
            Some((_, _, rest)) if rest.starts_with("Thread_") => threads.push((line, Vec::new())),
            Some(_) => {
                if let Some((_, lines)) = threads.last_mut() {
                    lines.push(line);
                }
            }
            None => {}
        }
    }
    threads
}

/// The main thread's busy milliseconds: its samples less those waiting in the run loop
/// (`mach_msg2_trap`, a leaf, so each wait is counted once), at [`ms_per_sample`].
fn main_thread_busy_ms(text: &str, capture_ms: u64) -> Option<u64> {
    let (header, lines) = main_thread(text)?;
    let (_, total, _) = tree_line(header)?;
    let idle: u64 = lines
        .iter()
        .filter_map(|line| tree_line(line))
        .filter(|(_, _, rest)| {
            rest.starts_with("mach_msg2_trap") || rest.starts_with("mach_msg_trap")
        })
        .map(|(_, count, _)| count)
        .sum();
    Some(scaled(
        total.saturating_sub(idle),
        ms_per_sample(text, capture_ms)?,
    ))
}

fn main_thread(text: &str) -> Option<(&str, Vec<&str>)> {
    // The SwiftUI app's main thread is its main dispatch queue's; a Rust binary's is named `main`.
    threads(text).into_iter().find(|(header, _)| {
        header.contains("com.apple.main-thread")
            || header.contains("Main Thread")
            || header.trim_end().ends_with(": main")
    })
}

/// How long one sample stands for. `sample` is asked for one a millisecond but takes them
/// further apart, by an amount that varies from run to run (0.4 to 3 ms measured, OT plan
/// 01a25c16), so a count is no time: the main thread, there for the whole capture, gives the
/// capture's length in samples.
fn ms_per_sample(text: &str, capture_ms: u64) -> Option<f64> {
    let (header, _) = main_thread(text)?;
    let (_, total, _) = tree_line(header)?;
    #[allow(clippy::cast_precision_loss)]
    (total > 0).then(|| capture_ms as f64 / total as f64)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn scaled(samples: u64, ms_per_sample: f64) -> u64 {
    (samples as f64 * ms_per_sample).round() as u64
}

/// The samples taken in frames whose name contains `symbol`, on every thread: each outermost
/// occurrence counts once, so recursion and nesting are not counted twice.
fn inclusive_samples(text: &str, symbol: &str) -> u64 {
    let mut total = 0;
    for (_, lines) in threads(text) {
        let mut inside: Option<usize> = None;
        for (depth, count, rest) in lines.iter().filter_map(|line| tree_line(line)) {
            if inside.is_some_and(|d| depth > d) {
                continue;
            }
            inside = None;
            if rest.contains(symbol) {
                total += count;
                inside = Some(depth);
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
Analysis of sampling OpenThrottle (pid 1) every 1 millisecond
Call graph:
    100 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)
    + 100 start  (in dyld) + 1
    +   60 CFRunLoopRun  (in CoreFoundation) + 2
    +   ! 50 mach_msg2_trap  (in libsystem_kernel.dylib) + 8
    +   ! 10 NSHostingView.layout()  (in SwiftUI) + 3
    +   !   6 NSHostingView.layout()  (in SwiftUI) + 3
    +   40 CA::Transaction::commit()  (in QuartzCore) + 1
    +     30 NSHostingView.minSize  (in SwiftUI) + 2
    +     5 mach_msg2_trap  (in libsystem_kernel.dylib) + 8
    20 Thread_2: tokio-runtime-worker
    + 20 thread_start
    +   12 FfiConverterTypeAppView.read(from:)  (in OpenThrottle) + 1

Total number in stack (recursive counted multiple times):
    50 mach_msg2_trap
";

    #[test]
    fn busy_is_the_main_thread_less_its_run_loop_waits() {
        assert_eq!(main_thread_busy_ms(SAMPLE, 100), Some(45));
    }

    #[test]
    fn samples_taken_further_apart_count_for_more_time() {
        // 100 samples over a 250 ms capture: each stands for 2.5 ms.
        assert_eq!(main_thread_busy_ms(SAMPLE, 250), Some(113));
    }

    #[test]
    fn a_rust_main_thread_is_found_by_its_name() {
        let sample = SAMPLE.replace(
            "Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)",
            "Thread_1: main",
        );
        assert_eq!(main_thread_busy_ms(&sample, 100), Some(45));
    }

    #[test]
    fn inclusive_time_counts_nested_frames_once_on_every_thread() {
        assert_eq!(inclusive_samples(SAMPLE, "NSHostingView.layout"), 10);
        assert_eq!(inclusive_samples(SAMPLE, "NSHostingView.minSize"), 30);
        assert_eq!(
            inclusive_samples(SAMPLE, "FfiConverterTypeAppView.read"),
            12
        );
        assert_eq!(inclusive_samples(SAMPLE, "not there"), 0);
    }

    #[test]
    fn rust_symbols_are_demangled_and_the_rest_is_kept() {
        let line = "    + 3 _RNvMNtCs1234_11ot_app_core3appNtB2_3App4view  (in OpenThrottle) + 5";
        assert_eq!(
            demangle(line),
            "    + 3 <ot_app_core::app::App>::view  (in OpenThrottle) + 5"
        );
    }

    #[test]
    fn cputime_reads_every_ps_form() {
        assert_eq!(parse_cputime("0:01.50"), Some(1.5));
        assert_eq!(parse_cputime("3:18.39"), Some(198.39));
        assert_eq!(parse_cputime("1:00:00.00"), Some(3600.0));
        assert_eq!(parse_cputime("x"), None);
    }

    #[test]
    fn a_script_waits_then_opens_its_tab() {
        let go = Path::new("/tmp/go");
        assert_eq!(lead_script(go, None, ""), "go:/tmp/go,sleep:300");
        assert_eq!(
            lead_script(go, Some("chats"), "chat:Fix"),
            "go:/tmp/go,sleep:300,tab:chats,chat:Fix"
        );
    }

    #[test]
    fn webkit_processes_are_found_by_their_executable() {
        let ps = "  101 /sbin/launchd
  202 /System/Library/Frameworks/WebKit.framework/Versions/A/XPCServices/com.apple.WebKit.WebContent.xpc/Contents/MacOS/com.apple.WebKit.WebContent
  303 /System/Library/Frameworks/WebKit.framework/Versions/A/XPCServices/com.apple.WebKit.GPU.xpc/Contents/MacOS/com.apple.WebKit.GPU
  404 /System/Library/Frameworks/WebKit.framework/Versions/A/XPCServices/com.apple.WebKit.Networking.xpc/Contents/MacOS/com.apple.WebKit.Networking
";
        assert_eq!(
            parse_webkit(ps),
            [(202, WebKit::Content), (303, WebKit::Gpu)]
        );
    }

    #[test]
    fn every_scenario_name_is_unique() {
        let mut names: Vec<_> = SCENARIOS.iter().map(|s| s.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), SCENARIOS.len());
    }
}
