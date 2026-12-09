//! `cargo xtask daemon-repro`: install the Dioxus app from `cargo xtask package-dioxus` as a first
//! install and then as updates, and time how long each launch takes to reach its daemon (OT plan
//! 1859ca43). The app's login-item agent is `applications/app/src/daemon_agent.rs`.
//!
//! The failure it exists for: an update replaces `otd`, the app re-registers its launchd agent
//! while BackgroundTaskManagement still holds the old build's record, and the daemon stays down.
//!
//! It never touches the installed OpenThrottle. Each run installs a copy with its own identity:
//! another bundle id (so its own login item), another agent label (`OT_DAEMON_AGENT_PLIST`), a
//! socket, database, daemon stamp and app cache under `/tmp`, and no `ot` or `ot-mcp` (so the app's
//! first-launch `ot mcp repair`, which re-points the user's agent CLIs, does not run).

use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};

use crate::codegen::target_dir;
use crate::{package, workspace};

const BUNDLE_ID: &str = "ai.openthrottle.apex.repro";
const AGENT_LABEL: &str = "ai.openthrottle.otd.repro";
const INSTALLED: &str = "/Applications/OpenThrottleRepro.app";
/// Short on purpose: a Unix socket path holds about 100 bytes.
const SANDBOX: &str = "/tmp/ot-daemon-repro";
const ENTITLEMENTS: &str = "native/apple/OpenThrottle.entitlements";
/// Left out of the copy; see the module comment.
const REMOVED_HELPERS: &[&str] = &["ot", "ot-mcp"];
/// Where `cargo xtask package-dioxus` leaves the app on macOS.
const PACKAGED: &str = "package/dioxus-macos/OpenThrottle.app";

pub(crate) struct Options {
    /// Updates to install after the first install.
    pub(crate) updates: u32,
    /// Seconds a launch may take to reach the daemon.
    pub(crate) timeout: u64,
    /// Seconds a launch should take; slower ones are reported but do not fail the run.
    pub(crate) target: u64,
    /// Leave the app's main window closed before each update launch (menu bar only).
    pub(crate) window_closed: bool,
    /// Leave the copy installed and running at the end.
    pub(crate) keep: bool,
}

struct Sandbox {
    root: PathBuf,
    /// The app's executable in `Contents/MacOS` (`dx` names it, not us).
    executable: String,
}

impl Sandbox {
    fn socket(&self) -> PathBuf {
        self.root.join("data/otd.sock")
    }

    fn stage(&self) -> PathBuf {
        self.root.join("stage/OpenThrottleRepro.app")
    }

    /// What the app wrote to stderr on launch number `launch`.
    fn app_log(&self, launch: usize) -> PathBuf {
        self.root.join(format!("app-{launch}.log"))
    }
}

/// One launch: what was installed and how long the daemon took, `None` when it never answered.
struct Launch {
    what: String,
    took: Option<Duration>,
}

pub(crate) fn run(root: &Path, options: &Options) -> anyhow::Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("daemon-repro drives launchd and SMAppService: macOS only");
    }
    let packaged = target_dir(root)?.join(PACKAGED);
    if !packaged.is_dir() {
        bail!(
            "{} is missing: run `cargo xtask package-dioxus` first",
            packaged.display()
        );
    }
    let executable = workspace::output(
        Command::new("/usr/libexec/PlistBuddy")
            .args(["-c", "Print :CFBundleExecutable"])
            .arg(packaged.join("Contents/Info.plist")),
    )?
    .trim()
    .to_owned();
    let sandbox = Sandbox {
        root: PathBuf::from(SANDBOX),
        executable,
    };
    remove_installed(&sandbox);
    // Its daemon stamp goes with it, so the first install starts with none.
    if sandbox.root.exists() {
        fs::remove_dir_all(&sandbox.root)?;
    }
    fs::create_dir_all(sandbox.root.join("data"))?;

    let launched = launch_all(root, &packaged, &sandbox, options);
    let log = sandbox.root.join("lifecycle.log");
    let saved = save_log(&log, &sandbox, options);
    if options.keep {
        println!("left installed: {INSTALLED} (data in {SANDBOX})");
    } else {
        remove_installed(&sandbox);
    }
    let launches = launched?;
    saved?;
    println!("lifecycle log: {}", log.display());

    let failed: Vec<&str> = launches
        .iter()
        .filter(|l| l.took.is_none())
        .map(|l| l.what.as_str())
        .collect();
    let slow: Vec<&str> = launches
        .iter()
        .filter(|l| {
            l.took
                .is_some_and(|t| t > Duration::from_secs(options.target))
        })
        .map(|l| l.what.as_str())
        .collect();
    if !slow.is_empty() {
        println!("slower than {} s: {}", options.target, slow.join(", "));
    }
    if !failed.is_empty() {
        bail!("the daemon never answered after: {}", failed.join(", "));
    }
    Ok(())
}

/// The first install, each update, then a launch after the daemon was stopped.
fn launch_all(
    root: &Path,
    packaged: &Path,
    sandbox: &Sandbox,
    options: &Options,
) -> anyhow::Result<Vec<Launch>> {
    let timeout = Duration::from_secs(options.timeout);
    let mut launches = Vec::new();
    for build in 0..=options.updates {
        let what = if build == 0 {
            "first install".to_owned()
        } else {
            format!("update {build}")
        };
        stage(root, packaged, sandbox, build)?;
        quit_app(sandbox);
        // The way a drag into /Applications replaces an app: every file is a new one.
        if Path::new(INSTALLED).exists() {
            fs::remove_dir_all(INSTALLED)?;
        }
        workspace::run(Command::new("ditto").arg(sandbox.stage()).arg(INSTALLED))?;
        // The old daemon is still running through an update: only its socket going away and
        // coming back shows the new one. launchd removes nothing itself, so move the file aside.
        let _ = fs::remove_file(sandbox.socket());

        let started = Instant::now();
        let mut open = open_app(sandbox, launches.len());
        if options.window_closed && build > 0 {
            // `-j` launches hidden, `-g` in the background: no window comes forward.
            open.args(["-g", "-j"]);
        }
        workspace::run(open.arg(INSTALLED))?;
        let took = wait_for_socket(&sandbox.socket(), started, timeout);
        match took {
            Some(took) => println!("{what}: daemon reachable after {:.1} s", took.as_secs_f64()),
            None => println!("{what}: daemon NOT reachable after {} s", options.timeout),
        }
        launches.push(Launch { what, took });
    }

    let after_stop = launch_after_stop(sandbox, launches.len(), timeout)?;
    launches.push(after_stop);
    Ok(launches)
}

/// `open`, sending the app's stderr (where `daemon_agent.rs` reports) to its log for `launch`.
fn open_app(sandbox: &Sandbox, launch: usize) -> Command {
    let mut open = Command::new("open");
    open.arg("--stderr").arg(sandbox.app_log(launch));
    open
}

/// Quit the app, stop the daemon the way `ot daemon stop` leaves it (a clean exit, which launchd
/// does not restart), and time the next launch of the same build.
fn launch_after_stop(
    sandbox: &Sandbox,
    launch: usize,
    timeout: Duration,
) -> anyhow::Result<Launch> {
    let what = "launch after the daemon was stopped".to_owned();
    quit_app(sandbox);
    // By label: launchd starts it as plain `otd`, so no path is there to match a process on.
    workspace::output(Command::new("launchctl").args(["kill", "TERM", &agent_target()?]))?;
    let asked = Instant::now();
    while UnixStream::connect(sandbox.socket()).is_ok() {
        if asked.elapsed() > Duration::from_secs(10) {
            bail!("the daemon did not stop on SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let started = Instant::now();
    workspace::run(open_app(sandbox, launch).arg(INSTALLED))?;
    let took = wait_for_socket(&sandbox.socket(), started, timeout);
    match took {
        Some(took) => println!("{what}: daemon reachable after {:.1} s", took.as_secs_f64()),
        None => println!("{what}: daemon NOT reachable after {} s", timeout.as_secs()),
    }
    Ok(Launch { what, took })
}

/// Build copy number `build` of the packaged app in the sandbox, with its own identity.
fn stage(root: &Path, packaged: &Path, sandbox: &Sandbox, build: u32) -> anyhow::Result<()> {
    let app = sandbox.stage();
    if app.exists() {
        fs::remove_dir_all(&app)?;
    }
    fs::create_dir_all(sandbox.root.join("stage"))?;
    workspace::run(Command::new("ditto").arg(packaged).arg(&app))?;
    let macos = app.join("Contents/MacOS");
    for helper in REMOVED_HELPERS {
        let _ = fs::remove_file(macos.join(helper));
    }

    let agents = app.join("Contents/Library/LaunchAgents");
    fs::remove_dir_all(&agents).context("the packaged app has no launch agent")?;
    fs::create_dir_all(&agents)?;
    fs::write(
        agents.join(format!("{AGENT_LABEL}.plist")),
        agent_plist(&sandbox.root.join("data/otd.db")),
    )?;

    let info = app.join("Contents/Info.plist");
    let environment = serde_json::json!({
        "OT_SOURCE": "daemon",
        "OTD_SOCKET": sandbox.socket(),
        "OT_DAEMON_AGENT_PLIST": format!("{AGENT_LABEL}.plist"),
        "OT_APP_CACHE_DIR": sandbox.root.join("cache"),
    })
    .to_string();
    let build_number = (build + 1).to_string();
    for (key, kind, value) in [
        ("CFBundleIdentifier", "-string", BUNDLE_ID),
        ("CFBundleName", "-string", "OpenThrottle Repro"),
        ("CFBundleDisplayName", "-string", "OpenThrottle Repro"),
        ("CFBundleVersion", "-string", build_number.as_str()),
        ("LSEnvironment", "-json", environment.as_str()),
    ] {
        workspace::run(
            Command::new("plutil")
                .args(["-replace", key, kind, value])
                .arg(&info),
        )?;
    }

    // A real update ships another `otd`, so its code signature differs. Changing one byte of a
    // message this run never prints gets another signature without a rebuild.
    stamp_build(&macos.join("otd"), build)?;
    sign(&macos.join("otd"), AGENT_LABEL, None)?;
    sign(&app, BUNDLE_ID, Some(&root.join(ENTITLEMENTS)))
}

fn sign(path: &Path, identifier: &str, entitlements: Option<&Path>) -> anyhow::Result<()> {
    let mut cmd = Command::new("codesign");
    cmd.args(["--force", "--sign", "-", "--identifier", identifier]);
    if let Some(file) = entitlements {
        cmd.arg("--entitlements").arg(file);
    }
    // codesign reports each replaced signature on stderr; only a failure is worth showing.
    workspace::output(cmd.arg(path)).map(drop)
}

/// A message `otd` logs only without `--resolve-path`, which the repro's agent always passes.
const STAMPED: &[u8] = b"keeping the inherited PATH";

/// Overwrite the last byte of [`STAMPED`] in the binary with the build's digit.
fn stamp_build(otd: &Path, build: u32) -> anyhow::Result<()> {
    let mut bytes = fs::read(otd).with_context(|| format!("reading {}", otd.display()))?;
    let stamped = stamp(&mut bytes, build);
    if stamped != 1 {
        bail!(
            "expected the message {:?} once in {}, found it {stamped} times: pick another to stamp",
            String::from_utf8_lossy(STAMPED),
            otd.display()
        );
    }
    fs::write(otd, bytes).with_context(|| format!("writing {}", otd.display()))
}

/// Stamp every occurrence of [`STAMPED`] in `bytes`; returns how many there were.
fn stamp(bytes: &mut [u8], build: u32) -> usize {
    let digit = b'0' + u8::try_from(build % 10).unwrap_or_default();
    let starts: Vec<usize> = bytes
        .windows(STAMPED.len())
        .enumerate()
        .filter(|(_, window)| *window == STAMPED)
        .map(|(at, _)| at)
        .collect();
    for at in &starts {
        bytes[at + STAMPED.len() - 1] = digit;
    }
    starts.len()
}

/// The packaged app's agent under the repro label, with its database in the sandbox.
fn agent_plist(db: &Path) -> String {
    let db = db.display().to_string();
    package::launch_agent_plist(AGENT_LABEL, &["--db", &db])
}

/// Until something accepts on `socket`, or `timeout` after `started`.
fn wait_for_socket(socket: &Path, started: Instant, timeout: Duration) -> Option<Duration> {
    loop {
        if UnixStream::connect(socket).is_ok() {
            return Some(started.elapsed());
        }
        if started.elapsed() >= timeout {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Quit the copy the way a user does before replacing it, and wait for it to go: the daemon is a
/// launchd agent and stays up.
fn quit_app(sandbox: &Sandbox) {
    let executable = format!("{INSTALLED}/Contents/MacOS/{}", sandbox.executable);
    let running = || {
        Command::new("pgrep")
            .args(["-f", &executable])
            .output()
            .is_ok_and(|out| out.status.success())
    };
    if !running() {
        return;
    }
    let _ = Command::new("pkill").args(["-f", &executable]).status();
    let asked = Instant::now();
    while running() && asked.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Stop the copy and its agent and delete it. The login item record goes when macOS next notices
/// the app is gone.
fn remove_installed(sandbox: &Sandbox) {
    quit_app(sandbox);
    if let Ok(target) = agent_target() {
        let _ = Command::new("launchctl")
            .args(["bootout", &target])
            .output();
    }
    let _ = fs::remove_dir_all(INSTALLED);
}

/// The agent as `launchctl` names it: `gui/<uid>/<label>`.
fn agent_target() -> anyhow::Result<String> {
    let uid = workspace::output(Command::new("id").arg("-u"))?;
    Ok(format!("gui/{}/{AGENT_LABEL}", uid.trim()))
}

/// What the app reported about its agent on each launch, then what launchd and the login item
/// services said of it.
fn save_log(file: &Path, sandbox: &Sandbox, options: &Options) -> anyhow::Result<()> {
    // Generous: every launch at its timeout, plus staging and signing each build.
    let seconds = (u64::from(options.updates) + 2) * (options.timeout + 30);
    let predicate = format!(
        "((process == \"launchd\" OR process == \"smd\" OR process == \"backgroundtaskmanagementd\") \
         AND eventMessage CONTAINS \"{AGENT_LABEL}\") OR \
         ((process == \"launchd\" OR process == \"xpcproxy\" OR process == \"amfid\" OR process == \"kernel\") \
         AND eventMessage CONTAINS \"{INSTALLED}/Contents/MacOS/otd\")"
    );
    let text = workspace::output(Command::new("/usr/bin/log").args([
        "show",
        "--last",
        &format!("{seconds}s"),
        "--style",
        "compact",
        "--predicate",
        &predicate,
    ]))?;
    let mut saved = String::new();
    for launch in 0.. {
        let Ok(app) = fs::read_to_string(sandbox.app_log(launch)) else {
            break;
        };
        saved.push_str(&format!("== app stderr, launch {launch}\n{app}\n"));
    }
    saved.push_str("== launchd and login items\n");
    saved.push_str(&text);
    fs::write(file, saved).with_context(|| format!("writing {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_keeps_its_database_in_the_sandbox() {
        let plist = agent_plist(Path::new("/tmp/ot-daemon-repro/data/otd.db"));
        assert!(
            plist
                .contains("<string>--db</string><string>/tmp/ot-daemon-repro/data/otd.db</string>")
        );
        assert!(plist.contains("<key>Label</key><string>ai.openthrottle.otd.repro</string>"));
        assert!(!plist.contains("<string>ai.openthrottle.otd</string>"));
    }

    #[test]
    fn each_build_changes_one_byte_of_the_stamped_message() {
        let mut bytes = b"..keeping the inherited PATH..".to_vec();
        assert_eq!(stamp(&mut bytes, 3), 1);
        assert_eq!(bytes, b"..keeping the inherited PAT3..");
        assert_eq!(
            stamp(&mut bytes, 4),
            0,
            "already stamped: nothing left to find"
        );
    }
}
